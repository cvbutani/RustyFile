//! Database snapshots on demand. A snapshot covers every account, so this needs
//! an admin web session, like user administration.

use axum::extract::{Extension, State};
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::api::middleware::auth::{require_auth, Principal};
use crate::api::users::require_admin;
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::backup::{self, Snapshot};
use crate::state::AppState;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct BackupList {
    /// Newest first.
    backups: Vec<Snapshot>,
    /// Hours between scheduled snapshots (0 = no schedule).
    interval_hours: u64,
    /// Snapshots kept (0 = all).
    keep: u32,
}

#[utoipa::path(
    get,
    path = "/api/system/backups",
    tag = "system",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = BackupList),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_backups(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<BackupList>, AppError> {
    require_admin(&state, &caller, &principal).await?;
    let dir = backup::backup_dir(&state.config);
    let backups = tokio::task::spawn_blocking(move || backup::list(&dir))
        .await
        .map_err(|e| AppError::Internal(format!("backup list task failed: {e}")))??;
    Ok(Json(BackupList {
        backups,
        interval_hours: state.config.backup_interval_hours,
        keep: state.config.backup_keep,
    }))
}

#[utoipa::path(
    post,
    path = "/api/system/backups",
    tag = "system",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = Snapshot),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create_backup(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Snapshot>, AppError> {
    require_admin(&state, &caller, &principal).await?;
    let db_path = state.config.db_path();
    let dir = backup::backup_dir(&state.config);
    let keep = state.config.backup_keep;
    let snapshot = tokio::task::spawn_blocking(move || backup::create(&db_path, &dir, keep))
        .await
        .map_err(|e| AppError::Internal(format!("backup task failed: {e}")))??;
    Ok(Json(snapshot))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_backups).post(create_backup))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
