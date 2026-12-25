//! Contract of the bulk file operations (`/api/ops`).

mod helpers;

use helpers::TestApp;
use serde_json::{json, Value};

fn requests() -> [(&'static str, Value); 3] {
    [
        (
            "/api/ops/copy",
            json!({ "paths": ["a.txt"], "destination": "" }),
        ),
        (
            "/api/ops/move",
            json!({ "paths": ["a.txt"], "destination": "d", "conflict": "rename" }),
        ),
        ("/api/ops/delete", json!({ "paths": ["a.txt"] })),
    ]
}

async fn post(app: &TestApp, token: &str, url: &str, body: &Value) -> u16 {
    app.client
        .post(app.url(url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .expect("Failed to send request")
        .status()
        .as_u16()
}

#[tokio::test]
async fn ops_require_auth() {
    let app = TestApp::spawn().await;
    for (url, body) in requests() {
        assert_eq!(post(&app, "nope", url, &body).await, 401, "{url}");
    }
}

#[tokio::test]
async fn ops_are_not_implemented_yet() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for (url, body) in requests() {
        assert_eq!(post(&app, &token, url, &body).await, 501, "{url}");
    }
}

#[tokio::test]
async fn ops_limit_items_and_body_size() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for (url, mut body) in requests() {
        body["paths"] = json!([]);
        assert_eq!(post(&app, &token, url, &body).await, 400, "{url} empty");
        body["paths"] = json!(vec!["a"; 1001]);
        assert_eq!(post(&app, &token, url, &body).await, 400, "{url} too many");
        body["paths"] = json!(["a".repeat(1024 * 1024)]);
        assert_eq!(post(&app, &token, url, &body).await, 413, "{url} too large");
    }
}
