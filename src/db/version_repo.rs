//! Repository for file version history metadata. Payloads live in
//! `<data_dir>/versions` keyed by content hash.

use deadpool_sqlite::Pool;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::Serialize;

use crate::db;
use crate::error::AppError;

const VERSION_COLUMNS: &str = "id, path, version, content_hash, size_bytes, created_at";

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct VersionEntry {
    pub id: i64,
    pub path: String,
    pub version: i64,
    #[serde(skip)]
    pub content_hash: String,
    pub size_bytes: i64,
    pub created_at: i64,
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<VersionEntry> {
    Ok(VersionEntry {
        id: row.get(0)?,
        path: row.get(1)?,
        version: row.get(2)?,
        content_hash: row.get(3)?,
        size_bytes: row.get(4)?,
        created_at: row.get(5)?,
    })
}

/// Inserts the next version for `path`.
pub async fn insert(
    pool: &Pool,
    path: &str,
    content_hash: &str,
    size_bytes: i64,
) -> Result<VersionEntry, AppError> {
    let path = path.to_string();
    let content_hash = content_hash.to_string();
    let now = chrono::Utc::now().timestamp();

    db::interact(pool, move |conn| {
        // Take the write lock up front. A deferred transaction that reads and
        // then writes fails with SQLITE_BUSY without waiting for busy_timeout
        // if another connection commits in between, losing the version.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let next_version: i64 = tx.query_row(
            "SELECT COALESCE(MAX(version), 0) + 1 FROM file_versions WHERE path = ?1",
            params![path],
            |row| row.get(0),
        )?;

        tx.execute(
            "INSERT INTO file_versions (path, version, content_hash, size_bytes, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![path, next_version, content_hash, size_bytes, now],
        )?;

        let id = tx.last_insert_rowid();
        let entry = tx.query_row(
            &format!("SELECT {VERSION_COLUMNS} FROM file_versions WHERE id = ?1"),
            params![id],
            row_to_entry,
        )?;

        tx.commit()?;
        Ok(entry)
    })
    .await
}

/// Content hash of the most recent snapshot for `path`, if any.
pub async fn latest_hash(pool: &Pool, path: &str) -> Result<Option<String>, AppError> {
    let path = path.to_string();
    db::interact(pool, move |conn| {
        conn.query_row(
            "SELECT content_hash FROM file_versions WHERE path = ?1 \
             ORDER BY version DESC LIMIT 1",
            params![path],
            |row| row.get(0),
        )
        .optional()
    })
    .await
}

pub async fn list(pool: &Pool, path: &str) -> Result<Vec<VersionEntry>, AppError> {
    let path = path.to_string();
    db::interact(pool, move |conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {VERSION_COLUMNS} FROM file_versions WHERE path = ?1 \
             ORDER BY version DESC"
        ))?;
        let entries = stmt
            .query_map(params![path], row_to_entry)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(entries)
    })
    .await
}

pub async fn find(pool: &Pool, id: i64) -> Result<Option<VersionEntry>, AppError> {
    db::interact(pool, move |conn| {
        conn.query_row(
            &format!("SELECT {VERSION_COLUMNS} FROM file_versions WHERE id = ?1"),
            params![id],
            row_to_entry,
        )
        .optional()
    })
    .await
}

/// Keeps only the newest `keep` versions of `path`. Returns removed hashes
/// (candidates for blob cleanup).
pub async fn trim_path(pool: &Pool, path: &str, keep: u32) -> Result<Vec<String>, AppError> {
    let path = path.to_string();
    db::interact(pool, move |conn| {
        let mut stmt = conn.prepare(
            "SELECT content_hash FROM file_versions \
             WHERE path = ?1 AND id NOT IN ( \
                 SELECT id FROM file_versions WHERE path = ?1 \
                 ORDER BY version DESC LIMIT ?2 \
             )",
        )?;
        let hashes = stmt
            .query_map(params![path, keep], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        conn.execute(
            "DELETE FROM file_versions WHERE path = ?1 AND id NOT IN ( \
                 SELECT id FROM file_versions WHERE path = ?1 \
                 ORDER BY version DESC LIMIT ?2 \
             )",
            params![path, keep],
        )?;

        Ok(hashes)
    })
    .await
}

/// Deletes versions older than `cutoff_ts`. Returns removed hashes.
pub async fn delete_older_than(pool: &Pool, cutoff_ts: i64) -> Result<Vec<String>, AppError> {
    db::interact(pool, move |conn| {
        let mut stmt =
            conn.prepare("SELECT content_hash FROM file_versions WHERE created_at < ?1")?;
        let hashes = stmt
            .query_map(params![cutoff_ts], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        conn.execute(
            "DELETE FROM file_versions WHERE created_at < ?1",
            params![cutoff_ts],
        )?;

        Ok(hashes)
    })
    .await
}

/// Removes all version rows of a path (used when an item is purged forever).
pub async fn delete_for_path(pool: &Pool, path: &str) -> Result<Vec<String>, AppError> {
    let path = path.to_string();
    db::interact(pool, move |conn| {
        let mut stmt = conn.prepare("SELECT content_hash FROM file_versions WHERE path = ?1")?;
        let hashes = stmt
            .query_map(params![path], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        conn.execute("DELETE FROM file_versions WHERE path = ?1", params![path])?;
        Ok(hashes)
    })
    .await
}

/// Re-keys each `(old, new)` path pair in one transaction. The two sets of
/// paths must not overlap.
pub(crate) async fn move_paths(pool: &Pool, moves: Vec<(String, String)>) -> Result<(), AppError> {
    db::interact(pool, move |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (old, new) in &moves {
            // Offset past any versions already at `new`: (path, version) is unique.
            let offset: i64 = tx.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM file_versions WHERE path = ?1",
                params![new],
                |row| row.get(0),
            )?;
            tx.execute(
                "UPDATE file_versions SET path = ?2, version = version + ?3 WHERE path = ?1",
                params![old, new, offset],
            )?;
        }
        tx.commit()
    })
    .await
}

/// Deletes version rows for `path` and all descendants (`path/...`). When
/// `not_after` is set, only rows created at or before that timestamp are
/// removed (used by trash purge to preserve versions of a newer reused path).
pub(crate) async fn delete_for_path_tree(
    pool: &Pool,
    path: &str,
    not_after: Option<i64>,
) -> Result<Vec<String>, AppError> {
    let path = path.to_string();
    // An exact prefix comparison: LIKE ignores ASCII case, paths do not.
    let prefix = format!("{path}/");
    db::interact(pool, move |conn| {
        let sql_rows = "SELECT content_hash FROM file_versions \
            WHERE (path = ?1 OR substr(path, 1, length(?2)) = ?2) \
              AND (?3 IS NULL OR created_at <= ?3)";
        let mut stmt = conn.prepare(sql_rows)?;
        let hashes = stmt
            .query_map(params![path, prefix, not_after], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        conn.execute(
            "DELETE FROM file_versions WHERE (path = ?1 OR substr(path, 1, length(?2)) = ?2) \
             AND (?3 IS NULL OR created_at <= ?3)",
            params![path, prefix, not_after],
        )?;
        Ok(hashes)
    })
    .await
}

/// Hashes still referenced by at least one version row.
pub async fn referenced_hashes(pool: &Pool) -> Result<Vec<String>, AppError> {
    db::interact(pool, |conn| {
        let mut stmt = conn.prepare("SELECT DISTINCT content_hash FROM file_versions")?;
        let hashes = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(hashes)
    })
    .await
}

/// All paths that currently have version rows.
pub async fn distinct_paths(pool: &Pool) -> Result<Vec<String>, AppError> {
    db::interact(pool, |conn| {
        let mut stmt = conn.prepare("SELECT DISTINCT path FROM file_versions")?;
        let paths = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(paths)
    })
    .await
}
