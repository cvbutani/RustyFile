//! The activity log: one row per action, saying who did what, to which path,
//! when and through which client.

use std::time::Duration;

use deadpool_sqlite::Pool;
use rusqlite::params;
use tokio_util::sync::CancellationToken;

use crate::db;
use crate::error::AppError;
use crate::services::access::Caller;

const CLEANUP_INTERVAL_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    SignIn,
    Upload,
    CreateFolder,
    Edit,
    Download,
    Copy,
    Move,
    Trash,
    Delete,
    Restore,
    Purge,
    RestoreVersion,
    Extract,
    CreateUser,
    UpdateUser,
    DeleteUser,
    CreateTag,
    UpdateTag,
    DeleteTag,
    Tag,
    Untag,
    Comment,
    EditComment,
    DeleteComment,
    Share,
    Unshare,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::Upload => "upload",
            Self::CreateFolder => "create_folder",
            Self::Edit => "edit",
            Self::Download => "download",
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Trash => "trash",
            Self::Delete => "delete",
            Self::Restore => "restore",
            Self::Purge => "purge",
            Self::RestoreVersion => "restore_version",
            Self::Extract => "extract",
            Self::CreateUser => "create_user",
            Self::UpdateUser => "update_user",
            Self::DeleteUser => "delete_user",
            Self::CreateTag => "create_tag",
            Self::UpdateTag => "update_tag",
            Self::DeleteTag => "delete_tag",
            Self::Tag => "tag",
            Self::Untag => "untag",
            Self::Comment => "comment",
            Self::EditComment => "edit_comment",
            Self::DeleteComment => "delete_comment",
            Self::Share => "share",
            Self::Unshare => "unshare",
        }
    }
}

/// Logs an action on a stored (root-relative) path. A failure is logged and
/// not returned: the action has already happened.
pub async fn record(
    pool: &Pool,
    caller: &Caller,
    action: Action,
    path: Option<&str>,
    dest_path: Option<&str>,
) {
    let ts = chrono::Utc::now().timestamp();
    let user_id = caller.user_id;
    let username = caller.username.clone();
    let client = caller.client.as_str();
    let path = path.map(str::to_string);
    let dest_path = dest_path.map(str::to_string);
    let result = db::interact(pool, move |conn| {
        conn.execute(
            "INSERT INTO activity (ts, user_id, username, action, path, dest_path, client) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                ts,
                user_id,
                username,
                action.as_str(),
                path,
                dest_path,
                client
            ],
        )
    })
    .await;
    if let Err(e) = result {
        tracing::warn!(action = action.as_str(), "Failed to record activity: {e}");
    }
}

/// A stored row, with physical paths.
#[derive(Debug)]
pub(crate) struct Row {
    pub id: i64,
    pub ts: i64,
    pub username: String,
    pub action: String,
    pub path: Option<String>,
    pub dest_path: Option<String>,
    pub client: String,
}

/// Up to `limit` rows older than `before`, newest first. With `only`, the rows
/// by that user and those whose path the condition accepts.
pub(crate) async fn list(
    pool: &Pool,
    only: Option<&Caller>,
    before: Option<i64>,
    limit: u32,
) -> Result<Vec<Row>, AppError> {
    let mut sql = String::from(
        "SELECT id, ts, username, action, path, dest_path, client FROM activity \
         WHERE id < ?",
    );
    let mut values: Vec<Box<dyn rusqlite::types::ToSql + Send>> =
        vec![Box::new(before.unwrap_or(i64::MAX))];
    if let Some(caller) = only {
        let shared = crate::services::access::SHARED_DIR;
        sql.push_str(
            " AND (user_id = ? OR path = ? OR (path >= ? AND path < ?) \
             OR dest_path = ? OR (dest_path >= ? AND dest_path < ?))",
        );
        values.push(Box::new(caller.user_id));
        for _ in 0..2 {
            values.push(Box::new(shared.to_string()));
            values.push(Box::new(format!("{shared}/")));
            values.push(Box::new(format!("{shared}0")));
        }
    }
    sql.push_str(" ORDER BY id DESC LIMIT ?");
    values.push(Box::new(limit));

    db::interact(pool, move |conn| {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok(Row {
                    id: row.get(0)?,
                    ts: row.get(1)?,
                    username: row.get(2)?,
                    action: row.get(3)?,
                    path: row.get(4)?,
                    dest_path: row.get(5)?,
                    client: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
    .await
}

/// Spawns the daily pruning task. `retention_days = 0` keeps everything.
pub fn spawn_cleanup_task(db: Pool, retention_days: u64, shutdown: CancellationToken) {
    if retention_days == 0 {
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(CLEANUP_INTERVAL_SECS));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let cutoff = chrono::Utc::now().timestamp()
                        .saturating_sub((retention_days.saturating_mul(86_400)) as i64);
                    if let Err(e) = prune_older_than(&db, cutoff).await {
                        tracing::warn!("Activity log cleanup error: {e}");
                    }
                }
            }
        }
    });
}

pub async fn prune_older_than(pool: &Pool, cutoff_ts: i64) -> Result<usize, AppError> {
    db::interact(pool, move |conn| {
        conn.execute("DELETE FROM activity WHERE ts < ?1", params![cutoff_ts])
    })
    .await
}
