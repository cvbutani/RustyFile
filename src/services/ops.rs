//! Filesystem work behind the bulk operations. The contract it has to meet is
//! documented in `api::ops`.
//!
//! None of these functions checks the principal. All of them change files and
//! then do the bookkeeping, so run them in a spawned task: a dropped request
//! must not stop them in between.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::http::HeaderMap;

use crate::api::files;
use crate::api::tus::{self, Conflict};
use crate::error::AppError;
use crate::services::access::{self, Caller};
use crate::services::activity::{self, Action};
use crate::services::change_log::{self, ChangeKind};
use crate::services::file_ops;
use crate::services::search_index::is_reserved;
use crate::state::AppState;

/// Folders nested deeper than this are not copied or moved.
const MAX_DEPTH: usize = 64;
/// Highest `n` tried for a free `name (n)` folder.
const MAX_SUFFIX: u32 = 10_000;

/// Where a copied or moved item ended up.
#[derive(Debug)]
pub(crate) struct Transferred {
    /// Root-relative path.
    pub target: String,
    /// False when something was replaced, or nothing had to be done.
    pub created: bool,
}

/// An existing item that may be copied, moved or deleted.
struct Source {
    path: PathBuf,
    rel: String,
    is_dir: bool,
}

/// Copies one item to the full path `destination`, for WebDAV `COPY`. The
/// parent of `destination` must exist (409). With `overwrite`, a file replaces
/// a file, which is kept as a version; any other collision is 409, as is every
/// collision without it.
pub(crate) async fn copy_path(
    state: &AppState,
    caller: &Caller,
    source: &str,
    destination: &str,
    overwrite: bool,
) -> Result<Transferred, AppError> {
    let source = resolve_source(state, caller, source).await?;
    // `file_name` and `parent` below would silently drop a `..`.
    file_ops::reject_parent_segments(destination)?;
    let destination = Path::new(destination);
    let name = destination
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| AppError::Forbidden("Cannot write to the root directory".into()))?;
    let parent = destination.parent().and_then(Path::to_str).unwrap_or("");
    let parent = caller.scope.resolve(&state.canonical_root, parent)?.path;
    if !tokio::fs::metadata(&parent).await.is_ok_and(|m| m.is_dir()) {
        return Err(AppError::Conflict("Parent folder does not exist".into()));
    }
    let conflict = if overwrite {
        Conflict::Replace
    } else {
        Conflict::Fail
    };
    // Also rejects the names `safe_resolve` rejects.
    caller.scope.resolve(&state.canonical_root, name)?;
    copy_to(state, caller, source, parent.join(name), conflict).await
}

/// The existing folder that receives copied or moved items.
pub(crate) async fn destination_folder(
    state: &AppState,
    caller: &Caller,
    destination: &str,
) -> Result<PathBuf, AppError> {
    let folder = caller
        .scope
        .resolve(&state.canonical_root, destination)?
        .path;
    let metadata = tokio::fs::metadata(&folder)
        .await
        .map_err(|_| AppError::NotFound("Destination folder not found".into()))?;
    if !metadata.is_dir() || is_reserved(Path::new(&rel_of(state, &folder))) {
        return Err(AppError::BadRequest("Destination is not a folder".into()));
    }
    Ok(folder)
}

/// Copies one item into `folder`, taken from [`destination_folder`].
pub(crate) async fn copy_into(
    state: &AppState,
    caller: &Caller,
    source: &str,
    folder: &Path,
    conflict: Conflict,
) -> Result<Transferred, AppError> {
    let source = resolve_source(state, caller, source).await?;
    let to = folder.join(name_of(&source.path)?);
    copy_to(state, caller, source, to, conflict).await
}

/// Moves one item into `folder`, taken from [`destination_folder`].
pub(crate) async fn move_into(
    state: &AppState,
    caller: &Caller,
    source: &str,
    folder: &Path,
    conflict: Conflict,
) -> Result<Transferred, AppError> {
    let source = resolve_source(state, caller, source).await?;
    let name = name_of(&source.path)?;
    let (to, found) = look_up(state, folder.join(name)).await?;
    if to == source.path {
        return Ok(Transferred {
            target: virtual_of(caller, &source.rel)?,
            created: false,
        });
    }
    check_not_inside(&source, &to)?;
    check_not_shadowing(state, caller, &to)?;
    let from = virtual_of(caller, &source.rel)?;
    file_ops::check_blocked_extension(name, &state.blocked_extensions)?;
    if source.is_dir {
        check_folder(state, &source.path).await?;
    }

    let rename = |to: PathBuf, overwrite: bool| {
        let from = from.clone();
        async move {
            let target = virtual_of(caller, &rel_of(state, &to))?;
            files::rename_path(state, caller, &from, &target, overwrite, &HeaderMap::new()).await?;
            Ok::<_, AppError>(target)
        }
    };

    if let Some(found) = found {
        if conflict == Conflict::Replace {
            check_replaceable(&source, &found)?;
            let target = replace_file(state, caller, &from, to).await?;
            return Ok(Transferred {
                target,
                created: false,
            });
        }
    }

    let target = if source.is_dir {
        rename(free_folder(&to, conflict).await?, false).await?
    } else {
        // Reserving the name first means nothing can be overwritten by a race.
        let claimed = tus::claim_name(&to, no_replace(conflict)).await?;
        match rename(claimed.clone(), true).await {
            Ok(target) => target,
            Err(e) => {
                let _ = tokio::fs::remove_file(&claimed).await;
                return Err(e);
            }
        }
    };
    Ok(Transferred {
        target,
        created: true,
    })
}

/// Moves the file at the client path `from` over the file at `to`, whose
/// content becomes the newest version there. Returns the new client path.
pub(crate) async fn replace_file(
    state: &AppState,
    caller: &Caller,
    from: &str,
    to: PathBuf,
) -> Result<String, AppError> {
    snapshot(state, &to).await?;
    // `rename_path` numbers the source's history above that snapshot, where
    // pruning would drop it first. Hold on to the content and record it again
    // on top.
    let held = temp_sibling(&to);
    if tokio::fs::hard_link(&to, &held).await.is_err() {
        if let Err(e) = tokio::fs::copy(&to, &held).await {
            discard(&held).await;
            return Err(AppError::Io(e));
        }
    }
    let target = rel_of(state, &to);
    let client_target = virtual_of(caller, &target)?;
    let renamed = files::rename_path(
        state,
        caller,
        from,
        &client_target,
        true,
        &HeaderMap::new(),
    )
    .await;
    if renamed.is_ok() {
        if let Err(e) = crate::services::versions::snapshot(
            &state.db,
            &state.config.data_dir,
            &held,
            &target,
            None,
        )
        .await
        {
            tracing::warn!(path = %target, "Failed to keep the replaced file on top: {e}");
        }
    }
    discard(&held).await;
    renamed?;
    Ok(client_target)
}

/// Moves the staged file `tmp`, a sibling of `target`, into place, with the
/// bookkeeping. With `keep_history`, content being replaced becomes a version;
/// if that fails, so does the write. Returns whether the file is new.
pub(crate) async fn publish_file(
    state: &AppState,
    caller: &Caller,
    tmp: &Path,
    target: &Path,
    keep_history: bool,
) -> Result<bool, AppError> {
    let found = tokio::fs::symlink_metadata(target).await.ok();
    let created = found.is_none();
    let rel = rel_of(state, target);
    let replaced = found.as_ref().map_or(0, |m| m.len());
    let added = tokio::fs::metadata(tmp)
        .await?
        .len()
        .saturating_sub(replaced);
    caller
        .check_quota(&state.canonical_root, &rel, added)
        .await?;
    // Windows and macOS create a file empty before writing it.
    if keep_history && found.is_some_and(|m| m.is_file() && m.len() > 0) {
        snapshot(state, target).await?;
    }
    tokio::fs::rename(tmp, target).await?;
    record_write(state, target, &rel, created).await;
    let action = if created || replaced == 0 {
        Action::Upload
    } else {
        Action::Edit
    };
    activity::record(&state.db, caller, action, Some(&rel), None).await;
    Ok(created)
}

/// Fails if the folder at `dir` holds a blocked name or is nested too deeply
/// to copy or move.
pub(crate) async fn check_folder(state: &AppState, dir: &Path) -> Result<(), AppError> {
    let tree = dir.to_path_buf();
    let blocked = state.blocked_extensions.clone();
    blocking(move || check_tree(&tree, &blocked, 0)).await
}

/// Trashes, or permanently deletes, one item.
pub(crate) async fn delete_path(
    state: &AppState,
    caller: &Caller,
    source: &str,
    permanent: bool,
) -> Result<(), AppError> {
    let source = resolve_source(state, caller, source).await?;
    let path = virtual_of(caller, &source.rel)?;
    files::remove_path(state, caller, &path, permanent, &HeaderMap::new()).await?;
    Ok(())
}

/// Copies `source` to `to`, whose parent is a resolved, existing folder. The
/// copy is built under a temporary name, so a failure leaves nothing behind.
async fn copy_to(
    state: &AppState,
    caller: &Caller,
    source: Source,
    to: PathBuf,
    conflict: Conflict,
) -> Result<Transferred, AppError> {
    let (to, found) = look_up(state, to).await?;
    if to == source.path && conflict == Conflict::Replace {
        return Err(AppError::BadRequest(
            "Cannot replace an item with itself".into(),
        ));
    }
    check_not_inside(&source, &to)?;
    check_not_shadowing(state, caller, &to)?;
    file_ops::check_blocked_extension(name_of(&to)?, &state.blocked_extensions)?;
    // Refuse before copying anything.
    match (&found, conflict) {
        (Some(_), Conflict::Fail) => return Err(taken()),
        (Some(found), Conflict::Replace) => check_replaceable(&source, found)?,
        _ => {}
    }

    if caller.quota_bytes.is_some() {
        let from = source.path.clone();
        let size = blocking(move || {
            let metadata = std::fs::symlink_metadata(&from)?;
            Ok(if metadata.is_dir() {
                access::folder_size(&from)
            } else {
                metadata.len()
            })
        })
        .await?;
        caller
            .check_quota(&state.canonical_root, &rel_of(state, &to), size)
            .await?;
    }

    let tmp = temp_sibling(&to);
    let published = async {
        let (from, staged) = (source.path.clone(), tmp.clone());
        let blocked = state.blocked_extensions.clone();
        let max_bytes = state.config.max_file_bytes;
        blocking(move || copy_tree(&from, &staged, &blocked, max_bytes, 0)).await?;

        if found.is_some() && conflict == Conflict::Replace {
            snapshot(state, &to).await?;
            keep_mode(&to, &tmp).await?;
            tokio::fs::rename(&tmp, &to).await?;
            Ok((to.clone(), false))
        } else if source.is_dir {
            let target = free_folder(&to, conflict).await?;
            tokio::fs::rename(&tmp, &target).await?;
            Ok((target, true))
        } else {
            let claimed = tus::claim_name(&to, no_replace(conflict)).await?;
            if let Err(e) = tokio::fs::rename(&tmp, &claimed).await {
                let _ = tokio::fs::remove_file(&claimed).await;
                return Err(AppError::Io(e));
            }
            Ok((claimed, true))
        }
    }
    .await;

    let (target, created) = match published {
        Ok(published) => published,
        Err(e) => {
            discard(&tmp).await;
            return Err(e);
        }
    };
    let rel = rel_of(state, &target);
    record_write(state, &target, &rel, created).await;
    activity::record(
        &state.db,
        caller,
        Action::Copy,
        Some(&source.rel),
        Some(&rel),
    )
    .await;
    Ok(Transferred {
        target: virtual_of(caller, &rel)?,
        created,
    })
}

/// Bookkeeping after something was written at `target`.
pub(crate) async fn record_write(state: &AppState, target: &Path, rel: &str, created: bool) {
    for changed in [target.parent(), Some(target)].into_iter().flatten() {
        state.dir_cache.invalidate(&changed.to_string_lossy()).await;
    }
    let kind = if created {
        ChangeKind::Created
    } else {
        ChangeKind::Modified
    };
    change_log::record_best_effort(&state.db, rel, kind, None).await;
    if !created {
        crate::api::hls::evict_hls_sources(state, target, false).await;
    }
    let indexer = state.search_indexer.clone();
    let rel = rel.to_string();
    tokio::spawn(async move {
        if let Err(e) = indexer.sync_path(&rel, true).await {
            tracing::warn!(path = %rel, "Failed to index a written item: {e}");
        }
    });
}

/// How the caller names a stored path they have access to.
fn virtual_of(caller: &Caller, rel: &str) -> Result<String, AppError> {
    caller
        .scope
        .virtual_path(rel)
        .ok_or_else(|| AppError::Forbidden("Path is outside your folders".into()))
}

fn check_not_shadowing(state: &AppState, caller: &Caller, to: &Path) -> Result<(), AppError> {
    if caller.scope.shadows_shared(&rel_of(state, to)) {
        return Err(AppError::Conflict(
            "The shared folder already has this name".into(),
        ));
    }
    Ok(())
}

async fn resolve_source(
    state: &AppState,
    caller: &Caller,
    user_path: &str,
) -> Result<Source, AppError> {
    let root = &*state.canonical_root;
    let access::Resolved { path, rel } = caller.scope.resolve(root, user_path)?;
    if path == *root || caller.scope.is_area_root(&rel) {
        return Err(AppError::Forbidden(
            "The root directory cannot be copied, moved or deleted".into(),
        ));
    }
    // `path` has links resolved, so look at what was actually named.
    let mut named = root.clone();
    named.extend(
        Path::new(&caller.scope.physical(user_path)?)
            .components()
            .filter(|c| matches!(c, Component::Normal(_))),
    );
    if tokio::fs::symlink_metadata(&named)
        .await
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(AppError::Forbidden(
            "Links cannot be copied, moved or deleted".into(),
        ));
    }
    let metadata = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;
    if is_reserved(Path::new(&rel)) {
        return Err(AppError::Forbidden("This name is reserved".into()));
    }
    Ok(Source {
        path,
        rel,
        is_dir: metadata.is_dir(),
    })
}

/// What is at `to`, if anything, and `to` spelled as it is on disk. A link is
/// reported as itself and never resolved.
async fn look_up(
    state: &AppState,
    to: PathBuf,
) -> Result<(PathBuf, Option<std::fs::Metadata>), AppError> {
    match tokio::fs::symlink_metadata(&to).await {
        Ok(metadata) if metadata.file_type().is_symlink() => Ok((to, Some(metadata))),
        Ok(metadata) => {
            let spelled = file_ops::safe_resolve(&state.canonical_root, &rel_of(state, &to))?;
            Ok((spelled, Some(metadata)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((to, None)),
        Err(e) => Err(AppError::Io(e)),
    }
}

fn check_not_inside(source: &Source, to: &Path) -> Result<(), AppError> {
    if source.is_dir && to != source.path && to.starts_with(&source.path) {
        return Err(AppError::BadRequest(
            "A folder cannot be copied or moved into itself".into(),
        ));
    }
    Ok(())
}

fn check_replaceable(source: &Source, found: &std::fs::Metadata) -> Result<(), AppError> {
    if source.is_dir || !found.is_file() {
        return Err(AppError::Conflict("Only a file can replace a file".into()));
    }
    Ok(())
}

fn no_replace(conflict: Conflict) -> Conflict {
    match conflict {
        Conflict::Rename => Conflict::Rename,
        // Nothing was there to replace; if something appears now, stop.
        Conflict::Replace | Conflict::Fail => Conflict::Fail,
    }
}

fn taken() -> AppError {
    AppError::Conflict("Destination already exists".into())
}

/// The first free name for a folder at `to`. Renaming a folder onto one that
/// appears afterwards fails unless that one is empty, so nothing can be lost.
async fn free_folder(to: &Path, conflict: Conflict) -> Result<PathBuf, AppError> {
    let name = name_of(to)?;
    let mut candidate = to.to_path_buf();
    for n in 1..=MAX_SUFFIX {
        match tokio::fs::symlink_metadata(&candidate).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(AppError::Io(e)),
            Ok(_) if conflict != Conflict::Rename => break,
            Ok(_) => candidate = to.with_file_name(format!("{name} ({n})")),
        }
    }
    Err(taken())
}

fn name_of(path: &Path) -> Result<&str, AppError> {
    path.file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| AppError::BadRequest("Invalid filename".into()))
}

fn rel_of(state: &AppState, path: &Path) -> String {
    file_ops::relative_path_string(path.strip_prefix(&*state.canonical_root).unwrap_or(path))
}

/// Keeps the current content of the file at `target` as a version.
async fn snapshot(state: &AppState, target: &Path) -> Result<(), AppError> {
    crate::services::versions::snapshot(
        &state.db,
        &state.config.data_dir,
        target,
        &rel_of(state, target),
        None,
    )
    .await
}

/// A replaced file keeps its permissions.
async fn keep_mode(replaced: &Path, tmp: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    {
        let permissions = tokio::fs::metadata(replaced).await?.permissions();
        tokio::fs::set_permissions(tmp, permissions).await?;
    }
    #[cfg(not(unix))]
    let _ = (replaced, tmp);
    Ok(())
}

/// An unused temporary name next to `path`.
fn temp_sibling(path: &Path) -> PathBuf {
    path.with_file_name(format!(".rustyfile_tmp_{}", uuid::Uuid::new_v4()))
}

/// Removes a temporary file or folder. Nothing else is ever at such a path.
async fn discard(tmp: &Path) {
    let result = match tokio::fs::symlink_metadata(tmp).await {
        Ok(metadata) if metadata.is_dir() => tokio::fs::remove_dir_all(tmp).await,
        Ok(_) => tokio::fs::remove_file(tmp).await,
        // Nothing was staged, or it has been moved into place.
        Err(_) => return,
    };
    if let Err(e) = result {
        tracing::warn!(path = %tmp.display(), "Failed to remove a partial copy: {e}");
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| AppError::Internal(format!("file operation task failed: {e}")))?
}

/// The entries of `dir` that are copied or moved along with it: links, special
/// files and the app's temporary files are left out. Blocked names and too deep
/// a tree are errors.
fn entries(
    dir: &Path,
    blocked: &Arc<HashSet<String>>,
    depth: usize,
) -> Result<Vec<std::fs::DirEntry>, AppError> {
    if depth >= MAX_DEPTH {
        return Err(AppError::BadRequest("Folder is nested too deeply".into()));
    }
    let mut kept = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        if !(kind.is_dir() || kind.is_file()) || is_reserved(Path::new(&name)) {
            continue;
        }
        file_ops::check_blocked_extension(&name.to_string_lossy(), blocked)?;
        kept.push(entry);
    }
    Ok(kept)
}

fn check_tree(dir: &Path, blocked: &Arc<HashSet<String>>, depth: usize) -> Result<(), AppError> {
    for entry in entries(dir, blocked, depth)? {
        if entry.file_type()?.is_dir() {
            check_tree(&entry.path(), blocked, depth + 1)?;
        }
    }
    Ok(())
}

/// Copies the file or folder `from` to the unused path `to`, never following a
/// link. `max_bytes` limits each file; 0 is no limit.
fn copy_tree(
    from: &Path,
    to: &Path,
    blocked: &Arc<HashSet<String>>,
    max_bytes: u64,
    depth: usize,
) -> Result<(), AppError> {
    let metadata = std::fs::symlink_metadata(from)?;
    if metadata.is_dir() {
        let children = entries(from, blocked, depth)?;
        std::fs::create_dir(to)?;
        for child in children {
            let target = to.join(child.file_name());
            copy_tree(&child.path(), &target, blocked, max_bytes, depth + 1)?;
        }
        return Ok(());
    }
    if !metadata.is_file() {
        return Err(AppError::BadRequest("Not a file or folder".into()));
    }
    let limit = if max_bytes == 0 { u64::MAX } else { max_bytes };
    let too_large = || AppError::BadRequest("File exceeds the maximum file size".into());
    if metadata.len() > limit {
        return Err(too_large());
    }
    // One byte more than allowed, to notice a file that has grown.
    let mut source = std::fs::File::open(from)?.take(limit.saturating_add(1));
    let mut target = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    if std::io::copy(&mut source, &mut target)? > limit {
        return Err(too_large());
    }
    target.flush()?;
    target.sync_all()?;
    #[cfg(unix)]
    target.set_permissions(metadata.permissions())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_tree_enforces_the_file_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("four"), b"1234").unwrap();
        let none = Arc::new(HashSet::new());

        for (limit, ok) in [(0, true), (4, true), (3, false)] {
            let to = dir.path().join(format!("to{limit}"));
            assert_eq!(
                copy_tree(&from, &to, &none, limit, 0).is_ok(),
                ok,
                "{limit}"
            );
        }
    }
}
