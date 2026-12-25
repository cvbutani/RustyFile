//! Contract of bulk restore and empty trash.

mod helpers;

use helpers::TestApp;
use serde_json::json;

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
async fn bulk_trash_is_not_implemented_yet() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let restore = app
        .client
        .post(app.url("/api/trash/restore"))
        .bearer_auth(&token)
        .json(&json!({ "ids": [1] }));
    assert_eq!(send(restore).await, 501);
    let empty = app.client.delete(app.url("/api/trash")).bearer_auth(&token);
    assert_eq!(send(empty).await, 501);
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
