#![cfg(feature = "embed-frontend")]

mod helpers;

use helpers::TestApp;

#[tokio::test]
async fn root_serves_index_html() {
    let app = TestApp::spawn().await;

    let resp = app
        .client
        .get(app.url("/"))
        .send()
        .await
        .expect("Failed to send request");

    assert_eq!(resp.status(), 200);
    let content_type = resp
        .headers()
        .get("content-type")
        .expect("Missing content-type")
        .to_str()
        .unwrap();
    assert!(
        content_type.contains("text/html"),
        "Expected text/html, got {content_type}"
    );

    let body = resp.text().await.unwrap();
    assert!(body.contains("<!DOCTYPE html>") || body.contains("<!doctype html>"));
}

#[tokio::test]
async fn spa_route_serves_index_html() {
    let app = TestApp::spawn().await;

    // React Router paths like /browse/foo should return index.html
    let resp = app
        .client
        .get(app.url("/browse/some/path"))
        .send()
        .await
        .expect("Failed to send request");

    assert_eq!(resp.status(), 200);
    let content_type = resp
        .headers()
        .get("content-type")
        .expect("Missing content-type")
        .to_str()
        .unwrap();
    assert!(
        content_type.contains("text/html"),
        "Expected text/html for SPA route, got {content_type}"
    );
}

#[tokio::test]
async fn spa_route_with_dot_in_middle_segment_serves_index_html() {
    let app = TestApp::spawn().await;

    // Paths like /browse/v1.2/detail have a dot in a middle segment, not a
    // file extension in the last segment.  They are SPA routes and must fall
    // back to index.html rather than returning 404.
    let resp = app
        .client
        .get(app.url("/browse/v1.2/detail"))
        .send()
        .await
        .expect("Failed to send request");

    assert_eq!(resp.status(), 200);
    let content_type = resp
        .headers()
        .get("content-type")
        .expect("Missing content-type")
        .to_str()
        .unwrap();
    assert!(
        content_type.contains("text/html"),
        "Expected text/html for SPA route with dot in middle segment, got {content_type}"
    );
}

#[tokio::test]
async fn missing_asset_returns_404() {
    let app = TestApp::spawn().await;

    let resp = app
        .client
        .get(app.url("/nonexistent.js"))
        .send()
        .await
        .expect("Failed to send request");

    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn api_routes_still_work() {
    let app = TestApp::spawn().await;

    let resp = app
        .client
        .get(app.url("/api/health"))
        .send()
        .await
        .expect("Failed to send request");

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
}

/// Reloading a page whose URL ends in a file name must load the app.
#[tokio::test]
async fn spa_route_ending_in_file_name_serves_index_html() {
    let app = TestApp::spawn().await;

    for path in [
        "/browse/dir.with.dot",
        "/edit/a.md",
        "/play/x.mp4",
        "/preview/p.png",
        "/stash/a.zip",
    ] {
        let resp = app
            .client
            .get(app.url(path))
            .send()
            .await
            .expect("Failed to send request");

        assert_eq!(resp.status(), 200, "{path}");
        let content_type = resp.headers()["content-type"].to_str().unwrap();
        assert!(content_type.contains("text/html"), "{path}: {content_type}");
    }
}

#[tokio::test]
async fn missing_files_outside_spa_routes_return_404() {
    let app = TestApp::spawn().await;

    for path in ["/assets/gone.js", "/player.js", "/api/nope.json"] {
        let resp = app
            .client
            .get(app.url(path))
            .send()
            .await
            .expect("Failed to send request");

        assert_eq!(resp.status(), 404, "{path}");
    }
}

/// With WebDAV off, a sync client must not mistake the SPA page for success.
#[tokio::test]
async fn non_get_requests_never_get_the_spa() {
    let app = TestApp::spawn().await;

    for method in [
        "PUT", "DELETE", "POST", "PATCH", "PROPFIND", "MKCOL", "MOVE", "LOCK",
    ] {
        for path in ["/dav/a.txt", "/dav/", "/browse/a.txt", "/"] {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let resp = app
                .client
                .request(method.clone(), app.url(path))
                .body("data")
                .send()
                .await
                .expect("Failed to send request");

            assert_eq!(resp.status(), 405, "{method} {path}");
            assert_eq!(resp.headers()["allow"], "GET, HEAD", "{method} {path}");
        }
    }

    let resp = app.client.head(app.url("/browse")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
}
