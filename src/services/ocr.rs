//! Background OCR: reads the text in images and scanned PDFs into the full-text
//! index, using the external programs `tesseract` and `pdftoppm`.
//!
//! The work list is the index itself. A file of a supported type with no
//! `files_fts` row has not been read yet, so a new or changed file (whose row
//! the indexer drops) is picked up again, and a renamed one keeps its text. A
//! file that yields nothing gets an empty row and is not retried until it
//! changes. One file is processed at a time.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use deadpool_sqlite::Pool;
use rusqlite::params;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::config::AppConfig;
use crate::db;
use crate::error::AppError;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp"];
/// How often the index is checked for unread files.
const POLL_INTERVAL: Duration = Duration::from_secs(60);
const BATCH: u32 = 50;
const MAX_TEXT_BYTES: u64 = 1024 * 1024;
/// Longest edge of a rendered PDF page, which bounds its size on disk and in
/// memory whatever the page dimensions claim.
const PDF_PAGE_PIXELS: &str = "2500";

#[derive(Debug, Clone)]
pub struct OcrWorker {
    db: Pool,
    root: Arc<PathBuf>,
    /// Private scratch directory for the copy being read and rendered pages.
    work_dir: PathBuf,
    languages: String,
    max_file_bytes: u64,
    max_pages: u32,
    timeout: Duration,
    tesseract: OsString,
    pdftoppm: OsString,
}

struct Candidate {
    path: String,
    size: i64,
    modified: String,
    extension: String,
}

/// Normalizes `eng,deu` or `eng+deu` to tesseract's `eng+deu`, or `None` if
/// there is no usable language name.
fn parse_languages(raw: &str) -> Option<String> {
    let names: Vec<&str> = raw
        .split([',', '+'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let valid = |name: &&str| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (!names.is_empty() && names.iter().all(valid)).then(|| names.join("+"))
}

/// Whether the bytes start like the format the extension promises. Tesseract
/// treats any other input as a list of image paths to read, which would let an
/// uploaded file pull in text from files elsewhere on the server.
fn has_expected_magic(head: &[u8], extension: &str) -> bool {
    match extension {
        "pdf" => head.starts_with(b"%PDF-"),
        _ => {
            head.starts_with(b"\x89PNG\r\n\x1a\n")
                || head.starts_with(b"\xff\xd8\xff")
                || head.starts_with(b"II*\0")
                || head.starts_with(b"MM\0*")
                || head.starts_with(b"BM")
                || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
        }
    }
}

/// Caps a child's address space so a hostile file fails in the child instead of
/// taking the server's memory.
#[cfg(target_os = "linux")]
fn limit_memory(cmd: &mut Command) {
    const MAX_BYTES: libc::rlim_t = 2 * 1024 * 1024 * 1024;
    // SAFETY: `setrlimit` is async-signal-safe and only reads its argument.
    unsafe {
        cmd.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: MAX_BYTES,
                rlim_max: MAX_BYTES,
            };
            libc::setrlimit(libc::RLIMIT_AS, &limit);
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn limit_memory(_cmd: &mut Command) {}

/// Runs a tool and returns at most `MAX_TEXT_BYTES` of its stdout. Dropping the
/// future kills the child.
async fn run(mut cmd: Command) -> std::io::Result<Vec<u8>> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("OMP_THREAD_LIMIT", "1")
        .kill_on_drop(true);
    limit_memory(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout.take(MAX_TEXT_BYTES).read_to_end(&mut out).await?;
    }
    if out.len() as u64 == MAX_TEXT_BYTES {
        child.kill().await?;
        return Ok(out);
    }
    if !child.wait().await?.success() {
        return Err(std::io::Error::other("the program reported failure"));
    }
    Ok(out)
}

impl OcrWorker {
    /// `None` when OCR is off or its settings are unusable.
    pub fn from_config(config: &AppConfig, db: Pool, root: Arc<PathBuf>) -> Option<Self> {
        if !config.ocr_enabled {
            return None;
        }
        let Some(languages) = parse_languages(&config.ocr_languages) else {
            tracing::warn!(
                "OCR disabled: invalid ocr_languages {:?}",
                config.ocr_languages
            );
            return None;
        };
        Some(Self {
            db,
            root,
            work_dir: Path::new(&config.cache_dir).join("ocr"),
            languages,
            max_file_bytes: config.ocr_max_file_bytes,
            max_pages: config.ocr_max_pages.max(1),
            timeout: Duration::from_secs(config.ocr_timeout_secs.max(1)),
            tesseract: "tesseract".into(),
            pdftoppm: "pdftoppm".into(),
        })
    }

    /// Replaces the external programs, for tests.
    pub fn with_programs(mut self, tesseract: OsString, pdftoppm: OsString) -> Self {
        self.tesseract = tesseract;
        self.pdftoppm = pdftoppm;
        self
    }

    /// Checks that tesseract runs and has every configured language. Without
    /// this each file would fail and be marked as read.
    async fn tesseract_is_usable(&self) -> bool {
        let output = Command::new(&self.tesseract)
            .arg("--list-langs")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        let Ok(output) = output else {
            tracing::warn!("OCR disabled: tesseract could not be run");
            return false;
        };
        let listed = [output.stdout, output.stderr].concat();
        let listed = String::from_utf8_lossy(&listed);
        for language in self.languages.split('+') {
            if !listed.lines().any(|line| line.trim() == language) {
                tracing::warn!("OCR disabled: tesseract has no language data for {language:?}");
                return false;
            }
        }
        true
    }

    pub async fn run(self, shutdown: CancellationToken) {
        if !self.tesseract_is_usable().await {
            return;
        }
        // Leftovers of a run that was stopped mid-file.
        let _ = tokio::fs::remove_dir_all(&self.work_dir).await;
        tracing::info!(languages = %self.languages, "OCR enabled");
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                result = self.process_pending() => {
                    if let Err(e) = result {
                        tracing::error!("OCR failed: {e}");
                    }
                }
            }
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(POLL_INTERVAL) => {}
            }
        }
    }

    /// Reads every file that has not been read yet. Returns how many.
    pub async fn process_pending(&self) -> Result<usize, AppError> {
        let mut processed = 0;
        loop {
            let batch = self.pending().await?;
            if batch.is_empty() {
                return Ok(processed);
            }
            for candidate in batch {
                let text = match tokio::time::timeout(self.timeout, self.read(&candidate)).await {
                    Ok(Ok(text)) => text,
                    Ok(Err(e)) => {
                        tracing::warn!("OCR could not read {}: {e}", candidate.path);
                        String::new()
                    }
                    Err(_) => {
                        tracing::warn!("OCR timed out on {}", candidate.path);
                        String::new()
                    }
                };
                self.store(candidate, text).await?;
                processed += 1;
            }
        }
    }

    async fn pending(&self) -> Result<Vec<Candidate>, AppError> {
        let max_bytes = i64::try_from(self.max_file_bytes).unwrap_or(i64::MAX);
        db::interact(&self.db, move |conn| {
            let types = IMAGE_EXTENSIONS
                .iter()
                .chain(&["pdf"])
                .map(|e| format!("'{e}'"))
                .collect::<Vec<_>>()
                .join(",");
            let mut stmt = conn.prepare(&format!(
                "SELECT path, size, modified, extension FROM file_index \
                 WHERE is_dir = 0 AND extension IN ({types}) AND size <= ?1 \
                   AND path NOT IN (SELECT path FROM files_fts) \
                 LIMIT {BATCH}"
            ))?;
            let rows = stmt
                .query_map([max_bytes], |row| {
                    Ok(Candidate {
                        path: row.get(0)?,
                        size: row.get(1)?,
                        modified: row.get(2)?,
                        extension: row.get(3)?,
                    })
                })?
                .collect();
            rows
        })
        .await
    }

    /// Saves the text, unless the file changed or was indexed meanwhile.
    async fn store(&self, candidate: Candidate, text: String) -> Result<(), AppError> {
        db::interact(&self.db, move |conn| {
            conn.execute(
                "INSERT INTO files_fts (path, content) SELECT ?1, ?2 \
                 WHERE EXISTS (SELECT 1 FROM file_index \
                               WHERE path = ?1 AND size = ?3 AND modified = ?4) \
                   AND NOT EXISTS (SELECT 1 FROM files_fts WHERE path = ?1)",
                params![candidate.path, text, candidate.size, candidate.modified],
            )?;
            Ok(())
        })
        .await
    }

    async fn read(&self, candidate: &Candidate) -> std::io::Result<String> {
        let source = crate::services::file_ops::safe_resolve(&self.root, &candidate.path)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let job = self.work_dir.join(uuid::Uuid::new_v4().to_string());
        tokio::fs::create_dir_all(&job).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&job, std::fs::Permissions::from_mode(0o700)).await?;
        }
        // Removed on every exit, including when the time limit drops us.
        let _cleanup = RemoveOnDrop(job.clone());
        self.read_in(&job, &source, &candidate.extension).await
    }

    /// Works on a private copy, so the bytes checked are the bytes read.
    async fn read_in(&self, job: &Path, source: &Path, extension: &str) -> std::io::Result<String> {
        let input = job.join(format!("input.{extension}"));
        let file = tokio::fs::File::open(source).await?;
        let mut limited = file.take(self.max_file_bytes);
        let mut copy = tokio::fs::File::create(&input).await?;
        tokio::io::copy(&mut limited, &mut copy).await?;
        tokio::io::AsyncWriteExt::flush(&mut copy).await?;
        drop(copy);

        let mut head = Vec::new();
        tokio::fs::File::open(&input)
            .await?
            .take(16)
            .read_to_end(&mut head)
            .await?;
        if !has_expected_magic(&head, extension) {
            return Err(std::io::Error::other("not a supported image or PDF"));
        }

        if extension != "pdf" {
            return self.tesseract_text(&input).await;
        }

        let mut cmd = Command::new(&self.pdftoppm);
        cmd.args(["-png", "-scale-to", PDF_PAGE_PIXELS, "-f", "1", "-l"])
            .arg(self.max_pages.to_string())
            .arg(&input)
            .arg(job.join("page"));
        run(cmd).await?;

        let mut pages = Vec::new();
        let mut entries = tokio::fs::read_dir(job).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("page") && name.ends_with(".png") {
                pages.push(entry.path());
            }
        }
        // Page numbers are zero-padded, so name order is page order.
        pages.sort();

        let mut text = String::new();
        for page in pages {
            text.push_str(&self.tesseract_text(&page).await?);
            text.push('\n');
            if text.len() as u64 >= MAX_TEXT_BYTES {
                break;
            }
        }
        Ok(text.trim().to_string())
    }

    async fn tesseract_text(&self, image: &Path) -> std::io::Result<String> {
        let mut cmd = Command::new(&self.tesseract);
        cmd.arg(image).args(["stdout", "-l", &self.languages]);
        let out = run(cmd).await?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_normalized_and_validated() {
        assert_eq!(parse_languages("eng"), Some("eng".into()));
        assert_eq!(parse_languages("eng, deu"), Some("eng+deu".into()));
        assert_eq!(parse_languages("chi_sim+eng"), Some("chi_sim+eng".into()));
        assert_eq!(parse_languages(""), None);
        assert_eq!(parse_languages("../eng"), None);
    }

    #[test]
    fn a_list_of_paths_is_not_accepted_as_an_image() {
        assert!(!has_expected_magic(b"/etc/passwd\n", "png"));
        assert!(!has_expected_magic(b"\x89PNG\r\n\x1a\n", "pdf"));
        assert!(has_expected_magic(b"%PDF-1.7", "pdf"));
        assert!(has_expected_magic(b"RIFF\0\0\0\0WEBPVP8 ", "webp"));
    }
}
