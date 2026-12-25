//! Trash management: list, restore and permanently delete soft-deleted items.

use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::check_bulk_len;
use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::api::BULK_BODY_LIMIT_BYTES;
use crate::db::trash_repo::{self, TrashEntry};
use crate::error::AppError;
use crate::services::access::{self, Caller};
use crate::services::activity::{self, Action};
use crate::services::change_log::{self, ChangeKind};
use crate::services::search_index::SearchIndex;
use crate::services::trash;
use crate::state::AppState;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TrashListResponse {
    entries: Vec<TrashEntry>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RestoreQuery {
    /// Restore under a suffixed name when the original path is occupied.
    rename: Option<bool>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct RestoreResponse {
    path: String,
    message: String,
}

/// Body of a bulk restore.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BulkRestoreRequest {
    /// Trash entry ids. 1 to 1000.
    pub ids: Vec<i64>,
    /// Restore under a suffixed name when the original path is occupied.
    #[serde(default)]
    pub rename: bool,
}

/// Outcome for one trash entry.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TrashItemResult {
    pub id: i64,
    /// HTTP status of this entry alone: 200 done, else 400, 403, 404, 409 or 500.
    pub status: u16,
    /// Path the entry was restored to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Why the entry failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl TrashItemResult {
    fn done(id: i64, path: Option<String>) -> Self {
        Self {
            id,
            status: StatusCode::OK.as_u16(),
            path,
            error: None,
        }
    }

    fn failed(id: i64, error: AppError) -> Self {
        let (status, message) = error.into_parts();
        Self {
            id,
            status: status.as_u16(),
            path: None,
            error: Some(message),
        }
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TrashBulkResponse {
    /// One per entry: in request order for restore.
    pub results: Vec<TrashItemResult>,
}

#[utoipa::path(
    get,
    path = "/api/trash",
    tag = "files",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TrashListResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_trash(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<TrashListResponse>, AppError> {
    let entries = trash_repo::list(&state.db)
        .await?
        .into_iter()
        .filter_map(|mut entry| {
            entry.original_path = seen_as(&caller, &entry.original_path)?;
            Some(entry)
        })
        .collect();
    Ok(Json(TrashListResponse { entries }))
}

/// How the caller names what was at `stored`, or `None` if it is not theirs.
fn seen_as(caller: &Caller, stored: &str) -> Option<String> {
    caller
        .scope
        .virtual_path(stored)
        .filter(|path| !path.is_empty())
}

/// An entry from the caller's folders. Ids are global, so another user's entry
/// answers as if it did not exist.
async fn find_visible(state: &AppState, caller: &Caller, id: i64) -> Result<TrashEntry, AppError> {
    trash_repo::find(&state.db, id)
        .await?
        .filter(|entry| seen_as(caller, &entry.original_path).is_some())
        .ok_or_else(|| AppError::NotFound("Trash entry not found".into()))
}

/// Restores one entry and records it in the change journal. Returns where it
/// went (a stored path) and whether it is a folder; the caller indexes it with
/// [`reindex`].
async fn restore_one(
    state: &AppState,
    caller: &Caller,
    id: i64,
    rename: bool,
) -> Result<(String, bool), AppError> {
    let entry = find_visible(state, caller, id).await?;
    // The folder it came from may since have become a link to somewhere else.
    let original = seen_as(caller, &entry.original_path)
        .ok_or_else(|| AppError::NotFound("Trash entry not found".into()))?;
    caller.scope.resolve(&state.canonical_root, &original)?;
    if caller.quota_bytes.is_some() {
        let size = match entry.size_bytes {
            Some(size) => size.max(0) as u64,
            None => {
                let payload = trash::trash_dir(&state.config.data_dir).join(&entry.trashed_name);
                tokio::task::spawn_blocking(move || access::folder_size(&payload))
                    .await
                    .map_err(|e| AppError::Internal(format!("quota task failed: {e}")))?
            }
        };
        caller
            .check_quota(&state.canonical_root, &entry.original_path, size)
            .await?;
    }

    let path = trash::restore(
        &state.db,
        &state.config.data_dir,
        &state.canonical_root,
        id,
        rename,
        &state.blocked_extensions,
    )
    .await?;

    change_log::record_best_effort(&state.db, &path, ChangeKind::Created, None).await;
    activity::record(&state.db, caller, Action::Restore, Some(&path), None).await;
    Ok((path, entry.is_dir))
}

/// Brings the search index up to date in the background with what was restored,
/// given as `(path, is_dir)`.
fn reindex(state: &AppState, restored: Vec<(String, bool)>) {
    if restored.is_empty() {
        return;
    }
    // A restored file can be indexed directly; a restored directory may hold
    // many files, so rebuild the index, once however many there are.
    let indexer = state.search_indexer.clone();
    tokio::spawn(async move {
        if restored.iter().any(|(_, is_dir)| *is_dir) {
            let _ = indexer.full_reindex().await;
        } else {
            for (path, _) in restored {
                let _ = indexer.upsert(&path).await;
            }
        }
    });
}

#[utoipa::path(
    post,
    path = "/api/trash/{id}/restore",
    tag = "files",
    security(("bearer_auth" = [])),
    params(
        ("id" = i64, Path, description = "Trash entry id"),
        RestoreQuery
    ),
    responses(
        (status = 200, body = RestoreResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn restore_entry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
    Query(query): Query<RestoreQuery>,
) -> Result<Json<RestoreResponse>, AppError> {
    let rename = query.rename.unwrap_or(false);
    let (path, is_dir) = restore_one(&state, &caller, id, rename).await?;
    reindex(&state, vec![(path.clone(), is_dir)]);
    let path = seen_as(&caller, &path).unwrap_or_default();

    Ok(Json(RestoreResponse {
        message: format!("Restored to {path}"),
        path,
    }))
}

#[utoipa::path(
    delete,
    path = "/api/trash/{id}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "Trash entry id")),
    responses(
        (status = 204, description = "Permanently deleted"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn purge_entry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let entry = find_visible(&state, &caller, id).await?;
    trash::purge(&state.db, &state.config.data_dir, &state.canonical_root, id).await?;
    activity::record(
        &state.db,
        &caller,
        Action::Purge,
        Some(&entry.original_path),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// The work runs in a spawned task so that a timeout or a dropped connection
// cannot stop it halfway.
#[utoipa::path(
    post,
    path = "/api/trash/restore",
    tag = "files",
    security(("bearer_auth" = [])),
    request_body = BulkRestoreRequest,
    responses(
        (status = 200, body = TrashBulkResponse, description = "Per-entry results; entries can fail individually"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 413, description = "Body over 1 MiB"),
    )
)]
pub(crate) async fn restore_entries(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<BulkRestoreRequest>,
) -> Result<Json<TrashBulkResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    check_bulk_len(body.ids.len())?;
    let task = tokio::spawn(async move {
        let mut results = Vec::with_capacity(body.ids.len());
        let mut restored = Vec::new();
        for id in body.ids {
            results.push(match restore_one(&state, &caller, id, body.rename).await {
                Ok((path, is_dir)) => {
                    restored.push((path.clone(), is_dir));
                    TrashItemResult::done(id, seen_as(&caller, &path))
                }
                Err(e) => TrashItemResult::failed(id, e),
            });
        }
        reindex(&state, restored);
        results
    });
    finish(task).await
}

// Purges every entry (no item limit), carrying on past failures, in a spawned
// task.
#[utoipa::path(
    delete,
    path = "/api/trash",
    tag = "files",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TrashBulkResponse, description = "Per-entry results; an empty trash gives none"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn empty_trash(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<TrashBulkResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    // Only what the caller can see: the rest is other users' trash.
    let mut entries = trash_repo::list(&state.db).await?;
    entries.retain(|entry| seen_as(&caller, &entry.original_path).is_some());
    let task = tokio::spawn(async move {
        let mut results = Vec::with_capacity(entries.len());
        for entry in entries {
            let purged = trash::purge(
                &state.db,
                &state.config.data_dir,
                &state.canonical_root,
                entry.id,
            )
            .await;
            if purged.is_ok() {
                activity::record(
                    &state.db,
                    &caller,
                    Action::Purge,
                    Some(&entry.original_path),
                    None,
                )
                .await;
            }
            results.push(match purged {
                Ok(()) => TrashItemResult::done(entry.id, None),
                Err(e) => TrashItemResult::failed(entry.id, e),
            });
        }
        results
    });
    finish(task).await
}

async fn finish(
    task: tokio::task::JoinHandle<Vec<TrashItemResult>>,
) -> Result<Json<TrashBulkResponse>, AppError> {
    let results = task
        .await
        .map_err(|e| AppError::Internal(format!("trash task failed: {e}")))?;
    Ok(Json(TrashBulkResponse { results }))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_trash).delete(empty_trash))
        .route("/restore", post(restore_entries))
        .route("/{id}", delete(purge_entry))
        .route("/{id}/restore", post(restore_entry))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
        .layer(DefaultBodyLimit::max(BULK_BODY_LIMIT_BYTES))
}
