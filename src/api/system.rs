//! System information: storage usage across the served root and the internal
//! data/cache directories, plus free space on the served root's filesystem.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::api::middleware::auth::require_auth;
use crate::db;
use crate::error::AppError;
use crate::state::AppState;

/// Space on the filesystem holding the served root. Both fields are omitted
/// when that filesystem cannot report them.
#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
pub(crate) struct DiskSpace {
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_total_bytes: Option<u64>,
    /// Space still available to the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_free_bytes: Option<u64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct SystemStats {
    #[serde(flatten)]
    disk: DiskSpace,
    /// Files under the served root.
    files: u64,
    directories: u64,
    total_bytes: u64,
    trash_entries: u64,
    trash_bytes: u64,
    version_entries: u64,
    versions_bytes: u64,
    thumbnails_bytes: u64,
    db_bytes: u64,
}

#[derive(Debug, Default)]
struct TreeStats {
    files: u64,
    directories: u64,
    bytes: u64,
}

/// Recursively sums a directory tree. Unreadable entries are skipped.
fn walk_tree(root: &Path) -> TreeStats {
    let mut stats = TreeStats::default();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                stats.directories += 1;
                stack.push(entry.path());
            } else if metadata.is_file() {
                stats.files += 1;
                stats.bytes += metadata.len();
            }
        }
    }

    stats
}

/// Reads the space on the filesystem holding `root`, off the async runtime.
async fn read_disk_space(root: Arc<PathBuf>) -> Result<DiskSpace, AppError> {
    let stats = tokio::task::spawn_blocking(move || fs4::statvfs(root.as_path()))
        .await
        .map_err(|e| AppError::Internal(format!("disk space task failed: {e}")))?;

    Ok(match stats {
        Ok(stats) => DiskSpace {
            disk_total_bytes: Some(stats.total_space()),
            disk_free_bytes: Some(stats.available_space()),
        },
        Err(e) => {
            tracing::warn!("Cannot read disk space: {e}");
            DiskSpace::default()
        }
    })
}

/// Disk space only. Unlike `/stats` it walks no files, so it is cheap enough
/// to call on every page load.
#[utoipa::path(
    get,
    path = "/api/system/disk",
    tag = "system",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = DiskSpace),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn disk_space(State(state): State<AppState>) -> Result<Json<DiskSpace>, AppError> {
    Ok(Json(read_disk_space(state.canonical_root.clone()).await?))
}

#[utoipa::path(
    get,
    path = "/api/system/stats",
    tag = "system",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = SystemStats),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn system_stats(
    State(state): State<AppState>,
) -> Result<Json<SystemStats>, AppError> {
    let trash_entries = db::interact(&state.db, |conn| {
        conn.query_row("SELECT COUNT(*) FROM trash", [], |row| row.get::<_, i64>(0))
    })
    .await?;
    let version_entries = db::interact(&state.db, |conn| {
        conn.query_row("SELECT COUNT(*) FROM file_versions", [], |row| {
            row.get::<_, i64>(0)
        })
    })
    .await?;

    let root = state.canonical_root.clone();
    let data_dir = PathBuf::from(&state.config.data_dir);
    let cache_dir = PathBuf::from(&state.config.cache_dir);
    let db_path = state.config.db_path();

    let (root_stats, trash_stats, versions_stats, thumbs_stats, db_bytes) =
        tokio::task::spawn_blocking(move || {
            (
                walk_tree(&root),
                walk_tree(&data_dir.join("trash")),
                walk_tree(&data_dir.join("versions")),
                walk_tree(&cache_dir.join("thumbs")),
                std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0),
            )
        })
        .await
        .map_err(|e| AppError::Internal(format!("stats task failed: {e}")))?;

    let disk = read_disk_space(state.canonical_root.clone()).await?;

    Ok(Json(SystemStats {
        disk,
        files: root_stats.files,
        directories: root_stats.directories,
        total_bytes: root_stats.bytes,
        trash_entries: trash_entries as u64,
        trash_bytes: trash_stats.bytes,
        version_entries: version_entries as u64,
        versions_bytes: versions_stats.bytes,
        thumbnails_bytes: thumbs_stats.bytes,
        db_bytes,
    }))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/stats", get(system_stats))
        .route("/disk", get(disk_space))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
