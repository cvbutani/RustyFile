use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::error::AppError;

/// Returns `Err` if the filename's extension is in the pre-parsed blocked set.
/// Also catches leading-dot names such as `.php` (for which `Path::extension`
/// is `None`) and trailing spaces/dots normalized by Windows.
pub fn check_blocked_extension(filename: &str, blocked: &HashSet<String>) -> Result<(), AppError> {
    let lower = filename.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches([' ', '.']);
    let blocked_match = blocked.iter().find(|ext| {
        let ext = ext.as_str();
        !ext.is_empty()
            && (trimmed == ext
                || trimmed.ends_with(ext)
                || Path::new(trimmed)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| format!(".{e}") == ext)
                    .unwrap_or(false))
    });

    if let Some(ext) = blocked_match {
        return Err(AppError::BadRequest(format!(
            "File type '{ext}' is not allowed"
        )));
    }
    Ok(())
}

/// Reduces a client-supplied filename to its final path component and
/// rejects empty/`.`/`..`/NUL results. Shared by TUS uploads and anonymous
/// share drop uploads: any traversal attempt collapses to a bare name.
pub(crate) fn sanitize_filename(raw: &str) -> Result<String, AppError> {
    let name = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
        .unwrap_or_default();

    if name.is_empty() || name == "." || name == ".." {
        return Err(AppError::BadRequest("Invalid filename".into()));
    }

    if name.as_bytes().contains(&0) {
        return Err(AppError::BadRequest("Invalid filename: null bytes".into()));
    }

    Ok(name)
}

/// Root-relative path as the API represents it: forward slashes on every
/// platform (Windows `Path` display uses backslashes) and no leading
/// separator. Empty for the root itself.
pub(crate) fn relative_path_string(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Validator for a file entity, derived from size and modification time.
/// Downloads and writes use the same value so an If-Match from a download or
/// file-info response works on the next save.
pub(crate) fn etag(metadata: &std::fs::Metadata) -> String {
    let modified = metadata
        .modified()
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&metadata.len().to_le_bytes());
    hasher.update(&modified.as_nanos().to_le_bytes());
    format!("\"{}\"", &hasher.finalize().to_hex()[..32])
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: DateTime<Utc>,
    pub mime_type: Option<String>,
    pub extension: Option<String>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct DirListing {
    pub path: String,
    pub items: Vec<FileEntry>,
    pub num_dirs: usize,
    pub num_files: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl FileEntry {
    pub(crate) fn from_path_and_metadata(
        canonical_root: &Path,
        entry_path: &Path,
        metadata: &std::fs::Metadata,
    ) -> Self {
        let is_dir = metadata.is_dir();
        let size = if is_dir { 0 } else { metadata.len() };

        let modified: DateTime<Utc> = metadata
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
            .into();

        let name = entry_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let rel_path = relative_path_string(
            entry_path
                .strip_prefix(canonical_root)
                .unwrap_or(entry_path),
        );

        let extension = if is_dir {
            None
        } else {
            entry_path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
        };

        let mime_type = if is_dir {
            None
        } else {
            mime_guess::from_path(entry_path)
                .first()
                .map(|m| m.to_string())
        };

        Self {
            name,
            path: rel_path,
            is_dir,
            size,
            modified,
            mime_type,
            extension,
        }
    }
}

pub(crate) fn safe_resolve(canonical_root: &Path, user_path: &str) -> Result<PathBuf, AppError> {
    if user_path.as_bytes().contains(&0) {
        return Err(AppError::BadRequest(
            "Invalid path: null bytes not allowed".into(),
        ));
    }

    if user_path.contains('\\') {
        return Err(AppError::BadRequest(
            "Invalid path: backslashes not allowed".into(),
        ));
    }

    // Drop RootDir/CurDir/ParentDir/Prefix to prevent traversal.
    let mut relative = PathBuf::new();
    for component in Path::new(user_path).components() {
        if let Component::Normal(seg) = component {
            relative.push(seg);
        }
    }

    let target = canonical_root.join(&relative);

    // Non-existent paths: canonicalize nearest ancestor, re-append remainder.
    let canonical_target = if target.exists() {
        target.canonicalize().map_err(AppError::Io)?
    } else {
        let mut existing = target.clone();
        let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            if let Some(name) = existing.file_name() {
                tail_parts.push(name.to_os_string());
            }
            if !existing.pop() {
                break;
            }
        }
        let mut resolved = existing.canonicalize().map_err(AppError::Io)?;
        for part in tail_parts.into_iter().rev() {
            resolved.push(part);
        }
        resolved
    };

    if !canonical_target.starts_with(canonical_root) {
        return Err(AppError::Forbidden("Path escapes root directory".into()));
    }

    Ok(canonical_target)
}

pub(crate) async fn list_directory(
    canonical_root: &Path,
    dir_path: &Path,
    max_items: usize,
) -> Result<DirListing, AppError> {
    let mut entries = tokio::fs::read_dir(dir_path)
        .await
        .map_err(|_| AppError::NotFound("Cannot read directory".into()))?;

    let mut items = Vec::new();
    let mut total_count: usize = 0;

    while let Some(entry) = entries.next_entry().await.map_err(AppError::Io)? {
        total_count += 1;

        if items.len() >= max_items {
            continue;
        }

        let entry_path = entry.path();

        // symlink_metadata never follows links: symlinks are still listed,
        // but a symlinked directory is classified as a plain entry rather
        // than a traversable directory.
        let metadata = tokio::fs::symlink_metadata(&entry_path)
            .await
            .map_err(AppError::Io)?;

        items.push(FileEntry::from_path_and_metadata(
            canonical_root,
            &entry_path,
            &metadata,
        ));
    }

    // Counts reflect only returned entries, not truncated ones.
    let num_dirs = items.iter().filter(|e| e.is_dir).count();
    let num_files = items.iter().filter(|e| !e.is_dir).count();
    let truncated = total_count > max_items;

    let listing_path = relative_path_string(
        dir_path
            .strip_prefix(canonical_root)
            .unwrap_or(Path::new("")),
    );

    Ok(DirListing {
        path: listing_path,
        items,
        num_dirs,
        num_files,
        total: if truncated { Some(total_count) } else { None },
        truncated,
    })
}

pub(crate) async fn file_info(
    canonical_root: &Path,
    file_path: &Path,
) -> Result<FileEntry, AppError> {
    let metadata = tokio::fs::metadata(file_path).await.map_err(|_| {
        let rel = file_path
            .strip_prefix(canonical_root)
            .unwrap_or(Path::new("unknown"));
        AppError::NotFound(format!("Not found: {}", rel.display()))
    })?;
    Ok(FileEntry::from_path_and_metadata(
        canonical_root,
        file_path,
        &metadata,
    ))
}

pub(crate) async fn read_text_content(file_path: &Path) -> Result<String, AppError> {
    const MAX_SIZE: u64 = 5 * 1024 * 1024; // 5 MB

    let metadata = tokio::fs::metadata(file_path)
        .await
        .map_err(|_| AppError::NotFound("File not found".into()))?;

    if metadata.len() > MAX_SIZE {
        return Err(AppError::BadRequest(
            "File exceeds 5 MB text preview limit".into(),
        ));
    }

    let bytes = tokio::fs::read(file_path).await.map_err(AppError::Io)?;

    String::from_utf8(bytes)
        .map_err(|_| AppError::BadRequest("File appears to be binary, not text".into()))
}

pub(crate) async fn write_file(
    canonical_root: &Path,
    file_path: &Path,
    content: &[u8],
) -> Result<(), AppError> {
    let parent = file_path
        .parent()
        .ok_or_else(|| AppError::BadRequest("Invalid file path".into()))?;
    if !parent.starts_with(canonical_root) {
        return Err(AppError::Forbidden("Refusing to write outside root".into()));
    }

    tokio::fs::create_dir_all(parent)
        .await
        .map_err(AppError::Io)?;

    let tmp_name = format!(".rustyfile_tmp_{}", uuid::Uuid::new_v4().as_hyphenated());
    let tmp_path = parent.join(tmp_name);

    {
        use tokio::io::AsyncWriteExt;

        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);

        let mut file = opts.open(&tmp_path).await.map_err(AppError::Io)?;
        file.write_all(content).await.map_err(AppError::Io)?;
        file.sync_data().await.map_err(AppError::Io)?;
    }

    tokio::fs::rename(&tmp_path, file_path).await.map_err(|e| {
        let tmp = tmp_path.clone();
        tokio::spawn(async move {
            let _ = tokio::fs::remove_file(tmp).await;
        });
        AppError::Io(e)
    })?;

    Ok(())
}

/// Returns true when a rename failed because source and destination live on
/// different filesystems or separate bind-mount trees.
#[cfg(any(unix, windows))]
fn is_cross_device(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    const CROSS_DEVICE_CODE: i32 = 18; // EXDEV
    #[cfg(windows)]
    const CROSS_DEVICE_CODE: i32 = 17; // ERROR_NOT_SAME_DEVICE
    e.raw_os_error() == Some(CROSS_DEVICE_CODE)
}

#[cfg(not(any(unix, windows)))]
fn is_cross_device(_e: &std::io::Error) -> bool {
    false
}

/// Moves a completed upload into its final location. When the TUS cache and
/// the files root are on different filesystems (or systemd binds each
/// `ReadWritePaths` entry as a separate mount), `rename` returns EXDEV. Fall
/// back to copying into a private temp file beside the target and renaming it
/// into place so the final publish remains atomic.
pub(crate) async fn move_upload_file(from: &Path, to: &Path) -> Result<(), AppError> {
    match tokio::fs::rename(from, to).await {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            copy_file_into_place(from, to).await?;
            if let Err(e) = tokio::fs::remove_file(from).await {
                tracing::warn!(
                    path = %from.display(),
                    error = %e,
                    "Failed to remove TUS temp file after cross-device move"
                );
            }
            Ok(())
        }
        Err(e) => Err(AppError::Io(e)),
    }
}

async fn copy_file_into_place(from: &Path, to: &Path) -> Result<(), AppError> {
    use tokio::io::AsyncWriteExt;

    let parent = to
        .parent()
        .ok_or_else(|| AppError::BadRequest("Invalid destination path".into()))?;
    let tmp = parent.join(format!(".rustyfile_upload_{}.tmp", uuid::Uuid::new_v4()));
    let result: Result<(), AppError> = async {
        let mut src = tokio::fs::File::open(from).await.map_err(AppError::Io)?;
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            opts.mode(0o600);
        }
        let mut dst = opts.open(&tmp).await.map_err(AppError::Io)?;
        tokio::io::copy(&mut src, &mut dst)
            .await
            .map_err(AppError::Io)?;
        dst.flush().await.map_err(AppError::Io)?;
        dst.sync_all().await.map_err(AppError::Io)?;
        drop(dst);
        tokio::fs::rename(&tmp, to).await.map_err(AppError::Io)?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

pub(crate) async fn create_private_dir_all(path: &std::path::Path) -> Result<(), AppError> {
    tokio::fs::create_dir_all(path)
        .await
        .map_err(AppError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await;
    }
    Ok(())
}

pub(crate) async fn create_directory(dir_path: &Path) -> Result<(), AppError> {
    // Single level only; parent must exist.
    tokio::fs::create_dir(dir_path)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                AppError::NotFound("Parent directory does not exist".into())
            }
            std::io::ErrorKind::AlreadyExists => {
                AppError::Conflict("Directory already exists".into())
            }
            _ => AppError::Io(e),
        })
}

pub(crate) async fn delete(canonical_root: &Path, file_path: &Path) -> Result<(), AppError> {
    if file_path == canonical_root {
        return Err(AppError::Forbidden(
            "Cannot delete the root directory".into(),
        ));
    }

    let metadata = tokio::fs::metadata(file_path)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;

    if metadata.is_dir() {
        tokio::fs::remove_dir_all(file_path)
            .await
            .map_err(AppError::Io)
    } else {
        tokio::fs::remove_file(file_path)
            .await
            .map_err(AppError::Io)
    }
}

/// TOCTOU: `overwrite=false` has an inherent race between `exists()` and
/// `rename()`. Use `overwrite=true` when atomic replacement is needed.
pub(crate) async fn rename(from: &Path, to: &Path, overwrite: bool) -> Result<(), AppError> {
    if let Some(parent) = to.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(AppError::Io)?;
    }

    if !overwrite && to.exists() {
        return Err(AppError::Conflict("Destination already exists".into()));
    }

    tokio::fs::rename(from, to)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AppError::NotFound("Source not found".into()),
            _ => AppError::Io(e),
        })
}

pub(crate) async fn detect_subtitles(video_path: PathBuf) -> Vec<String> {
    tokio::task::spawn_blocking(move || detect_subtitles_sync(&video_path))
        .await
        .unwrap_or_default()
}

fn detect_subtitles_sync(video_path: &Path) -> Vec<String> {
    let Some(parent) = video_path.parent() else {
        return Vec::new();
    };

    let stem = match video_path.file_stem() {
        Some(s) => s.to_string_lossy().to_string(),
        None => return Vec::new(),
    };

    let subtitle_extensions = ["vtt", "srt", "ass", "ssa"];
    let mut subtitles = Vec::new();

    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }

        let ext = match path.extension() {
            Some(e) => e.to_string_lossy().to_lowercase(),
            None => continue,
        };

        if !subtitle_extensions.contains(&ext.as_str()) {
            continue;
        }

        let file_stem = match path.file_stem() {
            Some(s) => s.to_string_lossy().to_string(),
            None => continue,
        };

        if file_stem == stem || file_stem.starts_with(&format!("{stem}.")) {
            subtitles.push(path.file_name().unwrap().to_string_lossy().to_string());
        }
    }

    subtitles.sort();
    subtitles
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Canonicalized temp root (macOS tempdirs live behind a /var symlink).
    fn temp_root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, root)
    }

    #[test]
    fn resolves_existing_path_inside_root() {
        let (_dir, root) = temp_root();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/file.txt"), b"hi").unwrap();

        let resolved = safe_resolve(&root, "sub/file.txt").unwrap();
        assert_eq!(resolved, root.join("sub/file.txt"));
    }

    #[test]
    fn resolves_non_existent_path_inside_root() {
        let (_dir, root) = temp_root();

        let resolved = safe_resolve(&root, "does/not/exist.txt").unwrap();
        assert_eq!(resolved, root.join("does/not/exist.txt"));
    }

    #[test]
    fn traversal_components_are_stripped() {
        let (_dir, root) = temp_root();

        for attempt in ["../../etc/passwd", "a/../../b", "/etc/passwd", "./../x"] {
            let resolved = safe_resolve(&root, attempt).unwrap();
            assert!(
                resolved.starts_with(&root),
                "{attempt} escaped root: {}",
                resolved.display()
            );
        }
    }

    #[test]
    fn relative_paths_use_forward_slashes() {
        #[cfg(windows)]
        let path = Path::new(r"notes\sub\file.txt");
        #[cfg(not(windows))]
        let path = Path::new("notes/sub/file.txt");

        assert_eq!(relative_path_string(path), "notes/sub/file.txt");
    }

    #[test]
    fn root_relative_path_is_empty() {
        assert_eq!(relative_path_string(Path::new("")), "");
    }

    #[test]
    fn null_bytes_rejected() {
        let (_dir, root) = temp_root();
        let err = safe_resolve(&root, "file\0.txt").unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[test]
    fn backslashes_rejected() {
        let (_dir, root) = temp_root();
        let err = safe_resolve(&root, "dir\\file.txt").unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escaping_root_rejected() {
        let (_dir, root) = temp_root();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();

        std::os::unix::fs::symlink(outside.path(), root.join("escape")).unwrap();

        let err = safe_resolve(&root, "escape/secret.txt").unwrap_err();
        assert!(matches!(err, AppError::Forbidden(_)));
    }

    #[test]
    fn blocked_extension_catches_leading_dot_and_trailing_space() {
        let blocked = HashSet::from([".php".to_string(), ".exe".to_string()]);
        assert!(check_blocked_extension(".php", &blocked).is_err());
        assert!(check_blocked_extension("shell.PHP", &blocked).is_err());
        assert!(check_blocked_extension("a.php ", &blocked).is_err());
        assert!(check_blocked_extension("notes.txt", &blocked).is_ok());
    }

    #[tokio::test]
    async fn write_file_rejects_parent_outside_root() {
        let (_dir, root) = temp_root();
        let target = root.join("file.txt");
        // Passing the root itself as a file path makes its parent escape root.
        let err = write_file(&root, &root, b"payload").await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden(_)));
        assert!(!target.exists());
    }

    #[tokio::test]
    async fn copy_file_into_place_replaces_target_without_leftovers() {
        let (dir, _root) = temp_root();
        let src = dir.path().join("source.bin");
        let dst = dir.path().join("target.bin");
        std::fs::write(&src, b"new content").unwrap();
        std::fs::write(&dst, b"old").unwrap();

        copy_file_into_place(&src, &dst).await.unwrap();

        assert_eq!(std::fs::read(&dst).unwrap(), b"new content");
        assert!(src.exists(), "copy helper leaves source removal to caller");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".rustyfile_upload_")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    #[test]
    fn detects_cross_device_errors() {
        #[cfg(unix)]
        assert!(is_cross_device(&std::io::Error::from_raw_os_error(18)));
        #[cfg(windows)]
        assert!(is_cross_device(&std::io::Error::from_raw_os_error(17)));
        assert!(!is_cross_device(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_within_root_allowed() {
        let (_dir, root) = temp_root();
        std::fs::write(root.join("real.txt"), b"hi").unwrap();
        std::os::unix::fs::symlink(root.join("real.txt"), root.join("alias.txt")).unwrap();

        let resolved = safe_resolve(&root, "alias.txt").unwrap();
        assert!(resolved.starts_with(&root));
        assert_eq!(resolved, root.join("real.txt"));
    }
}
