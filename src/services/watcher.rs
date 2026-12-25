//! Filesystem watcher: invalidates the directory cache, keeps the search
//! index fresh, and publishes typed change events for SSE subscribers.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use notify::event::{AccessKind, AccessMode, EventKind, ModifyKind, RenameMode};
use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{new_debouncer_opt, DebouncedEvent, RecommendedCache};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::services::annotations;
use crate::services::change_log::{self, ChangeKind};
use crate::services::search_index::{is_reserved, SearchIndex, SearchIndexer};
use crate::state::AppState;

/// Capacity of the broadcast channel feeding SSE subscribers. Slow or
/// disconnected receivers lag and are skipped; the watcher never blocks.
pub const FS_EVENTS_CAPACITY: usize = 256;

/// Debounce window for filesystem events.
const DEBOUNCE_MILLIS: u64 = 500;

/// Root-relative path as the frontend sees it (forward slashes, no leading
/// separator; empty string for the root itself).
fn event_path(rel: &std::path::Path) -> String {
    let s = rel.to_string_lossy();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s.into_owned()
    }
}

/// Index the paths touched by a batch. The value says whether the path may have
/// arrived as a whole tree. A moved, renamed or deleted directory is reported
/// only as itself, never its children, so those are handled here.
async fn update_index(
    indexer: &SearchIndexer,
    root: &std::path::Path,
    paths: BTreeMap<PathBuf, bool>,
) {
    // Paths sort component-wise, so descendants directly follow their ancestor.
    let mut covered: Option<PathBuf> = None;
    for (path, recurse) in paths {
        if covered.as_ref().is_some_and(|tree| path.starts_with(tree)) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        match indexer.sync_path(&event_path(rel), recurse).await {
            Ok(true) => covered = Some(path),
            Ok(false) => {}
            Err(e) => tracing::warn!("Search index update failed for {}: {e:#}", path.display()),
        }
    }
}

async fn move_shares(
    db: &deadpool_sqlite::Pool,
    root: &std::path::Path,
    from: &std::path::Path,
    to: &std::path::Path,
) {
    // Something new at the old name (an editor's backup rename) keeps them.
    if from.exists() || !to.exists() {
        return;
    }
    let (Ok(from), Ok(to)) = (from.strip_prefix(root), to.strip_prefix(root)) else {
        return;
    };
    if !is_reserved(from) && !is_reserved(to) {
        crate::services::shares::move_under(db, &event_path(from), &event_path(to)).await;
    }
}

/// A filesystem change event published to live (SSE) subscribers.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FsEvent {
    /// The contents of a directory changed. `path` is root-relative
    /// (empty string for the root itself).
    DirChanged { path: String },
}

/// Spawns the debounced filesystem watcher for the configured root.
///
/// For every batch of debounced events it invalidates affected directory
/// cache entries, upserts/removes search index rows, and broadcasts a
/// [`FsEvent::DirChanged`] per affected parent directory. Broadcast send
/// errors (no subscribers) are ignored. The task exits when `shutdown` is
/// cancelled.
pub fn spawn(state: &AppState, shutdown: CancellationToken) {
    let dir_cache = state.dir_cache.clone();
    let watch_root = state.canonical_root.clone();
    let search_indexer = state.search_indexer.clone();
    let fs_events = state.fs_events.clone();
    let change_db = state.db.clone();

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);

    // Following symlinks would watch directories outside the root.
    let mut debouncer = new_debouncer_opt::<_, RecommendedWatcher, _>(
        std::time::Duration::from_millis(DEBOUNCE_MILLIS),
        None,
        move |result: notify_debouncer_full::DebounceEventResult| {
            let _ = tx.blocking_send(result);
        },
        RecommendedCache::new(),
        notify::Config::default().with_follow_symlinks(false),
    )
    .expect("Failed to create filesystem watcher");

    debouncer
        .watch(&*watch_root, RecursiveMode::Recursive)
        .expect("Failed to watch root directory");

    tokio::spawn(async move {
        let _debouncer = debouncer; // Keep alive
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    let Some(result) = msg else { break };
                    let mut rescan = false;
                    let events: Vec<DebouncedEvent> = match result {
                        Ok(events) => events,
                        // One failure (e.g. the inotify watch limit) must not
                        // stop the watcher for good. Events may have been
                        // lost with it, so walk the tree again.
                        Err(errors) => {
                            tracing::warn!("Filesystem watcher error: {errors:?}");
                            rescan = true;
                            Vec::new()
                        }
                    };
                    // Root-relative parent dirs changed in this batch,
                    // deduplicated so bursts produce one event per dir.
                    let mut changed_dirs: HashSet<String> = HashSet::new();
                    // Paths touched in this batch, for the change journal.
                    let mut changed_paths: HashSet<String> = HashSet::new();
                    let mut index_paths: BTreeMap<PathBuf, bool> = BTreeMap::new();
                    // Renames seen as such, so that tags and comments follow
                    // items moved outside the server.
                    let mut renames: Vec<(String, String)> = Vec::new();
                    for event in events {
                        if let (
                            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                            [from, to],
                        ) = (event.kind, event.paths.as_slice())
                        {
                            // A file swapped out and replaced under the same
                            // name keeps what it carries.
                            if let (Ok(old), Ok(new)) = (
                                from.strip_prefix(&*watch_root),
                                to.strip_prefix(&*watch_root),
                            ) {
                                if !is_reserved(old)
                                    && !is_reserved(new)
                                    && !from.exists()
                                    && to.exists()
                                {
                                    renames.push((event_path(old), event_path(new)));
                                }
                            }
                        }
                        // The backend dropped events; only a full walk helps.
                        rescan |= event.need_rescan();
                        // inotify also reports files being opened and read.
                        // Indexing reads them, so treating that as a change
                        // would index the same file again without end.
                        if matches!(event.kind, EventKind::Access(access)
                            if access != AccessKind::Close(AccessMode::Write))
                        {
                            continue;
                        }
                        let arrived = matches!(
                            event.kind,
                            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
                        );
                        // A rename made outside the server takes its share
                        // links along. One the server made has moved them.
                        if let (EventKind::Modify(ModifyKind::Name(RenameMode::Both)), [from, to]) =
                            (event.kind, event.paths.as_slice())
                        {
                            move_shares(&change_db, &watch_root, from, to).await;
                        }
                        for path in &event.paths {
                            // The path itself may be a cached directory that
                            // has just gone away.
                            dir_cache.invalidate(&path.to_string_lossy()).await;
                            if let Some(parent) = path.parent() {
                                let key = parent.to_string_lossy().to_string();
                                dir_cache.invalidate(&key).await;
                                if let Ok(rel_parent) = parent.strip_prefix(&*watch_root) {
                                    changed_dirs.insert(event_path(rel_parent));
                                }
                            }
                            if let Ok(rel) = path.strip_prefix(&*watch_root) {
                                // Atomic writes stage through temp files; they
                                // must not leak into the sync journal.
                                if !is_reserved(rel) {
                                    changed_paths.insert(event_path(rel));
                                    *index_paths.entry(path.clone()).or_default() |= arrived;
                                }
                            }
                        }
                    }
                    for (old, new) in renames {
                        if let Err(e) = annotations::rename(&change_db, &old, &new).await {
                            tracing::warn!(from = %old, to = %new, "Failed to move tags and comments: {e}");
                        }
                    }
                    for dir in changed_dirs {
                        // Errors just mean no SSE subscribers are connected.
                        let _ = fs_events.send(FsEvent::DirChanged { path: dir });
                    }
                    for rel in changed_paths {
                        let kind = if watch_root.join(&rel).exists() {
                            ChangeKind::Modified
                        } else {
                            // Whatever takes this name later is something else.
                            crate::services::shares::remove_under(&change_db, &rel).await;
                            // Only when it is certainly gone: a comment cannot
                            // be brought back.
                            if matches!(
                                std::fs::symlink_metadata(watch_root.join(&rel)),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound
                            ) {
                                if let Err(e) = annotations::remove(&change_db, &rel).await {
                                    tracing::warn!(path = %rel, "Failed to drop tags and comments: {e}");
                                }
                            }
                            ChangeKind::Deleted
                        };
                        change_log::record_best_effort(&change_db, &rel, kind, None).await;
                    }
                    // Last, so that indexing a large tree delays neither the
                    // live events nor the journal.
                    if rescan {
                        if let Err(e) = search_indexer.full_reindex().await {
                            tracing::error!("Search index rescan failed: {e:#}");
                        }
                    } else {
                        update_index(&search_indexer, &watch_root, index_paths).await;
                    }
                }
                _ = shutdown.cancelled() => {
                    tracing::info!("Filesystem watcher shutting down");
                    break;
                }
            }
        }
    });

    tracing::info!(
        "Filesystem watcher active for cache invalidation, search indexing, and live events"
    );
}
