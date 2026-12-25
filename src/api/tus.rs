use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, head, options, patch, post};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use dashmap::DashMap;
use futures_util::StreamExt;
use rusqlite::params;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::api::middleware::auth::{require_auth, Principal};
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::activity::{self, Action};
use crate::services::change_log::{self, ChangeKind};
use crate::services::file_ops;
use crate::services::search_index::SearchIndex;
use crate::state::AppState;

const TUS_RESUMABLE: &str = "1.0.0";
const TUS_VERSION: &str = "1.0.0";
const TUS_EXTENSION: &str = "creation,termination";

/// Per-upload-id locks serializing the check-append-update section of
/// `append_chunk`, so concurrent PATCHes for the same upload cannot race
/// between the offset read, file append, and offset update. Entries are
/// removed on completion/cancel to avoid unbounded growth.
static UPLOAD_LOCKS: LazyLock<DashMap<String, Arc<tokio::sync::Mutex<()>>>> =
    LazyLock::new(DashMap::new);

fn upload_lock(upload_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    UPLOAD_LOCKS
        .entry(upload_id.to_string())
        .or_default()
        .clone()
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", post(create_upload))
        .route("/", options(tus_options))
        .route("/{id}", head(query_offset))
        .route("/{id}", patch(append_chunk))
        .route("/{id}", delete(cancel_upload))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}

fn parse_upload_metadata(header_value: &str) -> Vec<(String, String)> {
    header_value
        .split(',')
        .filter_map(|pair| {
            let pair = pair.trim();
            let mut parts = pair.splitn(2, ' ');
            let key = parts.next()?.trim().to_string();
            let b64_value = parts.next().unwrap_or("").trim();
            let value = if b64_value.is_empty() {
                String::new()
            } else {
                STANDARD
                    .decode(b64_value)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .unwrap_or_default()
            };
            Some((key, value))
        })
        .collect()
}

fn temp_path(cache_dir: &str, upload_id: &str) -> PathBuf {
    PathBuf::from(cache_dir).join("uploads").join(upload_id)
}

/// What to do when the target name is already taken (`conflict` metadata key).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Conflict {
    /// Overwrite, keeping the old content as a version.
    Replace,
    /// Store under the first free `name (n).ext`.
    Rename,
    /// Refuse with 409.
    // The default of the bulk endpoints; uploads default to `replace`.
    #[default]
    Fail,
}

impl Conflict {
    fn parse(value: &str) -> Result<Self, AppError> {
        match value {
            "replace" => Ok(Self::Replace),
            "rename" => Ok(Self::Rename),
            "fail" => Ok(Self::Fail),
            _ => Err(AppError::BadRequest(
                "Upload-Metadata 'conflict' must be replace, rename or fail".into(),
            )),
        }
    }

    /// The mode travels as a suffix of the server-generated upload id, so it
    /// survives restarts without a schema change. A tampered suffix names no
    /// upload row.
    fn new_upload_id(self) -> String {
        let id = uuid::Uuid::new_v4();
        match self {
            Self::Replace => id.to_string(),
            Self::Rename => format!("{id}.rename"),
            Self::Fail => format!("{id}.fail"),
        }
    }

    fn of_upload_id(upload_id: &str) -> Self {
        match upload_id.rsplit_once('.') {
            Some((_, "rename")) => Self::Rename,
            Some((_, "fail")) => Self::Fail,
            _ => Self::Replace,
        }
    }
}

fn target_exists_error() -> AppError {
    AppError::Conflict("A file with that name already exists".into())
}

/// Records where an upload was about to be moved, and the staged file's
/// identity. See `moved_target`.
fn marker_path(cache_dir: &str, upload_id: &str) -> PathBuf {
    temp_path(cache_dir, &format!("{upload_id}.moving"))
}

/// On Windows `name:stream` writes an NTFS alternate data stream, which also
/// hides the real extension from the blocklist.
fn check_stream_name(filename: &str) -> Result<(), AppError> {
    if cfg!(windows) && filename.contains(':') {
        return Err(AppError::BadRequest(
            "Invalid filename: ':' is not allowed".into(),
        ));
    }
    Ok(())
}

/// Enforces the whole-file limit (`max_file_bytes`, 0 = unlimited).
fn check_file_size(state: &AppState, total_bytes: i64) -> Result<(), AppError> {
    let max = state.config.max_file_bytes;
    if max > 0 && total_bytes as u64 > max {
        return Err(AppError::BadRequest(format!(
            "Upload-Length {total_bytes} exceeds maximum allowed file size {max}"
        )));
    }
    Ok(())
}

#[utoipa::path(
    options,
    path = "/api/tus",
    tag = "uploads",
    responses((status = 204, description = "TUS 1.0.0 capabilities in Tus-Resumable / Tus-Version / Tus-Extension headers"))
)]
pub(crate) async fn tus_options() -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::HeaderName::from_static("tus-resumable"),
        HeaderValue::from_static(TUS_RESUMABLE),
    );
    headers.insert(
        header::HeaderName::from_static("tus-version"),
        HeaderValue::from_static(TUS_VERSION),
    );
    headers.insert(
        header::HeaderName::from_static("tus-extension"),
        HeaderValue::from_static(TUS_EXTENSION),
    );
    (StatusCode::NO_CONTENT, headers)
}

#[utoipa::path(
    post,
    path = "/api/tus",
    tag = "uploads",
    security(("bearer_auth" = [])),
    params(
        ("Upload-Length" = i64, Header, description = "Total upload size in bytes"),
        ("Upload-Metadata" = String, Header, description = "Base64 key/value pairs; must include `filename`, may include the containing `destination` directory"),
    ),
    responses(
        (status = 201, description = "Upload created; Location header points at /api/tus/{id}"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::Extension(principal): axum::Extension<Principal>,
) -> Result<Response, AppError> {
    let total_bytes: i64 = headers
        .get("upload-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AppError::BadRequest("Missing or invalid Upload-Length header".into()))?;

    if total_bytes < 0 {
        return Err(AppError::BadRequest(
            "Upload-Length must be non-negative".into(),
        ));
    }

    check_file_size(&state, total_bytes)?;

    let metadata_str = headers
        .get("upload-metadata")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let mut metadata = parse_upload_metadata(metadata_str);

    let raw_filename = metadata
        .iter()
        .position(|(k, _)| k == "filename")
        .map(|i| metadata.swap_remove(i).1)
        .ok_or_else(|| AppError::BadRequest("Upload-Metadata must include 'filename'".into()))?;

    // Checked before sanitizing, which drops a `c:` drive prefix.
    check_stream_name(&raw_filename)?;
    let filename = file_ops::sanitize_filename(&raw_filename)?;

    file_ops::check_blocked_extension(&filename, &state.blocked_extensions)?;

    let destination = metadata
        .iter()
        .position(|(k, _)| k == "destination")
        .map(|i| metadata.swap_remove(i).1)
        .unwrap_or_default();

    // The folder and the file in it both have to be the caller's to write.
    let root = &state.canonical_root;
    let folder = caller.scope.resolve(root, &destination)?;
    let target_path = if destination.is_empty() {
        filename.clone()
    } else {
        format!("{destination}/{filename}")
    };
    let target = caller.scope.resolve_mutable(root, &target_path)?;
    let dest_dir = folder.path;
    let destination = folder.rel;

    let conflict = metadata
        .iter()
        .find(|(k, _)| k == "conflict")
        .map(|(_, v)| Conflict::parse(v))
        .transpose()?
        .unwrap_or(Conflict::Replace);
    // Fail early rather than after the whole file has been sent. Completion
    // checks again.
    if conflict == Conflict::Fail
        && tokio::fs::symlink_metadata(dest_dir.join(&filename))
            .await
            .is_ok()
    {
        return Err(target_exists_error());
    }
    let added = added_bytes(&target.path, total_bytes, conflict).await;
    caller.check_quota(root, &target.rel, added).await?;

    let upload_id = conflict.new_upload_id();
    let cache_dir = state.config.cache_dir.clone();
    let expiry_hours = state.config.tus_expiry_hours;

    let tmp = temp_path(&cache_dir, &upload_id);
    let uploads_dir = tmp.parent().unwrap();
    tokio::fs::create_dir_all(uploads_dir)
        .await
        .map_err(AppError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ =
            tokio::fs::set_permissions(uploads_dir, std::fs::Permissions::from_mode(0o700)).await;
    }
    {
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        opts.open(&tmp).await.map_err(AppError::Io)?;
    }

    let expires_at = chrono::Utc::now() + chrono::Duration::hours(expiry_hours as i64);
    let expires_str = expires_at.to_rfc3339();

    let uid = upload_id.clone();
    let user_id = caller.user_id;
    let exp_str = expires_str.clone();

    crate::db::interact(&state.db, move |conn| {
        conn.execute(
            "INSERT INTO uploads (id, filename, destination, total_bytes, received_bytes, created_by, expires_at, completed)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, 0)",
            params![uid, filename, destination, total_bytes, user_id, exp_str],
        )?;
        Ok(())
    })
    .await?;

    // No PATCH follows an empty upload, so finish it now. The client gets no
    // Location on failure, so there is nothing to retry: drop the upload.
    if total_bytes == 0 {
        if let Err(err) = complete_upload(&state, &upload_id, &caller, &principal).await {
            discard_failed_upload(&state, &upload_id, &tmp).await;
            return Err(err);
        }
    }

    let location = format!("/api/tus/{upload_id}");
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::LOCATION,
        HeaderValue::from_str(&location)
            .map_err(|_| AppError::Internal("Invalid location header".into()))?,
    );
    resp_headers.insert(
        header::HeaderName::from_static("tus-resumable"),
        HeaderValue::from_static(TUS_RESUMABLE),
    );
    resp_headers.insert(
        header::HeaderName::from_static("upload-expires"),
        HeaderValue::from_str(&expires_str)
            .map_err(|_| AppError::Internal("Invalid expires header".into()))?,
    );

    Ok((StatusCode::CREATED, resp_headers).into_response())
}

#[utoipa::path(
    head,
    path = "/api/tus/{id}",
    tag = "uploads",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Upload id")),
    responses(
        (status = 200, description = "Upload-Offset and Upload-Length headers describe the current state"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn query_offset(
    State(state): State<AppState>,
    Path(upload_id): Path<String>,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::Extension(principal): axum::Extension<Principal>,
) -> Result<Response, AppError> {
    require_owner(&state, &upload_id, &caller).await?;
    let uid = upload_id.clone();

    let (received_bytes, total_bytes, completed): (i64, i64, bool) =
        crate::db::interact(&state.db, move |conn| {
            conn.query_row(
                "SELECT received_bytes, total_bytes, completed FROM uploads WHERE id = ?1",
                params![uid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .await
        .map_err(|e| match e {
            AppError::Database(rusqlite::Error::QueryReturnedNoRows) => {
                AppError::UploadNotFound(upload_id.clone())
            }
            other => other,
        })?;

    // All bytes arrived but the file is not in place (the move failed).
    // Clients read offset == length as success, so finish the move before
    // saying so, or report why it cannot be done.
    if !completed && received_bytes >= total_bytes {
        let lock = upload_lock(&upload_id);
        let _guard = lock.lock().await;
        match complete_upload(&state, &upload_id, &caller, &principal).await {
            // Either a concurrent request finished it while we waited for the
            // lock, or it was cancelled or expired. Only the former succeeded.
            Err(AppError::UploadNotFound(id)) => {
                if !is_completed(&state, &upload_id).await? {
                    return Err(AppError::UploadNotFound(id));
                }
            }
            result => result?,
        }
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        header::HeaderName::from_static("upload-offset"),
        HeaderValue::from_str(&received_bytes.to_string()).unwrap(),
    );
    headers.insert(
        header::HeaderName::from_static("upload-length"),
        HeaderValue::from_str(&total_bytes.to_string()).unwrap(),
    );
    headers.insert(
        header::HeaderName::from_static("tus-resumable"),
        HeaderValue::from_static(TUS_RESUMABLE),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    Ok((StatusCode::OK, headers).into_response())
}

#[utoipa::path(
    patch,
    path = "/api/tus/{id}",
    tag = "uploads",
    security(("bearer_auth" = [])),
    params(
        ("id" = String, Path, description = "Upload id"),
        ("Upload-Offset" = i64, Header, description = "Byte offset this chunk starts at"),
        ("Upload-Checksum" = Option<String>, Header, description = "Optional `sha256 <base64 digest>` of this chunk"),
    ),
    request_body(content = String, content_type = "application/offset+octet-stream", description = "Raw chunk bytes"),
    responses(
        (status = 204, description = "Chunk appended; Upload-Offset header returns the new offset"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody, description = "Offset mismatch"),
        (status = 460, description = "Checksum mismatch (TUS checksum extension)"),
    )
)]
pub(crate) async fn append_chunk(
    State(state): State<AppState>,
    Path(upload_id): Path<String>,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::Extension(principal): axum::Extension<Principal>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if content_type != "application/offset+octet-stream" {
        return Err(AppError::BadRequest(
            "Content-Type must be application/offset+octet-stream".into(),
        ));
    }

    let client_offset: i64 = headers
        .get("upload-offset")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AppError::BadRequest("Missing or invalid Upload-Offset header".into()))?;

    // Optional TUS checksum extension (sha256 only): the digest covers this
    // request's chunk, not the whole upload.
    let expected_checksum: Option<Vec<u8>> =
        match headers.get("upload-checksum").and_then(|v| v.to_str().ok()) {
            Some(raw) => {
                let (algorithm, value) = raw
                    .split_once(' ')
                    .ok_or_else(|| AppError::BadRequest("Invalid Upload-Checksum header".into()))?;
                if algorithm != "sha256" {
                    return Err(AppError::BadRequest(
                        "Unsupported checksum algorithm (sha256 only)".into(),
                    ));
                }
                Some(
                    STANDARD.decode(value.trim()).map_err(|_| {
                        AppError::BadRequest("Invalid Upload-Checksum encoding".into())
                    })?,
                )
            }
            None => None,
        };

    // Before taking the lock: a stranger's request must not touch it.
    require_owner(&state, &upload_id, &caller).await?;

    // Serialize the offset check, file append, and offset update per upload-id
    // so concurrent PATCHes cannot interleave and corrupt the temp file.
    let lock = upload_lock(&upload_id);
    let _guard = lock.lock().await;

    let uid = upload_id.clone();

    let (received_bytes, total_bytes, filename): (i64, i64, String) =
        crate::db::interact(&state.db, move |conn| {
            conn.query_row(
                "SELECT received_bytes, total_bytes, filename FROM uploads WHERE id = ?1 AND completed = 0",
                params![uid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .await
        .map_err(|e| match e {
            AppError::Database(rusqlite::Error::QueryReturnedNoRows) => {
                // Unknown ids must not leave a lock entry behind.
                UPLOAD_LOCKS.remove(&upload_id);
                AppError::UploadNotFound(upload_id.clone())
            }
            other => other,
        })?;

    crate::api::middleware::auth::require_fresh_principal(&state, &principal).await?;

    if client_offset != received_bytes {
        return Err(AppError::UploadConflict);
    }

    let cache_dir = state.config.cache_dir.clone();
    let tmp = temp_path(&cache_dir, &upload_id);

    if let Err(err) = check_file_size(&state, total_bytes) {
        discard_failed_upload(&state, &upload_id, &tmp).await;
        return Err(err);
    }
    if let Err(err) = file_ops::check_blocked_extension(&filename, &state.blocked_extensions) {
        discard_failed_upload(&state, &upload_id, &tmp).await;
        return Err(err);
    }

    // Stream the chunk to disk instead of buffering it in RAM. On any failure
    // (body error, IO error, or the chunk overflowing the declared
    // Upload-Length) truncate back to the recorded offset so the temp file
    // stays consistent with the DB state.
    // A retry after the move has no staging file left to append to.
    let already_moved =
        received_bytes >= total_bytes && matches!(tokio::fs::try_exists(&tmp).await, Ok(false));

    let chunk_len = if already_moved {
        reject_data_after_move(expected_checksum.is_some(), body).await?;
        0
    } else {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .await
            .map_err(AppError::Io)?;
        // Seek instead of opening in append mode: a rejected checksum needs
        // set_len() to roll back, which fails on append-only handles on Windows.
        file.seek(std::io::SeekFrom::Start(received_bytes as u64))
            .await
            .map_err(AppError::Io)?;

        let max_chunk = total_bytes - received_bytes;
        // The body is streamed, so DefaultBodyLimit does not apply to it.
        let max_request = state.config.max_upload_bytes as u64;
        let mut written: i64 = 0;
        let mut hasher = Sha256::new();
        let mut stream = body.into_data_stream();
        let mut failure: Option<AppError> = None;

        while let Some(chunk) = stream.next().await {
            let bytes = match chunk {
                Ok(bytes) => bytes,
                Err(e) => {
                    failure = Some(AppError::BadRequest(format!(
                        "Failed to read request body: {e}"
                    )));
                    break;
                }
            };

            written += bytes.len() as i64;
            if written as u64 > max_request {
                failure = Some(AppError::BadRequest(format!(
                    "Request body exceeds maximum allowed size {max_request}"
                )));
                break;
            }
            if written > max_chunk {
                failure = Some(AppError::BadRequest(format!(
                    "Chunk exceeds declared Upload-Length ({total_bytes})"
                )));
                break;
            }

            hasher.update(&bytes);

            if let Err(e) = file.write_all(&bytes).await {
                failure = Some(AppError::Io(e));
                break;
            }
        }

        if failure.is_none() {
            if let Err(e) = file.flush().await {
                failure = Some(AppError::Io(e));
            }
        }

        if failure.is_none() {
            if let Some(expected) = expected_checksum {
                let digest = hasher.finalize();
                if digest.as_slice() != expected.as_slice() {
                    failure = Some(AppError::ChecksumMismatch);
                }
            }
        }

        if let Some(err) = failure {
            let _ = file.set_len(received_bytes as u64).await;
            let _ = file.sync_all().await;
            return Err(err);
        }

        file.sync_all().await.map_err(AppError::Io)?;
        written
    };

    let new_offset = received_bytes + chunk_len;

    let update_result = {
        let uid = upload_id.clone();
        crate::db::interact(&state.db, move |conn| {
            conn.execute(
                "UPDATE uploads SET received_bytes = ?1 WHERE id = ?2",
                params![new_offset, uid],
            )?;
            Ok(())
        })
        .await
    };
    if let Err(err) = update_result {
        rollback_temp_file(&tmp, received_bytes).await;
        return Err(err);
    }

    if new_offset >= total_bytes {
        complete_upload(&state, &upload_id, &caller, &principal).await?;
    }

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::HeaderName::from_static("upload-offset"),
        HeaderValue::from_str(&new_offset.to_string()).unwrap(),
    );
    resp_headers.insert(
        header::HeaderName::from_static("tus-resumable"),
        HeaderValue::from_static(TUS_RESUMABLE),
    );

    Ok((StatusCode::NO_CONTENT, resp_headers).into_response())
}

/// Rewinds the temp file to the last acknowledged chunk offset. Called when a
/// final chunk could not be published so a client retry can resend it cleanly.
async fn rollback_temp_file(tmp: &std::path::Path, received_bytes: i64) {
    let result: Result<(), std::io::Error> = async {
        let file = tokio::fs::OpenOptions::new().write(true).open(tmp).await?;
        file.set_len(received_bytes as u64).await?;
        file.sync_all().await?;
        Ok(())
    }
    .await;
    if let Err(e) = result {
        tracing::warn!(
            path = %tmp.display(),
            error = %e,
            "Failed to roll back TUS temp file after finalization failure"
        );
    }
}

/// There is no staging file to append to or verify, so refuse rather than drop
/// what the client sent.
async fn reject_data_after_move(has_checksum: bool, body: Body) -> Result<(), AppError> {
    let rejected =
        || AppError::BadRequest("Upload is already stored; no more data is accepted".into());
    if has_checksum {
        return Err(rejected());
    }
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|e| AppError::BadRequest(format!("Failed to read request body: {e}")))?;
        if !chunk.is_empty() {
            return Err(rejected());
        }
    }
    Ok(())
}

/// An upload belongs to whoever created it; to others it does not exist.
async fn require_owner(
    state: &AppState,
    upload_id: &str,
    caller: &Caller,
) -> Result<(), AppError> {
    let uid = upload_id.to_string();
    let user_id = caller.user_id;
    let owned: bool = crate::db::interact(&state.db, move |conn| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM uploads WHERE id = ?1 AND created_by = ?2)",
            params![uid, user_id],
            |row| row.get(0),
        )
    })
    .await?;
    if owned {
        Ok(())
    } else {
        Err(AppError::UploadNotFound(upload_id.to_string()))
    }
}

/// Bytes a finished upload adds: less than its size when it replaces a file.
async fn added_bytes(target: &FsPath, total_bytes: i64, conflict: Conflict) -> u64 {
    let replaced = match conflict {
        Conflict::Replace => tokio::fs::metadata(target).await.map_or(0, |m| m.len()),
        Conflict::Rename | Conflict::Fail => 0,
    };
    (total_bytes as u64).saturating_sub(replaced)
}

/// `destination` is a stored (root-relative) path.
fn resolve_destination(state: &AppState, destination: &str) -> Result<PathBuf, AppError> {
    if destination.is_empty() {
        Ok((*state.canonical_root).clone())
    } else {
        file_ops::safe_resolve(&state.canonical_root, destination)
    }
}

/// Moves a fully received upload to its target and only then marks it
/// completed, so a failure here can be retried. The caller holds the upload
/// lock (or has not yet revealed the id).
async fn complete_upload(
    state: &AppState,
    upload_id: &str,
    caller: &Caller,
    principal: &Principal,
) -> Result<(), AppError> {
    crate::api::middleware::auth::require_fresh_principal(state, principal).await?;

    let uid = upload_id.to_string();
    let (total_bytes, filename, destination): (i64, String, String) =
        crate::db::interact(&state.db, move |conn| {
            conn.query_row(
                "SELECT total_bytes, filename, destination FROM uploads WHERE id = ?1 AND completed = 0",
                params![uid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .await
        .map_err(|e| match e {
            AppError::Database(rusqlite::Error::QueryReturnedNoRows) => {
                AppError::UploadNotFound(upload_id.to_string())
            }
            other => other,
        })?;

    let tmp = temp_path(&state.config.cache_dir, upload_id);
    let dest_dir = resolve_destination(state, &destination)?;
    let final_path = match moved_target(state, upload_id).await {
        // An earlier attempt moved the file but could not record it.
        Some(path) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            path
        }
        // The bytes are gone and cannot be accounted for: the client has to
        // send them again.
        None if matches!(tokio::fs::try_exists(&tmp).await, Ok(false)) => {
            discard_failed_upload(state, upload_id, &tmp).await;
            return Err(AppError::UploadNotFound(upload_id.to_string()));
        }
        None => {
            // The folder may since have become a link to somewhere else.
            let target = file_ops::relative_path_string(
                dest_dir
                    .strip_prefix(&*state.canonical_root)
                    .map_err(|_| AppError::Forbidden("Path escapes root directory".into()))?,
            );
            if !caller.scope.can_access(&target) {
                discard_failed_upload(state, upload_id, &tmp).await;
                return Err(AppError::Forbidden("Path is outside your folders".into()));
            }
            let target = dest_dir.join(&filename);
            let conflict = Conflict::of_upload_id(upload_id);
            let added = added_bytes(&target, total_bytes, conflict).await;
            let rel = file_ops::relative_path_string(
                target
                    .strip_prefix(&*state.canonical_root)
                    .unwrap_or(&target),
            );
            if let Err(err) = caller
                .check_quota(&state.canonical_root, &rel, added)
                .await
            {
                discard_failed_upload(state, upload_id, &tmp).await;
                return Err(err);
            }
            move_upload(state, upload_id, &tmp, &dest_dir, &filename, total_bytes).await?
        }
    };

    let uid = upload_id.to_string();
    let updated = crate::db::interact(&state.db, move |conn| {
        conn.execute(
            "UPDATE uploads SET completed = 1 WHERE id = ?1",
            params![uid],
        )
    })
    .await?;
    if updated == 0 {
        return Err(AppError::UploadNotFound(upload_id.to_string()));
    }
    let _ = tokio::fs::remove_file(marker_path(&state.config.cache_dir, upload_id)).await;
    UPLOAD_LOCKS.remove(upload_id);

    tracing::info!(
        upload_id = %upload_id,
        filename = %filename,
        destination = %destination,
        bytes = total_bytes,
        "TUS upload completed"
    );

    let cache_key = dest_dir.to_string_lossy().to_string();
    state.dir_cache.invalidate(&cache_key).await;

    let indexer = state.search_indexer.clone();
    let idx_path = final_path
        .strip_prefix(&*state.canonical_root)
        .map_err(|_| AppError::BadRequest("resolved upload path escaped root".into()))?
        .iter()
        .map(|component| component.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");

    change_log::record_best_effort(&state.db, &idx_path, ChangeKind::Modified, None).await;
    activity::record(&state.db, caller, Action::Upload, Some(&idx_path), None).await;

    tokio::spawn(async move {
        let _ = indexer.upsert(&idx_path).await;
    });

    Ok(())
}

/// Moves the staged file to its target according to the conflict mode and
/// returns where it ended up.
async fn move_upload(
    state: &AppState,
    upload_id: &str,
    tmp: &FsPath,
    dest_dir: &FsPath,
    filename: &str,
    total_bytes: i64,
) -> Result<PathBuf, AppError> {
    // HEAD reaches here without the checks PATCH makes.
    if let Err(err) = check_file_size(state, total_bytes)
        .and_then(|()| check_stream_name(filename))
        .and_then(|()| file_ops::check_blocked_extension(filename, &state.blocked_extensions))
    {
        discard_failed_upload(state, upload_id, tmp).await;
        return Err(err);
    }

    let canonical_dest = if tokio::fs::symlink_metadata(dest_dir).await.is_ok() {
        dest_dir.canonicalize().map_err(AppError::Io)?
    } else {
        dest_dir.to_path_buf()
    };
    if !canonical_dest.starts_with(&*state.canonical_root) {
        discard_failed_upload(state, upload_id, tmp).await;
        return Err(AppError::Forbidden(
            "Upload destination escapes root directory".into(),
        ));
    }
    // Only newly created folders are made private; an existing destination
    // (possibly the root) keeps its mode.
    if !canonical_dest.is_dir() {
        file_ops::create_private_dir_all(&canonical_dest).await?;
    }

    let target = canonical_dest.join(filename);
    match Conflict::of_upload_id(upload_id) {
        Conflict::Replace => {
            if tokio::fs::symlink_metadata(&target)
                .await
                .is_ok_and(|meta| meta.file_type().is_symlink())
            {
                discard_failed_upload(state, upload_id, tmp).await;
                return Err(AppError::Forbidden("Upload target is a symlink".into()));
            }
            replace_target(state, upload_id, tmp, &target)
                .await
                .inspect_err(|e| {
                    tracing::warn!(upload_id = %upload_id, "TUS upload not moved into place: {e}");
                })?;
            Ok(target)
        }
        mode => {
            let claimed = claim_name(&target, mode).await?;
            let moved = async {
                set_result_mode(tmp, None).await?;
                write_marker(state, upload_id, tmp, &claimed).await?;
                move_into_place(tmp, &claimed).await
            }
            .await;
            if let Err(e) = moved {
                // Free the name for the retry.
                let _ = tokio::fs::remove_file(&claimed).await;
                return Err(AppError::Io(e));
            }
            Ok(claimed)
        }
    }
}

/// Writes the marker that lets a retry recognise a finished move. Must happen
/// before the move.
async fn write_marker(
    state: &AppState,
    upload_id: &str,
    tmp: &FsPath,
    target: &FsPath,
) -> std::io::Result<()> {
    let staged = tokio::fs::metadata(tmp).await?;
    // Never record an absolute path: `moved_target` would not accept it.
    let relative = target
        .strip_prefix(&*state.canonical_root)
        .map_err(std::io::Error::other)?
        .to_string_lossy();
    let marker = format!("{}\n{relative}", file_identity(&staged)?);
    let path = marker_path(&state.config.cache_dir, upload_id);
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(marker.as_bytes()).await?;
    file.sync_all().await
}

/// Size and modification time: kept by a rename and by `copy_into_place`.
fn file_identity(metadata: &std::fs::Metadata) -> std::io::Result<String> {
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Ok(format!("{}\n{}", metadata.len(), modified.as_nanos()))
}

/// The target of an earlier move, only if the file there is the staged one:
/// same size and same nanosecond modification time. A file that merely has the
/// same name and size does not match.
async fn moved_target(state: &AppState, upload_id: &str) -> Option<PathBuf> {
    let marker = tokio::fs::read_to_string(marker_path(&state.config.cache_dir, upload_id))
        .await
        .ok()?;
    let mut parts = marker.splitn(3, '\n');
    let identity = format!("{}\n{}", parts.next()?, parts.next()?);
    let relative = FsPath::new(parts.next()?);
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let target = state.canonical_root.join(relative);
    let metadata = tokio::fs::symlink_metadata(&target).await.ok()?;
    if !metadata.is_file() || file_identity(&metadata).ok()? != identity {
        return None;
    }
    // A parent folder may since have become a link out of the root.
    let target = tokio::fs::canonicalize(&target).await.ok()?;
    target.starts_with(&*state.canonical_root).then_some(target)
}

async fn is_completed(state: &AppState, upload_id: &str) -> Result<bool, AppError> {
    let uid = upload_id.to_string();
    crate::db::interact(&state.db, move |conn| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM uploads WHERE id = ?1 AND completed = 1)",
            params![uid],
            |row| row.get(0),
        )
    })
    .await
}

/// Moves `tmp` over `target`, snapshotting any file already there. Fails
/// without touching the target if its content cannot be kept.
async fn replace_target(
    state: &AppState,
    upload_id: &str,
    tmp: &FsPath,
    target: &FsPath,
) -> Result<(), AppError> {
    let version_rel = target
        .strip_prefix(&*state.canonical_root)
        .map(file_ops::relative_path_string)
        .unwrap_or_default();
    crate::services::versions::snapshot(
        &state.db,
        &state.config.data_dir,
        target,
        &version_rel,
        None,
    )
    .await?;

    set_result_mode(tmp, Some(target))
        .await
        .map_err(AppError::Io)?;
    write_marker(state, upload_id, tmp, target)
        .await
        .map_err(AppError::Io)?;
    move_into_place(tmp, target).await.map_err(AppError::Io)
}

/// Atomically reserves the file name for `rename` / `fail` uploads by creating
/// an empty file, which the move then overwrites.
pub(crate) async fn claim_name(target: &FsPath, mode: Conflict) -> Result<PathBuf, AppError> {
    let stem = target.file_stem().unwrap_or_default().to_string_lossy();
    let extension = target
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    let mut candidate = target.to_path_buf();
    for n in 1..=10_000 {
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
            .await
        {
            Ok(_) => return Ok(candidate),
            // Windows reports a folder in the way as "access denied".
            Err(e) if tokio::fs::symlink_metadata(&candidate).await.is_err() => {
                return Err(AppError::Io(e))
            }
            Err(_) if mode == Conflict::Fail => break,
            Err(_) => candidate = target.with_file_name(format!("{stem} ({n}){extension}")),
        }
    }
    Err(target_exists_error())
}

/// The staging file is private (0600); the stored file must not be. A replaced
/// file keeps its mode unless that mode is 0600.
#[cfg(unix)]
async fn set_result_mode(tmp: &FsPath, replaced: Option<&FsPath>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let existing = match replaced {
        Some(path) => tokio::fs::symlink_metadata(path).await.ok(),
        None => None,
    };
    let mode = existing
        .filter(|meta| meta.is_file())
        .map(|meta| meta.permissions().mode() & 0o777)
        .filter(|mode| *mode != 0o600)
        .unwrap_or(0o644);
    tokio::fs::set_permissions(tmp, std::fs::Permissions::from_mode(mode)).await
}

#[cfg(not(unix))]
async fn set_result_mode(_tmp: &FsPath, _replaced: Option<&FsPath>) -> std::io::Result<()> {
    Ok(())
}

/// EXDEV / ERROR_NOT_SAME_DEVICE. `ErrorKind::CrossesDevices` needs a newer
/// Rust than the crate's `rust-version`.
const CROSS_DEVICE_OS_ERROR: i32 = if cfg!(windows) { 17 } else { 18 };

/// Renames `source` to `target`, copying when they are on different
/// filesystems (the cache directory may be on another volume).
async fn move_into_place(source: &FsPath, target: &FsPath) -> std::io::Result<()> {
    match tokio::fs::rename(source, target).await {
        Err(e) if e.raw_os_error() == Some(CROSS_DEVICE_OS_ERROR) => {
            copy_into_place(source, target).await
        }
        result => result,
    }
}

/// Copies to a temp file beside `target` so the final step is still an atomic
/// rename, then removes `source`. `source` is kept on failure.
async fn copy_into_place(source: &FsPath, target: &FsPath) -> std::io::Result<()> {
    let partial = target.with_file_name(format!(".rustyfile_tmp_{}", uuid::Uuid::new_v4()));
    let copied = async {
        // Copies the permissions along with the content.
        tokio::fs::copy(source, &partial).await?;
        let modified = tokio::fs::metadata(source).await?.modified()?;
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&partial)
            .await?
            .into_std()
            .await;
        // `moved_target` relies on the time, which not every platform copies.
        tokio::task::spawn_blocking(move || {
            file.set_modified(modified)?;
            file.sync_all()
        })
        .await??;
        tokio::fs::rename(&partial, target).await
    }
    .await;
    if let Err(e) = copied {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(e);
    }
    if let Err(e) = tokio::fs::remove_file(source).await {
        tracing::warn!("Failed to remove upload staging file: {e}");
    }
    Ok(())
}

async fn discard_failed_upload(state: &AppState, upload_id: &str, tmp: &std::path::Path) {
    let uid = upload_id.to_string();
    let _ = crate::db::interact(&state.db, move |conn| {
        conn.execute("DELETE FROM uploads WHERE id = ?1", params![uid])?;
        Ok(())
    })
    .await;
    let _ = tokio::fs::remove_file(tmp).await;
    let _ = tokio::fs::remove_file(marker_path(&state.config.cache_dir, upload_id)).await;
    UPLOAD_LOCKS.remove(upload_id);
}

#[utoipa::path(
    delete,
    path = "/api/tus/{id}",
    tag = "uploads",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Upload id")),
    responses(
        (status = 204, description = "Upload cancelled and temp data removed"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn cancel_upload(
    State(state): State<AppState>,
    Path(upload_id): Path<String>,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::Extension(principal): axum::Extension<Principal>,
) -> Result<Response, AppError> {
    require_owner(&state, &upload_id, &caller).await?;
    // Waits for an in-flight PATCH, so the answer reflects what it did.
    let lock = upload_lock(&upload_id);
    let _guard = lock.lock().await;

    // A file that is already stored cannot be cancelled. Record that instead.
    if !is_completed(&state, &upload_id).await? && moved_target(&state, &upload_id).await.is_some()
    {
        complete_upload(&state, &upload_id, &caller, &principal).await?;
        return Err(AppError::Conflict(
            "Upload is already stored and can no longer be cancelled".into(),
        ));
    }

    let uid = upload_id.clone();

    let rows_affected = crate::db::interact(&state.db, move |conn| {
        conn.execute("DELETE FROM uploads WHERE id = ?1", params![uid])
    })
    .await?;

    UPLOAD_LOCKS.remove(&upload_id);

    if rows_affected == 0 {
        return Err(AppError::UploadNotFound(upload_id));
    }

    let tmp = temp_path(&state.config.cache_dir, &upload_id);
    let _ = tokio::fs::remove_file(&tmp).await;
    let _ = tokio::fs::remove_file(marker_path(&state.config.cache_dir, &upload_id)).await;

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::HeaderName::from_static("tus-resumable"),
        HeaderValue::from_static(TUS_RESUMABLE),
    );

    Ok((StatusCode::NO_CONTENT, resp_headers).into_response())
}

pub fn spawn_cleanup_task(
    db: deadpool_sqlite::Pool,
    cache_dir: String,
    shutdown: CancellationToken,
) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    tracing::info!("TUS cleanup task shutting down");
                    break;
                }
                _ = interval.tick() => {
                    if let Err(e) = cleanup_expired(&db, &cache_dir).await {
                        tracing::warn!("TUS cleanup error: {e}");
                    }
                }
            }
        }
    });
}

async fn cleanup_expired(db: &deadpool_sqlite::Pool, cache_dir: &str) -> Result<(), AppError> {
    let now = chrono::Utc::now().to_rfc3339();

    let expired_ids: Vec<String> = crate::db::interact(db, move |conn| {
        let mut stmt = conn.prepare(
            "SELECT id FROM uploads WHERE completed = 0 AND expires_at IS NOT NULL AND expires_at < ?1",
        )?;
        let ids = stmt
            .query_map(params![now], |row| row.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(ids)
    })
    .await?;

    if expired_ids.is_empty() {
        return Ok(());
    }

    tracing::info!(count = expired_ids.len(), "Cleaning up expired TUS uploads");

    for id in &expired_ids {
        expire_upload(db, cache_dir, id).await?;
    }

    Ok(())
}

/// Removes one expired upload, unless its file was stored and only the record of
/// that is missing: a marker exists and the staging file has been consumed.
async fn expire_upload(
    db: &deadpool_sqlite::Pool,
    cache_dir: &str,
    upload_id: &str,
) -> Result<(), AppError> {
    let lock = upload_lock(upload_id);
    let _guard = lock.lock().await;

    let tmp = temp_path(cache_dir, upload_id);
    let marker = marker_path(cache_dir, upload_id);
    let stored = match tokio::fs::try_exists(&tmp).await {
        Ok(false) => tokio::fs::read_to_string(&marker).await.ok(),
        _ => None,
    };

    let sql = if stored.is_some() {
        "UPDATE uploads SET completed = 1 WHERE id = ?1 AND completed = 0"
    } else {
        "DELETE FROM uploads WHERE id = ?1 AND completed = 0"
    };
    let uid = upload_id.to_string();
    crate::db::interact(db, move |conn| conn.execute(sql, params![uid])).await?;

    if let Some(relative) = stored.as_deref().and_then(|m| m.splitn(3, '\n').nth(2)) {
        let path = file_ops::relative_path_string(FsPath::new(relative));
        change_log::record_best_effort(db, &path, ChangeKind::Modified, None).await;
    }
    let _ = tokio::fs::remove_file(&tmp).await;
    let _ = tokio::fs::remove_file(&marker).await;
    UPLOAD_LOCKS.remove(upload_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_base64_pairs() {
        // "filename" -> "hello.txt", "destination" -> "docs/sub"
        let header = "filename aGVsbG8udHh0, destination ZG9jcy9zdWI=";
        let parsed = parse_upload_metadata(header);
        assert_eq!(
            parsed,
            vec![
                ("filename".to_string(), "hello.txt".to_string()),
                ("destination".to_string(), "docs/sub".to_string()),
            ]
        );
    }

    #[test]
    fn key_without_value_yields_empty_string() {
        let parsed = parse_upload_metadata("is_partial");
        assert_eq!(parsed, vec![("is_partial".to_string(), String::new())]);
    }

    #[test]
    fn malformed_base64_yields_empty_value() {
        let parsed = parse_upload_metadata("filename !!!not-base64!!!");
        assert_eq!(parsed, vec![("filename".to_string(), String::new())]);
    }

    #[test]
    fn non_utf8_payload_yields_empty_value() {
        // 0xFF 0xFE is not valid UTF-8.
        let header = format!("filename {}", STANDARD.encode([0xFF, 0xFE]));
        let parsed = parse_upload_metadata(&header);
        assert_eq!(parsed, vec![("filename".to_string(), String::new())]);
    }

    #[test]
    fn empty_header_yields_single_empty_key() {
        // Whole-header split keeps one empty segment; callers look keys up by
        // name, so an empty key is harmless.
        let parsed = parse_upload_metadata("");
        assert_eq!(parsed, vec![(String::new(), String::new())]);
    }

    #[tokio::test]
    async fn copy_into_place_replaces_the_target_and_removes_the_source() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let source = from.path().join("staged");
        let target = to.path().join("file.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        std::fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(modified)
            .unwrap();

        copy_into_place(&source, &target).await.unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!source.exists());
        assert_eq!(
            std::fs::metadata(&target).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn failed_copy_keeps_the_source_and_leaves_no_partial_file() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let source = from.path().join("staged");
        let target = to.path().join("occupied");
        std::fs::write(&source, b"new").unwrap();
        std::fs::create_dir(&target).unwrap();

        assert!(copy_into_place(&source, &target).await.is_err());

        assert!(source.exists());
        assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 1);
    }
}
