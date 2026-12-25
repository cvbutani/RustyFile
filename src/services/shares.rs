//! Stored share links. Rows are keyed by physical path, so renames move them
//! and removals revoke them: a later file at the same path must not inherit a
//! link.

use deadpool_sqlite::Pool;
use rusqlite::{params, OptionalExtension, Row};

use crate::db;
use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct Share {
    pub id: i64,
    pub user_id: i64,
    /// Physical path of the shared file or folder.
    pub path: String,
    pub is_dir: bool,
    pub password_hash: Option<String>,
    pub expires_at: Option<i64>,
    pub max_downloads: Option<i64>,
    pub download_count: i64,
    pub created_at: i64,
}

impl Share {
    pub fn is_expired(&self, now: i64) -> bool {
        self.expires_at.is_some_and(|at| at <= now)
    }

    pub fn is_used_up(&self) -> bool {
        self.max_downloads
            .is_some_and(|max| self.download_count >= max)
    }
}

pub(crate) struct NewShare {
    pub token_hash: String,
    pub user_id: i64,
    pub path: String,
    pub is_dir: bool,
    pub password_hash: Option<String>,
    pub expires_at: Option<i64>,
    pub max_downloads: Option<i64>,
}

const COLUMNS: &str = "id, user_id, path, is_dir, password_hash, expires_at, max_downloads, \
                       download_count, created_at";

/// The path `?1` itself and everything below it.
const UNDER_PATH: &str = "(path = ?1 OR (path >= ?1 || '/' AND path < ?1 || '0'))";

fn from_row(row: &Row) -> rusqlite::Result<Share> {
    Ok(Share {
        id: row.get(0)?,
        user_id: row.get(1)?,
        path: row.get(2)?,
        is_dir: row.get(3)?,
        password_hash: row.get(4)?,
        expires_at: row.get(5)?,
        max_downloads: row.get(6)?,
        download_count: row.get(7)?,
        created_at: row.get(8)?,
    })
}

pub(crate) async fn create(pool: &Pool, new: NewShare) -> Result<Share, AppError> {
    let created_at = chrono::Utc::now().timestamp();
    db::interact(pool, move |conn| {
        conn.query_row(
            &format!(
                "INSERT INTO shares (token_hash, user_id, path, is_dir, password_hash, \
                 expires_at, max_downloads, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) RETURNING {COLUMNS}"
            ),
            params![
                new.token_hash,
                new.user_id,
                new.path,
                new.is_dir,
                new.password_hash,
                new.expires_at,
                new.max_downloads,
                created_at
            ],
            from_row,
        )
    })
    .await
}

pub(crate) async fn find_by_hash(
    pool: &Pool,
    token_hash: String,
) -> Result<Option<Share>, AppError> {
    db::interact(pool, move |conn| {
        conn.query_row(
            &format!("SELECT {COLUMNS} FROM shares WHERE token_hash = ?1"),
            params![token_hash],
            from_row,
        )
        .optional()
    })
    .await
}

/// Every link, newest first.
pub(crate) async fn list(pool: &Pool) -> Result<Vec<Share>, AppError> {
    db::interact(pool, |conn| {
        let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM shares ORDER BY id DESC"))?;
        let rows = stmt
            .query_map([], from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
    .await
}

pub(crate) async fn delete(pool: &Pool, id: i64) -> Result<(), AppError> {
    db::interact(pool, move |conn| {
        conn.execute("DELETE FROM shares WHERE id = ?1", params![id])
    })
    .await?;
    Ok(())
}

pub(crate) async fn delete_by_user(pool: &Pool, user_id: i64) -> Result<(), AppError> {
    db::interact(pool, move |conn| {
        conn.execute("DELETE FROM shares WHERE user_id = ?1", params![user_id])
    })
    .await?;
    Ok(())
}

/// Takes one download from the link. False when none are left.
pub(crate) async fn count_download(pool: &Pool, id: i64) -> Result<bool, AppError> {
    let changed = db::interact(pool, move |conn| {
        conn.execute(
            "UPDATE shares SET download_count = download_count + 1 WHERE id = ?1 \
             AND (max_downloads IS NULL OR download_count < max_downloads)",
            params![id],
        )
    })
    .await?;
    Ok(changed == 1)
}

/// Revokes the links to `path` and to anything below it. A failure is logged,
/// not returned: the removal has already happened.
pub(crate) async fn remove_under(pool: &Pool, path: &str) {
    if path.is_empty() {
        return;
    }
    let owned = path.to_string();
    let result = db::interact(pool, move |conn| {
        conn.execute(
            &format!("DELETE FROM shares WHERE {UNDER_PATH}"),
            params![owned],
        )
    })
    .await;
    if let Err(e) = result {
        tracing::warn!(path, "Failed to revoke share links: {e}");
    }
}

/// Keeps links with what was renamed from `old` to `new`.
pub(crate) async fn move_under(pool: &Pool, old: &str, new: &str) {
    if old.is_empty() || new.is_empty() || old == new {
        return;
    }
    let (from, to) = (old.to_string(), new.to_string());
    let result = db::interact(pool, move |conn| {
        conn.execute(
            &format!(
                "UPDATE shares SET path = ?2 || substr(path, length(?1) + 1) WHERE {UNDER_PATH}"
            ),
            params![from, to],
        )
    })
    .await;
    if let Err(e) = result {
        tracing::warn!(from = old, to = new, "Failed to move share links: {e}");
    }
}
