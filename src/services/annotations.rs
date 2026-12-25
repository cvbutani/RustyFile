//! What users attach to a file or folder (tags and comments), and how it
//! follows the item. Paths are stored paths; `trash_id` 0 means a live item,
//! and a negative one an item on its way to the trash.
//!
//! These functions check no access: callers resolve the path first.

use std::sync::atomic::{AtomicI64, Ordering};

use deadpool_sqlite::Pool;
use rusqlite::params;

use crate::db;
use crate::error::AppError;

const TABLES: [&str; 2] = ["tagged", "comments"];

/// `path = ?1` or below it.
const AT_OR_BELOW: &str = "(path = ?1 OR (path >= ?1 || '/' AND path < ?1 || '0'))";

/// Carries everything on `from`, and below it, over to `to`.
pub(crate) async fn rename(pool: &Pool, from: &str, to: &str) -> Result<(), AppError> {
    if from.is_empty() || to.is_empty() || from == to {
        return Ok(());
    }
    let (from, to) = (from.to_string(), to.to_string());
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for table in TABLES {
            tx.execute(
                &format!(
                    "UPDATE OR REPLACE {table} SET path = ?2 || substr(path, length(?1) + 1) \
                     WHERE trash_id = 0 AND {AT_OR_BELOW}"
                ),
                params![from, to],
            )?;
        }
        tx.commit()
    })
    .await
}

/// Drops what live items at and below `path` carry: they are gone for good.
pub(crate) async fn remove(pool: &Pool, path: &str) -> Result<(), AppError> {
    if path.is_empty() {
        return Ok(());
    }
    let path = path.to_string();
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for table in TABLES {
            tx.execute(
                &format!("DELETE FROM {table} WHERE trash_id = 0 AND {AT_OR_BELOW}"),
                params![path],
            )?;
        }
        tx.commit()
    })
    .await
}

/// Sets aside what `path` carries while it is the trash entry `trash_id`.
pub(crate) async fn trash(pool: &Pool, path: &str, trash_id: i64) -> Result<(), AppError> {
    let path = path.to_string();
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for table in TABLES {
            tx.execute(
                &format!(
                    "UPDATE OR REPLACE {table} SET trash_id = ?2 \
                     WHERE trash_id = 0 AND {AT_OR_BELOW}"
                ),
                params![path, trash_id],
            )?;
        }
        tx.commit()
    })
    .await
}

/// A temporary `trash_id` for an item about to move to the trash. What it
/// carries is set aside under it first, so that the watcher, which sees the file
/// disappear, does not take it for deleted.
pub(crate) fn hold_id() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(-1);
    NEXT.fetch_sub(1, Ordering::Relaxed)
}

/// Moves what is set aside under `held` to `trash_id` (0 makes it live again).
pub(crate) async fn settle(pool: &Pool, held: i64, trash_id: i64) -> Result<(), AppError> {
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for table in TABLES {
            tx.execute(
                &format!("UPDATE OR REPLACE {table} SET trash_id = ?2 WHERE trash_id = ?1"),
                params![held, trash_id],
            )?;
        }
        tx.commit()
    })
    .await
}

/// Puts back what the trash entry `trash_id` held, under `to` if the item came
/// back somewhere else than `from`.
pub(crate) async fn restore(
    pool: &Pool,
    trash_id: i64,
    from: &str,
    to: &str,
) -> Result<(), AppError> {
    let (from, to) = (from.to_string(), to.to_string());
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for table in TABLES {
            // Nothing was at `to`, so whatever is keyed there is left over.
            tx.execute(
                &format!("DELETE FROM {table} WHERE trash_id = 0 AND {AT_OR_BELOW}"),
                params![to],
            )?;
            tx.execute(
                &format!(
                    "UPDATE OR REPLACE {table} \
                     SET path = ?2 || substr(path, length(?1) + 1), trash_id = 0 \
                     WHERE trash_id = ?3"
                ),
                params![from, to, trash_id],
            )?;
        }
        tx.commit()
    })
    .await
}

/// Drops what the trash entry `trash_id` held.
pub(crate) async fn purge(pool: &Pool, trash_id: i64) -> Result<(), AppError> {
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for table in TABLES {
            tx.execute(
                &format!("DELETE FROM {table} WHERE trash_id = ?1"),
                params![trash_id],
            )?;
        }
        tx.commit()
    })
    .await
}
