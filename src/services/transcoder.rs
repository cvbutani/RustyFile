use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::Semaphore;

const HASH_PREFIX_LEN: usize = 24;
/// Upper bound on a playable duration (24 hours) so a crafted container
/// duration cannot force a multi-gigabyte playlist allocation.
const MAX_PLAYLIST_DURATION_SECS: f64 = 24.0 * 60.0 * 60.0;
const PROBE_TIMEOUT_SECS: u64 = 30;
const SEGMENT_TIMEOUT_SECS: u64 = 120;
/// Container demuxers ffmpeg may use on user files. Playlist and manifest
/// demuxers (`hls`, `concat`, `dash`, ...) are left out on purpose: they open
/// other files named inside the input, which would escape the storage root.
const ALLOWED_DEMUXERS: &str = "mov,matroska,avi,mpegts,mpeg,flv,asf,ogg,wav,mp3,aac,flac";
/// Options that must precede every user-supplied ffmpeg/ffprobe input.
const INPUT_RESTRICTIONS: [&str; 4] = [
    "-format_whitelist",
    ALLOWED_DEMUXERS,
    "-protocol_whitelist",
    "file",
];

/// The source path in a form ffmpeg understands: canonical Windows paths carry
/// a `\\?\` verbatim prefix that it cannot open.
fn ffmpeg_path(source: &Path) -> std::borrow::Cow<'_, Path> {
    if cfg!(windows) {
        if let Some(path) = source.to_str() {
            if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}")).into();
            }
            if let Some(plain) = path.strip_prefix(r"\\?\") {
                return Path::new(plain).into();
            }
        }
    }
    source.into()
}

async fn run_with_timeout(
    mut cmd: tokio::process::Command,
    secs: u64,
) -> Result<std::process::Output, TranscodeError> {
    cmd.kill_on_drop(true);
    // `spawn` inherits the parent's streams unless told otherwise, which would
    // leave the captured output empty.
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            TranscodeError::FfmpegNotFound
        } else {
            TranscodeError::IoError
        }
    })?;
    match tokio::time::timeout(
        std::time::Duration::from_secs(secs),
        child.wait_with_output(),
    )
    .await
    {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(_)) => Err(TranscodeError::IoError),
        Err(_) => Err(TranscodeError::ProbeFailed),
    }
}

#[async_trait::async_trait]
pub trait VideoTranscoder: Send + Sync {
    fn source_key(&self, source: &Path) -> Result<String, TranscodeError>;
    async fn playlist(&self, source: &Path, source_key: &str) -> Result<String, TranscodeError>;
    async fn segment(
        &self,
        source: &Path,
        source_key: &str,
        segment_index: u32,
    ) -> Result<PathBuf, TranscodeError>;
}
#[derive(Clone)]
pub struct HlsTranscoder {
    segment_dir: Arc<PathBuf>,
    semaphore: Arc<Semaphore>,
    segment_duration: u32,
    segment_locks: Arc<dashmap::DashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl HlsTranscoder {
    pub fn new(segment_dir: PathBuf, max_concurrent: usize, segment_duration: u32) -> Self {
        Self {
            segment_dir: Arc::new(segment_dir),
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            segment_duration,
            segment_locks: Arc::new(dashmap::DashMap::new()),
        }
    }

    /// Returns the segment directory path (for cleanup tasks).
    pub fn segment_dir(&self) -> &Path {
        &self.segment_dir
    }

    pub async fn probe_duration(&self, source: &Path) -> Result<f64, TranscodeError> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| TranscodeError::Unavailable)?;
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
        let output = run_with_timeout(cmd, PROBE_TIMEOUT_SECS).await?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::error!(
                "ffprobe failed: {}",
                stderr.chars().take(512).collect::<String>()
            );
            return Err(TranscodeError::ProbeFailed);
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let duration: f64 = stdout
            .trim()
            .parse()
            .map_err(|_| TranscodeError::ProbeFailed)?;

        Ok(duration)
    }
}

#[async_trait::async_trait]
impl VideoTranscoder for HlsTranscoder {
    fn source_key(&self, source: &Path) -> Result<String, TranscodeError> {
        let meta = std::fs::metadata(source).map_err(|_| TranscodeError::IoError)?;

        let mtime = meta
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let mut hasher = blake3::Hasher::new();
        hasher.update(source.to_string_lossy().as_bytes());
        hasher.update(&mtime.to_le_bytes());

        Ok(hasher.finalize().to_hex()[..HASH_PREFIX_LEN].to_string())
    }

    async fn playlist(&self, source: &Path, source_key: &str) -> Result<String, TranscodeError> {
        let duration = self.probe_duration(source).await?;
        let seg_dur = self.segment_duration as f64;
        if seg_dur <= 0.0
            || !duration.is_finite()
            || duration <= 0.0
            || duration > MAX_PLAYLIST_DURATION_SECS
        {
            return Err(TranscodeError::ProbeFailed);
        }
        let segment_count = ((duration / seg_dur).ceil() as u32)
            .max(1)
            .min((MAX_PLAYLIST_DURATION_SECS / seg_dur).ceil() as u32);

        let mut m3u8 = String::new();
        m3u8.push_str("#EXTM3U\n");
        m3u8.push_str("#EXT-X-VERSION:3\n");
        let _ = writeln!(m3u8, "#EXT-X-TARGETDURATION:{}", self.segment_duration);
        m3u8.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
        m3u8.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");

        for i in 0..segment_count {
            let remaining = duration - (i as f64 * seg_dur);
            let actual_dur = if remaining < seg_dur {
                remaining
            } else {
                seg_dur
            };
            let _ = writeln!(m3u8, "#EXTINF:{actual_dur:.3},");
            let _ = writeln!(m3u8, "/api/hls/segment/{source_key}/{i}.ts");
        }

        m3u8.push_str("#EXT-X-ENDLIST\n");

        Ok(m3u8)
    }

    async fn segment(
        &self,
        source: &Path,
        source_key: &str,
        segment_index: u32,
    ) -> Result<PathBuf, TranscodeError> {
        let key_dir = self.segment_dir.join(source_key);
        let segment_path = key_dir.join(format!("{segment_index}.ts"));

        // Fast path: already cached (only complete files are renamed here).
        if segment_path.exists() {
            return Ok(segment_path);
        }

        let lock_key = format!("{source_key}:{segment_index}");
        let seg_lock = self
            .segment_locks
            .entry(lock_key.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _seg_guard = seg_lock.lock().await;
        if segment_path.exists() {
            return Ok(segment_path);
        }

        let result = async {
            let _permit = self
                .semaphore
                .acquire()
                .await
                .map_err(|_| TranscodeError::Unavailable)?;
            if segment_path.exists() {
                return Ok(segment_path.clone());
            }
            tokio::fs::create_dir_all(&key_dir)
                .await
                .map_err(|_| TranscodeError::IoError)?;

            let start_time = segment_index as f64 * self.segment_duration as f64;
            let tmp_path =
                key_dir.join(format!(".{segment_index}.{}.tmp.ts", uuid::Uuid::new_v4()));
            let mut cmd = tokio::process::Command::new("ffmpeg");
            cmd.args(["-y", "-ss", &format!("{start_time}")])
                .args(INPUT_RESTRICTIONS)
                .arg("-i")
                .arg(ffmpeg_path(source).as_os_str())
                .args([
                    "-t",
                    &format!("{}", self.segment_duration),
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-crf",
                    "23",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "128k",
                    "-f",
                    "mpegts",
                ])
                .arg(&tmp_path);
            let output = match run_with_timeout(cmd, SEGMENT_TIMEOUT_SECS).await {
                Ok(output) => output,
                Err(e) => {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(e);
                }
            };
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                tracing::error!(
                    "ffmpeg transcode failed: {}",
                    stderr.chars().take(512).collect::<String>()
                );
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(TranscodeError::TranscodeFailed);
            }
            if tokio::fs::rename(&tmp_path, &segment_path).await.is_err() {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(TranscodeError::IoError);
            }
            Ok(segment_path.clone())
        }
        .await;
        self.segment_locks.remove(&lock_key);
        result
    }
}

/// Periodically cleans up stale HLS segment directories.
///
/// Runs every 30 minutes. Removes subdirectories of `hls_dir` where all files
/// are older than 2 hours. Respects the given cancellation token for graceful
/// shutdown.
pub async fn cleanup_hls_segments(hls_dir: PathBuf, token: tokio_util::sync::CancellationToken) {
    use std::time::Duration;
    use tokio::fs;

    let interval_dur = Duration::from_secs(30 * 60);
    let max_age = Duration::from_secs(2 * 60 * 60);

    loop {
        tokio::select! {
            _ = tokio::time::sleep(interval_dur) => {}
            _ = token.cancelled() => {
                tracing::info!("HLS cleanup task shutting down");
                return;
            }
        }

        tracing::debug!("Running HLS segment cleanup");
        let mut removed = 0u32;

        let Ok(mut entries) = fs::read_dir(&hls_dir).await else {
            continue;
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Ok(ft) = entry.file_type().await else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }

            // Check if all files in this subdirectory are older than max_age.
            let Ok(all_stale) = check_dir_all_stale(&path, max_age).await else {
                continue;
            };

            if all_stale {
                if let Err(e) = fs::remove_dir_all(&path).await {
                    tracing::warn!("Failed to remove stale HLS dir {}: {e}", path.display());
                } else {
                    removed += 1;
                }
            }
        }

        if removed > 0 {
            tracing::info!(removed, "HLS segment cleanup complete");
        }
    }
}

async fn check_dir_all_stale(dir: &Path, max_age: std::time::Duration) -> std::io::Result<bool> {
    use std::time::SystemTime;
    use tokio::fs;

    let now = SystemTime::now();
    let mut entries = fs::read_dir(dir).await?;

    while let Some(entry) = entries.next_entry().await? {
        let meta = entry.metadata().await?;
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if now.duration_since(modified).unwrap_or_default() < max_age {
            return Ok(false);
        }
    }

    // All files are older than max_age, or directory is empty — consider stale.
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_with_timeout_kills_slow_commands() {
        #[cfg(windows)]
        let cmd = {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/C", "ping -n 5 127.0.0.1 >NUL"]);
            c
        };
        #[cfg(not(windows))]
        let cmd = {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", "sleep 5"]);
            c
        };
        let start = std::time::Instant::now();
        let res = run_with_timeout(cmd, 0).await;
        assert!(matches!(res, Err(TranscodeError::ProbeFailed)));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TranscodeError {
    #[error("ffmpeg not found")]
    FfmpegNotFound,
    #[error("ffprobe failed")]
    ProbeFailed,
    #[error("transcode failed")]
    TranscodeFailed,
    #[error("IO error")]
    IoError,
    #[error("transcoder unavailable")]
    Unavailable,
}
