//! System information: storage usage across the served root and the internal
//! data/cache directories, plus free space on the served root's filesystem.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::api::middleware::auth::require_auth;
use crate::db;
use crate::error::AppError;
use crate::services::access::{self, Caller};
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

/// Recursively sums a directory tree. Unreadable entries are skipped, and with
/// `visible_only` so are other users' folders and temporary files.
fn walk_tree(root: &Path, visible_only: bool) -> TreeStats {
    let mut stats = TreeStats::default();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if visible_only && access::is_reserved_name(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                // The folders that hold the server's layout are not the user's.
                if !access::is_reserved_name(&entry.file_name().to_string_lossy()) {
                    stats.directories += 1;
                }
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
pub(crate) async fn disk_space(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<DiskSpace>, AppError> {
    Ok(Json(space_of(&state, &caller).await?))
}

/// The space as this user has it: their quota if they have one.
async fn space_of(state: &AppState, caller: &Caller) -> Result<DiskSpace, AppError> {
    let disk = read_disk_space(state.canonical_root.clone()).await?;
    let home = caller.scope.home();
    Ok(
        match caller.quota_left(&state.canonical_root, home).await? {
            Some(left) => DiskSpace {
                disk_total_bytes: caller.quota_bytes,
                disk_free_bytes: Some(disk.disk_free_bytes.map_or(left, |free| free.min(left))),
            },
            None => disk,
        },
    )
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
    Extension(caller): Extension<Caller>,
) -> Result<Json<SystemStats>, AppError> {
    // Totals over everyone's files are the administrator's business.
    if !caller.is_admin {
        return Ok(Json(own_stats(&state, &caller).await?));
    }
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
                walk_tree(&root, false),
                walk_tree(&data_dir.join("trash"), false),
                walk_tree(&data_dir.join("versions"), false),
                walk_tree(&cache_dir.join("thumbs"), false),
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

/// Counts over the folders one user can see. Server internals are left at 0.
async fn own_stats(state: &AppState, caller: &Caller) -> Result<SystemStats, AppError> {
    let (in_trash, trash_values) = caller.scope.sql_condition("original_path");
    let (in_versions, version_values) = caller.scope.sql_condition("path");
    let (trash_entries, trash_bytes, version_entries) = db::interact(&state.db, move |conn| {
        let (entries, bytes) = conn.query_row(
            &format!("SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM trash WHERE {in_trash}"),
            rusqlite::params_from_iter(trash_values),
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let versions = conn.query_row(
            &format!("SELECT COUNT(*) FROM file_versions WHERE {in_versions}"),
            rusqlite::params_from_iter(version_values),
            |row| row.get::<_, i64>(0),
        )?;
        Ok((entries, bytes, versions))
    })
    .await?;

    let folders = [
        state.canonical_root.join(caller.scope.home()),
        state.canonical_root.join(access::SHARED_DIR),
    ];
    let trees = tokio::task::spawn_blocking(move || folders.map(|folder| walk_tree(&folder, true)))
        .await
        .map_err(|e| AppError::Internal(format!("stats task failed: {e}")))?;

    Ok(SystemStats {
        disk: space_of(state, caller).await?,
        files: trees.iter().map(|t| t.files).sum(),
        directories: trees.iter().map(|t| t.directories).sum(),
        total_bytes: trees.iter().map(|t| t.bytes).sum(),
        trash_entries: trash_entries as u64,
        trash_bytes: trash_bytes as u64,
        version_entries: version_entries as u64,
        versions_bytes: 0,
        thumbnails_bytes: 0,
        db_bytes: 0,
    })
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/stats", get(system_stats))
        .route("/disk", get(disk_space))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
