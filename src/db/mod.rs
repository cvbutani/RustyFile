pub mod session_repo;
pub mod token_repo;
pub mod trash_repo;
pub mod user_repo;
pub mod version_repo;

use deadpool_sqlite::{Config, Pool, PoolConfig, Runtime};
use rand::RngCore;
use rusqlite::{params, OptionalExtension};

use crate::config::AppConfig;
use crate::error::AppError;

/// SQLite is single-writer; a small pool covers concurrent readers without
/// piling up blocked writer connections.
const DB_POOL_MAX_SIZE: usize = 4;

/// The schema `run_migrations` produces; bump it with each new migration.
pub const SCHEMA_VERSION: i64 = 19;

pub fn create_pool(config: &AppConfig) -> anyhow::Result<Pool> {
    let db_path = config.db_path();

    // Create the database file owner-only before SQLite opens it, and tighten
    // permissions on every subsequent start.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if !db_path.exists() {
            if let Some(parent) = db_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&db_path)
            {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let _ = std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600));
    }

    let mut cfg = Config::new(&db_path);
    cfg.pool = Some(PoolConfig {
        max_size: DB_POOL_MAX_SIZE,
        ..Default::default()
    });
    let pool = cfg.create_pool(Runtime::Tokio1)?;

    Ok(pool)
}

/// Tightens permissions on the SQLite database and its WAL/SHM side files.
pub fn restrict_database_files(db_path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["", "-wal", "-shm"] {
            let mut path = db_path.as_os_str().to_os_string();
            path.push(suffix);
            let path = std::path::PathBuf::from(path);
            if path.exists() {
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = db_path;
}

pub(crate) async fn interact<F, T>(pool: &Pool, f: F) -> Result<T, AppError>
where
    F: FnOnce(&mut rusqlite::Connection) -> Result<T, rusqlite::Error> + Send + 'static,
    T: Send + 'static,
{
    let conn = pool.get().await?;
    Ok(conn
        .interact(move |conn| {
            // Apply on every pooled connection, not only the migration one, so
            // concurrent watcher/index writes wait instead of returning BUSY.
            conn.busy_timeout(std::time::Duration::from_secs(5))?;
            f(conn)
        })
        .await??)
}

pub async fn run_migrations(pool: &Pool) -> anyhow::Result<()> {
    let conn = pool.get().await?;

    conn.interact(|conn| {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;",
        )?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value BLOB NOT NULL
            );",
        )?;

        // Supports both integer and legacy 1-byte blob representation.
        let current_version: i64 = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'schema_version'",
                [],
                |row| {
                    let value = row.get_ref(0)?;
                    match value {
                        rusqlite::types::ValueRef::Integer(version) => Ok(version),
                        rusqlite::types::ValueRef::Blob(bytes) if bytes.len() == 1 => {
                            Ok(i64::from(bytes[0]))
                        }
                        _ => Ok(0),
                    }
                },
            )
            .unwrap_or(0);

        if current_version < 1 {
            tracing::info!("Applying migration V1: initial schema");
            let sql = include_str!("../../migrations/V1__initial_schema.sql");
            conn.execute_batch(sql)?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 1)",
                [],
            )?;
        }

        if current_version < 2 {
            tracing::info!("Applying migration V2: TUS and cache");
            conn.execute_batch(include_str!("../../migrations/V2__tus_and_cache.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 2)",
                [],
            )?;
        }

        if current_version < 3 {
            tracing::info!("Applying migration V3: search index");
            conn.execute_batch(include_str!("../../migrations/V3__search_index.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 3)",
                [],
            )?;
        }

        if current_version < 4 {
            tracing::info!("Applying migration V4: share links");
            conn.execute_batch(include_str!("../../migrations/V4__shares.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 4)",
                [],
            )?;
        }

        if current_version < 5 {
            tracing::info!("Applying migration V5: full-text content search");
            conn.execute_batch(include_str!("../../migrations/V5__content_fts.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 5)",
                [],
            )?;
        }

        if current_version < 6 {
            tracing::info!("Applying migration V6: remove share links");
            conn.execute_batch(include_str!("../../migrations/V6__drop_shares.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 6)",
                [],
            )?;
        }

        if current_version < 7 {
            tracing::info!("Applying migration V7: personal API tokens");
            conn.execute_batch(include_str!("../../migrations/V7__api_tokens.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 7)",
                [],
            )?;
        }

        if current_version < 8 {
            tracing::info!("Applying migration V8: change journal");
            conn.execute_batch(include_str!("../../migrations/V8__changes.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 8)",
                [],
            )?;
        }

        if current_version < 9 {
            tracing::info!("Applying migration V9: trash");
            conn.execute_batch(include_str!("../../migrations/V9__trash.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 9)",
                [],
            )?;
        }

        if current_version < 10 {
            tracing::info!("Applying migration V10: file versions");
            conn.execute_batch(include_str!("../../migrations/V10__file_versions.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 10)",
                [],
            )?;
        }

        if current_version < 11 {
            tracing::info!("Applying migration V11: favorites");
            conn.execute_batch(include_str!("../../migrations/V11__favorites.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 11)",
                [],
            )?;
        }

        if current_version < 12 {
            tracing::info!("Applying migration V12: two-factor authentication");
            conn.execute_batch(include_str!("../../migrations/V12__two_factor.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 12)",
                [],
            )?;
        }

        if current_version < 13 {
            tracing::info!("Applying migration V13: sessions and TOTP replay state");
            conn.execute_batch(include_str!("../../migrations/V13__sessions_and_totp.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 13)",
                [],
            )?;
        }

        if current_version < 14 {
            tracing::info!("Applying migration V14: credential security epoch");
            conn.execute_batch(include_str!("../../migrations/V14__auth_epoch.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 14)",
                [],
            )?;
        }

        if current_version < 15 {
            tracing::info!("Applying migration V15: users and access");
            conn.execute_batch(include_str!("../../migrations/V15__users_access.sql"))?;
        }

        if current_version < 16 {
            tracing::info!("Applying migration V16: activity log");
            conn.execute_batch(include_str!("../../migrations/V16__activity.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 16)",
                [],
            )?;
        }

        if current_version < 17 {
            tracing::info!("Applying migration V17: tags");
            conn.execute_batch(include_str!("../../migrations/V17__tags.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 17)",
                [],
            )?;
        }

        if current_version < 18 {
            tracing::info!("Applying migration V18: comments");
            conn.execute_batch(include_str!("../../migrations/V18__comments.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 18)",
                [],
            )?;
        }

        if current_version < 19 {
            tracing::info!("Applying migration V19: share links");
            conn.execute_batch(include_str!("../../migrations/V19__shares.sql"))?;
            conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 19)",
                [],
            )?;
        }

        Ok::<_, rusqlite::Error>(())
    })
    .await
    .map_err(|e| anyhow::anyhow!("Migration interact error: {e}"))?
    .map_err(|e: rusqlite::Error| anyhow::anyhow!("Migration SQL error: {e}"))?;

    tracing::info!("Database migrations applied successfully");
    Ok(())
}

async fn get_or_create_secret(pool: &Pool, key: &'static str) -> Result<Vec<u8>, AppError> {
    interact(pool, move |conn| {
        let mut candidate = vec![0u8; 64];
        rand::rngs::OsRng.fill_bytes(&mut candidate);

        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, &candidate],
        )?;

        let secret: Vec<u8> = conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )?;

        Ok(secret)
    })
    .await
}

pub async fn get_or_create_jwt_secret(pool: &Pool) -> Result<Vec<u8>, AppError> {
    get_or_create_secret(pool, "jwt_secret").await
}

pub async fn get_or_create_media_secret(pool: &Pool) -> Result<Vec<u8>, AppError> {
    get_or_create_secret(pool, "media_secret").await
}

/// A fresh random signing secret.
pub fn generate_secret() -> Vec<u8> {
    let mut secret = vec![0u8; 64];
    rand::rngs::OsRng.fill_bytes(&mut secret);
    secret
}

/// Replaces a signing secret in persistent storage.
pub async fn store_secret(pool: &Pool, key: &'static str, secret: Vec<u8>) -> Result<(), AppError> {
    interact(pool, move |conn| {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, &secret],
        )?;
        Ok(())
    })
    .await
}

/// Reads or initializes the absolute first-run setup deadline (unix seconds).
/// Persisting it means a restart cannot reopen an expired setup window.
pub async fn get_or_create_setup_deadline(
    pool: &Pool,
    timeout_minutes: u64,
) -> Result<i64, AppError> {
    let default_deadline = chrono::Utc::now().timestamp() + (timeout_minutes as i64) * 60;
    interact(pool, move |conn| {
        let existing: Option<i64> = conn
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'setup_deadline'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(deadline) = existing {
            return Ok(deadline);
        }
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES ('setup_deadline', ?1)",
            params![default_deadline],
        )?;
        let deadline: i64 = conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'setup_deadline'",
            [],
            |row| row.get(0),
        )?;
        Ok(deadline)
    })
    .await
}
