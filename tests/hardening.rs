//! Regression tests for the security hardening of credentials and serving.

mod helpers;

use helpers::TestApp;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn minting_a_token_requires_the_password() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(&jwt)
        .json(&json!({ "name": "phone", "password": "wrong-password" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
}

#[tokio::test]
async fn two_factor_setup_requires_the_password() {
    let app = TestApp::spawn().await;
    let jwt = app.create_admin().await;

    let resp = app
        .client
        .post(app.url("/api/auth/2fa/setup"))
        .bearer_auth(&jwt)
        .json(&json!({ "password": "wrong-password" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
}

#[tokio::test]
async fn half_sent_request_is_disconnected() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    tokio::spawn(rustydrive::server::serve(
        listener,
        axum::Router::new(),
        shutdown.clone(),
        std::time::Duration::from_millis(200),
    ));

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.read_to_end(&mut response),
    )
    .await
    .expect("server kept a half-sent request open")
    .ok();
    shutdown.cancel();
}
