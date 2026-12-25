mod helpers;

use helpers::TestApp;
use rustydrive::db::get_or_create_media_secret;
use rustydrive::services::media_sign::{build_signed_download_url, now_unix, sign_for_user};

async fn request_signed_url(app: &TestApp, token: &str, path: &str) -> serde_json::Value {
    let resp = app
        .client
        .get(app.url("/api/media/sign"))
        .query(&[("path", path)])
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to request signed URL");

    assert_eq!(resp.status(), 200, "sign endpoint should return 200");
    resp.json().await.expect("Failed to parse sign response")
}

#[tokio::test]
async fn sign_endpoint_requires_auth() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;
    app.write_file("clip.txt", b"hello");

    let resp = app
        .client
        .get(app.url("/api/media/sign"))
        .query(&[("path", "clip.txt")])
        .send()
        .await
        .expect("Failed to call sign endpoint");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn signed_url_downloads_anonymously() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("dir/hello world.txt", b"signed media bytes");

    let body = request_signed_url(&app, &token, "dir/hello world.txt").await;
    let url = body["url"].as_str().expect("url missing");
    let expires_at = body["expires_at"].as_u64().expect("expires_at missing");

    assert!(
        url.starts_with("/api/fs/download/dir/hello%20world.txt?exp="),
        "unexpected signed URL: {url}"
    );
    assert!(url.contains(&format!("exp={expires_at}")));
    assert!(url.contains("&sig="));
    assert!(expires_at > now_unix());

    let resp = app
        .client
        .get(app.url(url))
        .send()
        .await
        .expect("Failed to download signed URL");

    assert_eq!(resp.status(), 200);
    let bytes = resp.bytes().await.expect("Failed to read body");
    assert_eq!(&bytes[..], b"signed media bytes");
}

#[tokio::test]
async fn expired_signature_is_rejected() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;
    app.write_file("clip.txt", b"expired");

    let secret = get_or_create_media_secret(&app.db)
        .await
        .expect("Failed to read media secret");
    let old_now = now_unix().saturating_sub(1_000);
    let (exp, sig) = sign_for_user(&secret, 1, "clip.txt", old_now, 300);
    let url = build_signed_download_url("clip.txt", exp, &sig);

    let resp = app
        .client
        .get(app.url(&url))
        .send()
        .await
        .expect("Failed to download with expired signature");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn tampered_signature_is_rejected() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("clip.txt", b"tampered");

    let body = request_signed_url(&app, &token, "clip.txt").await;
    let url = body["url"].as_str().unwrap();
    let mut tampered = url.as_bytes().to_vec();
    let last = tampered.last_mut().expect("URL is not empty");
    *last = if *last == b'0' { b'1' } else { b'0' };
    let tampered = String::from_utf8(tampered).expect("URL stays valid UTF-8");

    let resp = app
        .client
        .get(app.url(&tampered))
        .send()
        .await
        .expect("Failed to download with tampered signature");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn signature_is_bound_to_the_signed_path() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"file a");
    app.write_file("b.txt", b"file b");

    let body = request_signed_url(&app, &token, "a.txt").await;
    let url = body["url"].as_str().unwrap();
    let query = url
        .split_once('?')
        .map(|(_, query)| query)
        .expect("signed URL should have query parameters");

    let resp = app
        .client
        .get(app.url(&format!("/api/fs/download/b.txt?{query}")))
        .send()
        .await
        .expect("Failed to reuse signature on another file");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn unsigned_download_still_requires_auth() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;
    app.write_file("clip.txt", b"private");

    let resp = app
        .client
        .get(app.url("/api/fs/download/clip.txt"))
        .send()
        .await
        .expect("Failed to send anonymous download");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn signed_query_does_not_authorize_other_endpoints() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("clip.txt", b"private");

    let body = request_signed_url(&app, &token, "clip.txt").await;
    let url = body["url"].as_str().unwrap();
    let query = url
        .split_once('?')
        .map(|(_, query)| query)
        .expect("signed URL should have query parameters");

    let resp = app
        .client
        .get(app.url(&format!("/api/fs?{query}")))
        .send()
        .await
        .expect("Failed to call files endpoint with signed query");

    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn hls_routes_accept_valid_signature_and_require_auth_otherwise() {
    let app = TestApp::spawn().await;
    let _ = app.create_admin().await;
    app.write_file("video.mp4", b"not a real video");

    let unsigned = app
        .client
        .get(app.url("/api/hls/playlist/video.mp4"))
        .send()
        .await
        .expect("Failed to call unsigned playlist");
    assert_eq!(unsigned.status(), 401);

    let secret = get_or_create_media_secret(&app.db)
        .await
        .expect("Failed to read media secret");
    let (exp, sig) = sign_for_user(&secret, 1, "video.mp4", now_unix(), 300);

    let playlist = app
        .client
        .get(app.url(&format!(
            "/api/hls/playlist/video.mp4?path=video.mp4&exp={exp}&sig={sig}"
        )))
        .send()
        .await
        .expect("Failed to call signed playlist");
    assert_ne!(
        playlist.status(),
        401,
        "valid signature should pass playlist auth"
    );

    let segment = app
        .client
        .get(app.url(&format!(
            "/api/hls/segment/unknown-key/0.ts?path=video.mp4&exp={exp}&sig={sig}"
        )))
        .send()
        .await
        .expect("Failed to call signed segment");
    assert_eq!(
        segment.status(),
        404,
        "valid signature should pass segment auth before looking up the source"
    );

    let bad_segment = app
        .client
        .get(app.url(&format!(
            "/api/hls/segment/unknown-key/0.ts?path=other.mp4&exp={exp}&sig={sig}"
        )))
        .send()
        .await
        .expect("Failed to call segment with mismatched path");
    assert_eq!(bad_segment.status(), 401);
}

#[tokio::test]
async fn logout_invalidates_preexisting_signed_media_urls() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("clip.txt", b"private media");
    let body = request_signed_url(&app, &token, "clip.txt").await;
    let url = body["url"].as_str().unwrap().to_string();

    let ok = app.client.get(app.url(&url)).send().await.unwrap();
    assert_eq!(ok.status(), 200);

    let logout = app
        .client
        .post(app.url("/api/auth/logout"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), 200);

    let after = app.client.get(app.url(&url)).send().await.unwrap();
    assert_eq!(after.status(), 401);
}
