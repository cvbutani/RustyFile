mod helpers;

use base64::Engine;
use helpers::TestApp;
use sha2::{Digest, Sha256};

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[tokio::test]
async fn tus_chunk_checksum_is_verified() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let content = b"chunked upload content";

    // Create the upload.
    let resp = app
        .client
        .post(app.url("/api/tus"))
        .bearer_auth(&token)
        .header("Upload-Length", content.len().to_string())
        .header("Upload-Metadata", format!("filename {}", b64(b"tus.txt")))
        .header("Tus-Resumable", "1.0.0")
        .send()
        .await
        .expect("Failed to create upload");
    assert_eq!(resp.status(), 201);
    let location = resp
        .headers()
        .get("location")
        .expect("Location header missing")
        .to_str()
        .unwrap()
        .to_string();

    // Wrong checksum: rejected with 460 and nothing appended.
    let wrong = b64(&[0u8; 32]);
    let resp = app
        .client
        .patch(app.url(&location))
        .bearer_auth(&token)
        .header("Upload-Offset", "0")
        .header("Content-Type", "application/offset+octet-stream")
        .header("Upload-Checksum", format!("sha256 {wrong}"))
        .header("Tus-Resumable", "1.0.0")
        .body(content.to_vec())
        .send()
        .await
        .expect("Failed to send chunk");
    assert_eq!(resp.status().as_u16(), 460);

    let resp = app
        .client
        .head(app.url(&location))
        .bearer_auth(&token)
        .header("Tus-Resumable", "1.0.0")
        .send()
        .await
        .expect("Failed to query offset");
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("upload-offset")
            .unwrap()
            .to_str()
            .unwrap(),
        "0",
        "rejected chunk must not advance the offset"
    );

    // Correct checksum: accepted and completed.
    let good = b64(&Sha256::digest(content));
    let resp = app
        .client
        .patch(app.url(&location))
        .bearer_auth(&token)
        .header("Upload-Offset", "0")
        .header("Content-Type", "application/offset+octet-stream")
        .header("Upload-Checksum", format!("sha256 {good}"))
        .header("Tus-Resumable", "1.0.0")
        .body(content.to_vec())
        .send()
        .await
        .expect("Failed to send chunk");
    assert_eq!(resp.status(), 204);

    let saved = std::fs::read(app.root_dir.path().join("tus.txt")).unwrap();
    assert_eq!(
        saved,
        content,
        "saved content: {:?}",
        String::from_utf8_lossy(&saved)
    );
}

async fn create_tus(app: &TestApp, token: &str, filename: &str, content: &[u8]) -> String {
    let resp = app
        .client
        .post(app.url("/api/tus"))
        .bearer_auth(token)
        .header("Upload-Length", content.len().to_string())
        .header(
            "Upload-Metadata",
            format!("filename {}", b64(filename.as_bytes())),
        )
        .header("Tus-Resumable", "1.0.0")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    resp.headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn tus_rejects_blocked_extension_at_completion() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let content = b"payload";
    let location = create_tus(&app, &token, "ok.txt", content).await;
    let upload_id = location.rsplit('/').next().unwrap().to_string();
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| {
        c.execute(
            "UPDATE uploads SET filename = 'evil.php' WHERE id = ?1",
            rusqlite::params![upload_id],
        )
    })
    .await
    .unwrap()
    .unwrap();
    let resp = app
        .client
        .patch(app.url(&location))
        .bearer_auth(&token)
        .header("Upload-Offset", "0")
        .header("Content-Type", "application/offset+octet-stream")
        .body(content.to_vec())
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_client_error());
    assert!(!app.root_dir.path().join("evil.php").exists());
}

#[tokio::test]
async fn tus_upload_destination_is_the_containing_directory() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let content = b"nested upload content";

    let resp = app
        .client
        .post(app.url("/api/tus"))
        .bearer_auth(&token)
        .header("Upload-Length", content.len().to_string())
        .header(
            "Upload-Metadata",
            format!(
                "filename {},destination {}",
                b64(b"note.txt"),
                b64("Field Notes".as_bytes())
            ),
        )
        .header("Tus-Resumable", "1.0.0")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let resp = app
        .client
        .patch(app.url(&location))
        .bearer_auth(&token)
        .header("Upload-Offset", "0")
        .header("Content-Type", "application/offset+octet-stream")
        .body(content.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);

    let saved = app.root_dir.path().join("Field Notes").join("note.txt");
    assert!(
        saved.is_file(),
        "upload should land inside the destination directory"
    );
    assert_eq!(std::fs::read(&saved).unwrap(), content);
    assert!(
        !app.root_dir
            .path()
            .join("Field Notes")
            .join("note.txt")
            .join("note.txt")
            .exists(),
        "destination must not be treated as a full file path"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn tus_does_not_snapshot_through_symlink() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(outside.path(), b"host secret").unwrap();
    std::os::unix::fs::symlink(outside.path(), app.root_dir.path().join("link.txt")).unwrap();
    let content = b"replacement";
    let location = create_tus(&app, &token, "link.txt", content).await;
    let resp = app
        .client
        .patch(app.url(&location))
        .bearer_auth(&token)
        .header("Upload-Offset", "0")
        .header("Content-Type", "application/offset+octet-stream")
        .body(content.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
    let conn = app.db.get().await.unwrap();
    let count: i64 = conn
        .interact(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM file_versions WHERE path = 'link.txt'",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 0);
}
