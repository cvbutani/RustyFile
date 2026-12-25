mod helpers;

use helpers::TestApp;

async fn stats(app: &TestApp, token: &str) -> serde_json::Value {
    let resp = app
        .client
        .get(app.url("/api/system/stats"))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to fetch stats");
    assert_eq!(resp.status(), 200);
    resp.json().await.expect("Failed to parse stats")
}

#[tokio::test]
async fn stats_require_auth() {
    let app = TestApp::spawn().await;
    let resp = app
        .client
        .get(app.url("/api/system/stats"))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn stats_report_storage_usage() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"12345");
    app.write_file("dir/b.txt", b"123");

    let body = stats(&app, &token).await;
    assert_eq!(body["files"], 2);
    assert_eq!(body["directories"], 1);
    assert_eq!(body["total_bytes"], 8);
    assert!(body["db_bytes"].as_u64().unwrap() > 0);

    // Trashed items count toward trash usage.
    app.client
        .delete(app.url("/api/fs/a.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let body = stats(&app, &token).await;
    assert_eq!(body["trash_entries"], 1);
    assert_eq!(body["trash_bytes"], 5);

    // Overwriting creates a version snapshot.
    app.client
        .put(app.url("/api/fs/dir/b.txt"))
        .bearer_auth(&token)
        .body("4567890")
        .send()
        .await
        .unwrap();
    let body = stats(&app, &token).await;
    assert_eq!(body["version_entries"], 1);
    assert!(body["versions_bytes"].as_u64().unwrap() >= 3);
}

#[tokio::test]
async fn stats_report_disk_space() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let body = stats(&app, &token).await;
    let total = body["disk_total_bytes"].as_u64().expect("disk total");
    let free = body["disk_free_bytes"].as_u64().expect("disk free");
    assert!(total > 0);
    assert!(free <= total);
}

#[tokio::test]
async fn disk_requires_auth() {
    let app = TestApp::spawn().await;
    let resp = app
        .client
        .get(app.url("/api/system/disk"))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn disk_reports_only_disk_space() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .get(app.url("/api/system/disk"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to fetch disk space");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse disk space");

    let mut keys: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["disk_free_bytes", "disk_total_bytes"]);
    assert!(body["disk_total_bytes"].as_u64().unwrap() > 0);
}
