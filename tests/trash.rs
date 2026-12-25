mod helpers;

use helpers::TestApp;

async fn list_trash(app: &TestApp, token: &str) -> serde_json::Value {
    let resp = app
        .client
        .get(app.url("/api/trash"))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to list trash");
    assert_eq!(resp.status(), 200);
    resp.json().await.expect("Failed to parse trash listing")
}

async fn trash_file(app: &TestApp, token: &str, path: &str) -> i64 {
    let resp = app
        .client
        .delete(app.url(&format!("/api/fs/{path}")))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to delete file");
    assert_eq!(resp.status(), 200);

    let body = list_trash(app, token).await;
    let entries = body["entries"].as_array().unwrap();
    entries
        .iter()
        .find(|e| e["original_path"] == path)
        .expect("trashed entry missing")["id"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn trash_requires_auth() {
    let app = TestApp::spawn().await;
    let resp = app
        .client
        .get(app.url("/api/trash"))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn delete_moves_to_trash_and_restore_returns_it() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("keep.txt", b"precious");

    let id = trash_file(&app, &token, "keep.txt").await;
    assert!(!app.root_dir.path().join("keep.txt").exists());

    let resp = app
        .client
        .post(app.url(&format!("/api/trash/{id}/restore")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to restore");
    assert_eq!(resp.status(), 200);

    assert_eq!(
        std::fs::read(app.root_dir.path().join("keep.txt")).unwrap(),
        b"precious"
    );
    assert!(list_trash(&app, &token).await["entries"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn permanent_delete_skips_trash() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("gone.txt", b"bye");

    let resp = app
        .client
        .delete(app.url("/api/fs/gone.txt?permanent=true"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to delete");
    assert_eq!(resp.status(), 200);

    assert!(!app.root_dir.path().join("gone.txt").exists());
    assert!(list_trash(&app, &token).await["entries"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn purge_removes_trashed_payload() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("junk.txt", b"junk");
    let id = trash_file(&app, &token, "junk.txt").await;

    let resp = app
        .client
        .delete(app.url(&format!("/api/trash/{id}")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to purge");
    assert_eq!(resp.status(), 204);

    assert!(list_trash(&app, &token).await["entries"]
        .as_array()
        .unwrap()
        .is_empty());
    let remaining = std::fs::read_dir(app.data_dir.path().join("trash"))
        .unwrap()
        .count();
    assert_eq!(remaining, 0, "trash directory should be empty");
}

#[tokio::test]
async fn restore_conflict_requires_rename() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("dup.txt", b"old");
    let id = trash_file(&app, &token, "dup.txt").await;
    app.write_file("dup.txt", b"new");

    let resp = app
        .client
        .post(app.url(&format!("/api/trash/{id}/restore")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to restore");
    assert_eq!(resp.status(), 409);

    let resp = app
        .client
        .post(app.url(&format!("/api/trash/{id}/restore?rename=true")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to restore with rename");
    assert_eq!(resp.status(), 200);

    let body: serde_json::Value = resp.json().await.unwrap();
    let restored = body["path"].as_str().unwrap();
    assert_ne!(restored, "dup.txt");
    assert_eq!(
        std::fs::read(app.root_dir.path().join(restored)).unwrap(),
        b"old"
    );
    assert_eq!(
        std::fs::read(app.root_dir.path().join("dup.txt")).unwrap(),
        b"new"
    );
}

#[tokio::test]
async fn expired_trash_is_purged() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("old.txt", b"old");
    let _ = trash_file(&app, &token, "old.txt").await;

    // Pretend the entry was trashed long ago.
    let conn = app.db.get().await.expect("DB connection");
    conn.interact(|conn| {
        conn.execute("UPDATE trash SET trashed_at = 0", [])?;
        Ok::<_, rusqlite::Error>(())
    })
    .await
    .expect("interact failed")
    .expect("update failed");

    let purged = rustydrive::services::trash::purge_expired(
        &app.db,
        &app.data_dir.path().to_string_lossy(),
        &app.root_dir.path().canonicalize().unwrap(),
        1,
    )
    .await
    .expect("Failed to purge expired trash");
    assert_eq!(purged, 1);
    assert!(list_trash(&app, &token).await["entries"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn restore_reapplies_blocked_extension_policy() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("blocked.txt", b"payload");
    let id = trash_file(&app, &token, "blocked.txt").await;
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| {
        c.execute(
            "UPDATE trash SET original_path = 'evil.php' WHERE id = ?1",
            rusqlite::params![id],
        )
    })
    .await
    .unwrap()
    .unwrap();
    let resp = app
        .client
        .post(app.url(&format!("/api/trash/{id}/restore")))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    assert!(!app.root_dir.path().join("evil.php").exists());
}

#[tokio::test]
async fn purging_trashed_directory_removes_descendant_versions() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("dir/child.txt", b"v1");
    let save = app
        .client
        .put(app.url("/api/fs/dir/child.txt"))
        .bearer_auth(&token)
        .body("v2")
        .send()
        .await
        .unwrap();
    assert_eq!(save.status(), 200);

    let id = trash_file(&app, &token, "dir").await;
    let resp = app
        .client
        .delete(app.url(&format!("/api/trash/{id}")))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);

    let versions: serde_json::Value = app
        .client
        .get(app.url("/api/versions?path=dir/child.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(versions["versions"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn expired_purge_keeps_history_of_a_live_file() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("live.txt", b"v1");
    let save = app
        .client
        .put(app.url("/api/fs/live.txt"))
        .bearer_auth(&token)
        .body("v2")
        .send()
        .await
        .unwrap();
    assert_eq!(save.status(), 200);
    app.write_file("old.txt", b"doomed");
    let _ = trash_file(&app, &token, "old.txt").await;
    let rename = app
        .client
        .patch(app.url("/api/fs/live.txt"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "destination": "old.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rename.status(), 200);

    // A cutoff in the future expires every entry.
    let purged = rustydrive::services::trash::purge_expired(
        &app.db,
        &app.data_dir.path().to_string_lossy(),
        &app.root_dir.path().canonicalize().unwrap(),
        i64::MAX,
    )
    .await
    .expect("Failed to purge expired trash");
    assert_eq!(purged, 1);

    let versions: serde_json::Value = app
        .client
        .get(app.url("/api/versions?path=old.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(versions["versions"].as_array().unwrap().len(), 1);
}
