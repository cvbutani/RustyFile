//! Trash service: moves deleted items into `<data_dir>/trash`, restores
//! them, and purges expired entries. Keeps the payload on disk and the
//! metadata in the `trash` table.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use deadpool_sqlite::Pool;
use rusqlite::{params, TransactionBehavior};
use tokio_util::sync::CancellationToken;

use crate::db;
use crate::db::trash_repo::{self, TrashEntry};
use crate::db::version_repo;
use crate::error::AppError;
use crate::services::{annotations, file_ops, versions};

const CLEANUP_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// Longest a trashing may take to reach the change journal.
const JOURNAL_DELAY_SECS: i64 = 5;

/// Directory holding trashed payloads.
pub fn trash_dir(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("trash")
}

/// Moves `resolved` (a path inside the storage root) into the trash and
/// records it. Returns the metadata row.
pub async fn move_to_trash(
    pool: &Pool,
    data_dir: &str,
    canonical_root: &Path,
    resolved: &Path,
    rel_path: &str,
) -> Result<TrashEntry, AppError> {
    if resolved == canonical_root {
        return Err(AppError::Forbidden(
            "Cannot move the root directory to trash".into(),
        ));
    }
    let dir = trash_dir(data_dir);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(AppError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).await;
    }

    let metadata = tokio::fs::symlink_metadata(resolved)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;
    let is_dir = metadata.is_dir();
    let size_bytes = if is_dir {
        None
    } else {
        Some(metadata.len() as i64)
    };

    let basename = resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".into());
    let trashed_name = format!("{}_{}", uuid::Uuid::new_v4(), basename);
    let destination = dir.join(&trashed_name);

    // Set aside before the file moves: see `annotations::hold_id`.
    let held = annotations::hold_id();
    if let Err(e) = annotations::trash(pool, rel_path, held).await {
        tracing::warn!(path = %rel_path, "Failed to set aside tags and comments: {e}");
    }
    let settle = |trash_id| async move {
        if let Err(e) = annotations::settle(pool, held, trash_id).await {
            tracing::warn!(path = %rel_path, "Failed to file tags and comments: {e}");
        }
    };

    if let Err(e) = move_path(resolved, &destination).await {
        settle(0).await;
        return Err(e);
    }

    match trash_repo::insert(pool, rel_path, &trashed_name, is_dir, size_bytes).await {
        Ok(entry) => {
            settle(entry.id).await;
            Ok(entry)
        }
        Err(e) => {
            // Never lose the payload because the metadata write failed.
            let _ = move_path(&destination, resolved).await;
            settle(0).await;
            Err(e)
        }
    }
}

/// Restores an entry. Returns the (possibly renamed) root-relative path.
/// `rename` appends a suffix when the original path is occupied.
pub async fn restore(
    pool: &Pool,
    data_dir: &str,
    canonical_root: &Path,
    id: i64,
    rename: bool,
    blocked_extensions: &HashSet<String>,
) -> Result<String, AppError> {
    let entry = trash_repo::find(pool, id)
        .await?
        .ok_or_else(|| AppError::NotFound("Trash entry not found".into()))?;

    let source = trash_dir(data_dir).join(&entry.trashed_name);
    if tokio::fs::symlink_metadata(&source).await.is_err() {
        // Dangling row: payload was removed behind our back.
        annotations::purge(pool, id).await?;
        trash_repo::delete(pool, id).await?;
        return Err(AppError::NotFound("Trashed item is missing on disk".into()));
    }

    let original = file_ops::safe_resolve(canonical_root, &entry.original_path)?;
    let occupied = tokio::fs::symlink_metadata(&original).await.is_ok();
    let target = if occupied {
        if !rename {
            let name = original
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(AppError::Conflict(format!("'{name}' already exists")));
        }
        unique_restore_path(&original).await?
    } else {
        original
    };

    if let Some(name) = target.file_name().and_then(|n| n.to_str()) {
        file_ops::check_blocked_extension(name, blocked_extensions)?;
    }
    if entry.is_dir {
        ensure_tree_not_blocked(&source, blocked_extensions)?;
    }

    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(AppError::Io)?;
    }

    move_path(&source, &target).await?;
    let restored = target
        .strip_prefix(canonical_root)
        .map(file_ops::relative_path_string)
        .unwrap_or_else(|_| entry.original_path.clone());
    // The item is back, so a history failure is logged, not returned.
    if occupied {
        if let Err(e) = follow_renamed_restore(pool, canonical_root, &entry, &restored).await {
            tracing::warn!(to = %restored, "Failed to move versions of restored item: {e}");
        }
    }
    if let Err(e) = annotations::restore(pool, id, &entry.original_path, &restored).await {
        tracing::warn!(to = %restored, "Failed to restore tags and comments: {e}");
    }
    trash_repo::delete(pool, id).await?;

    Ok(restored)
}

/// Moves the entry's version history to `restored`, the new name it came back
/// under, leaving what belongs to the item now at its original path.
///
/// Versions are keyed by path. The entry's are those made before it was
/// trashed (and after any earlier entry of the same path), unless a rename has
/// since brought older history there. Only the change journal tells that, so
/// the history stays where it is if a rename is journalled there, or if the
/// journal no longer reaches back to the trashing.
async fn follow_renamed_restore(
    pool: &Pool,
    canonical_root: &Path,
    entry: &TrashEntry,
    restored: &str,
) -> Result<(), AppError> {
    let original = entry.original_path.clone();
    let trashed_at = entry.trashed_at;
    if !no_rename_since(pool, &original, trashed_at).await? {
        return Ok(());
    }

    let stored = version_repo::distinct_paths(pool)
        .await?
        .into_iter()
        .filter(|path| is_at_or_below(path, &original))
        .collect();
    let moves = file_ops::rekeyed(stored, &original, restored);
    // Only what came back: the rest belongs to items trashed on their own.
    let targets = moves.iter().map(|(_, new)| new.clone()).collect();
    let present = file_ops::live_under(canonical_root, targets, restored).await;

    let earlier: Vec<TrashEntry> = trash_repo::list(pool)
        .await?
        .into_iter()
        .filter(|other| other.id != entry.id && other.trashed_at <= trashed_at)
        .collect();
    let moves: Vec<(String, String, i64)> = moves
        .into_iter()
        .filter(|(_, new)| present.contains(new))
        .map(|(old, new)| {
            let after = earlier
                .iter()
                .filter(|other| is_at_or_below(&old, &other.original_path))
                .map(|other| other.trashed_at)
                .max()
                .unwrap_or(i64::MIN);
            (old, new, after)
        })
        .collect();

    db::interact(pool, move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (old, new, after) in &moves {
            // Offset past any versions already at `new`: (path, version) is unique.
            tx.execute(
                "UPDATE file_versions SET path = ?2, version = version + \
                 (SELECT COALESCE(MAX(version), 0) FROM file_versions WHERE path = ?2) \
                 WHERE path = ?1 AND created_at > ?3 AND created_at <= ?4",
                params![old, new, after, trashed_at],
            )?;
        }
        tx.commit()
    })
    .await
}

/// Whether the journal shows that nothing was renamed to, above or below `path`
/// since it was trashed.
async fn no_rename_since(pool: &Pool, path: &str, trashed_at: i64) -> Result<bool, AppError> {
    let path = path.to_string();
    db::interact(pool, move |conn| {
        // Rows are pruned by age, so while the trashing is still journalled,
        // everything after it is too.
        let reaches_back: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM changes WHERE kind = 'deleted' AND path = ?1 \
             AND ts BETWEEN ?2 AND ?2 + ?3)",
            params![path, trashed_at, JOURNAL_DELAY_SECS],
            |row| row.get(0),
        )?;
        if !reaches_back {
            return Ok(false);
        }
        let mut stmt =
            conn.prepare("SELECT path FROM changes WHERE kind = 'renamed' AND ts >= ?1")?;
        let renamed = stmt
            .query_map(params![trashed_at], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(!renamed
            .iter()
            .any(|to| is_at_or_below(to, &path) || is_at_or_below(&path, to)))
    })
    .await
}

fn is_at_or_below(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Permanently deletes one trashed item. History of files that are in the
/// storage root now is kept.
pub async fn purge(
    pool: &Pool,
    data_dir: &str,
    canonical_root: &Path,
    id: i64,
) -> Result<(), AppError> {
    let entry = trash_repo::find(pool, id)
        .await?
        .ok_or_else(|| AppError::NotFound("Trash entry not found".into()))?;

    remove_payload(data_dir, &entry).await?;
    if let Err(e) = purge_dead_versions(pool, data_dir, canonical_root, &entry).await {
        tracing::warn!("Failed to purge file versions for trashed path: {e}");
    }
    annotations::purge(pool, id).await?;
    trash_repo::delete(pool, id).await?;
    Ok(())
}

/// Removes the history of a purged entry, except where a file is there now.
/// Versions are keyed by path, so one renamed onto the trashed path brought its
/// older history with it, and nothing tells the two apart.
async fn purge_dead_versions(
    pool: &Pool,
    data_dir: &str,
    canonical_root: &Path,
    entry: &TrashEntry,
) -> Result<(), AppError> {
    let root = &entry.original_path;
    let not_after = Some(entry.trashed_at);
    let live = versions::live_version_paths(pool, canonical_root, root).await?;
    if live.is_empty() {
        return versions::purge_path_versions(pool, data_dir, root, not_after).await;
    }

    let prefix = format!("{root}/");
    for path in version_repo::distinct_paths(pool).await? {
        // Purging a path also purges everything below it.
        let below = format!("{path}/");
        let spares_live = !live.iter().any(|l| *l == path || l.starts_with(&below));
        if (path == *root || path.starts_with(&prefix)) && spares_live {
            versions::purge_path_versions(pool, data_dir, &path, not_after).await?;
        }
    }
    Ok(())
}

/// Permanently deletes entries trashed before `cutoff_ts`. Returns the count.
pub async fn purge_expired(
    pool: &Pool,
    data_dir: &str,
    canonical_root: &Path,
    cutoff_ts: i64,
) -> Result<usize, AppError> {
    let entries = trash_repo::list_older_than(pool, cutoff_ts).await?;
    let mut purged = 0;

    for entry in entries {
        if let Err(e) = remove_payload(data_dir, &entry).await {
            tracing::warn!(id = entry.id, "Failed to remove trashed payload: {e}");
            continue;
        }
        if let Err(e) = purge_dead_versions(pool, data_dir, canonical_root, &entry).await {
            tracing::warn!("Failed to purge file versions for expired trashed path: {e}");
        }
        annotations::purge(pool, entry.id).await?;
        trash_repo::delete(pool, entry.id).await?;
        purged += 1;
    }

    Ok(purged)
}

/// Spawns the daily retention task. `retention_days = 0` keeps entries forever.
pub fn spawn_cleanup_task(
    pool: Pool,
    data_dir: String,
    canonical_root: Arc<PathBuf>,
    retention_days: u64,
    shutdown: CancellationToken,
) {
    if retention_days == 0 {
        return;
    }

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(CLEANUP_INTERVAL_SECS));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    tracing::info!("Trash cleanup task shutting down");
                    break;
                }
                _ = interval.tick() => {
                    let cutoff = chrono::Utc::now().timestamp()
                        - (retention_days * 86_400) as i64;
                    match purge_expired(&pool, &data_dir, &canonical_root, cutoff).await {
                        Ok(0) => {}
                        Ok(count) => tracing::info!(count, "Purged expired trash entries"),
                        Err(e) => tracing::warn!("Trash cleanup error: {e}"),
                    }
                }
            }
        }
    });
}

async fn remove_payload(data_dir: &str, entry: &TrashEntry) -> Result<(), AppError> {
    let path = trash_dir(data_dir).join(&entry.trashed_name);
    let result = if entry.is_dir {
        tokio::fs::remove_dir_all(&path).await
    } else {
        tokio::fs::remove_file(&path).await
    };

    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AppError::Io(e)),
    }
}

/// Moves a file or directory, falling back to copy+delete when `rename`
/// cannot cross filesystems.
async fn move_path(source: &Path, destination: &Path) -> Result<(), AppError> {
    match tokio::fs::rename(source, destination).await {
        Ok(()) => Ok(()),
        Err(_) => {
            let source = source.to_path_buf();
            let destination = destination.to_path_buf();
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                copy_recursively(&source, &destination)?;
                let metadata = std::fs::symlink_metadata(&source)?;
                if metadata.is_dir() {
                    std::fs::remove_dir_all(&source)
                } else {
                    std::fs::remove_file(&source)
                }
            })
            .await
            .map_err(|e| AppError::Internal(format!("move task failed: {e}")))?
            .map_err(AppError::Io)
        }
    }
}

fn copy_recursively(source: &Path, destination: &Path) -> std::io::Result<()> {
    copy_recursively_depth(source, destination, 0)
}

fn copy_recursively_depth(source: &Path, destination: &Path, depth: usize) -> std::io::Result<()> {
    const MAX_COPY_DEPTH: usize = 64;
    if depth >= MAX_COPY_DEPTH {
        return Err(std::io::Error::other("maximum directory depth exceeded"));
    }
    let metadata = std::fs::symlink_metadata(source)?;
    // Never follow symlinks: copying a symlink target could read files outside
    // the storage root.
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        std::fs::create_dir_all(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_recursively_depth(
                &entry.path(),
                &destination.join(entry.file_name()),
                depth + 1,
            )?;
        }
    } else {
        std::fs::copy(source, destination)?;
    }
    Ok(())
}

fn ensure_tree_not_blocked(root: &Path, blocked: &HashSet<String>) -> Result<(), AppError> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 64 {
            return Err(AppError::BadRequest("Directory too deep to restore".into()));
        }
        for entry in std::fs::read_dir(&dir).map_err(AppError::Io)? {
            let entry = entry.map_err(AppError::Io)?;
            let meta = entry.file_type().map_err(AppError::Io)?;
            if meta.is_symlink() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                file_ops::check_blocked_extension(name, blocked)?;
            }
            if meta.is_dir() {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    Ok(())
}

async fn unique_restore_path(path: &Path) -> Result<PathBuf, AppError> {
    let parent = path.parent().unwrap_or(Path::new(""));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".into());
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for n in 1..10_000 {
        let candidate = parent.join(format!("{stem} (restored{n}){extension}"));
        if tokio::fs::symlink_metadata(&candidate).await.is_err() {
            return Ok(candidate);
        }
    }

    Err(AppError::Conflict(
        "Could not find a free name to restore to".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_dir_lives_under_the_data_dir() {
        assert_eq!(trash_dir("C:/data"), Path::new("C:/data").join("trash"),);
    }
}
