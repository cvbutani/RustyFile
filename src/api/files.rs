use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::error::AppError;
use crate::services::access::{self, Caller};
use crate::services::activity::{self, Action};
use crate::services::annotations;
use crate::services::change_log::{self, ChangeKind};
use crate::services::file_ops;
use crate::services::search_index::SearchIndex;
use crate::state::AppState;

fn rel_path_of(canonical_root: &std::path::Path, resolved: &std::path::Path) -> String {
    file_ops::relative_path_string(resolved.strip_prefix(canonical_root).unwrap_or(resolved))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CreateKind {
    Directory,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SortField {
    #[default]
    Name,
    Size,
    Modified,
    Type,
    #[serde(other)]
    Unknown,
}

impl SortField {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Name | Self::Unknown => "name",
            Self::Size => "size",
            Self::Modified => "modified",
            Self::Type => "type",
        }
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct BrowseQuery {
    pub content: Option<bool>,
    #[serde(default)]
    pub sort: SortField,
    pub order: Option<String>,
    /// Maximum number of entries to return (clamped to `max_listing_items`).
    pub limit: Option<usize>,
    /// Opaque cursor from a previous response's `next_cursor`.
    pub cursor: Option<String>,
}

/// Opaque pagination cursor: binds a page to the listing it came from so a
/// cursor cannot be replayed against a different path or sort order.
#[derive(Debug, Serialize, Deserialize)]
struct ListingCursor {
    path: String,
    sort: String,
    order: String,
    offset: usize,
}

fn encode_cursor(cursor: &ListingCursor) -> String {
    use base64::Engine;
    let json = serde_json::to_vec(cursor).expect("listing cursor is serializable");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
}

fn decode_cursor(raw: &str) -> Result<ListingCursor, AppError> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| AppError::BadRequest("Invalid cursor".into()))?;
    serde_json::from_slice(&bytes).map_err(|_| AppError::BadRequest("Invalid cursor".into()))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateBody {
    #[serde(rename = "type")]
    pub kind: CreateKind,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct RenameBody {
    pub destination: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct FileInfoResponse {
    #[serde(flatten)]
    entry: file_ops::FileEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtitles: Option<Vec<String>>,
    /// Validator to send back as `If-Match` on the next write.
    #[serde(skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct MutationResponse {
    message: String,
}

#[utoipa::path(
    get,
    path = "/api/fs",
    tag = "files",
    security(("bearer_auth" = [])),
    params(BrowseQuery),
    responses(
        (status = 200, description = "Directory listing (DirListing); paged when `limit` is set, with `next_cursor` for the next page"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn browse_root(
    State(state): State<AppState>,
    Query(query): Query<BrowseQuery>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<serde_json::Value>, AppError> {
    browse_inner(state, caller, String::new(), query).await
}

#[utoipa::path(
    get,
    path = "/api/fs/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(
        ("path" = String, Path, description = "Path relative to the storage root"),
        BrowseQuery
    ),
    responses(
        (status = 200, description = "Directory listing (DirListing), or file info with optional text content (FileInfoResponse) when `content=true`"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn browse(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Query(query): Query<BrowseQuery>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<serde_json::Value>, AppError> {
    browse_inner(state, caller, user_path, query).await
}

async fn browse_inner(
    state: AppState,
    caller: Caller,
    user_path: String,
    query: BrowseQuery,
) -> Result<Json<serde_json::Value>, AppError> {
    let access::Resolved {
        path: resolved,
        rel,
    } = caller.scope.resolve(&state.canonical_root, &user_path)?;

    let ascending = query.order.as_deref().unwrap_or("asc") != "desc";
    let order = if ascending { "asc" } else { "desc" };
    let limit = query
        .limit
        .map(|l| l.clamp(1, state.config.max_listing_items));
    let offset = match &query.cursor {
        Some(raw) => {
            let cursor = decode_cursor(raw)?;
            if cursor.path != user_path
                || cursor.sort != query.sort.as_str()
                || cursor.order != order
            {
                return Err(AppError::BadRequest(
                    "Cursor does not belong to this listing request".into(),
                ));
            }
            cursor.offset
        }
        None => 0,
    };

    let metadata = tokio::fs::metadata(&resolved)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;

    if metadata.is_dir() {
        let cache_key = resolved.to_string_lossy().into_owned();
        let root = state.canonical_root.clone();
        let max_items = state.config.max_listing_items;
        let resolved_clone = resolved.clone();

        let cached = state
            .dir_cache
            .get_or_insert(cache_key, || async {
                let listing = file_ops::list_directory(&root, &resolved_clone, max_items).await?;
                Ok(std::sync::Arc::new(listing))
            })
            .await?;

        // Sort via an index vector to avoid deep-cloning the entire DirListing.
        // The shared folder appears at the top of the user's own folder.
        let shared = if rel == caller.scope.home() {
            let root = &state.canonical_root;
            file_ops::file_info(root, &root.join(access::SHARED_DIR))
                .await
                .ok()
                .map(|mut entry| {
                    entry.name = caller.scope.shared_name().to_string();
                    entry
                })
        } else {
            None
        };
        let mut items: Vec<&file_ops::FileEntry> = cached.items.iter().collect();
        let mut num_dirs = cached.num_dirs;
        if let Some(shared) = &shared {
            items.push(shared);
            num_dirs += 1;
        }
        let sort_field = &query.sort;

        let mut indices: Vec<usize> = (0..items.len()).collect();
        indices.sort_by(|&i, &j| {
            let a = items[i];
            let b = items[j];

            match (a.is_dir, b.is_dir) {
                (true, false) => return std::cmp::Ordering::Less,
                (false, true) => return std::cmp::Ordering::Greater,
                _ => {}
            }

            let ord = match sort_field {
                SortField::Size => a.size.cmp(&b.size),
                SortField::Modified => a.modified.cmp(&b.modified),
                SortField::Type => {
                    let ext_a = a.extension.as_deref().unwrap_or("");
                    let ext_b = b.extension.as_deref().unwrap_or("");
                    ext_a.to_lowercase().cmp(&ext_b.to_lowercase())
                }
                SortField::Name | SortField::Unknown => {
                    a.name.to_lowercase().cmp(&b.name.to_lowercase())
                }
            };

            if ascending {
                ord
            } else {
                ord.reverse()
            }
        });

        let sorted_items: Vec<&file_ops::FileEntry> = indices.iter().map(|&i| items[i]).collect();

        let total = sorted_items.len();
        let page_end = match limit {
            Some(l) => offset.saturating_add(l).min(total),
            None => total,
        };
        let page: &[&file_ops::FileEntry] = if offset >= total {
            &[]
        } else {
            &sorted_items[offset..page_end]
        };
        let next_cursor = if limit.is_some() && page_end < total {
            Some(encode_cursor(&ListingCursor {
                path: user_path.clone(),
                sort: sort_field.as_str().to_string(),
                order: order.to_string(),
                offset: page_end,
            }))
        } else {
            None
        };

        // Build response JSON directly from the Arc without cloning the listing.
        let page: Vec<file_ops::FileEntry> = page
            .iter()
            .filter_map(|entry| {
                let mut entry = (*entry).clone();
                caller.scope.present(&mut entry).then_some(entry)
            })
            .collect();
        let response = serde_json::json!({
            "path": caller.scope.virtual_path(&rel).unwrap_or_default(),
            "items": page,
            "num_dirs": num_dirs,
            "num_files": cached.num_files,
            "total": if limit.is_some() { Some(total) } else { cached.total },
            "truncated": cached.truncated,
            "next_cursor": next_cursor,
        });

        Ok(Json(response))
    } else {
        let mut entry = file_ops::file_info(&state.canonical_root, &resolved).await?;
        if !caller.scope.present(&mut entry) {
            return Err(AppError::NotFound("Path not found".into()));
        }

        let content = if query.content.unwrap_or(false) {
            let is_text = entry
                .mime_type
                .as_deref()
                .map(|m| {
                    m.starts_with("text/")
                        || m.contains("json")
                        || m.contains("xml")
                        || m.contains("javascript")
                        || m.contains("yaml")
                        || m.contains("toml")
                })
                .unwrap_or(false);

            if is_text {
                file_ops::read_text_content(&resolved).await.ok()
            } else {
                None
            }
        } else {
            None
        };

        let subtitles = if entry
            .mime_type
            .as_deref()
            .map(|m| m.starts_with("video/"))
            .unwrap_or(false)
        {
            let subs = file_ops::detect_subtitles(resolved.clone()).await;
            if subs.is_empty() {
                None
            } else {
                Some(subs)
            }
        } else {
            None
        };

        let response = FileInfoResponse {
            entry,
            content,
            subtitles,
            etag: Some(file_ops::etag(&metadata)),
        };

        Ok(Json(
            serde_json::to_value(&response).map_err(AppError::Json)?,
        ))
    }
}

#[utoipa::path(
    put,
    path = "/api/fs/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "Destination path relative to the storage root")),
    request_body(content = String, content_type = "application/octet-stream", description = "Raw file bytes"),
    responses(
        (status = 200, body = MutationResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn save_file(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<(StatusCode, HeaderMap, Json<MutationResponse>), AppError> {
    require_fresh_principal(&state, &principal).await?;
    let access::Resolved {
        path: resolved,
        rel: rel_path,
    } = caller
        .scope
        .resolve_mutable(&state.canonical_root, &user_path)?;

    let existing_metadata = tokio::fs::metadata(&resolved).await.ok();
    check_preconditions(&headers, existing_metadata.as_ref())?;

    // Check blocked file extensions.
    if let Some(name) = resolved.file_name().and_then(|n| n.to_str()) {
        file_ops::check_blocked_extension(name, &state.blocked_extensions)?;
    }

    let replaced = existing_metadata.as_ref().map_or(0, |m| m.len());
    let added = (body.len() as u64).saturating_sub(replaced);
    caller
        .check_quota(&state.canonical_root, &rel_path, added)
        .await?;

    // Snapshot the previous content before overwriting it.
    let new_hash = blake3::hash(&body).to_hex().to_string();
    if let Err(e) = crate::services::versions::snapshot(
        &state.db,
        &state.config.data_dir,
        &resolved,
        &rel_path,
        Some(&new_hash),
    )
    .await
    {
        tracing::warn!(path = %rel_path, "Failed to snapshot file version: {e}");
    }

    file_ops::write_file(&state.canonical_root, &resolved, &body).await?;

    if let Some(parent) = resolved.parent() {
        let key = parent.to_string_lossy().into_owned();
        state.dir_cache.invalidate(&key).await;
    }

    change_log::record_best_effort(&state.db, &rel_path, ChangeKind::Modified, None).await;
    let action = if existing_metadata.is_some() {
        Action::Edit
    } else {
        Action::Upload
    };
    activity::record(&state.db, &caller, action, Some(&rel_path), None).await;

    let indexer = state.search_indexer.clone();
    let idx_path = rel_path;
    tokio::spawn(async move {
        let _ = indexer.upsert(&idx_path).await;
    });

    let written_metadata = tokio::fs::metadata(&resolved).await.map_err(AppError::Io)?;
    let mut response_headers = HeaderMap::new();
    response_headers.insert(
        header::ETAG,
        HeaderValue::from_str(&file_ops::etag(&written_metadata))
            .expect("etag is a valid header value"),
    );

    Ok((
        StatusCode::OK,
        response_headers,
        Json(MutationResponse {
            message: format!("File saved: {user_path}"),
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/fs/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "Directory path to create")),
    request_body = CreateBody,
    responses(
        (status = 201, body = MutationResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<MutationResponse>), AppError> {
    require_fresh_principal(&state, &principal).await?;
    match body.kind {
        CreateKind::Directory => {}
        CreateKind::Unknown => {
            return Err(AppError::BadRequest(
                "Only type \"directory\" is supported for creation".into(),
            ));
        }
    }

    let access::Resolved {
        path: resolved,
        rel: rel_path,
    } = caller
        .scope
        .resolve_mutable(&state.canonical_root, &user_path)?;

    file_ops::create_directory(&resolved).await?;

    if let Some(parent) = resolved.parent() {
        let key = parent.to_string_lossy().into_owned();
        state.dir_cache.invalidate(&key).await;
    }

    change_log::record_best_effort(&state.db, &rel_path, ChangeKind::Created, None).await;
    activity::record(
        &state.db,
        &caller,
        Action::CreateFolder,
        Some(&rel_path),
        None,
    )
    .await;

    let indexer = state.search_indexer.clone();
    let idx_path = rel_path;
    tokio::spawn(async move {
        let _ = indexer.upsert(&idx_path).await;
    });

    Ok((
        StatusCode::CREATED,
        Json(MutationResponse {
            message: format!("Directory created: {user_path}"),
        }),
    ))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteQuery {
    /// Skip the trash and delete irreversibly.
    permanent: Option<bool>,
}

/// Enforces `If-Match` / `If-None-Match` against the current file entity.
/// `metadata` is `None` when the path does not exist.
pub(crate) fn check_preconditions(
    headers: &HeaderMap,
    metadata: Option<&std::fs::Metadata>,
) -> Result<(), AppError> {
    let current = metadata.map(file_ops::etag);

    if let Some(if_match) = headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok()) {
        let matched = current
            .as_deref()
            .is_some_and(|etag| if_match == "*" || list_matches(if_match, etag));
        if !matched {
            return Err(AppError::PreconditionFailed(
                "If-Match does not match the current file".into(),
            ));
        }
    }

    if let Some(if_none_match) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    {
        let matched = current
            .as_deref()
            .is_some_and(|etag| if_none_match == "*" || list_matches(if_none_match, etag));
        if matched {
            return Err(AppError::PreconditionFailed(
                "If-None-Match matches the current file".into(),
            ));
        }
    }

    Ok(())
}

/// Whether any comma-separated entity tag in `header` equals `etag`.
fn list_matches(header: &str, etag: &str) -> bool {
    header
        .split(',')
        .any(|candidate| candidate.trim() == etag || candidate.trim() == "*")
}

#[utoipa::path(
    delete,
    path = "/api/fs/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(
        ("path" = String, Path, description = "File or directory to delete"),
        DeleteQuery
    ),
    responses(
        (status = 200, body = MutationResponse, description = "Moved to trash, or permanently deleted with `permanent=true`"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn remove(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Query(query): Query<DeleteQuery>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Json<MutationResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    let permanent = query.permanent.unwrap_or(false);
    let message = remove_path(&state, &caller, &user_path, permanent, &headers).await?;
    Ok(Json(MutationResponse { message }))
}

/// Trashes or permanently deletes one item, with its bookkeeping. Returns the
/// message for the client. The caller has already checked the principal.
pub(crate) async fn remove_path(
    state: &AppState,
    caller: &Caller,
    user_path: &str,
    permanent: bool,
    headers: &HeaderMap,
) -> Result<String, AppError> {
    let access::Resolved {
        path: resolved,
        rel: rel_path,
    } = caller
        .scope
        .resolve_mutable(&state.canonical_root, user_path)?;

    // Need is_dir before removal to choose index removal strategy.
    let metadata = tokio::fs::metadata(&resolved)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;
    check_preconditions(headers, Some(&metadata))?;
    let is_dir = metadata.is_dir();

    let message = if permanent {
        file_ops::delete(&state.canonical_root, &resolved).await?;
        if let Err(e) = crate::services::versions::purge_path_versions(
            &state.db,
            &state.config.data_dir,
            &rel_path,
            None,
        )
        .await
        {
            tracing::warn!(path = %rel_path, "Failed to purge versions after permanent delete: {e}");
        }
        if let Err(e) = annotations::remove(&state.db, &rel_path).await {
            tracing::warn!(path = %rel_path, "Failed to drop tags and comments: {e}");
        }
        format!("Deleted: {user_path}")
    } else {
        crate::services::trash::move_to_trash(
            &state.db,
            &state.config.data_dir,
            &state.canonical_root,
            &resolved,
            &rel_path,
        )
        .await?;
        format!("Moved to trash: {user_path}")
    };

    crate::services::shares::remove_under(&state.db, &rel_path).await;
    if let Some(parent) = resolved.parent() {
        let key = parent.to_string_lossy().into_owned();
        state.dir_cache.invalidate(&key).await;
    }

    change_log::record_best_effort(&state.db, &rel_path, ChangeKind::Deleted, None).await;
    let action = if permanent {
        Action::Delete
    } else {
        Action::Trash
    };
    activity::record(&state.db, caller, action, Some(&rel_path), None).await;

    // Drop cached HLS sources/segments for the removed file or tree.
    crate::api::hls::evict_hls_sources(state, &resolved, is_dir).await;

    let indexer = state.search_indexer.clone();
    let idx_path = rel_path;
    tokio::spawn(async move {
        if is_dir {
            let _ = indexer.remove_prefix(&idx_path).await;
        } else {
            let _ = indexer.remove(&idx_path).await;
        }
    });

    Ok(message)
}

#[utoipa::path(
    patch,
    path = "/api/fs/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "Current path")),
    request_body = RenameBody,
    responses(
        (status = 200, body = MutationResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn rename_item(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<RenameBody>,
) -> Result<Json<MutationResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    rename_path(
        &state,
        &caller,
        &user_path,
        &body.destination,
        body.overwrite,
        &headers,
    )
    .await?;
    Ok(Json(MutationResponse {
        message: format!("Renamed {user_path} -> {}", body.destination),
    }))
}

/// Renames or moves one item, with its bookkeeping. The caller has already
/// checked the principal.
pub(crate) async fn rename_path(
    state: &AppState,
    caller: &Caller,
    user_path: &str,
    destination: &str,
    overwrite: bool,
    headers: &HeaderMap,
) -> Result<(), AppError> {
    let root = &state.canonical_root;
    let from = caller.scope.resolve_mutable(root, user_path)?.path;
    let to = caller.scope.resolve_mutable(root, destination)?.path;
    let to = file_ops::case_only_target(&from, to, destination);
    if to != from && to.starts_with(&from) {
        return Err(AppError::BadRequest(
            "Cannot move a folder into itself".into(),
        ));
    }
    if let Some(name) = to.file_name().and_then(|n| n.to_str()) {
        file_ops::check_blocked_extension(name, &state.blocked_extensions)?;
    }
    let old_rel = rel_path_of(&state.canonical_root, &from);
    let new_rel = rel_path_of(&state.canonical_root, &to);
    let from_is_dir = tokio::fs::symlink_metadata(&from)
        .await
        .map(|m| m.is_dir())
        .unwrap_or(false);

    let metadata = tokio::fs::symlink_metadata(&from)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;
    check_preconditions(headers, Some(&metadata))?;

    // Moving something into the private folder counts against the quota.
    if caller.quota_bytes.is_some() {
        let source = from.clone();
        let size = if from_is_dir {
            tokio::task::spawn_blocking(move || access::folder_size(&source))
                .await
                .map_err(|e| AppError::Internal(format!("quota task failed: {e}")))?
        } else {
            metadata.len()
        };
        // A resolved source outside the shared folder is in the private one.
        if old_rel.starts_with(access::SHARED_DIR) {
            caller.check_quota(root, &new_rel, size).await?;
        }
    }

    // Which metadata belongs to live files can only be told before the rename.
    let favorites = crate::api::favorites::live_favorites(&state.db, root, &old_rel)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(from = %old_rel, "Failed to read favorites: {e}");
            Vec::new()
        });
    let versioned = crate::services::versions::live_version_paths(&state.db, root, &old_rel)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(from = %old_rel, "Failed to read versioned paths: {e}");
            Vec::new()
        });

    // Nothing is at the destination, so what is keyed there is left over from
    // a change made outside the server. Dropped before the rename, so that the
    // watcher cannot have moved anything there yet.
    if old_rel != new_rel && tokio::fs::symlink_metadata(&to).await.is_err() {
        if let Err(e) = annotations::remove(&state.db, &new_rel).await {
            tracing::warn!(to = %new_rel, "Failed to drop stale tags and comments: {e}");
        }
    }

    file_ops::rename(&from, &to, overwrite).await?;

    // The rename has happened, so a metadata failure is logged, not returned.
    if old_rel != new_rel {
        crate::services::shares::move_under(&state.db, &old_rel, &new_rel).await;
        if let Err(e) =
            crate::api::favorites::move_favorites(&state.db, favorites, &old_rel, &new_rel).await
        {
            tracing::warn!(from = %old_rel, to = %new_rel, "Failed to move favorites: {e}");
        }
        if let Err(e) = annotations::rename(&state.db, &old_rel, &new_rel).await {
            tracing::warn!(from = %old_rel, to = %new_rel, "Failed to move tags and comments: {e}");
        }
        // History made in the private folder stays there: sharing a file shares
        // what it holds now, not what it held before.
        let shares =
            !old_rel.starts_with(access::SHARED_DIR) && new_rel.starts_with(access::SHARED_DIR);
        if !shares {
            if let Err(e) = crate::services::versions::move_path_versions(
                &state.db, versioned, &old_rel, &new_rel,
            )
            .await
            {
                tracing::warn!(from = %old_rel, to = %new_rel, "Failed to move versions: {e}");
            }
        }
    }

    if let Some(parent) = from.parent() {
        let key = parent.to_string_lossy().into_owned();
        state.dir_cache.invalidate(&key).await;
    }
    if let Some(parent) = to.parent() {
        let key = parent.to_string_lossy().into_owned();
        state.dir_cache.invalidate(&key).await;
    }

    change_log::record_best_effort(&state.db, &new_rel, ChangeKind::Renamed, Some(&old_rel)).await;
    activity::record(
        &state.db,
        caller,
        Action::Move,
        Some(&old_rel),
        Some(&new_rel),
    )
    .await;

    crate::api::hls::evict_hls_sources(state, &from, from_is_dir).await;

    let indexer = state.search_indexer.clone();
    let old_path = old_rel;
    let new_path = new_rel;
    tokio::spawn(async move {
        let _ = indexer.rename_prefix(&old_path, &new_path).await;
    });

    Ok(())
}

pub fn routes(state: AppState) -> Router<AppState> {
    let max_upload = state.config.max_upload_bytes;

    Router::new()
        .route("/", get(browse_root))
        .route(
            "/{*path}",
            get(browse)
                .put(save_file)
                .post(create)
                .delete(remove)
                .patch(rename_item),
        )
        .route_layer(middleware::from_fn_with_state(state, require_auth))
        .layer(DefaultBodyLimit::max(max_upload))
}
