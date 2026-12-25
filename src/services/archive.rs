//! Server-side archive support: streaming ZIP creation and safe extraction.
//!
//! All functions here are synchronous and intended to run inside
//! `tokio::task::spawn_blocking`.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::AppError;

/// Zip-bomb guard: total uncompressed bytes a single extraction may produce.
pub(crate) const MAX_EXTRACT_TOTAL_BYTES: u64 = 10 * 1024 * 1024 * 1024; // 10 GiB
/// Zip-bomb guard: uncompressed bytes a single entry may produce.
pub(crate) const MAX_EXTRACT_ENTRY_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
/// Free space an extraction must leave on the destination volume.
const FREE_SPACE_MARGIN_BYTES: u64 = 512 * 1024 * 1024;
/// Zip-bomb guard: maximum number of entries in an archive.
pub(crate) const MAX_EXTRACT_ENTRIES: usize = 100_000;

/// Mirrors the search indexer's defensive recursion cap; symlinks are
/// skipped, so this only guards pathologically deep trees.
const MAX_WALK_DEPTH: usize = 64;

/// Extensions that are already compressed: deflating them again wastes CPU
/// for ~0% gain, so they are stored verbatim.
const STORED_EXTENSIONS: &[&str] = &[
    "zip", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "jpg", "jpeg", "png", "gif", "webp",
    "avif", "heic", "mp4", "mkv", "webm", "mov", "avi", "mp3", "m4a", "aac", "ogg", "opus", "flac",
    "woff", "woff2",
];

/// A root-level item selected for inclusion in a ZIP download.
#[derive(Debug)]
pub(crate) struct ZipSource {
    /// Absolute, jail-checked path on disk.
    pub abs_path: PathBuf,
    /// Entry name inside the archive (no separators).
    pub entry_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveFormat {
    Zip,
    TarGz,
}

impl ArchiveFormat {
    /// Detects the archive format from a file name, or `None` if unsupported.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_lowercase();
        if lower.ends_with(".zip") {
            Some(Self::Zip)
        } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            Some(Self::TarGz)
        } else {
            None
        }
    }

    /// Strips the archive extension to derive the default destination name.
    pub(crate) fn strip_extension(self, name: &str) -> String {
        let lower = name.to_lowercase();
        let suffix_len = match self {
            Self::Zip => ".zip".len(),
            Self::TarGz if lower.ends_with(".tar.gz") => ".tar.gz".len(),
            Self::TarGz => ".tgz".len(),
        };
        name[..name.len() - suffix_len].to_string()
    }
}

#[derive(Debug)]
pub(crate) struct ExtractReport {
    /// Files and directories written.
    pub entries: usize,
}

fn options_for(path: &Path, size: u64) -> SimpleFileOptions {
    let already_compressed = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| STORED_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false);

    let method = if already_compressed {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };

    SimpleFileOptions::default()
        .compression_method(method)
        .large_file(size >= u32::MAX as u64)
}

/// Streams a ZIP archive of the given sources into `out`.
///
/// Uses `ZipWriter::new_stream`, which writes data descriptors instead of
/// seeking back to patch local headers, so `out` only needs `Write` (it is
/// bridged to the HTTP response body by the caller). Directories are walked
/// recursively; symlinks are skipped entirely, matching the search indexer.
pub(crate) fn write_zip<W: Write>(out: W, sources: &[ZipSource]) -> Result<(), AppError> {
    let mut zip = ZipWriter::new_stream(out);

    for source in sources {
        let metadata = std::fs::symlink_metadata(&source.abs_path)
            .map_err(|_| AppError::NotFound(format!("Not found: {}", source.entry_name)))?;

        if metadata.is_symlink() {
            continue;
        }

        if metadata.is_dir() {
            zip_dir_recursive(&mut zip, &source.abs_path, &source.entry_name, 0)?;
        } else {
            zip_file(
                &mut zip,
                &source.abs_path,
                &source.entry_name,
                metadata.len(),
            )?;
        }
    }

    zip.finish()?.flush().map_err(AppError::Io)?;
    Ok(())
}

fn zip_file<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    path: &Path,
    entry_name: &str,
    size: u64,
) -> Result<(), AppError> {
    zip.start_file(entry_name, options_for(path, size))?;
    let mut file = File::open(path).map_err(AppError::Io)?;
    std::io::copy(&mut file, zip).map_err(AppError::Io)?;
    Ok(())
}

fn zip_dir_recursive<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    dir: &Path,
    prefix: &str,
    depth: usize,
) -> Result<(), AppError> {
    if depth >= MAX_WALK_DEPTH {
        tracing::warn!(
            "Skipping {}: max walk depth ({MAX_WALK_DEPTH}) reached",
            dir.display()
        );
        return Ok(());
    }

    zip.add_directory(format!("{prefix}/"), SimpleFileOptions::default())?;

    let read_dir = std::fs::read_dir(dir).map_err(AppError::Io)?;
    let mut entries: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);

    for entry in entries {
        let path = entry.path();

        // file_type() never follows symlinks; skip them entirely so symlink
        // cycles cannot recurse forever and out-of-root targets never leak
        // into the archive (house rule, see search indexer).
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                tracing::warn!("Skipping {}: {e}", path.display());
                continue;
            }
        };
        if file_type.is_symlink() {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        // Other users' folders, the shared folder and temporary files.
        if crate::services::access::is_reserved_name(&name) {
            continue;
        }
        let entry_name = format!("{prefix}/{name}");

        if file_type.is_dir() {
            zip_dir_recursive(zip, &path, &entry_name, depth + 1)?;
        } else {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            zip_file(zip, &path, &entry_name, size)?;
        }
    }

    Ok(())
}

/// Filters an archive entry name through the same component logic as
/// `safe_resolve`, but *rejects* (rather than strips) traversal attempts so
/// malicious archives fail loudly.
///
/// Returns `Ok(None)` for entries that resolve to nothing (e.g. `.` or `/`),
/// which callers should skip.
fn sanitize_entry_path(name: &str) -> Result<Option<PathBuf>, AppError> {
    if name.as_bytes().contains(&0) {
        return Err(AppError::BadRequest(format!(
            "Archive entry contains null bytes: {name:?}"
        )));
    }

    if name.contains('\\') {
        return Err(AppError::BadRequest(format!(
            "Archive entry contains backslashes: {name:?}"
        )));
    }

    let mut relative = PathBuf::new();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(seg) => {
                let segment = seg.to_string_lossy();
                if !is_safe_component(&segment) {
                    return Err(AppError::BadRequest(format!(
                        "Archive entry escapes destination: {name:?}"
                    )));
                }
                relative.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::BadRequest(format!(
                    "Archive entry escapes destination: {name:?}"
                )));
            }
        }
    }

    if relative.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(relative))
    }
}

/// Rejects path components that Win32 normalization could turn into traversal
/// or device paths (trailing spaces/dots, colons, reserved device names).
fn is_safe_component(segment: &str) -> bool {
    if segment.is_empty()
        || crate::services::access::is_reserved_name(segment)
        || segment.contains(':')
        || segment.ends_with(' ')
        || segment.ends_with('.')
        || segment.chars().any(|c| c.is_control())
    {
        return false;
    }
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    !RESERVED.contains(&stem.as_str())
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

fn open_staged_file(target: &Path) -> std::io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(target)
}

/// Extracts an archive into `dest` without overwriting anything.
///
/// Strategy: entries are first extracted into a hidden staging directory
/// inside `dest` (so a half-finished extraction is cleaned up with a single
/// `remove_dir_all`), then the staged top-level items are renamed into
/// `dest`. If any top-level name already exists in `dest`, the whole
/// extraction is aborted with a 409 listing the first conflict — extraction
/// never merges into or overwrites existing files.
///
/// Security: entry names are component-filtered (zip-slip), symlink entries
/// are skipped, and named-constant caps bound entry count, per-entry size
/// and total uncompressed size (zip-bomb). Caps are enforced on *actual*
/// decompressed bytes, not the sizes declared in headers.
pub(crate) fn extract_archive(
    format: ArchiveFormat,
    archive_path: &Path,
    dest: &Path,
    blocked_extensions: &HashSet<String>,
    limits: &ExtractLimits,
) -> Result<ExtractReport, AppError> {
    let dest_preexisted = dest.symlink_metadata().is_ok();
    create_private_dir(dest).map_err(AppError::Io)?;

    let staging = dest.join(format!(
        ".rustyfile_extract_{}",
        uuid::Uuid::new_v4().as_hyphenated()
    ));
    create_private_dir(&staging).map_err(AppError::Io)?;

    let result = match format {
        ArchiveFormat::Zip => {
            extract_zip_into(archive_path, &staging, blocked_extensions, limits.max_total)
        }
        ArchiveFormat::TarGz => {
            extract_tar_gz_into(archive_path, &staging, blocked_extensions, limits.max_total)
        }
    }
    .and_then(|entries| {
        promote_staged(&staging, dest, limits.hidden_name.as_deref())?;
        Ok(ExtractReport { entries })
    });

    if result.is_err() {
        // Abort: remove everything we created (partial extraction cleanup).
        let _ = std::fs::remove_dir_all(&staging);
        if !dest_preexisted {
            // remove_dir only succeeds when empty, so a pre-populated
            // destination can never be deleted by accident.
            let _ = std::fs::remove_dir(dest);
        }
    } else {
        let _ = std::fs::remove_dir(&staging);
    }

    result
}

/// Moves staged top-level items into `dest`, failing on the first conflict
/// before anything is moved.
fn promote_staged(staging: &Path, dest: &Path, hidden_name: Option<&str>) -> Result<(), AppError> {
    let staged: Vec<_> = std::fs::read_dir(staging)
        .map_err(AppError::Io)?
        .filter_map(|e| e.ok())
        .collect();

    for entry in &staged {
        let target = dest.join(entry.file_name());
        let hidden = hidden_name.is_some_and(|name| {
            entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(name)
        });
        if hidden || target.symlink_metadata().is_ok() {
            return Err(AppError::Conflict(format!(
                "Destination already contains '{}'",
                entry.file_name().to_string_lossy()
            )));
        }
    }

    for entry in &staged {
        let target = dest.join(entry.file_name());
        std::fs::rename(entry.path(), &target).map_err(AppError::Io)?;
    }

    Ok(())
}

/// What one extraction must additionally respect.
#[derive(Debug, Default)]
pub(crate) struct ExtractLimits {
    /// A top-level name that counts as taken, because an entry with it would
    /// be hidden behind the shared folder.
    pub hidden_name: Option<String>,
    /// Most bytes to write, when a quota applies.
    pub max_total: Option<u64>,
}

/// Tracks the running uncompressed total across all entries.
struct ExtractBudget {
    total: u64,
    /// Total cap for this extraction: the fixed limit or the free space left.
    max_total: u64,
}

impl ExtractBudget {
    fn new(dest: &Path) -> Self {
        // Leave a margin so an extraction cannot fill the disk.
        let max_total = fs4::available_space(dest).map_or(MAX_EXTRACT_TOTAL_BYTES, |free| {
            MAX_EXTRACT_TOTAL_BYTES.min(free - (free / 10).min(FREE_SPACE_MARGIN_BYTES))
        });
        Self {
            total: 0,
            max_total,
        }
    }

    fn capped(mut self, max_total: Option<u64>) -> Self {
        self.max_total = max_total.map_or(self.max_total, |cap| self.max_total.min(cap));
        self
    }

    /// Copies one entry's bytes to `out`, enforcing per-entry and total caps
    /// on the actual decompressed stream.
    fn copy_entry<R: Read, W: Write>(&mut self, reader: R, out: &mut W) -> Result<(), AppError> {
        let entry_allowance =
            MAX_EXTRACT_ENTRY_BYTES.min(self.max_total.saturating_sub(self.total));

        // Read one byte past the allowance to detect overflow.
        let written =
            std::io::copy(&mut reader.take(entry_allowance + 1), out).map_err(AppError::Io)?;

        if written > entry_allowance {
            return Err(AppError::BadRequest(format!(
                "Archive exceeds extraction limits ({MAX_EXTRACT_ENTRY_BYTES} bytes per entry, {} bytes total)",
                self.max_total
            )));
        }

        self.total += written;
        Ok(())
    }
}

fn entry_count_error() -> AppError {
    AppError::BadRequest(format!(
        "Archive has too many entries (limit: {MAX_EXTRACT_ENTRIES})"
    ))
}

fn write_staged_file<R: Read>(
    staging: &Path,
    rel: &Path,
    reader: R,
    budget: &mut ExtractBudget,
    blocked_extensions: &HashSet<String>,
) -> Result<(), AppError> {
    // Blocked extension policy applies to archive extraction too.
    if let Some(name) = rel.file_name().and_then(|n| n.to_str()) {
        crate::services::file_ops::check_blocked_extension(name, blocked_extensions)?;
    }
    let target = staging.join(rel);
    if !target.starts_with(staging) {
        return Err(AppError::BadRequest(
            "Archive entry escapes destination".into(),
        ));
    }
    if let Some(parent) = target.parent() {
        create_private_dir(parent).map_err(AppError::Io)?;
    }

    // create_new: never overwrite, even within the staging area (duplicate
    // entry names in a crafted archive).
    let mut out = open_staged_file(&target).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => AppError::BadRequest(format!(
            "Archive contains duplicate entry: {}",
            rel.display()
        )),
        _ => AppError::Io(e),
    })?;

    budget.copy_entry(reader, &mut out)
}

const MAX_CD_EXTRA_BYTES: usize = 4096;
const MAX_ZIP64_EXTRA_RECORDS: usize = 8;

/// Validates the end-of-central-directory record and walks the central
/// directory once, rejecting malformed/duplicate-EOCD layouts and excessive
/// ZIP64 extra-field records before the zip crate's parser can do quadratic
/// rescans.
pub(crate) fn preflight_zip(path: &Path) -> Result<(), AppError> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = File::open(path).map_err(AppError::Io)?;
    let len = file.metadata().map_err(AppError::Io)?.len();
    if len < 22 {
        return Err(AppError::BadRequest("Invalid zip archive".into()));
    }
    let tail_len = len.min(22 + 65_535);
    file.seek(SeekFrom::Start(len - tail_len))
        .map_err(AppError::Io)?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail).map_err(AppError::Io)?;
    let eocd_pos = (0..tail.len().saturating_sub(3))
        .rev()
        .find(|&i| tail[i..i + 4] == *b"PK\x05\x06")
        .ok_or_else(|| AppError::BadRequest("Invalid zip archive".into()))?;
    if eocd_pos + 22 > tail.len() {
        return Err(AppError::BadRequest("Invalid zip archive".into()));
    }
    let eocd_abs = len - tail_len + eocd_pos as u64;
    if tail[..eocd_pos].windows(4).any(|w| w == b"PK\x05\x06") {
        return Err(AppError::BadRequest(
            "Archive contains ambiguous EOCD records".into(),
        ));
    }
    let entry_count = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as u64;
    if entry_count >= 0xFFFF || cd_size == u32::MAX as u64 {
        return Err(AppError::BadRequest(
            "ZIP64 archives are not supported".into(),
        ));
    }
    if entry_count > MAX_EXTRACT_ENTRIES {
        return Err(entry_count_error());
    }
    if cd_size > len || (cd_size == 0 && entry_count > 0) {
        return Err(AppError::BadRequest("Invalid central directory".into()));
    }
    let cd_start = eocd_abs
        .checked_sub(cd_size)
        .ok_or_else(|| AppError::BadRequest("Invalid central directory".into()))?;
    file.seek(SeekFrom::Start(cd_start)).map_err(AppError::Io)?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd).map_err(AppError::Io)?;
    let mut pos = 0usize;
    for _ in 0..entry_count {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != *b"PK\x01\x02" {
            return Err(AppError::BadRequest("Malformed central directory".into()));
        }
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        if extra_len > MAX_CD_EXTRA_BYTES {
            return Err(AppError::BadRequest("Excessive ZIP extra field".into()));
        }
        let extra_start = pos + 46 + name_len;
        let extra_end = extra_start + extra_len;
        let next = extra_end + comment_len;
        if extra_end > cd.len() || next > cd.len() {
            return Err(AppError::BadRequest("Malformed central directory".into()));
        }
        let mut p = extra_start;
        let mut zip64_count = 0usize;
        while p + 4 <= extra_end {
            let id = u16::from_le_bytes([cd[p], cd[p + 1]]);
            let sz = u16::from_le_bytes([cd[p + 2], cd[p + 3]]) as usize;
            p += 4;
            if p + sz > extra_end {
                return Err(AppError::BadRequest("Malformed ZIP extra field".into()));
            }
            if id == 0x0001 {
                zip64_count += 1;
            }
            p += sz;
        }
        if zip64_count > MAX_ZIP64_EXTRA_RECORDS {
            return Err(AppError::BadRequest("Excessive ZIP64 extra fields".into()));
        }
        pos = next;
    }
    Ok(())
}

fn extract_zip_into(
    archive_path: &Path,
    staging: &Path,
    blocked_extensions: &HashSet<String>,
    max_total: Option<u64>,
) -> Result<usize, AppError> {
    preflight_zip(archive_path)?;
    let file = File::open(archive_path).map_err(AppError::Io)?;
    let mut archive = ZipArchive::new(BufReader::new(file))?;

    if archive.len() > MAX_EXTRACT_ENTRIES {
        return Err(entry_count_error());
    }

    let mut budget = ExtractBudget::new(staging).capped(max_total);
    let mut written = 0usize;

    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;

        // Symlink entries are skipped entirely: extracting them would allow
        // later writes to traverse outside the jail.
        if entry.is_symlink() {
            continue;
        }

        let name = entry
            .name()
            .map_err(|e| AppError::BadRequest(format!("Invalid zip entry name: {e}")))?;
        let Some(rel) = sanitize_entry_path(&name)? else {
            continue;
        };
        drop(name);

        if entry.is_dir() {
            create_private_dir(&staging.join(&rel)).map_err(AppError::Io)?;
        } else {
            write_staged_file(staging, &rel, entry, &mut budget, blocked_extensions)?;
        }
        written += 1;
    }

    Ok(written)
}

fn extract_tar_gz_into(
    archive_path: &Path,
    staging: &Path,
    blocked_extensions: &HashSet<String>,
    max_total: Option<u64>,
) -> Result<usize, AppError> {
    let file = File::open(archive_path).map_err(AppError::Io)?;
    let decoder = flate2::read::GzDecoder::new(BufReader::new(file));
    let mut archive = tar::Archive::new(decoder);

    let mut budget = ExtractBudget::new(staging).capped(max_total);
    let mut written = 0usize;
    let mut seen = 0usize;

    for entry in archive.entries().map_err(AppError::Io)? {
        let mut entry = entry
            .map_err(|e| AppError::BadRequest(format!("Invalid or unsupported archive: {e}")))?;

        seen += 1;
        if seen > MAX_EXTRACT_ENTRIES {
            return Err(entry_count_error());
        }

        let entry_type = entry.header().entry_type();

        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let rel = sanitize_entry_path(&name)?;

        match (entry_type, rel) {
            (tar::EntryType::Directory, Some(rel)) => {
                create_private_dir(&staging.join(&rel)).map_err(AppError::Io)?;
                budget.copy_entry(&mut entry, &mut std::io::sink())?;
            }
            (tar::EntryType::Regular, Some(rel)) => {
                write_staged_file(staging, &rel, entry, &mut budget, blocked_extensions)?;
            }
            // Symlinks, hard links, devices, skipped paths and empty names are
            // skipped, but their decompressed bytes still count toward the
            // archive budget so they cannot smuggle unlimited data past it.
            _ => {
                budget.copy_entry(&mut entry, &mut std::io::sink())?;
                continue;
            }
        }
        written += 1;
    }

    Ok(written)
}

/// Deduplicates top-level entry names: a second `report.txt` becomes
/// `report (1).txt` rather than failing the whole archive.
pub(crate) fn dedupe_entry_name(
    name: &str,
    used: &mut HashSet<String>,
    next_suffix: &mut std::collections::HashMap<(String, String), u32>,
) -> String {
    if used.insert(name.to_string()) {
        return name.to_string();
    }

    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    };
    let key = (stem.clone(), ext.clone());
    let mut n = *next_suffix.get(&key).unwrap_or(&1);
    loop {
        let candidate = format!("{stem} ({n}){ext}");
        n += 1;
        if used.insert(candidate.clone()) {
            next_suffix.insert(key, n);
            return candidate;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_accepts_nested_paths() {
        let rel = sanitize_entry_path("a/b/c.txt").unwrap().unwrap();
        assert_eq!(rel, PathBuf::from("a/b/c.txt"));
    }

    #[test]
    fn sanitize_skips_curdir_components() {
        let rel = sanitize_entry_path("./a/./b.txt").unwrap().unwrap();
        assert_eq!(rel, PathBuf::from("a/b.txt"));
    }

    #[test]
    fn sanitize_rejects_traversal() {
        for name in ["../escape.txt", "a/../../b", "/etc/passwd"] {
            let err = sanitize_entry_path(name).unwrap_err();
            assert!(
                matches!(err, AppError::BadRequest(_)),
                "{name} not rejected"
            );
        }
    }

    #[test]
    fn sanitize_rejects_backslashes_and_nulls() {
        assert!(matches!(
            sanitize_entry_path("a\\b.txt").unwrap_err(),
            AppError::BadRequest(_)
        ));
        assert!(matches!(
            sanitize_entry_path("a\0b.txt").unwrap_err(),
            AppError::BadRequest(_)
        ));
    }

    #[test]
    fn sanitize_rejects_win32_normalized_traversal() {
        for name in [
            ".. /escape.txt",
            "dir/.. /escape.txt",
            "a./b.txt",
            "CON",
            "dir/NUL.txt",
            "a:b.txt",
        ] {
            assert!(
                sanitize_entry_path(name).is_err(),
                "{name:?} was not rejected"
            );
        }
    }

    #[test]
    fn sanitize_empty_entries_are_skippable() {
        assert!(sanitize_entry_path(".").unwrap().is_none());
        assert!(sanitize_entry_path("").unwrap().is_none());
    }

    #[test]
    fn format_detection() {
        assert_eq!(ArchiveFormat::from_name("a.zip"), Some(ArchiveFormat::Zip));
        assert_eq!(ArchiveFormat::from_name("a.ZIP"), Some(ArchiveFormat::Zip));
        assert_eq!(
            ArchiveFormat::from_name("a.tar.gz"),
            Some(ArchiveFormat::TarGz)
        );
        assert_eq!(
            ArchiveFormat::from_name("a.tgz"),
            Some(ArchiveFormat::TarGz)
        );
        assert_eq!(ArchiveFormat::from_name("a.rar"), None);
        assert_eq!(ArchiveFormat::from_name("a.gz"), None);
    }

    #[test]
    fn strip_extension_variants() {
        assert_eq!(ArchiveFormat::Zip.strip_extension("dir.zip"), "dir");
        assert_eq!(ArchiveFormat::TarGz.strip_extension("dir.tar.gz"), "dir");
        assert_eq!(ArchiveFormat::TarGz.strip_extension("dir.tgz"), "dir");
    }

    #[test]
    fn dedupe_names() {
        let mut used = HashSet::new();
        let mut next = std::collections::HashMap::new();
        assert_eq!(dedupe_entry_name("a.txt", &mut used, &mut next), "a.txt");
        assert_eq!(
            dedupe_entry_name("a.txt", &mut used, &mut next),
            "a (1).txt"
        );
        assert_eq!(
            dedupe_entry_name("a.txt", &mut used, &mut next),
            "a (2).txt"
        );
        assert_eq!(dedupe_entry_name("dir", &mut used, &mut next), "dir");
        assert_eq!(dedupe_entry_name("dir", &mut used, &mut next), "dir (1)");
    }

    #[test]
    fn dedupe_many_duplicates_is_linear() {
        let mut used = HashSet::new();
        let mut next = std::collections::HashMap::new();
        let start = std::time::Instant::now();
        for _ in 0..10_000 {
            let _ = dedupe_entry_name("same.txt", &mut used, &mut next);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
