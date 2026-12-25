mod helpers;

use helpers::TestApp;
use rusqlite::Connection;
use rustydrive::config::AppConfig;
use rustydrive::services::backup;
use tempfile::TempDir;

fn config(data: &TempDir) -> AppConfig {
    AppConfig {
        data_dir: data.path().to_string_lossy().into_owned(),
        ..AppConfig::default()
    }
}

/// The smallest database `restore` accepts, plus a marker to tell copies apart.
fn make_database(config: &AppConfig, marker: &str) {
    let conn = Connection::open(config.db_path()).unwrap();
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))
        .unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE settings (key TEXT PRIMARY KEY, value BLOB);
         INSERT INTO settings VALUES ('schema_version', {});
         CREATE TABLE users (id INTEGER);
         CREATE TABLE sessions (id TEXT);
         INSERT INTO sessions VALUES ('signed-in');
         CREATE TABLE shares (id INTEGER);
         INSERT INTO shares VALUES (1);
         CREATE TABLE marker (value TEXT);
         INSERT INTO marker VALUES ('{marker}');",
        rustydrive::db::SCHEMA_VERSION
    ))
    .unwrap();
}

fn read(path: &std::path::Path, sql: &str) -> String {
    let conn = Connection::open(path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn restore_brings_back_the_snapshot_and_keeps_the_replaced_database() {
    let data = TempDir::new().unwrap();
    let config = config(&data);
    make_database(&config, "before");
    let dir = backup::backup_dir(&config);
    let snapshot = backup::create(&config.db_path(), &dir, 7).unwrap();

    // Left open, so the change stays in the write-ahead log.
    let conn = Connection::open(config.db_path()).unwrap();
    conn.execute("UPDATE marker SET value = 'after'", [])
        .unwrap();
    drop(conn);

    let restored = backup::restore(&config, &snapshot.name).unwrap();

    assert_eq!(
        read(&config.db_path(), "SELECT value FROM marker"),
        "before"
    );
    let previous = restored.previous.unwrap();
    assert_eq!(read(&previous, "SELECT value FROM marker"), "after");
    let conn = Connection::open(config.db_path()).unwrap();
    let sessions: i64 = conn
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sessions, 0);
    let shares: i64 = conn
        .query_row("SELECT COUNT(*) FROM shares", [], |row| row.get(0))
        .unwrap();
    assert_eq!(shares, 0, "a revoked link must not come back");
}

#[test]
fn restore_refuses_while_locked_and_rejects_other_files() {
    let data = TempDir::new().unwrap();
    let config = config(&data);
    make_database(&config, "kept");
    let dir = backup::backup_dir(&config);
    let snapshot = backup::create(&config.db_path(), &dir, 7).unwrap();

    let lock = backup::lock_data_dir(data.path()).unwrap();
    assert!(backup::restore(&config, &snapshot.name).is_err());
    drop(lock);

    let junk = data.path().join("junk.db");
    std::fs::write(&junk, b"not a database").unwrap();
    assert!(backup::restore(&config, &junk.to_string_lossy()).is_err());
    assert!(backup::restore(&config, "missing.db").is_err());
    assert_eq!(read(&config.db_path(), "SELECT value FROM marker"), "kept");
}

#[test]
fn old_snapshots_are_pruned() {
    let data = TempDir::new().unwrap();
    let config = config(&data);
    make_database(&config, "x");
    let dir = backup::backup_dir(&config);
    let mut names = Vec::new();
    for _ in 0..3 {
        names.push(backup::create(&config.db_path(), &dir, 2).unwrap().name);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let left: Vec<String> = backup::list(&dir)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(left, [names[2].clone(), names[1].clone()]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(&left[0])).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn admin_takes_and_lists_snapshots() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = app.url("/api/system/backups");

    let resp = app
        .client
        .post(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let created: serde_json::Value = resp.json().await.unwrap();

    let resp = app
        .client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let listed: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(listed["backups"][0]["name"], created["name"]);
}

#[tokio::test]
async fn backups_are_for_admins_only() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = app.url("/api/system/backups");
    assert_eq!(app.client.get(&url).send().await.unwrap().status(), 401);

    app.db
        .get()
        .await
        .unwrap()
        .interact(|conn| conn.execute("UPDATE users SET role = 'user'", []))
        .await
        .unwrap()
        .unwrap();
    for request in [app.client.get(&url), app.client.post(&url)] {
        let resp = request.bearer_auth(&token).send().await.unwrap();
        assert_eq!(resp.status(), 403);
    }
}

/// `restore` refuses snapshots newer than `SCHEMA_VERSION`, so a new migration
/// must raise it.
#[tokio::test]
async fn schema_version_constant_matches_the_migrations() {
    let app = TestApp::spawn().await;
    let version: i64 = app
        .db
        .get()
        .await
        .unwrap()
        .interact(|conn| {
            conn.query_row(
                "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(version, rustydrive::db::SCHEMA_VERSION);
}
