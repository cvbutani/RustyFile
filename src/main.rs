use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::signal;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use rustydrive::api;
use rustydrive::config::{self, AppConfig, CliCommand};
use rustydrive::db;
use rustydrive::services::backup;
use rustydrive::services::search_index::SearchIndex;
use rustydrive::state::{AppState, SetupGuard};

/// Login attempts allowed per IP within the window.
const LOGIN_LIMITER_BURST: u32 = 10;
const LOGIN_LIMITER_WINDOW_SECS: u64 = 15 * 60;
/// Attempts against one username across all clients. Deliberately far above
/// the per-client limit, so a single client cannot lock the owner out.
const PASSWORD_LIMITER_BURST: u32 = 100;

/// Fallback API rate limit when the configured value is zero.
const API_LIMITER_FALLBACK: u32 = 60;
const API_LIMITER_WINDOW_SECS: u64 = 60;

const DIR_CACHE_CAPACITY: u64 = 1000;
const DIR_CACHE_TTL_SECS: u64 = 30;

/// Max concurrent thumbnail generations.
const THUMB_WORKER_CONCURRENCY: usize = 4;
/// Max thumbnail dimension in pixels.
const THUMB_MAX_DIMENSION: u32 = 512;

/// Max concurrent ffmpeg transcodes.
const TRANSCODER_CONCURRENCY: usize = 2;
/// HLS segment duration in seconds.
const TRANSCODER_SEGMENT_SECS: u32 = 10;

const HLS_SOURCES_CAPACITY: u64 = 1000;
/// HLS source mappings expire after this much idle time.
const HLS_SOURCES_TIME_TO_IDLE_SECS: u64 = 2 * 60 * 60;

/// Max concurrent archive downloads/extractions.
const ARCHIVE_CONCURRENCY: usize = 2;

/// Per-account attempt burst/window for TOTP and credential re-verification.
const ACCOUNT_LIMITER_BURST: u32 = 10;
const ACCOUNT_LIMITER_WINDOW_SECS: u64 = 15 * 60;

/// Creates a directory and restricts it to the service user on Unix.
async fn create_restricted_dir(path: &std::path::Path) -> std::io::Result<()> {
    tokio::fs::create_dir_all(path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await?;
    }
    Ok(())
}

/// The filesystem watcher keeps the index fresh in real time; the periodic
/// full reindex is a safety net for events missed under load.
const FULL_REINDEX_INTERVAL_SECS: u64 = 6 * 60 * 60;

/// Thumbnail location; `/api/system/stats` measures the same directory.
fn thumb_cache_dir(config: &AppConfig) -> PathBuf {
    PathBuf::from(&config.cache_dir).join("thumbs")
}

fn hls_cache_dir(config: &AppConfig) -> PathBuf {
    PathBuf::from(&config.cache_dir).join("hls")
}

fn main() -> anyhow::Result<()> {
    if let Some(code) = rustydrive::services::extract::maybe_run_pdf_worker() {
        std::process::exit(code);
    }
    // Before the runtime: changing the environment needs a single thread.
    config::apply_legacy_env();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let (config, command) = AppConfig::load()?;
    init_logging(&config);

    if let Some(CliCommand::Restore { snapshot }) = command {
        return restore(&config, &snapshot);
    }

    tracing::info!("Starting RustyDrive v{}", env!("CARGO_PKG_VERSION"));
    config.log_security_warnings();

    tokio::fs::create_dir_all(&config.root).await?;
    create_restricted_dir(std::path::Path::new(&config.data_dir)).await?;
    create_restricted_dir(std::path::Path::new(&config.cache_dir)).await?;
    let tus_upload_dir = std::path::PathBuf::from(&config.cache_dir).join("uploads");
    create_restricted_dir(&tus_upload_dir).await?;
    let trash_dir = std::path::PathBuf::from(&config.data_dir).join("trash");
    create_restricted_dir(&trash_dir).await?;
    tracing::info!(root = %config.root, data_dir = %config.data_dir, cache_dir = %config.cache_dir, "Directories ensured");

    let cleanup_root = config.root.clone();
    tokio::spawn(async move {
        cleanup_orphan_temp_files(&cleanup_root).await;
    });

    // Held until exit, so `restore` cannot swap the database underneath us.
    let _data_lock = backup::lock_data_dir(std::path::Path::new(&config.data_dir))?;

    let pool = db::create_pool(&config)?;
    db::run_migrations(&pool).await?;
    db::restrict_database_files(&config.db_path());

    let setup_deadline =
        db::get_or_create_setup_deadline(&pool, config.setup_timeout_minutes).await?;
    let setup_guard = Arc::new(SetupGuard::from_deadline(setup_deadline));
    let admin_exists = db::user_repo::admin_exists(&pool).await?;
    if admin_exists {
        setup_guard.mark_complete();
        tracing::info!("Admin account found — setup already complete");
    } else if setup_guard.is_setup_allowed() {
        tracing::warn!(
            "No admin account found — setup wizard available for {} minutes",
            config.setup_timeout_minutes
        );
    } else {
        tracing::warn!("No admin account found and the persisted setup window has expired");
    }

    let jwt_secret = db::get_or_create_jwt_secret(&pool).await?;
    let media_secret = db::get_or_create_media_secret(&pool).await?;

    // Avoid per-request syscalls.
    let canonical_root = Arc::new(
        std::path::PathBuf::from(&config.root)
            .canonicalize()
            .expect("Root directory must exist and be accessible"),
    );
    tracing::info!(canonical_root = %canonical_root.display(), "Root path canonicalized");
    ensure_outside_root(&canonical_root, &config.data_dir, "data_dir")?;
    ensure_outside_root(&canonical_root, &config.cache_dir, "cache_dir")?;

    let shared_name =
        rustydrive::services::access::ensure_shared_folder(&pool, &canonical_root).await?;
    rustydrive::services::access::ensure_home_folders(&pool, &canonical_root).await?;

    let login_limiter = rustydrive::state::new_rate_limiter(
        std::num::NonZeroU32::new(LOGIN_LIMITER_BURST).unwrap(),
        LOGIN_LIMITER_WINDOW_SECS,
    );
    let password_limiter = rustydrive::state::new_rate_limiter(
        std::num::NonZeroU32::new(PASSWORD_LIMITER_BURST).unwrap(),
        LOGIN_LIMITER_WINDOW_SECS,
    );
    let account_limiter = rustydrive::state::new_rate_limiter(
        std::num::NonZeroU32::new(ACCOUNT_LIMITER_BURST).unwrap(),
        ACCOUNT_LIMITER_WINDOW_SECS,
    );

    // Constant-time login failure (timing-attack mitigation).
    let dummy_hash: Arc<str> = {
        use argon2::password_hash::SaltString;
        use argon2::PasswordHasher;
        let salt = SaltString::generate(&mut rand::rngs::OsRng);
        argon2::Argon2::default()
            .hash_password(b"rustyfile_dummy_timing_password", &salt)
            .expect("Failed to hash dummy password")
            .to_string()
            .into()
    };

    // Parse blocked upload extensions once at startup.
    let blocked_extensions: Arc<HashSet<String>> = Arc::new(
        config
            .blocked_upload_extensions
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
    );

    let dir_cache =
        rustydrive::services::cache::DirCache::new(DIR_CACHE_CAPACITY, DIR_CACHE_TTL_SECS);

    let thumb_cache_dir = thumb_cache_dir(&config);
    create_restricted_dir(&thumb_cache_dir).await?;
    let thumb_worker = rustydrive::services::thumbnail::ThumbWorker::new(
        THUMB_WORKER_CONCURRENCY,
        thumb_cache_dir,
        THUMB_MAX_DIMENSION,
    );

    let hls_dir = hls_cache_dir(&config);
    create_restricted_dir(&hls_dir).await?;
    let transcoder = rustydrive::services::transcoder::HlsTranscoder::new(
        hls_dir,
        TRANSCODER_CONCURRENCY,
        TRANSCODER_SEGMENT_SECS,
    );
    let hls_sources: moka::future::Cache<String, rustydrive::state::HlsSource> =
        moka::future::Cache::builder()
            .max_capacity(HLS_SOURCES_CAPACITY)
            .time_to_idle(std::time::Duration::from_secs(
                HLS_SOURCES_TIME_TO_IDLE_SECS,
            ))
            .build();

    let api_limiter = rustydrive::state::new_rate_limiter(
        std::num::NonZeroU32::new(config.api_rate_limit)
            .unwrap_or(std::num::NonZeroU32::new(API_LIMITER_FALLBACK).unwrap()),
        API_LIMITER_WINDOW_SECS,
    );

    let search_indexer = rustydrive::services::search_index::SearchIndexer::new(
        pool.clone(),
        canonical_root.clone(),
    );

    let (fs_events, _) =
        tokio::sync::broadcast::channel(rustydrive::services::watcher::FS_EVENTS_CAPACITY);

    let config = Arc::new(config);

    let state = AppState {
        db: pool,
        config: config.clone(),
        setup_guard,
        jwt_secret: jwt_secret.into(),
        media_secret: Arc::new(std::sync::RwLock::new(Arc::from(
            media_secret.into_boxed_slice(),
        ))),
        media_secret_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        canonical_root,
        shared_name,
        login_limiter,
        password_limiter,
        account_limiter,
        dummy_hash,
        dir_cache,
        thumb_worker,
        transcoder,
        hls_sources,
        search_indexer,
        api_limiter,
        archive_semaphore: Arc::new(tokio::sync::Semaphore::new(ARCHIVE_CONCURRENCY)),
        blocked_extensions,
        fs_events,
    };

    // ── Graceful shutdown token ───────────────────────────────────────────────
    let shutdown_token = CancellationToken::new();

    // Full reindex at startup (the interval's first tick fires immediately),
    // then periodically as a safety net for missed watcher events.
    {
        let indexer = state.search_indexer.clone();
        let token = shutdown_token.clone();
        tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(std::time::Duration::from_secs(FULL_REINDEX_INTERVAL_SECS));
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        tracing::info!("Search reindex task shutting down");
                        break;
                    }
                    _ = interval.tick() => {
                        if let Err(e) = indexer.full_reindex().await {
                            tracing::error!("Search index build failed: {e:#}");
                        }
                    }
                }
            }
        });
    }

    // Debounced filesystem watcher: cache invalidation, search indexing, and
    // live SSE events.
    rustydrive::services::watcher::spawn(&state, shutdown_token.clone());

    // ── Background cleanup tasks ──────────────────────────────────────────────
    api::tus::spawn_cleanup_task(
        state.db.clone(),
        state.config.cache_dir.clone(),
        shutdown_token.clone(),
    );

    // Scheduled database snapshots.
    tokio::spawn(backup::run_schedule(
        state.config.clone(),
        shutdown_token.clone(),
    ));

    // OCR, when enabled.
    if let Some(worker) = rustydrive::services::ocr::OcrWorker::from_config(
        &state.config,
        state.db.clone(),
        state.canonical_root.clone(),
    ) {
        tokio::spawn(worker.run(shutdown_token.clone()));
    }

    // Delta-sync change journal retention.
    rustydrive::services::change_log::spawn_cleanup_task(
        state.db.clone(),
        state.config.changes_retention_days,
        shutdown_token.clone(),
    );

    // Trash retention.
    rustydrive::services::trash::spawn_cleanup_task(
        state.db.clone(),
        state.config.data_dir.clone(),
        state.canonical_root.clone(),
        state.config.trash_retention_days,
        shutdown_token.clone(),
    );

    // Activity log retention.
    rustydrive::services::activity::spawn_cleanup_task(
        state.db.clone(),
        state.config.activity_retention_days,
        shutdown_token.clone(),
    );

    // Version history retention.
    rustydrive::services::versions::spawn_cleanup_task(
        state.db.clone(),
        state.config.data_dir.clone(),
        state.config.max_versions_per_file,
        state.config.version_retention_days,
        shutdown_token.clone(),
    );

    // HLS segment cleanup (every 30 min, removes dirs older than 2h).
    {
        let hls_dir = state.transcoder.segment_dir().to_path_buf();
        let token = shutdown_token.clone();
        tokio::spawn(rustydrive::services::transcoder::cleanup_hls_segments(
            hls_dir, token,
        ));
    }

    // Thumbnail cleanup (every 2h, removes files older than 7 days).
    {
        let thumb_dir = state.thumb_worker.cache_dir().to_path_buf();
        let token = shutdown_token.clone();
        tokio::spawn(rustydrive::services::thumbnail::cleanup_thumbnails(
            thumb_dir, token,
        ));
    }

    // Rate-limiter key eviction (every 5 min, drops idle per-IP buckets).
    {
        let limiters = vec![
            state.login_limiter.clone(),
            state.password_limiter.clone(),
            state.account_limiter.clone(),
            state.api_limiter.clone(),
        ];
        let token = shutdown_token.clone();
        tokio::spawn(rustydrive::state::rate_limiter_maintenance(limiters, token));
    }

    let app = api::build_router(state);

    let addr = format!("{}:{}", config.host, config.port);
    let listener = TcpListener::bind(&addr).await?;
    tracing::info!("Listening on http://{addr}");

    tokio::spawn(shutdown_signal(shutdown_token.clone()));
    rustydrive::server::serve(
        listener,
        app,
        shutdown_token,
        rustydrive::server::HEADER_READ_TIMEOUT,
    )
    .await?;

    tracing::info!("Server shut down gracefully");
    Ok(())
}

fn restore(config: &AppConfig, snapshot: &str) -> anyhow::Result<()> {
    let restored = backup::restore(config, snapshot)?;
    println!("Restored the database from {}", restored.from.display());
    if let Some(previous) = restored.previous {
        println!("The replaced database is at {}", previous.display());
    }
    println!(
        "Web sessions were signed out. API tokens and passwords are those of the snapshot: \
         revoke again any token revoked since then."
    );
    Ok(())
}

fn init_logging(config: &AppConfig) {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&config.log_level));

    match config.log_format.as_str() {
        "json" => {
            tracing_subscriber::fmt()
                .with_env_filter(env_filter)
                .json()
                .init();
        }
        _ => {
            tracing_subscriber::fmt().with_env_filter(env_filter).init();
        }
    }
}

/// The data and cache directories hold the signing secrets and other users'
/// deleted files: served from inside the root they could be downloaded.
fn ensure_outside_root(root: &std::path::Path, dir: &str, name: &str) -> anyhow::Result<()> {
    let resolved = std::path::Path::new(dir).canonicalize()?;
    anyhow::ensure!(
        !resolved.starts_with(root),
        "{name} ({}) must not be inside the served root ({})",
        resolved.display(),
        root.display()
    );
    Ok(())
}

async fn cleanup_orphan_temp_files(root: &str) {
    use tokio::fs;
    let root = std::path::Path::new(root);
    let mut stack = vec![root.to_path_buf()];
    let mut count = 0u32;

    while let Some(dir) = stack.pop() {
        let Ok(mut entries) = fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with(".rustyfile_tmp_") {
                let _ = fs::remove_file(entry.path()).await;
                count += 1;
            } else if name_str.starts_with(".rustyfile_extract_") {
                let _ = fs::remove_dir_all(entry.path()).await;
                count += 1;
            } else if let Ok(ft) = entry.file_type().await {
                if ft.is_dir() {
                    stack.push(entry.path());
                }
            }
        }
    }
    if count > 0 {
        tracing::info!(count, "Cleaned up orphaned temp files");
    }
}

async fn shutdown_signal(shutdown_token: CancellationToken) {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("Failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("Failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            tracing::info!("Received SIGINT, shutting down...");
        }
        _ = terminate => {
            tracing::info!("Received SIGTERM, shutting down...");
        }
    }

    // Signal all background tasks to stop.
    shutdown_token.cancel();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_caches_live_under_cache_dir() {
        let config = AppConfig {
            data_dir: "/config".into(),
            cache_dir: "/scratch".into(),
            ..AppConfig::default()
        };
        let cache = PathBuf::from("/scratch");
        assert_eq!(thumb_cache_dir(&config), cache.join("thumbs"));
        assert_eq!(hls_cache_dir(&config), cache.join("hls"));
    }
}
