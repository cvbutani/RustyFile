//! Archive endpoints: download a selection as a streamed ZIP, and extract
//! an archive on the server.
//!
//! Registered under the SLOW route group (300s timeout): zipping a large
//! directory or inflating a big archive can legitimately take minutes.

use std::collections::HashSet;
use std::io::Write;

use axum::body::{Body, Bytes};
use axum::extract::{Extension, FromRequest, Query, State};
use axum::http::{header, Request, Response, StatusCode};
use axum::middleware;
use axum::routing::post;
use axum::{Form, Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::api::download::content_disposition;
use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::error::AppError;
use crate::services::access::{self, Caller};
use crate::services::activity::{self, Action};
use crate::services::archive::{self, dedupe_entry_name, ArchiveFormat, ExtractLimits, ZipSource};
use crate::services::change_log::{self, ChangeKind};
use crate::state::AppState;

/// Upper bound on the number of *selected* paths in one download request
/// (each may still be a directory that expands to many files).
const MAX_DOWNLOAD_SELECTION: usize = 10_000;

/// Selected items of one download that get their own activity row.
const MAX_LOGGED_SELECTION: usize = 100;

/// Chunk size for bridging the blocking zip writer to the response body.
const ZIP_STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Backpressure: at most this many chunks buffered between the blocking zip
/// writer and the HTTP response.
const ZIP_STREAM_CHANNEL_DEPTH: usize = 8;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct DownloadBody {
    pub paths: Vec<String>,
}

/// HTML forms cannot post JSON, so the same endpoint also accepts a
/// urlencoded form whose `paths` field is a JSON-encoded string array. This
/// lets the frontend submit a real `<form>` and have the browser stream the
/// download natively (no blob buffering in JS).
#[derive(Debug, Deserialize)]
struct DownloadForm {
    paths: String,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DownloadQuery {
    path: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct ExtractBody {
    path: String,
    dest: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ExtractResponse {
    message: String,
    dest: String,
    entries: usize,
}

/// `std::io::Write` adapter that ships chunks from the blocking zip writer
/// into an mpsc channel bridged to the response body. `blocking_send` is
/// safe here because the writer only ever runs inside `spawn_blocking`; it
/// also provides backpressure against slow clients.
struct ChannelWriter {
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    buf: Vec<u8>,
}

impl ChannelWriter {
    fn new(tx: mpsc::Sender<Result<Bytes, std::io::Error>>) -> Self {
        Self {
            tx,
            buf: Vec::with_capacity(ZIP_STREAM_CHUNK_BYTES),
        }
    }

    fn send_buf(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::replace(
            &mut self.buf,
            Vec::with_capacity(ZIP_STREAM_CHUNK_BYTES),
        ));
        self.tx
            .blocking_send(Ok(chunk))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "client disconnected"))
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= ZIP_STREAM_CHUNK_BYTES {
            self.send_buf()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send_buf()
    }
}

/// Resolves each selected path through the jail and streams a ZIP of the
/// selection. Shared by the POST (multi-select) and GET (single directory)
/// handlers, and by public share downloads of directories.
pub(crate) async fn stream_zip_response(
    state: &AppState,
    caller: &Caller,
    user_paths: Vec<String>,
) -> Result<Response<Body>, AppError> {
    if user_paths.is_empty() {
        return Err(AppError::BadRequest("No paths selected".into()));
    }
    if user_paths.len() > MAX_DOWNLOAD_SELECTION {
        return Err(AppError::BadRequest(format!(
            "Too many items selected (limit: {MAX_DOWNLOAD_SELECTION})"
        )));
    }

    let mut sources = Vec::with_capacity(user_paths.len());
    let mut used_names: HashSet<String> = HashSet::new();
    let mut next_suffix: std::collections::HashMap<(String, String), u32> =
        std::collections::HashMap::new();

    let mut selected = Vec::new();
    for user_path in &user_paths {
        // Every path goes through the same check as all other file access.
        let access::Resolved {
            path: resolved,
            rel,
        } = caller.scope.resolve(&state.canonical_root, user_path)?;

        if tokio::fs::symlink_metadata(&resolved).await.is_err() {
            return Err(AppError::NotFound(format!("Not found: {user_path}")));
        }

        // The user's own folder has no name they know it by.
        let own_root = rel == caller.scope.home();
        let base_name = if rel == access::SHARED_DIR {
            caller.scope.shared_name().to_string()
        } else {
            resolved
                .file_name()
                .filter(|_| !own_root)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "root".into())
        };
        let entry_name = dedupe_entry_name(&base_name, &mut used_names, &mut next_suffix);
        // Their root shows the shared folder, so the download holds it too.
        let shared = state.canonical_root.join(access::SHARED_DIR);
        let shared_entry = (own_root && shared.is_dir()).then(|| ZipSource {
            abs_path: shared,
            entry_name: format!("{entry_name}/{}", caller.scope.shared_name()),
        });

        selected.push(rel);
        sources.push(ZipSource {
            abs_path: resolved,
            entry_name,
        });
        sources.extend(shared_entry);
    }

    let zip_name = if selected.len() == 1 {
        format!("{}.zip", sources[0].entry_name)
    } else {
        format!("rustydrive-{}-items.zip", selected.len())
    };

    let permit = state
        .archive_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::Internal("Archive service unavailable".into()))?;

    for rel in selected.iter().take(MAX_LOGGED_SELECTION) {
        activity::record(&state.db, caller, Action::Download, Some(rel), None).await;
    }

    zip_response(sources, &zip_name, permit)
}

/// Streams `sources`, already checked, as a ZIP. The permit is held until the
/// archive is written.
pub(crate) fn zip_response(
    sources: Vec<ZipSource>,
    zip_name: &str,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<Response<Body>, AppError> {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(ZIP_STREAM_CHANNEL_DEPTH);

    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let writer = ChannelWriter::new(tx.clone());
        if let Err(err) = archive::write_zip(writer, &sources) {
            tracing::warn!("ZIP download aborted: {err}");
            // Erroring the body stream truncates the download instead of
            // silently producing a corrupt archive.
            let _ = tx.blocking_send(Err(std::io::Error::other(err.to_string())));
        }
    });

    // A plain poll_fn stream is safe to poll after completion (some HTTP clients
    // poll a body once more after it returns None); futures_util::stream::unfold
    // panics in that case.
    let mut rx = rx;
    let stream = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(
            header::CONTENT_DISPOSITION,
            content_disposition(zip_name, false),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from_stream(stream))?)
}

/// `POST /api/archive/download` — body is either JSON `{"paths": [...]}` or
/// a urlencoded form with a JSON-encoded `paths` field (native browser
/// streaming via `<form>` submission).
#[utoipa::path(
    post,
    path = "/api/archive/download",
    tag = "archive",
    security(("bearer_auth" = [])),
    request_body = DownloadBody,
    responses(
        (status = 200, description = "ZIP stream of the selected files and directories", content_type = "application/zip"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn download_post(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    request: Request<Body>,
) -> Result<Response<Body>, AppError> {
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.starts_with("application/json"))
        .unwrap_or(false);

    let paths: Vec<String> = if is_json {
        let Json(body) = Json::<DownloadBody>::from_request(request, &state)
            .await
            .map_err(|e| AppError::BadRequest(format!("Invalid request body: {e}")))?;
        body.paths
    } else {
        let Form(form) = Form::<DownloadForm>::from_request(request, &state)
            .await
            .map_err(|e| AppError::BadRequest(format!("Invalid request body: {e}")))?;
        serde_json::from_str(&form.paths)
            .map_err(|_| AppError::BadRequest("paths must be a JSON string array".into()))?
    };

    require_fresh_principal(&state, &principal).await?;
    stream_zip_response(&state, &caller, paths).await
}

/// `GET /api/archive/download?path=<dir>` — single-item variant, handy for
/// plain links to download a directory.
#[utoipa::path(
    get,
    path = "/api/archive/download",
    tag = "archive",
    security(("bearer_auth" = [])),
    params(DownloadQuery),
    responses(
        (status = 200, description = "ZIP stream of the requested directory or file", content_type = "application/zip"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn download_get(
    State(state): State<AppState>,
    Query(query): Query<DownloadQuery>,
    Extension(caller): Extension<Caller>,
) -> Result<Response<Body>, AppError> {
    stream_zip_response(&state, &caller, vec![query.path]).await
}

/// `POST /api/archive/extract` — extracts a `.zip` / `.tar.gz` / `.tgz`
/// archive on the server. Default destination is a sibling directory named
/// after the archive. Never overwrites: any conflict aborts with 409.
#[utoipa::path(
    post,
    path = "/api/archive/extract",
    tag = "archive",
    security(("bearer_auth" = [])),
    request_body = ExtractBody,
    responses(
        (status = 200, body = ExtractResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn extract(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<ExtractBody>,
) -> Result<Json<ExtractResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    let access::Resolved {
        path: archive_path,
        rel: archive_rel,
    } = caller.scope.resolve(&state.canonical_root, &body.path)?;

    let metadata = tokio::fs::metadata(&archive_path)
        .await
        .map_err(|_| AppError::NotFound("Archive not found".into()))?;
    if !metadata.is_file() {
        return Err(AppError::BadRequest("Not a file".into()));
    }

    let file_name = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let format = ArchiveFormat::from_name(&file_name).ok_or_else(|| {
        AppError::BadRequest("Unsupported archive type (expected .zip, .tar.gz or .tgz)".into())
    })?;

    // Default destination: sibling directory named after the archive.
    let dest_rel = match &body.dest {
        Some(dest) => dest.clone(),
        None => {
            let stem = format.strip_extension(&file_name);
            match body.path.rsplit_once('/') {
                Some((parent, _)) => format!("{parent}/{stem}"),
                None => stem,
            }
        }
    };

    let resolved = caller.scope.resolve(&state.canonical_root, &dest_rel)?;
    let dest = resolved.path;
    let shown = caller.scope.virtual_path(&resolved.rel).unwrap_or_default();
    // An archive named like the shared folder must not publish into it by
    // default.
    if body.dest.is_none() && resolved.rel == access::SHARED_DIR {
        return Err(AppError::Conflict(
            "Choose a destination: this archive has the shared folder's name".into(),
        ));
    }
    let limits = ExtractLimits {
        hidden_name: (resolved.rel == caller.scope.home())
            .then(|| caller.scope.shared_name().to_string()),
        max_total: caller
            .quota_left(&state.canonical_root, &resolved.rel)
            .await?,
    };
    let dest_rel = resolved.rel;

    if let Ok(meta) = tokio::fs::metadata(&dest).await {
        if !meta.is_dir() {
            return Err(AppError::Conflict(format!(
                "Destination '{shown}' exists and is not a directory"
            )));
        }
    }

    let permit = state
        .archive_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::Internal("Archive service unavailable".into()))?;
    let report = {
        let archive_path = archive_path.clone();
        let dest = dest.clone();
        let blocked = state.blocked_extensions.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            archive::extract_archive(format, &archive_path, &dest, &blocked, &limits)
        })
        .await
        .map_err(|e| AppError::Internal(format!("extract task panicked: {e}")))??
    };

    // The filesystem watcher also picks these up (search index + SSE), but
    // invalidate the listing cache immediately like other mutation handlers.
    state.dir_cache.invalidate(&dest.to_string_lossy()).await;
    if let Some(parent) = dest.parent() {
        state.dir_cache.invalidate(&parent.to_string_lossy()).await;
    }

    let indexer = state.search_indexer.clone();
    change_log::record_best_effort(&state.db, &dest_rel, ChangeKind::Modified, None).await;

    activity::record(
        &state.db,
        &caller,
        Action::Extract,
        Some(&archive_rel),
        Some(&dest_rel),
    )
    .await;

    let idx_path = dest_rel.clone();
    tokio::spawn(async move {
        use crate::services::SearchIndex;
        let _ = indexer.upsert(&idx_path).await;
    });

    Ok(Json(ExtractResponse {
        message: format!("Extracted {} entries to {shown}", report.entries),
        dest: shown,
        entries: report.entries,
    }))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/download", post(download_post).get(download_get))
        .route("/extract", post(extract))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .route_layer(middleware::from_fn_with_state(
            state,
            crate::api::middleware::rate_limit::api_rate_limit,
        ))
}
