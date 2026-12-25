//! A request already in flight when the session changes: a refresh must not cut
//! it off, a revocation must.

mod helpers;

use helpers::TestApp;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// An 8-byte upload whose only (and so final) chunk is half sent: the server
/// has authenticated the request and is still reading it.
struct InFlightUpload {
    stream: TcpStream,
}

impl InFlightUpload {
    async fn start(app: &TestApp, token: &str) -> Self {
        let resp = app
            .client
            .post(app.url("/api/tus"))
            .bearer_auth(token)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Length", "8")
            .header("Upload-Metadata", "filename YS5iaW4=") // a.bin
            .send()
            .await
            .expect("Failed to create upload");
        assert_eq!(resp.status(), 201);
        let location = resp.headers()["location"].to_str().unwrap().to_string();

        let mut stream = TcpStream::connect(&app.addr).await.unwrap();
        let head = format!(
            "PATCH {location} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\n\
             Tus-Resumable: 1.0.0\r\nUpload-Offset: 0\r\n\
             Content-Type: application/offset+octet-stream\r\nContent-Length: 8\r\n\
             Connection: close\r\n\r\n",
            app.addr
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(b"1234").await.unwrap();
        // Let the handler get past its first credential check.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        Self { stream }
    }

    /// Sends the rest of the chunk and returns the raw response.
    async fn finish(mut self) -> String {
        self.stream.write_all(b"5678").await.unwrap();
        let mut reply = String::new();
        self.stream.read_to_string(&mut reply).await.unwrap();
        reply
    }
}

#[tokio::test]
async fn upload_in_flight_survives_session_refresh() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let upload = InFlightUpload::start(&app, &token).await;

    let resp = app
        .client
        .post(app.url("/api/auth/refresh"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to refresh");
    assert_eq!(resp.status(), 200);

    let reply = upload.finish().await;
    assert!(reply.starts_with("HTTP/1.1 204"), "{reply}");
    assert_eq!(
        std::fs::read(app.root_dir.path().join("a.bin")).unwrap(),
        b"12345678"
    );

    // The replaced key still cannot start a new request.
    let resp = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to list");
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn logout_cuts_an_in_flight_upload() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let upload = InFlightUpload::start(&app, &token).await;

    let resp = app
        .client
        .post(app.url("/api/auth/logout"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to log out");
    assert_eq!(resp.status(), 200);

    let reply = upload.finish().await;
    assert!(reply.starts_with("HTTP/1.1 401"), "{reply}");
    assert!(!app.root_dir.path().join("a.bin").exists());
}

/// Logout also rotates the media key, which rejects in-flight requests on its
/// own. Revoking the row alone proves the session check does too.
#[tokio::test]
async fn revoked_session_cuts_an_in_flight_upload() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let upload = InFlightUpload::start(&app, &token).await;

    let conn = app.db.get().await.unwrap();
    let revoked = conn
        .interact(|c| c.execute("UPDATE sessions SET revoked_at = 1", []))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked, 1);

    let reply = upload.finish().await;
    assert!(reply.starts_with("HTTP/1.1 401"), "{reply}");
    assert!(!app.root_dir.path().join("a.bin").exists());
}
