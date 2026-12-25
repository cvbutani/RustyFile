//! Database snapshots (SQLite online backup) and restoring from one.
//!
//! A snapshot holds password hashes and 2FA secrets, so it is only ever created
//! owner-only. Versions, trash and user files are not part of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::Context;
use rusqlite::{Connection, OpenFlags};
use tokio_util::sync::CancellationToken;

use crate::config::AppConfig;

const PREFIX: &str = "rustyfile-";
/// Copies of the database a restore replaced. Never pruned.
const PRE_RESTORE_PREFIX: &str = "pre-restore-";
const SUFFIX: &str = ".db";
const PARTIAL_SUFFIX: &str = ".partial";
/// How often the schedule is checked.
const CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);
const LOCK_FILE: &str = "server.lock";

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct Snapshot {
    /// File name inside the backup directory; `restore` accepts it.
    pub name: String,
    pub size: u64,
    /// Unix seconds.
    pub created_at: u64,
}

pub fn backup_dir(config: &AppConfig) -> PathBuf {
    Path::new(&config.data_dir).join("backups")
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Creates an empty owner-only file that must not exist yet.
fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn timestamp() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ").to_string()
}

/// Copies the database at `source` to `dest` as one self-contained file.
fn copy_database(source: &Path, dest: &Path) -> anyhow::Result<()> {
    let mut partial = dest.as_os_str().to_os_string();
    partial.push(PARTIAL_SUFFIX);
    let partial = PathBuf::from(partial);

    let result = (|| -> anyhow::Result<()> {
        create_private_file(&partial)?;
        let from = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        from.busy_timeout(Duration::from_secs(30))?;
        let mut to = Connection::open(&partial)?;
        {
            let backup = rusqlite::backup::Backup::new(&from, &mut to)?;
            // All pages in one step: a stepped copy restarts whenever the
            // server writes, and in WAL mode this does not block writers.
            let mut attempts = 0;
            while backup.step(-1)? != rusqlite::backup::StepResult::Done {
                attempts += 1;
                anyhow::ensure!(attempts < 300, "the database stayed busy");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        // The copy inherits WAL mode, which would leave side files next to it.
        to.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?;
        to.close().map_err(|(_, e)| e)?;
        std::fs::rename(&partial, dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

/// Snapshots in the backup directory, newest first.
pub fn list(dir: &Path) -> std::io::Result<Vec<Snapshot>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut snapshots = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(PREFIX) || !name.ends_with(SUFFIX) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let created_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        snapshots.push(Snapshot {
            name,
            size: meta.len(),
            created_at,
        });
    }
    // Names carry the time, so they order correctly even if files were copied.
    snapshots.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(snapshots)
}

/// Takes a snapshot, then removes all but the newest `keep` (0 keeps all).
/// Blocking.
pub fn create(db_path: &Path, dir: &Path, keep: u32) -> anyhow::Result<Snapshot> {
    create_private_dir(dir)?;
    let name = format!("{PREFIX}{}{SUFFIX}", timestamp());
    copy_database(db_path, &dir.join(&name))?;

    if keep > 0 {
        for old in list(dir)?.into_iter().skip(keep as usize) {
            if let Err(e) = std::fs::remove_file(dir.join(&old.name)) {
                tracing::warn!("Could not remove old backup {}: {e}", old.name);
            }
        }
    }

    list(dir)?
        .into_iter()
        .find(|s| s.name == name)
        .context("the new snapshot disappeared")
}

/// Takes a snapshot whenever the newest one is older than the interval, so the
/// schedule holds across restarts.
pub async fn run_schedule(config: Arc<AppConfig>, shutdown: CancellationToken) {
    let dir = backup_dir(&config);
    // Partial files of a backup the last shutdown interrupted.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .ends_with(PARTIAL_SUFFIX)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    if config.backup_interval_hours == 0 {
        return;
    }
    let interval = Duration::from_secs(config.backup_interval_hours.saturating_mul(3600));

    loop {
        let db_path = config.db_path();
        let dir = dir.clone();
        let keep = config.backup_keep;
        let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_secs();
            let due = list(&dir)?.first().map_or(true, |s| {
                now.saturating_sub(s.created_at) >= interval.as_secs()
            });
            if due {
                let snapshot = create(&db_path, &dir, keep)?;
                tracing::info!(name = %snapshot.name, "Database backup written");
            }
            Ok(())
        })
        .await;
        match result {
            Ok(Err(e)) => tracing::error!("Database backup failed: {e:#}"),
            Err(e) => tracing::error!("Database backup task failed: {e}"),
            Ok(Ok(())) => {}
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(CHECK_INTERVAL) => {}
        }
    }
}

/// Held by a running server, and by `restore`, so they cannot overlap.
pub struct DataDirLock(#[allow(dead_code)] std::fs::File);

pub fn lock_data_dir(data_dir: &Path) -> anyhow::Result<DataDirLock> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(data_dir.join(LOCK_FILE))?;
    fs4::FileExt::try_lock(&file).map_err(|e| {
        anyhow::anyhow!(
            "cannot lock {}: {e}. Is a server already using this data directory?",
            data_dir.display()
        )
    })?;
    Ok(DataDirLock(file))
}

/// Refuses anything that is not an intact database this version can read.
fn check_snapshot(path: &Path) -> anyhow::Result<()> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .context("not a readable SQLite database")?;
    anyhow::ensure!(integrity == "ok", "the snapshot is damaged: {integrity}");
    let version: i64 = conn
        .query_row(
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .context("not a RustyDrive database")?;
    anyhow::ensure!(
        version <= crate::db::SCHEMA_VERSION,
        "the snapshot is from a newer RustyDrive (schema {version})"
    );
    conn.query_row("SELECT COUNT(*) FROM users", [], |_| Ok(()))
        .context("not a RustyDrive database")?;
    Ok(())
}

#[derive(Debug)]
pub struct Restored {
    pub from: PathBuf,
    /// Where the replaced database was saved, if there was one.
    pub previous: Option<PathBuf>,
}

/// Replaces the database with `snapshot`, a path or the name of a file in the
/// backup directory. The server must be stopped. Web sessions and share links
/// are dropped, so that a restore cannot bring back a session that was signed
/// out, or a public link that was revoked, since.
pub fn restore(config: &AppConfig, snapshot: &str) -> anyhow::Result<Restored> {
    let data_dir = Path::new(&config.data_dir);
    anyhow::ensure!(
        data_dir.is_dir(),
        "data directory {} does not exist",
        data_dir.display()
    );
    let _lock = lock_data_dir(data_dir)?;

    let dir = backup_dir(config);
    let mut source = PathBuf::from(snapshot);
    if !source.is_file() {
        source = dir.join(snapshot);
    }
    anyhow::ensure!(source.is_file(), "no such snapshot: {snapshot}");

    let db_path = config.db_path();
    let staged = data_dir.join(format!("restore-{}{PARTIAL_SUFFIX}", timestamp()));
    let result = (|| -> anyhow::Result<Option<PathBuf>> {
        let mut to = create_private_file(&staged)?;
        std::io::copy(&mut std::fs::File::open(&source)?, &mut to)?;
        to.sync_all()?;
        drop(to);
        check_snapshot(&staged)?;
        {
            let conn = Connection::open(&staged)?;
            conn.execute("DELETE FROM sessions", [])?;
            // Snapshots taken before share links have no such table.
            let has_shares: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'shares')",
                [],
                |row| row.get(0),
            )?;
            if has_shares {
                conn.execute("DELETE FROM shares", [])?;
            }
            conn.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?;
            conn.close().map_err(|(_, e)| e)?;
        }

        let mut previous = None;
        if db_path.is_file() {
            create_private_dir(&dir)?;
            let saved = dir.join(format!("{PRE_RESTORE_PREFIX}{}{SUFFIX}", timestamp()));
            if let Err(e) = copy_database(&db_path, &saved) {
                // A damaged database is the usual reason to restore.
                tracing::warn!("Saving the current database as raw files: {e:#}");
                for side in ["", "-wal"] {
                    let from = with_suffix(&db_path, side);
                    if from.is_file() {
                        let mut to = create_private_file(&with_suffix(&saved, side))?;
                        std::io::copy(&mut std::fs::File::open(from)?, &mut to)?;
                    }
                }
            }
            previous = Some(saved);
        }

        // A write-ahead log left in place would be replayed onto the new file.
        for side in ["-wal", "-shm"] {
            match std::fs::remove_file(with_suffix(&db_path, side)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        std::fs::rename(&staged, &db_path)?;
        Ok(previous)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    Ok(Restored {
        previous: result?,
        from: source,
    })
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut joined = path.as_os_str().to_os_string();
    joined.push(suffix);
    joined.into()
}
