//! Version history: snapshots a file's content before it is overwritten,
//! stores payloads content-addressed under `<data_dir>/versions`, and prunes
//! them by count and age.

use std::path::{Path, PathBuf};
use std::time::Duration;

use deadpool_sqlite::Pool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::db::version_repo;
use crate::error::AppError;

const CLEANUP_INTERVAL_SECS: u64 = 24 * 60 * 60;
const COPY_BUF_BYTES: usize = 64 * 1024;

/// Serializes version-row insertion and blob cleanup so a concurrent prune or
/// purge cannot delete a content-addressed blob a snapshot is about to record.
static BLOB_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

pub fn versions_dir(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("versions")
}

/// Snapshots the current content of `resolved` before it is overwritten.
/// No-op when the file doesn't exist or its content equals the latest
/// snapshot (identical saves don't create versions).
pub async fn snapshot(
    pool: &Pool,
    data_dir: &str,
    resolved: &Path,
    rel_path: &str,
    new_content_hash: Option<&str>,
) -> Result<(), AppError> {
    match tokio::fs::symlink_metadata(resolved).await {
        Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_file() => metadata,
        _ => return Ok(()),
    };

    let dir = versions_dir(data_dir);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(AppError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).await;
    }

    // Stream into a temp file while hashing, so large files never sit in
    // memory.
    let tmp = dir.join(format!(".tmp-{}", uuid::Uuid::new_v4()));
    let (hash, size) = match copy_and_hash(resolved, &tmp).await {
        Ok(result) => result,
        Err(e) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
    };

    let _guard = BLOB_LOCK.lock().await;
    if version_repo::latest_hash(pool, rel_path).await?.as_deref() == Some(hash.as_str())
        || new_content_hash == Some(hash.as_str())
    {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Ok(());
    }

    let stored = dir.join(&hash);
    if !tokio::fs::try_exists(&stored).await.unwrap_or(false) {
        tokio::fs::rename(&tmp, &stored)
            .await
            .map_err(AppError::Io)?;
    } else {
        let _ = tokio::fs::remove_file(&tmp).await;
    }

    version_repo::insert(pool, rel_path, &hash, size as i64).await?;
    Ok(())
}

/// Paths with history at `from`, or below it, whose file is there now.
pub(crate) async fn live_version_paths(
    pool: &Pool,
    canonical_root: &Path,
    from: &str,
) -> Result<Vec<String>, AppError> {
    let paths = version_repo::distinct_paths(pool).await?;
    Ok(crate::services::file_ops::live_under(canonical_root, paths, from).await)
}

/// Carries the history of `paths`, taken from [`live_version_paths`], over to
/// `to` after a rename. History already stored at a destination path is kept
/// and the moved versions are numbered after it.
pub(crate) async fn move_path_versions(
    pool: &Pool,
    paths: Vec<String>,
    from: &str,
    to: &str,
) -> Result<(), AppError> {
    let _guard = BLOB_LOCK.lock().await;
    let moves = crate::services::file_ops::rekeyed(paths, from, to);
    version_repo::move_paths(pool, moves).await
}

/// Deletes version rows for a path tree and removes now-unreferenced blobs
/// while holding the same lock as snapshot/prune.
pub(crate) async fn purge_path_versions(
    pool: &Pool,
    data_dir: &str,
    path: &str,
    not_after: Option<i64>,
) -> Result<(), AppError> {
    let _guard = BLOB_LOCK.lock().await;
    let hashes = version_repo::delete_for_path_tree(pool, path, not_after).await?;
    remove_unreferenced_blobs(pool, data_dir, hashes).await?;
    Ok(())
}

async fn remove_unreferenced_blobs(
    pool: &Pool,
    data_dir: &str,
    hashes: Vec<String>,
) -> Result<usize, AppError> {
    if hashes.is_empty() {
        return Ok(0);
    }
    let referenced: std::collections::HashSet<String> = version_repo::referenced_hashes(pool)
        .await?
        .into_iter()
        .collect();
    let dir = versions_dir(data_dir);
    let mut removed_blobs = 0;
    for hash in hashes {
        if referenced.contains(&hash) {
            continue;
        }
        if tokio::fs::remove_file(dir.join(&hash)).await.is_ok() {
            removed_blobs += 1;
        }
    }
    Ok(removed_blobs)
}

/// Restores version `id` over its path. The current content is snapshotted
/// first, so a restore is itself undoable. Returns the affected path.
pub async fn restore(
    pool: &Pool,
    data_dir: &str,
    canonical_root: &Path,
    id: i64,
    blocked_extensions: &std::collections::HashSet<String>,
) -> Result<String, AppError> {
    let entry = version_repo::find(pool, id)
        .await?
        .ok_or_else(|| AppError::NotFound("Version not found".into()))?;

    let source = versions_dir(data_dir).join(&entry.content_hash);
    if !tokio::fs::try_exists(&source).await.unwrap_or(false) {
        return Err(AppError::NotFound("Version payload is missing".into()));
    }

    let target = crate::services::file_ops::safe_resolve(canonical_root, &entry.path)?;
    if let Some(name) = target.file_name().and_then(|n| n.to_str()) {
        crate::services::file_ops::check_blocked_extension(name, blocked_extensions)?;
    }
    let canonical_rel = target
        .strip_prefix(canonical_root)
        .map(crate::services::file_ops::relative_path_string)
        .unwrap_or_else(|_| entry.path.clone());

    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(AppError::Io)?;
    }

    // Keep the content being replaced.
    snapshot(pool, data_dir, &target, &canonical_rel, None).await?;

    let tmp = target.with_file_name(format!(".rustyfile_tmp_{}", uuid::Uuid::new_v4()));
    {
        let mut src = tokio::fs::File::open(&source).await.map_err(AppError::Io)?;
        let mut dst = crate::services::file_ops::create_replacement(&tmp, &target).await?;
        tokio::io::copy(&mut src, &mut dst)
            .await
            .map_err(AppError::Io)?;
        dst.flush().await.map_err(AppError::Io)?;
        dst.sync_all().await.map_err(AppError::Io)?;
    }
    tokio::fs::rename(&tmp, &target)
        .await
        .map_err(AppError::Io)?;

    Ok(canonical_rel)
}

/// Removes version rows and payload blobs according to the retention policy.
/// `max_per_file = 0` and `retention_days = 0` each disable their limit.
pub async fn prune(
    pool: &Pool,
    data_dir: &str,
    max_per_file: u32,
    retention_days: u64,
) -> Result<usize, AppError> {
    let _guard = BLOB_LOCK.lock().await;
    let mut removed_hashes = Vec::new();

    if retention_days > 0 {
        let cutoff = chrono::Utc::now().timestamp() - (retention_days * 86_400) as i64;
        removed_hashes.extend(version_repo::delete_older_than(pool, cutoff).await?);
    }

    if max_per_file > 0 {
        let paths = version_repo::distinct_paths(pool).await?;
        for path in paths {
            removed_hashes.extend(version_repo::trim_path(pool, &path, max_per_file).await?);
        }
    }

    remove_unreferenced_blobs(pool, data_dir, removed_hashes).await
}

/// Spawns the daily retention task.
pub fn spawn_cleanup_task(
    pool: Pool,
    data_dir: String,
    max_per_file: u32,
    retention_days: u64,
    shutdown: CancellationToken,
) {
    if max_per_file == 0 && retention_days == 0 {
        return;
    }

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(CLEANUP_INTERVAL_SECS));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    tracing::info!("Version cleanup task shutting down");
                    break;
                }
                _ = interval.tick() => {
                    match prune(&pool, &data_dir, max_per_file, retention_days).await {
                        Ok(0) => {}
                        Ok(count) => tracing::info!(count, "Pruned old file versions"),
                        Err(e) => tracing::warn!("Version cleanup error: {e}"),
                    }
                }
            }
        }
    });
}

/// Copies `source` to `destination` while hashing. Returns (hex hash, bytes).
async fn copy_and_hash(source: &Path, destination: &Path) -> Result<(String, u64), AppError> {
    use tokio::io::AsyncWriteExt;
    let mut src = tokio::fs::File::open(source).await.map_err(AppError::Io)?;
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut dst = opts.open(destination).await.map_err(AppError::Io)?;

    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; COPY_BUF_BYTES];
    let mut total = 0u64;

    loop {
        let read = src.read(&mut buf).await.map_err(AppError::Io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        dst.write_all(&buf[..read]).await.map_err(AppError::Io)?;
        total += read as u64;
    }

    dst.flush().await.map_err(AppError::Io)?;
    dst.sync_all().await.map_err(AppError::Io)?;

    Ok((hasher.finalize().to_hex().to_string(), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_dir_lives_under_the_data_dir() {
        assert_eq!(
            versions_dir("C:/data"),
            Path::new("C:/data").join("versions"),
        );
    }
}
