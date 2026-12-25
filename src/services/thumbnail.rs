use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;

use crate::services::transcoder::{ffmpeg_path, INPUT_RESTRICTIONS};

const HASH_PREFIX_LEN: usize = 24;

// Decode limits guard against decompression bombs (tiny files that expand to
// enormous pixel buffers).
const MAX_SOURCE_DIMENSION: u32 = 16_384;
const MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Time for probing and grabbing one video frame. Kept below the request
/// timeout so a slow file is answered with an error rather than cut off.
const VIDEO_TIMEOUT: Duration = Duration::from_secs(20);
/// How far into a video the frame is taken; the first frames are often black.
const VIDEO_SEEK_FRACTION: f64 = 0.1;

#[async_trait::async_trait]
pub trait ThumbnailGenerator: Send + Sync {
    /// Generates (or reuses) a thumbnail whose longest edge is at most
    /// `max_dim` pixels.
    async fn get_or_generate(&self, source: &Path, max_dim: u32)
        -> Result<PathBuf, ThumbnailError>;
}

#[derive(Clone)]
pub struct ThumbWorker {
    semaphore: Arc<Semaphore>,
    cache_dir: Arc<PathBuf>,
    max_dimension: u32,
}

impl ThumbWorker {
    pub fn new(max_concurrent: usize, cache_dir: PathBuf, max_dimension: u32) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            cache_dir: Arc::new(cache_dir),
            max_dimension,
        }
    }

    /// Returns the cache directory path (for cleanup tasks).
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    async fn cache_key(&self, source: &Path) -> Result<String, ThumbnailError> {
        let meta = tokio::fs::metadata(source)
            .await
            .map_err(|_| ThumbnailError::SourceNotFound)?;

        let mtime = meta
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let mut hasher = blake3::Hasher::new();
        hasher.update(source.to_string_lossy().as_bytes());
        hasher.update(&meta.len().to_le_bytes());
        hasher.update(&mtime.to_le_bytes());

        Ok(hasher.finalize().to_hex()[..HASH_PREFIX_LEN].to_string())
    }
}

#[async_trait::async_trait]
impl ThumbnailGenerator for ThumbWorker {
    async fn get_or_generate(
        &self,
        source: &Path,
        max_dim: u32,
    ) -> Result<PathBuf, ThumbnailError> {
        let max_dim = max_dim.clamp(1, self.max_dimension);
        let cache_key = self.cache_key(source).await?;
        let cached_path = self.cache_dir.join(format!("{cache_key}_{max_dim}.jpg"));

        if tokio::fs::try_exists(&cached_path).await.unwrap_or(false) {
            return Ok(cached_path);
        }

        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| ThumbnailError::Unavailable)?;

        // Double-check after acquiring permit
        if tokio::fs::try_exists(&cached_path).await.unwrap_or(false) {
            return Ok(cached_path);
        }

        if is_video(source) {
            let jpeg = tokio::time::timeout(VIDEO_TIMEOUT, grab_video_frame(source, max_dim))
                .await
                .map_err(|_| ThumbnailError::GenerationFailed)??;
            let out_path = cached_path.clone();
            tokio::task::spawn_blocking(move || write_thumbnail(&out_path, &jpeg))
                .await
                .map_err(|_| ThumbnailError::GenerationFailed)??;
            return Ok(cached_path);
        }

        let source = source.to_path_buf();
        let out_path = cached_path.clone();

        tokio::task::spawn_blocking(move || -> Result<(), ThumbnailError> {
            validate_png_palette(&source)?;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                generate_image_thumbnail(&source, &out_path, max_dim)
            }));
            match result {
                Ok(r) => r,
                Err(_) => Err(ThumbnailError::GenerationFailed),
            }
        })
        .await
        .map_err(|_| ThumbnailError::GenerationFailed)??;

        Ok(cached_path)
    }
}

/// Rejects PNG palettes whose PLTE length is not a multiple of three before
/// the image decoder expands them.
fn validate_png_palette(source: &Path) -> Result<(), ThumbnailError> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(source).map_err(|_| ThumbnailError::GenerationFailed)?;
    let mut sig = [0u8; 8];
    file.read_exact(&mut sig)
        .map_err(|_| ThumbnailError::GenerationFailed)?;
    if sig != [137, 80, 78, 71, 13, 10, 26, 10] {
        return Ok(());
    }
    loop {
        let mut hdr = [0u8; 8];
        if file.read_exact(&mut hdr).is_err() {
            return Ok(());
        }
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let ctype = &hdr[4..8];
        if ctype == b"PLTE" && len % 3 != 0 {
            return Err(ThumbnailError::GenerationFailed);
        }
        if ctype == b"IEND" {
            return Ok(());
        }
        file.seek(SeekFrom::Current(i64::from(len) + 4))
            .map_err(|_| ThumbnailError::GenerationFailed)?;
    }
}

fn generate_image_thumbnail(
    source: &Path,
    output: &Path,
    max_dim: u32,
) -> Result<(), ThumbnailError> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);

    let mut reader = image::ImageReader::open(source)
        .map_err(|_| ThumbnailError::GenerationFailed)?
        .with_guessed_format()
        .map_err(|_| ThumbnailError::GenerationFailed)?;
    reader.limits(limits);

    let img = reader
        .decode()
        .map_err(|_| ThumbnailError::GenerationFailed)?;
    let thumb = img.thumbnail(max_dim, max_dim);

    let mut buf = Cursor::new(Vec::new());
    thumb
        .write_to(&mut buf, image::ImageFormat::Jpeg)
        .map_err(|_| ThumbnailError::GenerationFailed)?;

    write_thumbnail(output, &buf.into_inner())
}

fn write_thumbnail(output: &Path, jpeg: &[u8]) -> Result<(), ThumbnailError> {
    let parent = output.parent().ok_or(ThumbnailError::GenerationFailed)?;
    std::fs::create_dir_all(parent).ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }

    // Write to a temp file, then rename: concurrent readers never see a
    // truncated thumbnail.
    let tmp_name = format!(".rustyfile_tmp_{}", uuid::Uuid::new_v4().as_hyphenated());
    let tmp_path = parent.join(tmp_name);
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp_path)
            .map_err(|_| ThumbnailError::GenerationFailed)?;
        file.write_all(jpeg)
            .map_err(|_| ThumbnailError::GenerationFailed)?;
        file.sync_all().ok();
    }
    if std::fs::rename(&tmp_path, output).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(ThumbnailError::GenerationFailed);
    }

    Ok(())
}

fn is_video(source: &Path) -> bool {
    mime_guess::from_path(source)
        .first()
        .is_some_and(|mime| mime.type_() == mime_guess::mime::VIDEO)
}

/// Runs a media tool and returns what it wrote to stdout. The child is killed
/// if this future is dropped, which is how the time limit stops it.
async fn run_media_tool(mut cmd: tokio::process::Command) -> Result<Vec<u8>, ThumbnailError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = cmd.output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ThumbnailError::Unavailable
        } else {
            ThumbnailError::GenerationFailed
        }
    })?;
    if !output.status.success() {
        return Err(ThumbnailError::GenerationFailed);
    }
    Ok(output.stdout)
}

/// Duration in seconds, or `None` when the container does not state one.
async fn probe_duration(source: &Path) -> Result<Option<f64>, ThumbnailError> {
    let mut cmd = tokio::process::Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ])
    .args(INPUT_RESTRICTIONS)
    .arg(ffmpeg_path(source).as_os_str());
    let stdout = run_media_tool(cmd).await?;
    Ok(String::from_utf8_lossy(&stdout)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|d| d.is_finite() && *d > 0.0))
}

/// One JPEG frame from `source`, scaled down to fit `max_dim`.
async fn grab_video_frame(source: &Path, max_dim: u32) -> Result<Vec<u8>, ThumbnailError> {
    let seek = probe_duration(source)
        .await?
        .map_or(0.0, |d| d * VIDEO_SEEK_FRACTION);
    let scale = format!(
        "scale='min({max_dim},iw)':'min({max_dim},ih)':force_original_aspect_ratio=decrease"
    );
    // A very short clip may have no frame after the seek point.
    let mut positions = vec![seek];
    if seek > 0.0 {
        positions.push(0.0);
    }
    for position in positions {
        let mut cmd = tokio::process::Command::new("ffmpeg");
        cmd.args(["-v", "error", "-ss", &format!("{position:.3}")])
            .args(INPUT_RESTRICTIONS)
            .arg("-i")
            .arg(ffmpeg_path(source).as_os_str())
            // `V` skips cover art, which is stored as a video stream.
            .args(["-map", "0:V:0", "-frames:v", "1", "-vf", &scale])
            .args([
                "-pix_fmt",
                "yuvj420p",
                "-c:v",
                "mjpeg",
                "-f",
                "image2pipe",
                "pipe:1",
            ]);
        match run_media_tool(cmd).await {
            Ok(jpeg) if !jpeg.is_empty() => return Ok(jpeg),
            Err(ThumbnailError::Unavailable) => return Err(ThumbnailError::Unavailable),
            _ => {}
        }
    }
    Err(ThumbnailError::GenerationFailed)
}

/// Periodically cleans up stale thumbnail cache files.
///
/// Runs every 2 hours. Removes `.jpg` files in `thumb_dir` that are older than
/// 7 days. Respects the given cancellation token for graceful shutdown.
pub async fn cleanup_thumbnails(thumb_dir: PathBuf, token: tokio_util::sync::CancellationToken) {
    use std::time::{Duration, SystemTime};
    use tokio::fs;

    let interval_dur = Duration::from_secs(2 * 60 * 60);
    let max_age = Duration::from_secs(7 * 24 * 60 * 60);

    loop {
        tokio::select! {
            _ = tokio::time::sleep(interval_dur) => {}
            _ = token.cancelled() => {
                tracing::info!("Thumbnail cleanup task shutting down");
                return;
            }
        }

        tracing::debug!("Running thumbnail cleanup");
        let now = SystemTime::now();
        let mut removed = 0u32;

        let Ok(mut entries) = fs::read_dir(&thumb_dir).await else {
            continue;
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }

            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if now.duration_since(modified).unwrap_or_default() > max_age {
                if let Err(e) = fs::remove_file(&path).await {
                    tracing::warn!("Failed to remove stale thumbnail {}: {e}", path.display());
                } else {
                    removed += 1;
                }
            }
        }

        if removed > 0 {
            tracing::info!(removed, "Thumbnail cleanup complete");
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ThumbnailError {
    #[error("Source file not found")]
    SourceNotFound,
    #[error("Thumbnail generation failed")]
    GenerationFailed,
    #[error("Thumbnail service unavailable")]
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_png_palette_rejects_malformed_plte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.png");
        let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10];
        bytes.extend_from_slice(&4u32.to_be_bytes());
        bytes.extend_from_slice(b"PLTE");
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(&0u32.to_be_bytes());
        std::fs::write(&path, bytes).unwrap();
        assert!(matches!(
            validate_png_palette(&path),
            Err(ThumbnailError::GenerationFailed)
        ));
    }
}
