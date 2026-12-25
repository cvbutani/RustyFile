//! Repository for personal API tokens.
//!
//! Tokens are 256-bit random strings shown to the user exactly once. Only a
//! blake3 hash is persisted; lookups hash the presented token the same way.

use deadpool_sqlite::Pool;
use rusqlite::TransactionBehavior;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::db;
use crate::error::AppError;

/// Every API token starts with this prefix, letting the auth middleware
/// distinguish tokens from session JWTs without trying to decode both.
pub const TOKEN_PREFIX: &str = "rf_";

const TOKEN_COLUMNS: &str =
    "id, user_id, name, token_prefix, token_hash, created_at, last_used_at, expires_at";

/// Minimum interval between `last_used_at` writes for one token, so a busy
/// client doesn't turn every request into a database write.
const LAST_USED_THROTTLE_SECS: i64 = 60;

#[derive(Debug, Clone, Serialize)]
pub struct ApiToken {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub token_prefix: String,
    #[serde(skip)]
    pub token_hash: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub expires_at: Option<i64>,
}

fn row_to_token(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiToken> {
    Ok(ApiToken {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        token_prefix: row.get(3)?,
        token_hash: row.get(4)?,
        created_at: row.get(5)?,
        last_used_at: row.get(6)?,
        expires_at: row.get(7)?,
    })
}

/// Hashes a plaintext token for storage/lookup. Tokens carry 256 bits of
/// entropy, so a fast hash is enough (no password stretching needed).
pub fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

pub async fn create(
    pool: &Pool,
    user_id: i64,
    name: &str,
    token_prefix: &str,
    token_hash: &str,
    expires_at: Option<i64>,
) -> Result<ApiToken, AppError> {
    let name = name.to_string();
    let token_prefix = token_prefix.to_string();
    let token_hash = token_hash.to_string();
    let now = chrono::Utc::now().timestamp();

    db::interact(pool, move |conn| {
        conn.execute(
            "INSERT INTO api_tokens (user_id, name, token_prefix, token_hash, created_at, expires_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![user_id, name, token_prefix, token_hash, now, expires_at],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row(
            &format!("SELECT {TOKEN_COLUMNS} FROM api_tokens WHERE id = ?1"),
            params![id],
            row_to_token,
        )
    })
    .await
}

/// Creates a token only while the JWT session key is still current, so a
/// concurrent logout/password change cannot be raced by a delayed request body.
#[allow(clippy::too_many_arguments)]
pub async fn create_for_jwt_session(
    pool: &Pool,
    user_id: i64,
    name: &str,
    token_prefix: &str,
    token_hash: &str,
    expires_at: Option<i64>,
    sid: &str,
    jti: &str,
) -> Result<Option<ApiToken>, AppError> {
    let name = name.to_string();
    let token_prefix = token_prefix.to_string();
    let token_hash = token_hash.to_string();
    let sid = sid.to_string();
    let jti = jti.to_string();
    let now = chrono::Utc::now().timestamp();
    db::interact(pool, move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let session_ok: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sessions \
             WHERE id = ?1 AND jti = ?2 AND revoked_at IS NULL AND expires_at > ?3",
            params![sid, jti, now],
            |row| row.get(0),
        )?;
        if session_ok == 0 {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO api_tokens (user_id, name, token_prefix, token_hash, created_at, expires_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![user_id, name, token_prefix, token_hash, now, expires_at],
        )?;
        let id = tx.last_insert_rowid();
        let row = tx.query_row(
            &format!("SELECT {TOKEN_COLUMNS} FROM api_tokens WHERE id = ?1"),
            params![id],
            row_to_token,
        )?;
        tx.commit()?;
        Ok(Some(row))
    })
    .await
}

/// Returns the token row only if it exists and has not expired.
pub async fn find_valid_by_hash(
    pool: &Pool,
    token_hash: &str,
    now: i64,
) -> Result<Option<ApiToken>, AppError> {
    let token_hash = token_hash.to_string();

    db::interact(pool, move |conn| {
        conn.query_row(
            &format!(
                "SELECT {TOKEN_COLUMNS} FROM api_tokens \
                 WHERE token_hash = ?1 AND (expires_at IS NULL OR expires_at > ?2)"
            ),
            params![token_hash, now],
            row_to_token,
        )
        .optional()
    })
    .await
}

pub async fn list_by_user(pool: &Pool, user_id: i64) -> Result<Vec<ApiToken>, AppError> {
    db::interact(pool, move |conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {TOKEN_COLUMNS} FROM api_tokens WHERE user_id = ?1 ORDER BY created_at DESC"
        ))?;
        let tokens = stmt
            .query_map(params![user_id], row_to_token)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tokens)
    })
    .await
}

pub async fn revoke(pool: &Pool, user_id: i64, id: i64) -> Result<bool, AppError> {
    let removed = db::interact(pool, move |conn| {
        conn.execute(
            "DELETE FROM api_tokens WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
        )
    })
    .await?;
    Ok(removed > 0)
}

/// Deletes every token belonging to `user_id` (e.g. after a password change).
pub async fn revoke_all(pool: &Pool, user_id: i64) -> Result<usize, AppError> {
    db::interact(pool, move |conn| {
        conn.execute(
            "DELETE FROM api_tokens WHERE user_id = ?1",
            params![user_id],
        )
    })
    .await
}

/// Returns whether the token id still exists and has not expired.
pub async fn is_active_by_id(pool: &Pool, id: i64, now: i64) -> Result<bool, AppError> {
    let count: i64 = db::interact(pool, move |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM api_tokens WHERE id = ?1 AND (expires_at IS NULL OR expires_at > ?2)",
            params![id, now],
            |row| row.get(0),
        )
    })
    .await?;
    Ok(count > 0)
}

/// Records token usage, throttled so one token writes at most once a minute.
pub async fn touch_last_used(pool: &Pool, id: i64, now: i64) -> Result<(), AppError> {
    db::interact(pool, move |conn| {
        conn.execute(
            "UPDATE api_tokens SET last_used_at = ?2 \
             WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at < ?2 - ?3)",
            params![id, now, LAST_USED_THROTTLE_SECS],
        )
        .map(|_| ())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic_and_distinguishes_tokens() {
        let a = hash_token("rf_abc");
        assert_eq!(a, hash_token("rf_abc"));
        assert_ne!(a, hash_token("rf_abd"));
        // Hex-encoded blake3 output is 64 characters.
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
