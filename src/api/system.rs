//! System information: storage usage across the served root and the internal
//! data/cache directories, plus free space on the served root's filesystem.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::require_auth;
use crate::db;
use crate::error::AppError;
use crate::state::AppState;

/// The usage figures (everything but the disk fields) are omitted when
/// `disk_only` is set.
#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
pub(crate) struct SystemStats {
    /// Capacity of the filesystem holding the served root. Omitted, like
    /// `disk_free_bytes`, when the filesystem cannot report it.
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_total_bytes: Option<u64>,
    /// Space on that filesystem still available to the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_free_bytes: Option<u64>,
    /// Files under the served root.
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directories: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trash_entries: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trash_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version_entries: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    versions_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thumbnails_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    db_bytes: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StatsQuery {
    #[serde(default)]
    disk_only: bool,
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

/// Total and available bytes of the filesystem holding `root`.
async fn disk_space(root: Arc<PathBuf>) -> Result<(Option<u64>, Option<u64>), AppError> {
    let stats = tokio::task::spawn_blocking(move || fs4::statvfs(root.as_path()))
        .await
        .map_err(|e| AppError::Internal(format!("disk space task failed: {e}")))?;

    Ok(match stats {
        Ok(stats) => (Some(stats.total_space()), Some(stats.available_space())),
        Err(e) => {
            tracing::warn!("Cannot read disk space: {e}");
            (None, None)
        }
    })
}

#[utoipa::path(
    get,
    path = "/api/system/stats",
    tag = "system",
    security(("bearer_auth" = [])),
    params(
        ("disk_only" = Option<bool>, Query, description =
            "Report only disk space, without walking the files. Cheap enough to call on every page load."),
    ),
    responses(
        (status = 200, body = SystemStats),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn system_stats(
    State(state): State<AppState>,
    Query(query): Query<StatsQuery>,
) -> Result<Json<SystemStats>, AppError> {
    let (disk_total_bytes, disk_free_bytes) = disk_space(state.canonical_root.clone()).await?;
    let stats = SystemStats {
        disk_total_bytes,
        disk_free_bytes,
        ..SystemStats::default()
    };

    Ok(Json(if query.disk_only {
        stats
    } else {
        add_usage(&state, stats).await?
    }))
}

/// Fills in the usage figures, which means walking every file.
async fn add_usage(state: &AppState, stats: SystemStats) -> Result<SystemStats, AppError> {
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

    Ok(SystemStats {
        files: Some(root_stats.files),
        directories: Some(root_stats.directories),
        total_bytes: Some(root_stats.bytes),
        trash_entries: Some(trash_entries as u64),
        trash_bytes: Some(trash_stats.bytes),
        version_entries: Some(version_entries as u64),
        versions_bytes: Some(versions_stats.bytes),
        thumbnails_bytes: Some(thumbs_stats.bytes),
        db_bytes: Some(db_bytes),
        ..stats
    })
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/stats", get(system_stats))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
