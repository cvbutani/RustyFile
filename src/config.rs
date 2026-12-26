use clap::Parser;
use figment::providers::{Env, Format, Serialized, Toml};
use figment::Figment;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, clap::Subcommand)]
pub enum CliCommand {
    /// Replace the database with a snapshot. Stop the server first.
    Restore {
        /// Path of a snapshot, or its name in <data_dir>/backups
        snapshot: String,
    },
}

#[derive(Debug, Parser)]
#[command(
    name = "rustydrive",
    version,
    about = "Fast, self-hosted personal file drive"
)]
struct CliArgs {
    #[command(subcommand)]
    command: Option<CliCommand>,

    /// Host address to bind to
    #[arg(long, env = "RUSTYDRIVE_HOST")]
    host: Option<String>,

    /// Port to listen on
    #[arg(long, env = "RUSTYDRIVE_PORT")]
    port: Option<u16>,

    /// Root directory to serve files from
    #[arg(long, env = "RUSTYDRIVE_ROOT")]
    root: Option<String>,

    /// Internal data directory (for database, etc.)
    #[arg(long, env = "RUSTYDRIVE_DATA_DIR")]
    data_dir: Option<String>,

    /// Logging level
    #[arg(long, env = "RUSTYDRIVE_LOG_LEVEL")]
    log_level: Option<String>,

    /// Log format: "pretty" or "json"
    #[arg(long, env = "RUSTYDRIVE_LOG_FORMAT")]
    log_format: Option<String>,

    /// JWT token expiry in hours
    #[arg(long, env = "RUSTYDRIVE_JWT_EXPIRY_HOURS")]
    jwt_expiry_hours: Option<u64>,

    /// Longest a web session may be extended by refreshing (0 = no limit)
    #[arg(long, env = "RUSTYDRIVE_SESSION_MAX_AGE_HOURS")]
    session_max_age_hours: Option<u64>,

    /// Minimum password length
    #[arg(long, env = "RUSTYDRIVE_MIN_PASSWORD_LENGTH")]
    min_password_length: Option<usize>,

    /// Setup wizard timeout in minutes
    #[arg(long, env = "RUSTYDRIVE_SETUP_TIMEOUT_MINUTES")]
    setup_timeout_minutes: Option<u64>,

    /// Allowed CORS origins (comma-separated, or "*" for any)
    #[arg(long, env = "RUSTYDRIVE_CORS_ORIGINS")]
    cors_origins: Option<String>,

    /// Maximum upload body size in bytes
    #[arg(long, env = "RUSTYDRIVE_MAX_UPLOAD_BYTES")]
    max_upload_bytes: Option<usize>,

    /// Maximum size of a whole uploaded file in bytes (0 = unlimited)
    #[arg(long, env = "RUSTYDRIVE_MAX_FILE_BYTES")]
    max_file_bytes: Option<u64>,

    /// Maximum password length
    #[arg(long, env = "RUSTYDRIVE_MAX_PASSWORD_LENGTH")]
    max_password_length: Option<usize>,

    /// Maximum items in directory listing
    #[arg(long, env = "RUSTYDRIVE_MAX_LISTING_ITEMS")]
    max_listing_items: Option<usize>,

    /// Trusted proxy IPs for X-Forwarded-For (comma-separated; default: 127.0.0.1)
    #[arg(long, env = "RUSTYDRIVE_TRUSTED_PROXIES")]
    trusted_proxies: Option<String>,

    /// Cache directory for TUS temp files, thumbnails, etc.
    #[arg(long, env = "RUSTYDRIVE_CACHE_DIR")]
    cache_dir: Option<String>,

    /// Hours before incomplete TUS uploads expire
    #[arg(long, env = "RUSTYDRIVE_TUS_EXPIRY_HOURS")]
    tus_expiry_hours: Option<u64>,

    /// Set cookie Secure flag (disable for local dev without HTTPS)
    #[arg(long, env = "RUSTYDRIVE_SECURE_COOKIE")]
    secure_cookie: Option<bool>,

    /// Blocked file extensions for uploads (comma-separated, e.g. ".php,.sh,.exe")
    #[arg(long, env = "RUSTYDRIVE_BLOCKED_UPLOAD_EXTENSIONS")]
    blocked_upload_extensions: Option<String>,

    /// Max API requests per IP per minute for expensive endpoints
    #[arg(long, env = "RUSTYDRIVE_API_RATE_LIMIT")]
    api_rate_limit: Option<u32>,

    /// Default lifetime in days for newly created API tokens (0 = never expires)
    #[arg(long, env = "RUSTYDRIVE_API_TOKEN_EXPIRY_DAYS")]
    api_token_expiry_days: Option<u64>,

    /// Days to keep the delta-sync change journal (0 = keep forever)
    #[arg(long, env = "RUSTYDRIVE_CHANGES_RETENTION_DAYS")]
    changes_retention_days: Option<u64>,

    /// Days to keep items in the trash before permanent deletion (0 = keep forever)
    #[arg(long, env = "RUSTYDRIVE_TRASH_RETENTION_DAYS")]
    trash_retention_days: Option<u64>,

    /// Days to keep the activity log (0 = keep forever)
    #[arg(long, env = "RUSTYDRIVE_ACTIVITY_RETENTION_DAYS")]
    activity_retention_days: Option<u64>,

    /// Maximum versions kept per file (0 = unlimited)
    #[arg(long, env = "RUSTYDRIVE_MAX_VERSIONS_PER_FILE")]
    max_versions_per_file: Option<u32>,

    /// Days to keep file versions (0 = keep forever)
    #[arg(long, env = "RUSTYDRIVE_VERSION_RETENTION_DAYS")]
    version_retention_days: Option<u64>,

    /// Serve the root over WebDAV at /dav
    #[arg(long, env = "RUSTYDRIVE_DAV_ENABLED")]
    dav_enabled: Option<bool>,

    /// Accept WebDAV credentials over plain HTTP from other machines
    #[arg(long, env = "RUSTYDRIVE_DAV_ALLOW_INSECURE")]
    dav_allow_insecure: Option<bool>,

    /// Read text in images and scanned PDFs for content search
    #[arg(long, env = "RUSTYDRIVE_OCR_ENABLED")]
    ocr_enabled: Option<bool>,

    /// Tesseract language codes, comma-separated
    #[arg(long, env = "RUSTYDRIVE_OCR_LANGUAGES")]
    ocr_languages: Option<String>,

    /// Largest file OCR reads, in bytes
    #[arg(long, env = "RUSTYDRIVE_OCR_MAX_FILE_BYTES")]
    ocr_max_file_bytes: Option<u64>,

    /// Pages of a scanned PDF that OCR reads
    #[arg(long, env = "RUSTYDRIVE_OCR_MAX_PAGES")]
    ocr_max_pages: Option<u32>,

    /// Time limit for OCR of one file, in seconds
    #[arg(long, env = "RUSTYDRIVE_OCR_TIMEOUT_SECS")]
    ocr_timeout_secs: Option<u64>,

    /// Hours between database snapshots (0 = no schedule)
    #[arg(long, env = "RUSTYDRIVE_BACKUP_INTERVAL_HOURS")]
    backup_interval_hours: Option<u64>,

    /// Database snapshots to keep (0 = all)
    #[arg(long, env = "RUSTYDRIVE_BACKUP_KEEP")]
    backup_keep: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_host")]
    pub host: String,

    #[serde(default = "default_port")]
    pub port: u16,

    #[serde(default = "default_root")]
    pub root: String,

    #[serde(default = "default_data_dir")]
    pub data_dir: String,

    #[serde(default = "default_log_level")]
    pub log_level: String,

    #[serde(default = "default_log_format")]
    pub log_format: String,

    #[serde(default = "default_jwt_expiry_hours")]
    pub jwt_expiry_hours: u64,

    /// Longest a web session may be extended by refreshing (0 = no limit)
    #[serde(default = "default_session_max_age_hours")]
    pub session_max_age_hours: u64,

    #[serde(default = "default_min_password_length")]
    pub min_password_length: usize,

    #[serde(default = "default_setup_timeout_minutes")]
    pub setup_timeout_minutes: u64,

    #[serde(default = "default_cors_origins")]
    pub cors_origins: String,

    #[serde(default = "default_max_upload_bytes")]
    pub max_upload_bytes: usize,

    /// Maximum size of a whole uploaded file in bytes (0 = unlimited).
    /// `max_upload_bytes` limits a single request.
    #[serde(default)]
    pub max_file_bytes: u64,

    /// Prevents Argon2 DoS.
    #[serde(default = "default_max_password_length")]
    pub max_password_length: usize,

    #[serde(default = "default_max_listing_items")]
    pub max_listing_items: usize,

    #[serde(default = "default_trusted_proxies")]
    pub trusted_proxies: String,

    /// Empty means `<data_dir>/cache`; `load` fills it in.
    #[serde(default)]
    pub cache_dir: String,

    #[serde(default = "default_tus_expiry_hours")]
    pub tus_expiry_hours: u64,

    #[serde(default = "default_secure_cookie")]
    pub secure_cookie: bool,

    /// Comma-separated list of blocked file extensions for uploads (e.g. ".php,.sh,.exe").
    /// Empty (the default) blocks nothing.
    #[serde(default)]
    pub blocked_upload_extensions: String,

    /// Max API requests per IP per minute for expensive endpoints (search, thumbnails, HLS)
    #[serde(default = "default_api_rate_limit")]
    pub api_rate_limit: u32,

    /// Default lifetime in days for newly created API tokens (0 = never expires)
    #[serde(default = "default_api_token_expiry_days")]
    pub api_token_expiry_days: u64,

    /// Days to keep the delta-sync change journal (0 = keep forever)
    #[serde(default = "default_changes_retention_days")]
    pub changes_retention_days: u64,

    /// Days to keep items in the trash before permanent deletion (0 = keep forever)
    #[serde(default = "default_trash_retention_days")]
    pub trash_retention_days: u64,

    /// Days to keep the activity log (0 = keep forever)
    #[serde(default = "default_activity_retention_days")]
    pub activity_retention_days: u64,

    /// Maximum versions kept per file (0 = unlimited)
    #[serde(default = "default_max_versions_per_file")]
    pub max_versions_per_file: u32,

    /// Days to keep file versions (0 = keep forever)
    #[serde(default = "default_version_retention_days")]
    pub version_retention_days: u64,

    /// Serve the root over WebDAV at `/dav`, with API tokens as passwords.
    #[serde(default)]
    pub dav_enabled: bool,

    /// Accept WebDAV credentials over plain HTTP from other machines.
    #[serde(default)]
    pub dav_allow_insecure: bool,

    /// Read text in images and scanned PDFs (needs `tesseract`; PDFs also
    /// need `pdftoppm`).
    #[serde(default)]
    pub ocr_enabled: bool,

    #[serde(default = "default_ocr_languages")]
    pub ocr_languages: String,

    #[serde(default = "default_ocr_max_file_bytes")]
    pub ocr_max_file_bytes: u64,

    #[serde(default = "default_ocr_max_pages")]
    pub ocr_max_pages: u32,

    /// Time limit for one file.
    #[serde(default = "default_ocr_timeout_secs")]
    pub ocr_timeout_secs: u64,

    /// Hours between database snapshots (0 = no schedule).
    #[serde(default = "default_backup_interval_hours")]
    pub backup_interval_hours: u64,

    /// Database snapshots to keep (0 = all).
    #[serde(default = "default_backup_keep")]
    pub backup_keep: u32,
}

// ── Default value constants (single source of truth) ──────────────────────────
const DEFAULT_HOST: &str = "0.0.0.0";
const DEFAULT_PORT: u16 = 8080;
const DEFAULT_ROOT: &str = "./data";
const DEFAULT_DATA_DIR: &str = "./rustyfile-data";
const DEFAULT_LOG_LEVEL: &str = "info";
const DEFAULT_LOG_FORMAT: &str = "pretty";
const DEFAULT_JWT_EXPIRY_HOURS: u64 = 2;
const DEFAULT_SESSION_MAX_AGE_HOURS: u64 = 30 * 24;
const DEFAULT_MIN_PASSWORD_LENGTH: usize = 10;
const DEFAULT_SETUP_TIMEOUT_MINUTES: u64 = 5;
const DEFAULT_CORS_ORIGINS: &str = "same-origin";
const DEFAULT_MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024; // 50 MB
const DEFAULT_MAX_FILE_BYTES: u64 = 0; // unlimited
const DEFAULT_MAX_PASSWORD_LENGTH: usize = 128;
const DEFAULT_MAX_LISTING_ITEMS: usize = 10_000;
const DEFAULT_TRUSTED_PROXIES: &str = "127.0.0.1";
const DEFAULT_TUS_EXPIRY_HOURS: u64 = 24;
const DEFAULT_SECURE_COOKIE: bool = true;
const DEFAULT_API_RATE_LIMIT: u32 = 60;
const DEFAULT_API_TOKEN_EXPIRY_DAYS: u64 = 365;
const DEFAULT_CHANGES_RETENTION_DAYS: u64 = 30;
const DEFAULT_TRASH_RETENTION_DAYS: u64 = 30;
const DEFAULT_ACTIVITY_RETENTION_DAYS: u64 = 90;
const DEFAULT_MAX_VERSIONS_PER_FILE: u32 = 10;
const DEFAULT_VERSION_RETENTION_DAYS: u64 = 90;
const DEFAULT_OCR_LANGUAGES: &str = "eng";
const DEFAULT_OCR_MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const DEFAULT_OCR_MAX_PAGES: u32 = 20;
const DEFAULT_OCR_TIMEOUT_SECS: u64 = 120;
const DEFAULT_BACKUP_INTERVAL_HOURS: u64 = 24;
const DEFAULT_BACKUP_KEEP: u32 = 7;

fn default_host() -> String {
    DEFAULT_HOST.into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_root() -> String {
    DEFAULT_ROOT.into()
}
fn default_data_dir() -> String {
    DEFAULT_DATA_DIR.into()
}
fn default_log_level() -> String {
    DEFAULT_LOG_LEVEL.into()
}
fn default_log_format() -> String {
    DEFAULT_LOG_FORMAT.into()
}
fn default_jwt_expiry_hours() -> u64 {
    DEFAULT_JWT_EXPIRY_HOURS
}
fn default_session_max_age_hours() -> u64 {
    DEFAULT_SESSION_MAX_AGE_HOURS
}
fn default_min_password_length() -> usize {
    DEFAULT_MIN_PASSWORD_LENGTH
}
fn default_setup_timeout_minutes() -> u64 {
    DEFAULT_SETUP_TIMEOUT_MINUTES
}
fn default_cors_origins() -> String {
    DEFAULT_CORS_ORIGINS.into()
}
fn default_max_upload_bytes() -> usize {
    DEFAULT_MAX_UPLOAD_BYTES
}
fn default_max_password_length() -> usize {
    DEFAULT_MAX_PASSWORD_LENGTH
}
fn default_max_listing_items() -> usize {
    DEFAULT_MAX_LISTING_ITEMS
}
fn default_trusted_proxies() -> String {
    DEFAULT_TRUSTED_PROXIES.into()
}
fn default_tus_expiry_hours() -> u64 {
    DEFAULT_TUS_EXPIRY_HOURS
}
fn default_secure_cookie() -> bool {
    DEFAULT_SECURE_COOKIE
}
fn default_api_rate_limit() -> u32 {
    DEFAULT_API_RATE_LIMIT
}
fn default_api_token_expiry_days() -> u64 {
    DEFAULT_API_TOKEN_EXPIRY_DAYS
}
fn default_changes_retention_days() -> u64 {
    DEFAULT_CHANGES_RETENTION_DAYS
}
fn default_activity_retention_days() -> u64 {
    DEFAULT_ACTIVITY_RETENTION_DAYS
}
fn default_trash_retention_days() -> u64 {
    DEFAULT_TRASH_RETENTION_DAYS
}
fn default_max_versions_per_file() -> u32 {
    DEFAULT_MAX_VERSIONS_PER_FILE
}
fn default_version_retention_days() -> u64 {
    DEFAULT_VERSION_RETENTION_DAYS
}

fn default_ocr_languages() -> String {
    DEFAULT_OCR_LANGUAGES.into()
}
fn default_ocr_max_file_bytes() -> u64 {
    DEFAULT_OCR_MAX_FILE_BYTES
}
fn default_ocr_max_pages() -> u32 {
    DEFAULT_OCR_MAX_PAGES
}
fn default_ocr_timeout_secs() -> u64 {
    DEFAULT_OCR_TIMEOUT_SECS
}
fn default_backup_interval_hours() -> u64 {
    DEFAULT_BACKUP_INTERVAL_HOURS
}
fn default_backup_keep() -> u32 {
    DEFAULT_BACKUP_KEEP
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST.into(),
            port: DEFAULT_PORT,
            root: DEFAULT_ROOT.into(),
            data_dir: DEFAULT_DATA_DIR.into(),
            log_level: DEFAULT_LOG_LEVEL.into(),
            log_format: DEFAULT_LOG_FORMAT.into(),
            jwt_expiry_hours: DEFAULT_JWT_EXPIRY_HOURS,
            session_max_age_hours: DEFAULT_SESSION_MAX_AGE_HOURS,
            min_password_length: DEFAULT_MIN_PASSWORD_LENGTH,
            setup_timeout_minutes: DEFAULT_SETUP_TIMEOUT_MINUTES,
            cors_origins: DEFAULT_CORS_ORIGINS.into(),
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_password_length: DEFAULT_MAX_PASSWORD_LENGTH,
            max_listing_items: DEFAULT_MAX_LISTING_ITEMS,
            trusted_proxies: DEFAULT_TRUSTED_PROXIES.into(),
            cache_dir: String::new(),
            tus_expiry_hours: DEFAULT_TUS_EXPIRY_HOURS,
            secure_cookie: DEFAULT_SECURE_COOKIE,
            blocked_upload_extensions: String::new(),
            api_rate_limit: DEFAULT_API_RATE_LIMIT,
            api_token_expiry_days: DEFAULT_API_TOKEN_EXPIRY_DAYS,
            changes_retention_days: DEFAULT_CHANGES_RETENTION_DAYS,
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
            activity_retention_days: DEFAULT_ACTIVITY_RETENTION_DAYS,
            max_versions_per_file: DEFAULT_MAX_VERSIONS_PER_FILE,
            version_retention_days: DEFAULT_VERSION_RETENTION_DAYS,
            dav_enabled: false,
            dav_allow_insecure: false,
            ocr_enabled: false,
            ocr_languages: DEFAULT_OCR_LANGUAGES.into(),
            ocr_max_file_bytes: DEFAULT_OCR_MAX_FILE_BYTES,
            ocr_max_pages: DEFAULT_OCR_MAX_PAGES,
            ocr_timeout_secs: DEFAULT_OCR_TIMEOUT_SECS,
            backup_interval_hours: DEFAULT_BACKUP_INTERVAL_HOURS,
            backup_keep: DEFAULT_BACKUP_KEEP,
        }
    }
}

const ENV_PREFIX: &str = "RUSTYDRIVE_";
/// The prefix from before the rename to RustyDrive, still read.
const LEGACY_ENV_PREFIX: &str = "RUSTYFILE_";

/// Gives each `RUSTYFILE_*` variable its `RUSTYDRIVE_*` name, unless that one
/// is already set. Call before `AppConfig::load` and before starting any
/// thread, as it changes the process environment.
pub fn apply_legacy_env() {
    for (name, value) in std::env::vars_os() {
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some((prefix, rest)) = name.split_at_checked(LEGACY_ENV_PREFIX.len()) else {
            continue;
        };
        if prefix.eq_ignore_ascii_case(LEGACY_ENV_PREFIX) {
            let current = format!("{ENV_PREFIX}{rest}");
            if std::env::var_os(&current).is_none() {
                std::env::set_var(current, value);
            }
        }
    }
}

/// Reads the config file with flat keys, as `config.toml.example` writes them.
/// Files that use Figment profile tables (`[default]`, `[global]`) keep working.
fn toml_layer(path: &str) -> Figment {
    let profiled = std::fs::read_to_string(path).is_ok_and(|text| {
        text.lines()
            .any(|line| matches!(line.trim(), "[default]" | "[global]"))
    });
    if profiled {
        Figment::from(Toml::file(path).nested())
    } else {
        Figment::from(Toml::file(path))
    }
}

impl AppConfig {
    /// Precedence: defaults < config.toml < RUSTYDRIVE_* env < CLI args
    pub fn load() -> anyhow::Result<(Self, Option<CliCommand>)> {
        let cli = CliArgs::parse();
        let config = Self::load_from(&cli, Path::new("config.toml"))?;
        Ok((config, cli.command))
    }

    fn load_from(cli: &CliArgs, config_file: &Path) -> anyhow::Result<Self> {
        let mut figment = Figment::new()
            .merge(Serialized::defaults(Self::default()))
            .merge(toml_layer(&config_file.to_string_lossy()))
            .merge(Env::prefixed(ENV_PREFIX).lowercase(false));

        macro_rules! merge_opt {
            ($figment:expr, $cli:expr, $($field:ident),* $(,)?) => {
                $(
                    if let Some(ref v) = $cli.$field {
                        $figment = $figment.merge(Serialized::default(stringify!($field), v));
                    }
                )*
            };
        }

        merge_opt!(
            figment,
            cli,
            host,
            port,
            root,
            data_dir,
            log_level,
            log_format,
            jwt_expiry_hours,
            session_max_age_hours,
            min_password_length,
            setup_timeout_minutes,
            cors_origins,
            max_upload_bytes,
            max_file_bytes,
            max_password_length,
            max_listing_items,
            trusted_proxies,
            cache_dir,
            tus_expiry_hours,
            secure_cookie,
            blocked_upload_extensions,
            api_rate_limit,
            api_token_expiry_days,
            changes_retention_days,
            trash_retention_days,
            activity_retention_days,
            max_versions_per_file,
            version_retention_days,
            dav_enabled,
            dav_allow_insecure,
            ocr_enabled,
            ocr_languages,
            ocr_max_file_bytes,
            ocr_max_pages,
            ocr_timeout_secs,
            backup_interval_hours,
            backup_keep,
        );

        let mut config: Self = figment.extract()?;
        if config.cache_dir.is_empty() {
            config.cache_dir = Path::new(&config.data_dir)
                .join("cache")
                .to_string_lossy()
                .into_owned();
        }
        Ok(config)
    }

    pub fn db_path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(&self.data_dir).join("rustyfile.db")
    }

    pub fn log_security_warnings(&self) {
        if self.dav_enabled && self.dav_allow_insecure {
            tracing::warn!(
                "RUSTYDRIVE_DAV_ALLOW_INSECURE is set; WebDAV API tokens may cross the network unencrypted."
            );
        }
        if self.cors_origins.trim() == "*" || self.cors_origins.trim().is_empty() {
            tracing::warn!(
                "CORS allows all origins (*). Set RUSTYDRIVE_CORS_ORIGINS for production."
            );
        }
        if self.trusted_proxies.trim().is_empty() {
            tracing::warn!(
                "RUSTYDRIVE_TRUSTED_PROXIES is empty; forwarding headers are ignored and rate limits use the peer address."
            );
        } else if self
            .trusted_proxies
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .any(|s| s.trim().parse::<std::net::IpAddr>().is_err())
        {
            tracing::warn!(
                "RUSTYDRIVE_TRUSTED_PROXIES contains invalid IP addresses; those entries are ignored."
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn load(args: &[&str], toml: &str) -> AppConfig {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, toml).unwrap();
        let cli = CliArgs::parse_from(std::iter::once("rustydrive").chain(args.iter().copied()));
        AppConfig::load_from(&cli, &file).unwrap()
    }

    #[test]
    fn loads_flat_config_file() {
        assert_eq!(load(&[], "port = 18766\n").port, 18766);
    }

    #[test]
    fn loads_example_config_file() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.toml.example");
        assert!(example.is_file());
        let cli = CliArgs::parse_from(["rustydrive"]);
        let config = AppConfig::load_from(&cli, &example).unwrap();
        assert_eq!(config.port, 8080);
        assert_eq!(config.data_dir, "./rustyfile-data");
    }

    #[test]
    fn max_file_bytes_defaults_to_unlimited_and_is_settable() {
        assert_eq!(load(&[], "").max_file_bytes, 0);
        assert_eq!(load(&[], "max_file_bytes = 7\n").max_file_bytes, 7);
        let config = load(&["--max-file-bytes", "9"], "max_file_bytes = 7\n");
        assert_eq!(config.max_file_bytes, 9);

        let command = CliArgs::command();
        let arg = command
            .get_arguments()
            .find(|a| a.get_id() == "max_file_bytes")
            .unwrap();
        assert_eq!(
            arg.get_env().and_then(|e| e.to_str()),
            Some("RUSTYDRIVE_MAX_FILE_BYTES")
        );
    }

    #[test]
    fn webdav_is_off_unless_enabled() {
        let config = load(&[], "");
        assert!(!config.dav_enabled && !config.dav_allow_insecure);
        assert!(load(&[], "dav_enabled = true\n").dav_enabled);
        assert!(load(&["--dav-allow-insecure", "true"], "").dav_allow_insecure);
    }

    #[test]
    fn cache_dir_follows_data_dir_unless_set() {
        let derived = |data: &str| Path::new(data).join("cache").to_string_lossy().into_owned();

        assert_eq!(load(&[], "").cache_dir, derived("./rustyfile-data"));
        assert_eq!(
            load(&[], "data_dir = \"/config\"\n").cache_dir,
            derived("/config")
        );
        assert_eq!(
            load(&["--data-dir", "/other"], "").cache_dir,
            derived("/other")
        );
        let config = load(&["--data-dir", "/config"], "cache_dir = \"/scratch\"\n");
        assert_eq!(config.cache_dir, "/scratch");
    }

    #[test]
    fn no_upload_extensions_are_blocked_by_default() {
        assert_eq!(load(&[], "").blocked_upload_extensions, "");
        let config = load(&["--blocked-upload-extensions", ".exe,.sh"], "");
        assert_eq!(config.blocked_upload_extensions, ".exe,.sh");
    }
}
