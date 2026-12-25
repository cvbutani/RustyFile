//! Contract of bulk restore and empty trash.

mod helpers;

use helpers::TestApp;
use serde_json::{json, Value};

async fn send(request: reqwest::RequestBuilder) -> u16 {
    request
        .send()
        .await
        .expect("Failed to send request")
        .status()
        .as_u16()
}

#[tokio::test]
async fn bulk_trash_requires_auth() {
    let app = TestApp::spawn().await;
    let restore = app.client.post(app.url("/api/trash/restore"));
    assert_eq!(send(restore.json(&json!({ "ids": [1] }))).await, 401);
    assert_eq!(send(app.client.delete(app.url("/api/trash"))).await, 401);
}

#[tokio::test]
async fn bulk_restore_limits_items() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for ids in [vec![], vec![1; 1001]] {
        let restore = app
            .client
            .post(app.url("/api/trash/restore"))
            .bearer_auth(&token)
            .json(&json!({ "ids": ids }));
        assert_eq!(send(restore).await, 400);
    }
}

/// Trashes `path` and returns the id of its entry.
async fn trash(app: &TestApp, token: &str, path: &str) -> i64 {
    let url = app.url(&format!("/api/fs/{path}"));
    assert_eq!(send(app.client.delete(url).bearer_auth(token)).await, 200);
    entries(app, token)
        .await
        .iter()
        .filter(|e| e["original_path"] == path)
        .filter_map(|e| e["id"].as_i64())
        .max()
        .expect("trashed entry missing")
}

async fn get_json(app: &TestApp, token: &str, url: &str) -> Value {
    let resp = app
        .client
        .get(app.url(url))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 200, "GET {url}");
    resp.json().await.expect("Invalid JSON")
}

async fn entries(app: &TestApp, token: &str) -> Vec<Value> {
    get_json(app, token, "/api/trash").await["entries"]
        .as_array()
        .unwrap()
        .clone()
}

async fn version_count(app: &TestApp, token: &str, path: &str) -> usize {
    let url = format!("/api/versions?path={path}");
    get_json(app, token, &url).await["versions"]
        .as_array()
        .unwrap()
        .len()
}

async fn save(app: &TestApp, token: &str, path: &str, body: &'static str) {
    let url = app.url(&format!("/api/fs/{path}"));
    let request = app.client.put(url).bearer_auth(token).body(body);
    assert_eq!(send(request).await, 200);
}

async fn results(request: reqwest::RequestBuilder) -> Vec<Value> {
    let resp = request.send().await.expect("Failed to send request");
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.expect("Invalid JSON");
    body["results"].as_array().unwrap().clone()
}

async fn restore(app: &TestApp, token: &str, body: Value) -> Vec<Value> {
    let url = app.url("/api/trash/restore");
    results(app.client.post(url).bearer_auth(token).json(&body)).await
}

async fn empty(app: &TestApp, token: &str) -> Vec<Value> {
    results(app.client.delete(app.url("/api/trash")).bearer_auth(token)).await
}

fn statuses(results: &[Value]) -> Vec<u64> {
    results
        .iter()
        .filter_map(|r| r["status"].as_u64())
        .collect()
}

#[tokio::test]
async fn bulk_restore_reports_each_entry_in_request_order() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"a");
    app.write_file("taken.txt", b"old");
    app.write_file("dir/inner.txt", b"inner");
    app.write_file("bad.txt", b"bad");
    let a = trash(&app, &token, "a.txt").await;
    let taken = trash(&app, &token, "taken.txt").await;
    let dir = trash(&app, &token, "dir").await;
    let bad = trash(&app, &token, "bad.txt").await;
    app.write_file("taken.txt", b"new");
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| {
        c.execute(
            "UPDATE trash SET original_path = 'evil.php' WHERE id = ?1",
            [bad],
        )
    })
    .await
    .unwrap()
    .unwrap();

    let ids = [a, 999_999, taken, bad, dir, a];
    let out = restore(&app, &token, json!({ "ids": ids })).await;

    let got: Vec<i64> = out.iter().filter_map(|r| r["id"].as_i64()).collect();
    assert_eq!(got, ids);
    assert_eq!(statuses(&out), [200, 404, 409, 400, 200, 404]);
    assert_eq!(out[0]["path"], "a.txt");
    assert!(out[0].get("error").is_none());
    assert!(out[1]["error"].is_string());
    assert!(out[1].get("path").is_none());
    let root = app.root_dir.path();
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"a");
    assert_eq!(std::fs::read(root.join("dir/inner.txt")).unwrap(), b"inner");
    assert_eq!(std::fs::read(root.join("taken.txt")).unwrap(), b"new");
    assert!(!root.join("evil.php").exists());
    assert_eq!(entries(&app, &token).await.len(), 2);
}

#[tokio::test]
async fn bulk_restore_keeps_history_favorites_search_and_journal() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("note.txt", b"v1");
    save(&app, &token, "note.txt", "v2").await;
    let star = app
        .client
        .put(app.url("/api/favorites/note.txt"))
        .bearer_auth(&token);
    assert!(send(star).await < 300);
    app.write_file("taken.txt", b"old");
    let note = trash(&app, &token, "note.txt").await;
    let taken = trash(&app, &token, "taken.txt").await;
    app.write_file("taken.txt", b"new");
    let cursor = get_json(&app, &token, "/api/changes").await["next_cursor"].clone();

    let out = restore(
        &app,
        &token,
        json!({ "ids": [note, taken], "rename": true }),
    )
    .await;

    assert_eq!(statuses(&out), [200, 200]);
    assert_eq!(out[1]["path"], "taken (restored1).txt");
    assert_eq!(version_count(&app, &token, "note.txt").await, 1);
    let favorites = get_json(&app, &token, "/api/favorites").await;
    assert!(favorites.to_string().contains("note.txt"), "{favorites}");
    let changes = get_json(&app, &token, &format!("/api/changes?since={cursor}")).await;
    assert!(changes.to_string().contains("taken (restored1).txt"));
    let mut found = false;
    for _ in 0..50 {
        let hits = get_json(&app, &token, "/api/fs/search?q=note").await;
        if hits["results"].to_string().contains("note.txt") {
            found = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(found, "restored file is not searchable");
}

#[tokio::test]
async fn empty_trash_purges_every_entry() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    assert!(empty(&app, &token).await.is_empty());

    app.write_file("a.txt", b"a");
    app.write_file("dir/child.txt", b"v1");
    save(&app, &token, "dir/child.txt", "v2").await;
    let a = trash(&app, &token, "a.txt").await;
    let dir = trash(&app, &token, "dir").await;

    let out = empty(&app, &token).await;

    assert_eq!(statuses(&out), [200, 200]);
    let mut ids: Vec<i64> = out.iter().filter_map(|r| r["id"].as_i64()).collect();
    ids.sort_unstable();
    assert_eq!(ids, [a, dir]);
    assert!(entries(&app, &token).await.is_empty());
    let payloads = std::fs::read_dir(app.data_dir.path().join("trash")).unwrap();
    assert_eq!(payloads.count(), 0);
    assert_eq!(version_count(&app, &token, "dir/child.txt").await, 0);
}

#[tokio::test]
async fn empty_trash_carries_on_past_a_failure() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("stuck.txt", b"stuck");
    app.write_file("fine.txt", b"fine");
    let stuck = trash(&app, &token, "stuck.txt").await;
    trash(&app, &token, "fine.txt").await;
    // Claiming a file is a directory makes its removal fail.
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| c.execute("UPDATE trash SET is_dir = 1 WHERE id = ?1", [stuck]))
        .await
        .unwrap()
        .unwrap();

    let out = empty(&app, &token).await;

    let mut got = statuses(&out);
    got.sort_unstable();
    assert_eq!(got, [200, 500]);
    assert_eq!(entries(&app, &token).await.len(), 1);
}

/// Saves history under `from`, trashes `onto`, then renames `from` onto it.
async fn rename_onto_trashed(app: &TestApp, token: &str, from: &str, onto: &str) -> i64 {
    app.write_file(from, b"v1");
    save(app, token, from, "v2").await;
    app.write_file(onto, b"doomed");
    let id = trash(app, token, onto).await;
    let rename = app
        .client
        .patch(app.url(&format!("/api/fs/{from}")))
        .bearer_auth(token)
        .json(&json!({ "destination": onto }));
    assert_eq!(send(rename).await, 200);
    assert_eq!(version_count(app, token, onto).await, 1);
    id
}

#[tokio::test]
async fn empty_trash_keeps_history_of_a_live_file_renamed_onto_a_trashed_path() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    rename_onto_trashed(&app, &token, "live.txt", "old.txt").await;

    assert_eq!(statuses(&empty(&app, &token).await), [200]);

    assert_eq!(version_count(&app, &token, "old.txt").await, 1);
}

#[tokio::test]
async fn purging_one_entry_keeps_history_of_a_live_file() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let id = rename_onto_trashed(&app, &token, "live.txt", "old.txt").await;

    let url = app.url(&format!("/api/trash/{id}"));
    assert_eq!(send(app.client.delete(url).bearer_auth(&token)).await, 204);

    assert_eq!(version_count(&app, &token, "old.txt").await, 1);
}

#[tokio::test]
async fn purging_a_folder_keeps_live_history_and_drops_the_rest() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for path in ["dir/kept.txt", "dir/gone.txt"] {
        app.write_file(path, b"v1");
        save(&app, &token, path, "v2").await;
    }
    trash(&app, &token, "dir").await;
    app.write_file("dir/kept.txt", b"reused");

    assert_eq!(statuses(&empty(&app, &token).await), [200]);

    assert_eq!(version_count(&app, &token, "dir/kept.txt").await, 1);
    assert_eq!(version_count(&app, &token, "dir/gone.txt").await, 0);
}

/// Versions are timed in seconds; keeps what follows apart from a trashing.
async fn next_second() {
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
}

#[tokio::test]
async fn renamed_restore_takes_its_history_and_leaves_the_occupants() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("doc.txt", b"v1");
    save(&app, &token, "doc.txt", "v2").await;
    let id = trash(&app, &token, "doc.txt").await;
    next_second().await;
    app.write_file("doc.txt", b"other1");
    save(&app, &token, "doc.txt", "other2").await;
    save(&app, &token, "doc.txt", "other3").await;

    let out = restore(&app, &token, json!({ "ids": [id], "rename": true })).await;

    assert_eq!(statuses(&out), [200]);
    assert_eq!(version_count(&app, &token, "doc (restored1).txt").await, 1);
    assert_eq!(version_count(&app, &token, "doc.txt").await, 2);
}

#[tokio::test]
async fn renamed_folder_restore_takes_the_history_of_its_files() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("dir/sub/a.txt", b"v1");
    save(&app, &token, "dir/sub/a.txt", "v2").await;
    let id = trash(&app, &token, "dir").await;
    app.write_file("dir/occupant.txt", b"x");

    let url = app.url(&format!("/api/trash/{id}/restore?rename=true"));
    assert_eq!(send(app.client.post(url).bearer_auth(&token)).await, 200);

    let moved = "dir (restored1)/sub/a.txt";
    assert_eq!(version_count(&app, &token, moved).await, 1);
    assert_eq!(version_count(&app, &token, "dir/sub/a.txt").await, 0);
}

#[tokio::test]
async fn renamed_restore_leaves_history_it_cannot_tell_apart() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    // The occupant arrived by rename, bringing history older than the entry.
    let id = rename_onto_trashed(&app, &token, "live.txt", "old.txt").await;

    let out = restore(&app, &token, json!({ "ids": [id], "rename": true })).await;

    assert_eq!(statuses(&out), [200]);
    assert_eq!(version_count(&app, &token, "old.txt").await, 1);
    assert_eq!(version_count(&app, &token, "old (restored1).txt").await, 0);
}
