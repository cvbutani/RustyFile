mod helpers;

use helpers::TestApp;

async fn get_changes(app: &TestApp, token: &str, query: &str) -> serde_json::Value {
    let resp = app
        .client
        .get(app.url(&format!("/api/changes{query}")))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to fetch changes");
    assert_eq!(resp.status(), 200);
    resp.json().await.expect("Failed to parse changes")
}

#[tokio::test]
async fn changes_require_auth() {
    let app = TestApp::spawn().await;
    let resp = app
        .client
        .get(app.url("/api/changes"))
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn mutations_are_journaled() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    // save (modified), mkdir (created), rename (renamed), delete (deleted)
    let resp = app
        .client
        .put(app.url("/api/fs/a.txt"))
        .bearer_auth(&token)
        .body("one")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = app
        .client
        .post(app.url("/api/fs/dir"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "type": "directory" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);

    let resp = app
        .client
        .patch(app.url("/api/fs/a.txt"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "destination": "b.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = app
        .client
        .delete(app.url("/api/fs/b.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body = get_changes(&app, &token, "").await;
    let rows = body["changes"].as_array().unwrap();

    let kinds: Vec<&str> = rows.iter().map(|r| r["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"modified"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"created"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"renamed"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"deleted"), "kinds: {kinds:?}");

    let renamed = rows.iter().find(|r| r["kind"] == "renamed").unwrap();
    assert_eq!(renamed["path"], "b.txt");
    assert_eq!(renamed["old_path"], "a.txt");

    // Ids are strictly ascending (the cursor contract).
    let ids: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));

    // The cursor points at the newest entry.
    assert_eq!(body["next_cursor"], ids.last().unwrap().to_owned());
    assert_eq!(body["reset"], false);
}

#[tokio::test]
async fn changes_paginate_with_a_cursor() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    for i in 0..5 {
        let resp = app
            .client
            .put(app.url(&format!("/api/fs/f{i}.txt")))
            .bearer_auth(&token)
            .body("x")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }

    let first = get_changes(&app, &token, "?limit=2").await;
    assert_eq!(first["changes"].as_array().unwrap().len(), 2);
    assert_eq!(first["has_more"], true);

    let cursor = first["next_cursor"].as_i64().unwrap();
    let second = get_changes(&app, &token, &format!("?limit=2&since={cursor}")).await;
    let second_rows = second["changes"].as_array().unwrap();
    assert_eq!(second_rows.len(), 2);

    let first_ids: Vec<i64> = first["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_i64().unwrap())
        .collect();
    let second_ids: Vec<i64> = second_rows
        .iter()
        .map(|r| r["id"].as_i64().unwrap())
        .collect();
    assert!(second_ids.iter().all(|id| !first_ids.contains(id)));
}

#[tokio::test]
async fn stale_cursor_triggers_reset() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    for i in 0..5 {
        app.client
            .put(app.url(&format!("/api/fs/f{i}.txt")))
            .bearer_auth(&token)
            .body("x")
            .send()
            .await
            .unwrap();
    }

    // Drop everything except the newest row, as retention would.
    rustydrive::services::change_log::prune_older_than(&app.db, i64::MAX)
        .await
        .expect("Failed to prune change journal");

    let body = get_changes(&app, &token, "?since=0").await;
    assert_eq!(body["reset"], true);
    assert_eq!(body["changes"].as_array().unwrap().len(), 0);
    assert!(body["next_cursor"].as_i64().unwrap() > 0);

    // The newest cursor is still valid (no reset).
    let cursor = body["next_cursor"].as_i64().unwrap();
    let body = get_changes(&app, &token, &format!("?since={cursor}")).await;
    assert_eq!(body["reset"], false);
}

#[tokio::test]
async fn empty_journal_is_not_a_reset() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let body = get_changes(&app, &token, "?since=0").await;
    assert_eq!(body["reset"], false);
    assert_eq!(body["changes"].as_array().unwrap().len(), 0);
}
