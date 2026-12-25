//! Bulk file operations: copy, move and delete several items in one request.
//!
//! What the handlers do:
//!
//! - Answer 200 with one result per requested path, in request order, once the
//!   request itself is valid. One item failing never stops the others.
//! - Pass `destination` and every path through `file_ops::safe_resolve`, and
//!   refuse the root itself as a source (403). A bad `destination` fails the
//!   whole request: 404 if it is missing, 400 if it is not a folder. It is
//!   never created.
//! - Run `file_ops::check_blocked_extension` on every name that gets written,
//!   including each name inside a copied or moved-over tree.
//! - Refuse a folder copied or moved into itself or a descendant (400), and
//!   `replace` of an item onto itself (400).
//! - Never follow symlinks while walking a tree, and cap the depth at 64.
//! - Write copies to a `.rustyfile_tmp_*` sibling first, then rename.
//! - For move and delete use `files::rename_path` and `files::remove_path`,
//!   which keep favorites, versions, the trash, caches, the change log and the
//!   search index in step. A copy must invalidate `dir_cache`, record the
//!   change and index the new path itself; it takes no favorites or versions.
//! - Do the work in a `tokio::spawn`ed task and await it, so that a timeout or
//!   a dropped connection cannot stop it between a file change and its
//!   bookkeeping.
//!
//! Conflicts, when `<destination>/<name>` is taken:
//!
//! - `fail`: that item gets 409.
//! - `rename`: the first free `name (n).ext` is used (`name (n)` for folders);
//!   see `tus::claim_name`.
//! - `replace`: only a file replaces a file, anything else is 409. A copy
//!   snapshots the replaced file as a version first (`versions::snapshot`); a
//!   move does too, and otherwise behaves like `PATCH /api/fs/{path}` with
//!   `overwrite`.
//!
//! Moving an item into the folder it is already in succeeds and changes
//! nothing. Copying into the same folder with `rename` duplicates.

use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
pub use crate::api::tus::Conflict;
use crate::api::{check_bulk_len, BULK_BODY_LIMIT_BYTES};
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::ops::{self, Transferred};
use crate::state::AppState;

/// Body of a bulk copy or move.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BulkTransferRequest {
    /// Items to copy or move, relative to the storage root. 1 to 1000.
    pub paths: Vec<String>,
    /// Existing folder that receives them; `""` is the storage root.
    pub destination: String,
    /// What to do when a name is taken in `destination`. Defaults to `fail`.
    #[serde(default)]
    pub conflict: Conflict,
}

/// Body of a bulk delete.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BulkDeleteRequest {
    /// Items to delete, relative to the storage root. 1 to 1000.
    pub paths: Vec<String>,
    /// Skip the trash and delete irreversibly.
    #[serde(default)]
    pub permanent: bool,
}

/// Outcome for one item of a bulk copy, move or delete.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct BulkItemResult {
    /// The path as it was sent.
    pub path: String,
    /// HTTP status of this item alone: 200 done (201 for a new copy), else
    /// 400, 403, 404, 409 or 500.
    pub status: u16,
    /// Where the item ended up, for a successful copy or move.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Why the item failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct BulkResponse {
    /// One per requested path, in request order.
    pub results: Vec<BulkItemResult>,
}

#[utoipa::path(
    post,
    path = "/api/ops/copy",
    tag = "files",
    security(("bearer_auth" = [])),
    request_body = BulkTransferRequest,
    responses(
        (status = 200, body = BulkResponse, description = "Per-item results; items can fail individually"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody, description = "Destination folder not found"),
        (status = 413, description = "Body over 1 MiB"),
    )
)]
pub(crate) async fn copy_items(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<BulkTransferRequest>,
) -> Result<Json<BulkResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    check_bulk_len(body.paths.len())?;
    transfer(state, caller, body, false).await
}

#[utoipa::path(
    post,
    path = "/api/ops/move",
    tag = "files",
    security(("bearer_auth" = [])),
    request_body = BulkTransferRequest,
    responses(
        (status = 200, body = BulkResponse, description = "Per-item results; items can fail individually"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody, description = "Destination folder not found"),
        (status = 413, description = "Body over 1 MiB"),
    )
)]
pub(crate) async fn move_items(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<BulkTransferRequest>,
) -> Result<Json<BulkResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    check_bulk_len(body.paths.len())?;
    transfer(state, caller, body, true).await
}

#[utoipa::path(
    post,
    path = "/api/ops/delete",
    tag = "files",
    security(("bearer_auth" = [])),
    request_body = BulkDeleteRequest,
    responses(
        (status = 200, body = BulkResponse, description = "Per-item results; items can fail individually"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 413, description = "Body over 1 MiB"),
    )
)]
pub(crate) async fn delete_items(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<BulkDeleteRequest>,
) -> Result<Json<BulkResponse>, AppError> {
    require_fresh_principal(&state, &principal).await?;
    check_bulk_len(body.paths.len())?;
    detached(async move {
        let mut results = Vec::with_capacity(body.paths.len());
        for path in body.paths {
            let outcome = ops::delete_path(&state, &caller, &path, body.permanent).await;
            results.push(item(path, outcome.map(|()| (StatusCode::OK, None))));
        }
        Ok(Json(BulkResponse { results }))
    })
    .await
}

async fn transfer(
    state: AppState,
    caller: Caller,
    body: BulkTransferRequest,
    moving: bool,
) -> Result<Json<BulkResponse>, AppError> {
    let folder = ops::destination_folder(&state, &caller, &body.destination).await?;
    detached(async move {
        let mut results = Vec::with_capacity(body.paths.len());
        for path in body.paths {
            let outcome = if moving {
                ops::move_into(&state, &caller, &path, &folder, body.conflict).await
            } else {
                ops::copy_into(&state, &caller, &path, &folder, body.conflict).await
            };
            let outcome = outcome.map(|Transferred { target, created }| {
                let status = if created && !moving {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                };
                (status, Some(target))
            });
            results.push(item(path, outcome));
        }
        Ok(Json(BulkResponse { results }))
    })
    .await
}

/// Runs `work` to its end even if the request is dropped or times out.
async fn detached(
    work: impl std::future::Future<Output = Result<Json<BulkResponse>, AppError>> + Send + 'static,
) -> Result<Json<BulkResponse>, AppError> {
    tokio::spawn(work)
        .await
        .map_err(|e| AppError::Internal(format!("bulk operation failed: {e}")))?
}

fn item(path: String, outcome: Result<(StatusCode, Option<String>), AppError>) -> BulkItemResult {
    let (status, target, error) = match outcome {
        Ok((status, target)) => (status, target, None),
        Err(e) => {
            let (status, message) = e.into_parts();
            (status, None, Some(message))
        }
    };
    BulkItemResult {
        path,
        status: status.as_u16(),
        target,
        error,
    }
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/copy", post(copy_items))
        .route("/move", post(move_items))
        .route("/delete", post(delete_items))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
        .layer(DefaultBodyLimit::max(BULK_BODY_LIMIT_BYTES))
}
