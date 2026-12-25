use std::collections::HashSet;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use deadpool_sqlite::Pool;
use governor::clock::DefaultClock;
use governor::state::keyed::DashMapStateStore;
use governor::{Quota, RateLimiter};

use crate::config::AppConfig;
use crate::services::cache::DirCache;
use crate::services::search_index::SearchIndexer;
use crate::services::thumbnail::ThumbWorker;
use crate::services::transcoder::HlsTranscoder;
use crate::services::watcher::FsEvent;

/// A cached HLS source: resolved filesystem path plus the canonical
/// root-relative path used to bind signed segment URLs to this source.
#[derive(Debug, Clone)]
pub struct HlsSource {
    pub path: PathBuf,
    pub rel_path: String,
    /// Number of segments in the playlist.
    pub segment_count: u32,
}

pub type HlsSources = moka::future::Cache<String, HlsSource>;

pub type IpRateLimiter = RateLimiter<String, DashMapStateStore<String>, DefaultClock>;

pub fn new_rate_limiter(max_requests: NonZeroU32, window_secs: u64) -> Arc<IpRateLimiter> {
    let period_ms = (window_secs * 1000) / max_requests.get() as u64;
    let period = Duration::from_millis(period_ms.max(1));

    let quota = Quota::with_period(period)
        .expect("Non-zero rate-limit period")
        .allow_burst(max_requests);

    Arc::new(RateLimiter::dashmap(quota))
}

/// Periodically evicts idle per-IP buckets from the keyed rate limiters.
///
/// Runs every 5 minutes. Without this, the key maps grow without bound as
/// new client IPs are seen. Respects the given cancellation token for
/// graceful shutdown.
pub async fn rate_limiter_maintenance(
    limiters: Vec<Arc<IpRateLimiter>>,
    token: tokio_util::sync::CancellationToken,
) {
    let interval_dur = Duration::from_secs(5 * 60);

    loop {
        tokio::select! {
            _ = tokio::time::sleep(interval_dur) => {}
            _ = token.cancelled() => {
                tracing::info!("Rate-limiter maintenance task shutting down");
                return;
            }
        }

        for limiter in &limiters {
            limiter.retain_recent();
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: Pool,
    pub config: Arc<AppConfig>,
    pub setup_guard: Arc<SetupGuard>,
    pub jwt_secret: Arc<[u8]>,
    /// Media URL signing key, rotated whenever credentials are revoked.
    pub media_secret: Arc<RwLock<Arc<[u8]>>>,
    /// Monotonic generation of `media_secret`, used to reject in-flight
    /// requests whose credential was revoked while they were parsing a body.
    pub media_secret_epoch: Arc<AtomicU64>,
    pub canonical_root: Arc<PathBuf>,
    /// Name of the shared folder in users' roots.
    pub shared_name: Arc<str>,
    pub login_limiter: Arc<IpRateLimiter>,
    /// Per-account failed password attempts (independent of the 2FA bucket).
    pub password_limiter: Arc<IpRateLimiter>,
    /// Per-account limiter for TOTP / recovery-code / re-auth attempts.
    pub account_limiter: Arc<IpRateLimiter>,
    /// Timing-attack-safe login failures.
    pub dummy_hash: Arc<str>,
    pub dir_cache: DirCache,
    pub thumb_worker: ThumbWorker,
    pub transcoder: HlsTranscoder,
    pub hls_sources: HlsSources,
    pub search_indexer: SearchIndexer,
    pub api_limiter: Arc<IpRateLimiter>,
    /// Bounds concurrent archive extraction / download work.
    pub archive_semaphore: Arc<tokio::sync::Semaphore>,
    /// Pre-parsed set of blocked upload extensions (parsed once at startup).
    pub blocked_extensions: Arc<HashSet<String>>,
    /// Broadcasts filesystem change events to live (SSE) subscribers.
    pub fs_events: tokio::sync::broadcast::Sender<FsEvent>,
}

impl AppState {
    pub fn media_secret_bytes(&self) -> Arc<[u8]> {
        self.media_secret
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn media_secret_epoch(&self) -> u64 {
        self.media_secret_epoch.load(Ordering::Acquire)
    }
}

/// Rotates the media URL signing key, invalidating every previously minted
/// signed media URL. The in-memory key is replaced first, so revocation takes
/// effect even when persisting fails; that error is returned because a restart
/// would otherwise bring the old key back.
pub async fn rotate_media_secret(state: &AppState) -> Result<(), crate::error::AppError> {
    let secret = crate::db::generate_secret();
    {
        let mut guard = state
            .media_secret
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Arc::from(secret.clone().into_boxed_slice());
    }
    state.media_secret_epoch.fetch_add(1, Ordering::Release);
    crate::db::store_secret(&state.db, "media_secret", secret).await
}

pub struct SetupGuard {
    admin_created: AtomicBool,
    /// Absolute unix timestamp after which first-run setup is closed.
    deadline_secs: i64,
}

impl SetupGuard {
    pub fn new(timeout_minutes: u64) -> Self {
        let deadline_secs =
            chrono::Utc::now().timestamp() + (timeout_minutes as i64).saturating_mul(60);
        Self {
            admin_created: AtomicBool::new(false),
            deadline_secs,
        }
    }

    pub fn from_deadline(deadline_secs: i64) -> Self {
        Self {
            admin_created: AtomicBool::new(false),
            deadline_secs,
        }
    }

    pub fn is_setup_required(&self) -> bool {
        !self.admin_created.load(Ordering::Acquire)
    }

    pub fn is_setup_allowed(&self) -> bool {
        !self.admin_created.load(Ordering::Acquire)
            && chrono::Utc::now().timestamp() < self.deadline_secs
    }

    /// Atomically claims the setup slot so only one request can hash/insert.
    pub fn try_claim(&self) -> bool {
        self.admin_created
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Releases a claim when setup failed before creating an admin.
    pub fn release_claim(&self) {
        self.admin_created.store(false, Ordering::Release);
    }

    pub fn mark_complete(&self) {
        self.admin_created.store(true, Ordering::Release);
    }
}
