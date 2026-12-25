mod helpers;

use helpers::TestApp;

async fn save(app: &TestApp, token: &str, path: &str, content: &str) {
    let resp = app
        .client
        .put(app.url(&format!("/api/fs/{path}")))
        .bearer_auth(token)
        .body(content.to_string())
        .send()
        .await
        .expect("Failed to save file");
    assert_eq!(resp.status(), 200);
}

async fn list_versions(app: &TestApp, token: &str, path: &str) -> Vec<serde_json::Value> {
    let resp = app
        .client
        .get(app.url(&format!("/api/versions?path={path}")))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to list versions");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse versions");
    body["versions"].as_array().cloned().unwrap_or_default()
}

async fn download_version(app: &TestApp, token: &str, id: i64) -> String {
    let resp = app
        .client
        .get(app.url(&format!("/api/versions/{id}/download")))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to download version");
    assert_eq!(resp.status(), 200);
    resp.text().await.expect("Failed to read version body")
}

#[tokio::test]
async fn versions_require_auth() {
    let app = TestApp::spawn().await;
    let resp = app
        .client
        .get(app.url("/api/versions?path=a.txt"))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn overwrites_create_versions_and_restore_reverses_them() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    save(&app, &token, "v.txt", "one").await;
    save(&app, &token, "v.txt", "two").await;
    save(&app, &token, "v.txt", "three").await;

    let versions = list_versions(&app, &token, "v.txt").await;
    assert_eq!(versions.len(), 2, "two overwrites = two versions");
    // Newest first: the version holding "two" is the latest.
    let latest_id = versions[0]["id"].as_i64().unwrap();
    assert_eq!(download_version(&app, &token, latest_id).await, "two");

    let resp = app
        .client
        .post(app.url(&format!("/api/versions/{latest_id}/restore")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to restore version");
    assert_eq!(resp.status(), 200);

    assert_eq!(
        std::fs::read(app.root_dir.path().join("v.txt")).unwrap(),
        b"two"
    );

    // Restoring snapshots the replaced content: "three" is now a version too.
    let versions = list_versions(&app, &token, "v.txt").await;
    assert_eq!(versions.len(), 3);
}

#[tokio::test]
async fn identical_save_creates_no_version() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    save(&app, &token, "same.txt", "abc").await;
    save(&app, &token, "same.txt", "abc").await;

    assert!(list_versions(&app, &token, "same.txt").await.is_empty());
}

#[tokio::test]
async fn prune_keeps_newest_versions_and_removes_blobs() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    for content in ["v1", "v2", "v3", "v4", "v5"] {
        save(&app, &token, "p.txt", content).await;
    }
    assert_eq!(list_versions(&app, &token, "p.txt").await.len(), 4);

    rustydrive::services::versions::prune(&app.db, &app.data_dir.path().to_string_lossy(), 2, 0)
        .await
        .expect("Failed to prune versions");

    let versions = list_versions(&app, &token, "p.txt").await;
    assert_eq!(versions.len(), 2);

    let blobs = std::fs::read_dir(app.data_dir.path().join("versions"))
        .unwrap()
        .count();
    assert_eq!(blobs, 2, "unreferenced payloads should be deleted");
}

#[tokio::test]
async fn missing_version_is_404() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .get(app.url("/api/versions/999999/download"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn version_download_sets_restrictive_csp_and_nosniff() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    save(&app, &token, "x.html", "<html>1</html>").await;
    save(&app, &token, "x.html", "<html>2</html>").await;
    let versions = list_versions(&app, &token, "x.html").await;
    let id = versions[0]["id"].as_i64().unwrap();
    let resp = app
        .client
        .get(app.url(&format!("/api/versions/{id}/download")))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        "script-src 'none';"
    );
    assert_eq!(
        resp.headers()
            .get("x-content-type-options")
            .unwrap()
            .to_str()
            .unwrap(),
        "nosniff"
    );
}

#[tokio::test]
async fn restore_rejects_currently_blocked_extension() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    save(&app, &token, "v.txt", "one").await;
    save(&app, &token, "v.txt", "two").await;
    let versions = list_versions(&app, &token, "v.txt").await;
    let id = versions[0]["id"].as_i64().unwrap();
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| {
        c.execute(
            "UPDATE file_versions SET path = 'evil.php' WHERE id = ?1",
            rusqlite::params![id],
        )
    })
    .await
    .unwrap()
    .unwrap();
    let resp = app
        .client
        .post(app.url(&format!("/api/versions/{id}/restore")))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    assert!(!app.root_dir.path().join("evil.php").exists());
}

#[tokio::test]
async fn permanent_delete_removes_version_history() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    save(&app, &token, "gone.txt", "one").await;
    save(&app, &token, "gone.txt", "two").await;
    assert_eq!(list_versions(&app, &token, "gone.txt").await.len(), 1);

    let resp = app
        .client
        .delete(app.url("/api/fs/gone.txt?permanent=true"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(list_versions(&app, &token, "gone.txt").await.is_empty());
}

/// Snapshots race with the search indexer and change journal writers. An insert
/// that fails with SQLITE_BUSY silently loses that version.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_version_inserts_all_succeed() {
    let app = TestApp::spawn().await;

    let inserts: Vec<_> = (0..200)
        .map(|i| {
            let pool = app.db.clone();
            tokio::spawn(async move {
                let path = format!("file-{}.txt", i % 5);
                rustydrive::db::version_repo::insert(&pool, &path, &format!("hash-{i}"), 1).await
            })
        })
        .collect();

    for insert in inserts {
        let result = insert.await.expect("Insert task panicked");
        assert!(result.is_ok(), "insert failed: {:?}", result.err());
    }
}
