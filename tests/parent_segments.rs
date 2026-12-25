//! `..` in a REST path is refused, not stripped: stripping acts on a different
//! item than the one named. `%2F` keeps the client from normalizing it away.

mod helpers;

use base64::Engine;
use helpers::TestApp;
use reqwest::Method;
use serde_json::{json, Value};

async fn status(app: &TestApp, token: &str, method: Method, url: &str, body: Option<Value>) -> u16 {
    let mut request = app.client.request(method, app.url(url)).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    request.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn parent_segments_are_rejected_on_every_route() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"original");
    app.write_file("a.zip", b"not a zip");
    std::fs::create_dir(app.root_dir.path().join("d")).unwrap();

    let dir = json!({ "type": "directory" });
    let cases: Vec<(Method, &str, Option<Value>)> = vec![
        (Method::GET, "/api/fs/d%2F..%2Fa.txt", None),
        (Method::GET, "/api/fs/..%2F..", None),
        (Method::PUT, "/api/fs/..%2Fevil5", None),
        (Method::POST, "/api/fs/d%2F..%2Fnew", Some(dir)),
        (
            Method::DELETE,
            "/api/fs/d%2F..%2Fa.txt?permanent=true",
            None,
        ),
        (
            Method::PATCH,
            "/api/fs/d%2F..%2Fa.txt",
            Some(json!({ "destination": "b.txt" })),
        ),
        (
            Method::PATCH,
            "/api/fs/a.txt",
            Some(json!({ "destination": "d/../b.txt" })),
        ),
        (Method::GET, "/api/fs/download/d%2F..%2Fa.txt", None),
        (Method::GET, "/api/thumbs/d%2F..%2Fa.txt", None),
        (Method::GET, "/api/hls/playlist/d%2F..%2Fa.txt", None),
        (Method::GET, "/api/media/sign?path=d%2F..%2Fa.txt", None),
        (Method::GET, "/api/archive/download?path=..", None),
        (Method::GET, "/api/archive/download?path=d%2F..", None),
        (
            Method::POST,
            "/api/archive/download",
            Some(json!({ "paths": ["a.txt", "d/.."] })),
        ),
        (
            Method::POST,
            "/api/archive/extract",
            Some(json!({ "path": "d/../a.zip" })),
        ),
        (
            Method::POST,
            "/api/archive/extract",
            Some(json!({ "path": "a.zip", "dest": "d/.." })),
        ),
        (Method::PUT, "/api/favorites/d%2F..%2Fa.txt", None),
        (Method::DELETE, "/api/favorites/d%2F..%2Fa.txt", None),
        (Method::GET, "/api/versions?path=d%2F..%2Fa.txt", None),
        (Method::GET, "/api/fs/search?q=a&path=d%2F..", None),
    ];

    let mut wrong = Vec::new();
    for (method, url, body) in cases {
        let got = status(&app, &token, method.clone(), url, body).await;
        if got != 400 {
            wrong.push(format!("{method} {url}: {got}"));
        }
    }
    assert!(wrong.is_empty(), "expected 400:\n{}", wrong.join("\n"));

    assert_eq!(
        std::fs::read(app.root_dir.path().join("a.txt")).unwrap(),
        b"original"
    );
    for name in ["evil5", "new", "b.txt"] {
        assert!(!app.root_dir.path().join(name).exists(), "{name}");
    }
}

#[tokio::test]
async fn tus_destination_with_parent_segments_is_rejected() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let encode = |v: &str| base64::engine::general_purpose::STANDARD.encode(v);
    let resp = app
        .client
        .post(app.url("/api/tus"))
        .bearer_auth(&token)
        .header("Tus-Resumable", "1.0.0")
        .header("Upload-Length", "4")
        .header(
            "Upload-Metadata",
            format!(
                "filename {},destination {}",
                encode("a.txt"),
                encode("d/..")
            ),
        )
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn names_containing_dots_are_allowed() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    for name in ["a..b", "..hidden", "a...b"] {
        let url = format!("/api/fs/{name}");
        assert_eq!(
            status(&app, &token, Method::PUT, &url, None).await,
            200,
            "{name}"
        );
        assert_eq!(
            status(&app, &token, Method::GET, &url, None).await,
            200,
            "{name}"
        );
    }
}
