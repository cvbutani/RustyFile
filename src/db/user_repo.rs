use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHasher};
use deadpool_sqlite::Pool;
use rusqlite::OptionalExtension;
use rusqlite::TransactionBehavior;
use serde::Serialize;

use crate::db;
use crate::error::AppError;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct User {
    pub id: i64,
    pub username: String,
    #[serde(skip)]
    pub password_hash: String,
    pub role: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip)]
    pub auth_epoch: i64,
}

fn row_to_user(row: &rusqlite::Row) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        password_hash: row.get(2)?,
        role: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        auth_epoch: row.get(6)?,
    })
}

pub async fn admin_exists(pool: &Pool) -> Result<bool, AppError> {
    db::interact(pool, |conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE role = 'admin'",
            [],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    })
    .await
}

pub(crate) fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AppError::Internal(format!("Password hashing error: {e}")))?;
    Ok(hash.to_string())
}

pub(crate) async fn create_user(
    pool: &Pool,
    username: &str,
    password_hash: &str,
    role: &str,
) -> Result<User, AppError> {
    let username = username.to_string();
    let password_hash = password_hash.to_string();
    let role = role.to_string();

    db::interact(pool, move |conn| {
        conn.execute(
            "INSERT INTO users (username, password_hash, role) VALUES (?1, ?2, ?3)",
            rusqlite::params![username, password_hash, role],
        )?;

        let id = conn.last_insert_rowid();

        conn.query_row(
            "SELECT id, username, password_hash, role, created_at, updated_at, auth_epoch \
             FROM users WHERE id = ?1",
            rusqlite::params![id],
            row_to_user,
        )
    })
    .await
}

pub(crate) async fn find_by_username(
    pool: &Pool,
    username: &str,
) -> Result<Option<User>, AppError> {
    let username = username.to_string();

    db::interact(pool, move |conn| {
        let result = conn.query_row(
            "SELECT id, username, password_hash, role, created_at, updated_at, auth_epoch \
             FROM users WHERE username = ?1",
            rusqlite::params![username],
            row_to_user,
        );

        match result {
            Ok(user) => Ok(Some(user)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    })
    .await
}

pub(crate) async fn find_by_id(pool: &Pool, user_id: i64) -> Result<Option<User>, AppError> {
    db::interact(pool, move |conn| {
        let result = conn.query_row(
            "SELECT id, username, password_hash, role, created_at, updated_at, auth_epoch \
             FROM users WHERE id = ?1",
            rusqlite::params![user_id],
            row_to_user,
        );

        match result {
            Ok(user) => Ok(Some(user)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    })
    .await
}

// ── Password and two-factor authentication state ──────────────────────────

/// TOTP state for a user (base32 secret + whether 2FA is active).
#[derive(Debug, Clone)]
pub struct TwoFactor {
    pub secret: String,
    pub enabled: bool,
}

pub(crate) async fn get_2fa(pool: &Pool, user_id: i64) -> Result<Option<TwoFactor>, AppError> {
    db::interact(pool, move |conn| {
        conn.query_row(
            "SELECT totp_secret, enabled FROM user_2fa WHERE user_id = ?1",
            rusqlite::params![user_id],
            |row| {
                Ok(TwoFactor {
                    secret: row.get(0)?,
                    enabled: row.get::<_, i64>(1)? != 0,
                })
            },
        )
        .optional()
    })
    .await
}

/// Stores a pending (not yet enabled) TOTP secret. Re-running setup replaces
/// it and disables 2FA until the code is confirmed.
pub(crate) async fn upsert_2fa_secret(
    pool: &Pool,
    user_id: i64,
    secret: &str,
) -> Result<(), AppError> {
    let secret = secret.to_string();
    let now = chrono::Utc::now().timestamp();
    db::interact(pool, move |conn| {
        conn.execute(
            "INSERT INTO user_2fa (user_id, totp_secret, enabled, updated_at) \
             VALUES (?1, ?2, 0, ?3) \
             ON CONFLICT(user_id) DO UPDATE SET \
               totp_secret = excluded.totp_secret, enabled = 0, updated_at = excluded.updated_at",
            rusqlite::params![user_id, secret, now],
        )?;
        Ok(())
    })
    .await
}

/// Unused recovery codes as `(id, hash)` pairs.
pub(crate) async fn unused_recovery_codes(
    pool: &Pool,
    user_id: i64,
) -> Result<Vec<(i64, String)>, AppError> {
    db::interact(pool, move |conn| {
        let mut stmt = conn.prepare(
            "SELECT id, code_hash FROM recovery_codes \
             WHERE user_id = ?1 AND used_at IS NULL",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![user_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
    .await
}

/// Consumes a recovery code only if it has not been used yet.
pub(crate) async fn mark_recovery_code_used(pool: &Pool, id: i64) -> Result<bool, AppError> {
    let now = chrono::Utc::now().timestamp();
    let changed = db::interact(pool, move |conn| {
        conn.execute(
            "UPDATE recovery_codes SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL",
            rusqlite::params![now, id],
        )
    })
    .await?;
    Ok(changed == 1)
}

/// Updates the password only if the hash verified by the handler is still
/// current, bumps the security epoch, and revokes sessions + API tokens in one
/// transaction. Returns false when another writer changed the password first.
pub(crate) async fn update_password_and_revoke(
    pool: &Pool,
    user_id: i64,
    expected_password_hash: &str,
    new_password_hash: &str,
    now: i64,
) -> Result<bool, AppError> {
    let expected = expected_password_hash.to_string();
    let new_hash = new_password_hash.to_string();
    db::interact(pool, move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: String = tx.query_row(
            "SELECT password_hash FROM users WHERE id = ?1",
            rusqlite::params![user_id],
            |row| row.get(0),
        )?;
        if current != expected {
            return Ok(false);
        }
        tx.execute(
            "UPDATE users SET password_hash = ?1, auth_epoch = auth_epoch + 1 WHERE id = ?2",
            rusqlite::params![new_hash, user_id],
        )?;
        tx.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
            rusqlite::params![now, user_id],
        )?;
        tx.execute(
            "DELETE FROM api_tokens WHERE user_id = ?1",
            rusqlite::params![user_id],
        )?;
        tx.commit()?;
        Ok(true)
    })
    .await
}

/// Enables 2FA, replaces recovery codes, bumps auth_epoch and revokes sessions
/// atomically so an interleaved login cannot create a session without the new
/// second factor.
pub(crate) async fn complete_2fa_enable(
    pool: &Pool,
    user_id: i64,
    recovery_hashes: Vec<String>,
) -> Result<(), AppError> {
    let now = chrono::Utc::now().timestamp();
    db::interact(pool, move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE user_2fa SET enabled = 1, updated_at = ?1 WHERE user_id = ?2",
            rusqlite::params![now, user_id],
        )?;
        tx.execute(
            "UPDATE users SET auth_epoch = auth_epoch + 1 WHERE id = ?1",
            rusqlite::params![user_id],
        )?;
        tx.execute(
            "DELETE FROM recovery_codes WHERE user_id = ?1",
            rusqlite::params![user_id],
        )?;
        for hash in recovery_hashes {
            tx.execute(
                "INSERT INTO recovery_codes (user_id, code_hash) VALUES (?1, ?2)",
                rusqlite::params![user_id, hash],
            )?;
        }
        tx.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
            rusqlite::params![now, user_id],
        )?;
        // Tokens minted before the second factor existed must not outlive it.
        tx.execute(
            "DELETE FROM api_tokens WHERE user_id = ?1",
            rusqlite::params![user_id],
        )?;
        tx.commit()?;
        Ok(())
    })
    .await
}

/// Disables 2FA only if the password hash verified after body extraction is
/// still current; bumps auth_epoch and revokes sessions in the same transaction.
pub(crate) async fn disable_2fa_if_password_matches(
    pool: &Pool,
    user_id: i64,
    expected_password_hash: &str,
    now: i64,
) -> Result<bool, AppError> {
    let expected = expected_password_hash.to_string();
    db::interact(pool, move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: String = tx.query_row(
            "SELECT password_hash FROM users WHERE id = ?1",
            rusqlite::params![user_id],
            |row| row.get(0),
        )?;
        if current != expected {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM recovery_codes WHERE user_id = ?1",
            rusqlite::params![user_id],
        )?;
        tx.execute(
            "DELETE FROM user_2fa WHERE user_id = ?1",
            rusqlite::params![user_id],
        )?;
        tx.execute(
            "UPDATE users SET auth_epoch = auth_epoch + 1 WHERE id = ?1",
            rusqlite::params![user_id],
        )?;
        tx.execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
            rusqlite::params![now, user_id],
        )?;
        tx.commit()?;
        Ok(true)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn password_swap_rejects_stale_expected_hash_and_bumps_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = deadpool_sqlite::Config::new(dir.path().join("test.db"));
        let pool = cfg.create_pool(deadpool_sqlite::Runtime::Tokio1).unwrap();
        crate::db::run_migrations(&pool).await.unwrap();
        let conn = pool.get().await.unwrap();
        let user_id: i64 = conn
            .interact(|c| {
                c.execute(
                    "INSERT INTO users (username,password_hash,role) VALUES ('a','old','admin')",
                    [],
                )?;
                Ok::<i64, rusqlite::Error>(c.last_insert_rowid())
            })
            .await
            .unwrap()
            .unwrap();
        assert!(
            !update_password_and_revoke(&pool, user_id, "stale", "new", 100)
                .await
                .unwrap()
        );
        assert!(
            update_password_and_revoke(&pool, user_id, "old", "new", 100)
                .await
                .unwrap()
        );
        let (hash, epoch): (String, i64) = conn
            .interact(move |c| {
                c.query_row(
                    "SELECT password_hash, auth_epoch FROM users WHERE id = ?1",
                    rusqlite::params![user_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(hash, "new");
        assert_eq!(epoch, 1);
    }
}
