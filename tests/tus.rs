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

const MB: usize = 1024 * 1024;

/// POSTs an upload with the given metadata pairs and returns the raw response.
async fn post_upload(
    app: &TestApp,
    token: &str,
    length: usize,
    metadata: &[(&str, &str)],
) -> reqwest::Response {
    let metadata = metadata
        .iter()
        .map(|(key, value)| format!("{key} {}", b64(value.as_bytes())))
        .collect::<Vec<_>>()
        .join(",");
    app.client
        .post(app.url("/api/tus"))
        .bearer_auth(token)
        .header("Upload-Length", length.to_string())
        .header("Upload-Metadata", metadata)
        .header("Tus-Resumable", "1.0.0")
        .send()
        .await
        .unwrap()
}

fn location(resp: &reqwest::Response) -> String {
    assert_eq!(resp.status(), 201);
    resp.headers()["location"].to_str().unwrap().to_string()
}

async fn patch_upload(
    app: &TestApp,
    token: &str,
    url: &str,
    offset: usize,
    body: Vec<u8>,
) -> reqwest::Response {
    app.client
        .patch(app.url(url))
        .bearer_auth(token)
        .header("Upload-Offset", offset.to_string())
        .header("Content-Type", "application/offset+octet-stream")
        .header("Tus-Resumable", "1.0.0")
        .body(body)
        .send()
        .await
        .unwrap()
}

async fn head_upload(app: &TestApp, token: &str, url: &str) -> reqwest::Response {
    app.client
        .head(app.url(url))
        .bearer_auth(token)
        .header("Tus-Resumable", "1.0.0")
        .send()
        .await
        .unwrap()
}

/// Uploads `content` in one chunk with the given metadata.
async fn upload(app: &TestApp, token: &str, content: &[u8], metadata: &[(&str, &str)]) {
    let url = location(&post_upload(app, token, content.len(), metadata).await);
    let resp = patch_upload(app, token, &url, 0, content.to_vec()).await;
    assert_eq!(resp.status(), 204);
}

fn read(app: &TestApp, path: &str) -> Vec<u8> {
    std::fs::read(app.root_dir.path().join(path)).unwrap()
}

async fn version_count(app: &TestApp, path: &'static str) -> i64 {
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| {
        c.query_row(
            "SELECT COUNT(*) FROM file_versions WHERE path = ?1",
            rusqlite::params![path],
            |r| r.get(0),
        )
    })
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn tus_accepts_file_larger_than_the_per_request_limit() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let content: Vec<u8> = (0..60 * MB).map(|i| (i % 251) as u8).collect();

    let url = location(&post_upload(&app, &token, content.len(), &[("filename", "big.bin")]).await);
    for (index, chunk) in content.chunks(20 * MB).enumerate() {
        let resp = patch_upload(&app, &token, &url, index * 20 * MB, chunk.to_vec()).await;
        assert_eq!(resp.status(), 204);
    }

    let saved = read(&app, "big.bin");
    assert_eq!(saved.len(), content.len());
    assert!(saved == content, "saved bytes differ");
}

#[tokio::test]
async fn tus_rejects_a_request_over_the_per_request_limit() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = location(&post_upload(&app, &token, 60 * MB, &[("filename", "big.bin")]).await);

    // The server may close the connection before the client finishes sending,
    // so a transport error is as good as a 400 here.
    let result = app
        .client
        .patch(app.url(&url))
        .bearer_auth(&token)
        .header("Upload-Offset", "0")
        .header("Content-Type", "application/offset+octet-stream")
        .body(vec![1u8; 51 * MB])
        .send()
        .await;
    if let Ok(resp) = result {
        assert_eq!(resp.status(), 400);
    }

    let resp = head_upload(&app, &token, &url).await;
    assert_eq!(resp.headers()["upload-offset"], "0");
    assert!(!app.root_dir.path().join("big.bin").exists());
}

/// Like `TestApp::spawn`, but with a whole-file limit. The shared helper does
/// not expose its config, so the state is assembled here.
async fn spawn_with_max_file_bytes(max_file_bytes: u64) -> TestApp {
    use rustyfile::state::{new_rate_limiter, AppState, SetupGuard};
    use std::sync::Arc;

    let root_dir = tempfile::TempDir::new().unwrap();
    let data_dir = tempfile::TempDir::new().unwrap();
    let cache_dir = data_dir.path().join("cache");
    let config = rustyfile::config::AppConfig {
        host: "127.0.0.1".into(),
        port: 0,
        root: root_dir.path().to_string_lossy().to_string(),
        data_dir: data_dir.path().to_string_lossy().to_string(),
        log_level: "warn".into(),
        log_format: "pretty".into(),
        jwt_expiry_hours: 2,
        session_max_age_hours: 720,
        min_password_length: 10,
        setup_timeout_minutes: 5,
        cors_origins: "*".into(),
        max_upload_bytes: 50 * MB,
        max_file_bytes,
        max_password_length: 128,
        max_listing_items: 10_000,
        trusted_proxies: "".into(),
        cache_dir: cache_dir.to_string_lossy().to_string(),
        tus_expiry_hours: 24,
        secure_cookie: false,
        blocked_upload_extensions: ".php,.exe".into(),
        api_rate_limit: 120,
        api_token_expiry_days: 0,
        changes_retention_days: 30,
        trash_retention_days: 30,
        activity_retention_days: 90,
        max_versions_per_file: 10,
        version_retention_days: 90,
        dav_enabled: false,
        dav_allow_insecure: false,
        ..Default::default()
    };

    let pool = rustyfile::db::create_pool(&config).unwrap();
    rustyfile::db::run_migrations(&pool).await.unwrap();
    let deadline = rustyfile::db::get_or_create_setup_deadline(&pool, 5)
        .await
        .unwrap();
    let jwt_secret = rustyfile::db::get_or_create_jwt_secret(&pool)
        .await
        .unwrap();
    let media_secret = rustyfile::db::get_or_create_media_secret(&pool)
        .await
        .unwrap();
    let canonical_root = Arc::new(root_dir.path().canonicalize().unwrap());
    let limiter = || new_rate_limiter(std::num::NonZeroU32::new(120).unwrap(), 60);
    let search_indexer =
        rustyfile::services::search_index::SearchIndexer::new(pool.clone(), canonical_root.clone());

    let state = AppState {
        db: pool.clone(),
        config: Arc::new(config),
        setup_guard: Arc::new(SetupGuard::from_deadline(deadline)),
        jwt_secret: jwt_secret.into(),
        media_secret: Arc::new(std::sync::RwLock::new(Arc::from(
            media_secret.into_boxed_slice(),
        ))),
        media_secret_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        canonical_root,
        shared_name: "Shared".into(),
        login_limiter: limiter(),
        password_limiter: limiter(),
        account_limiter: limiter(),
        // Never verified: these tests only create the first admin.
        dummy_hash: "unused".into(),
        dir_cache: rustyfile::services::cache::DirCache::new(100, 30),
        thumb_worker: rustyfile::services::thumbnail::ThumbWorker::new(
            1,
            cache_dir.join("thumbs"),
            512,
        ),
        transcoder: rustyfile::services::transcoder::HlsTranscoder::new(
            cache_dir.join("hls"),
            1,
            10,
        ),
        hls_sources: moka::future::Cache::builder().max_capacity(1).build(),
        search_indexer: search_indexer.clone(),
        api_limiter: limiter(),
        archive_semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
        blocked_extensions: Arc::new(Default::default()),
        fs_events: tokio::sync::broadcast::channel(8).0,
    };

    let state_for_test = state.clone();
    let router = rustyfile::api::build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    TestApp {
        addr,
        client: reqwest::Client::new(),
        root_dir,
        data_dir,
        search_indexer,
        db: pool,
        state: state_for_test,
    }
}

#[tokio::test]
async fn tus_enforces_max_file_bytes_on_the_whole_file() {
    let app = spawn_with_max_file_bytes(10).await;
    let token = app.create_admin().await;

    let resp = post_upload(&app, &token, 11, &[("filename", "over.txt")]).await;
    assert_eq!(resp.status(), 400);

    upload(&app, &token, b"0123456789", &[("filename", "exact.txt")]).await;
    assert_eq!(read(&app, "exact.txt"), b"0123456789");
}

#[tokio::test]
async fn tus_creates_zero_byte_file_at_creation() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = post_upload(
        &app,
        &token,
        0,
        &[("filename", "empty.txt"), ("destination", "new/dir")],
    )
    .await;
    let url = location(&resp);
    assert_eq!(read(&app, "new/dir/empty.txt"), b"");

    let resp = head_upload(&app, &token, &url).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["upload-offset"], "0");
    assert_eq!(resp.headers()["upload-length"], "0");
}

#[tokio::test]
async fn tus_treats_destination_as_the_folder() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("existing/keep.txt", b"keep");

    for (name, destination) in [
        ("root-empty.txt", ""),
        ("root-slash.txt", "/"),
        ("a.txt", "existing"),
        ("b.txt", "fresh/nested"),
    ] {
        upload(
            &app,
            &token,
            b"data",
            &[("filename", name), ("destination", destination)],
        )
        .await;
    }

    for path in [
        "root-empty.txt",
        "root-slash.txt",
        "existing/a.txt",
        "fresh/nested/b.txt",
    ] {
        assert_eq!(read(&app, path), b"data", "{path}");
    }
}

#[tokio::test]
async fn tus_conflict_replace_is_the_default_and_keeps_a_version() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"first");
    app.write_file("b.txt", b"first");

    upload(&app, &token, b"second", &[("filename", "a.txt")]).await;
    upload(
        &app,
        &token,
        b"second",
        &[("filename", "b.txt"), ("conflict", "replace")],
    )
    .await;

    assert_eq!(read(&app, "a.txt"), b"second");
    assert_eq!(read(&app, "b.txt"), b"second");
    assert_eq!(version_count(&app, "a.txt").await, 1);
    assert_eq!(version_count(&app, "b.txt").await, 1);
}

#[tokio::test]
async fn tus_conflict_rename_picks_a_free_name() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"original");
    // A folder occupies the name too.
    std::fs::create_dir(app.root_dir.path().join("noext")).unwrap();
    let rename = |name: &'static str| [("filename", name), ("conflict", "rename")];

    upload(&app, &token, b"one", &rename("a.txt")).await;
    upload(&app, &token, b"two", &rename("a.txt")).await;
    upload(&app, &token, b"three", &rename("noext")).await;
    upload(&app, &token, b"four", &rename("unused.txt")).await;
    let resp = post_upload(&app, &token, 0, &rename("a.txt")).await;
    assert_eq!(resp.status(), 201);

    assert_eq!(read(&app, "a.txt"), b"original");
    assert_eq!(read(&app, "a (1).txt"), b"one");
    assert_eq!(read(&app, "a (2).txt"), b"two");
    assert_eq!(read(&app, "a (3).txt"), b"");
    assert_eq!(read(&app, "noext (1)"), b"three");
    assert_eq!(read(&app, "unused.txt"), b"four");
}

#[tokio::test]
async fn tus_conflict_fail_keeps_the_existing_file() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"original");
    let fail = [("filename", "a.txt"), ("conflict", "fail")];

    // Known at creation: rejected before any bytes are sent.
    assert_eq!(post_upload(&app, &token, 3, &fail).await.status(), 409);
    assert_eq!(post_upload(&app, &token, 0, &fail).await.status(), 409);
    assert_eq!(read(&app, "a.txt"), b"original");

    // Appears while uploading: rejected at completion, retry works once the
    // name is free.
    std::fs::remove_file(app.root_dir.path().join("a.txt")).unwrap();
    let url = location(&post_upload(&app, &token, 3, &fail).await);
    app.write_file("a.txt", b"late");
    let resp = patch_upload(&app, &token, &url, 0, b"new".to_vec()).await;
    assert_eq!(resp.status(), 409);
    assert_eq!(read(&app, "a.txt"), b"late");

    std::fs::remove_file(app.root_dir.path().join("a.txt")).unwrap();
    let resp = patch_upload(&app, &token, &url, 3, Vec::new()).await;
    assert_eq!(resp.status(), 204);
    assert_eq!(read(&app, "a.txt"), b"new");
}

#[tokio::test]
async fn tus_rejects_unknown_conflict_value() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for value in ["overwrite", "", "Replace"] {
        let resp = post_upload(
            &app,
            &token,
            3,
            &[("filename", "a.txt"), ("conflict", value)],
        )
        .await;
        assert_eq!(resp.status(), 400, "{value:?}");
    }
}

/// Uploads into `docs/` while a plain file sits where that folder should be,
/// so the final move fails. Returns the upload URL.
async fn upload_with_blocked_destination(app: &TestApp, token: &str) -> String {
    let metadata = [("filename", "a.txt"), ("destination", "docs")];
    let url = location(&post_upload(app, token, 4, &metadata).await);
    app.write_file("docs", b"in the way");
    let resp = patch_upload(app, token, &url, 0, b"data".to_vec()).await;
    assert!(resp.status().is_server_error(), "{}", resp.status());
    url
}

#[tokio::test]
async fn tus_failed_move_can_be_retried_with_patch() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = upload_with_blocked_destination(&app, &token).await;

    std::fs::remove_file(app.root_dir.path().join("docs")).unwrap();
    let resp = patch_upload(&app, &token, &url, 4, Vec::new()).await;
    assert_eq!(resp.status(), 204);
    assert_eq!(read(&app, "docs/a.txt"), b"data");
}

/// tus clients treat `offset == length` from HEAD as success without another
/// PATCH, so HEAD must not report that until the file is in place.
#[tokio::test]
async fn tus_head_finishes_a_failed_move() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = upload_with_blocked_destination(&app, &token).await;

    let resp = head_upload(&app, &token, &url).await;
    assert!(resp.status().is_server_error(), "{}", resp.status());

    std::fs::remove_file(app.root_dir.path().join("docs")).unwrap();
    let resp = head_upload(&app, &token, &url).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["upload-offset"], "4");
    assert_eq!(read(&app, "docs/a.txt"), b"data");
}

#[cfg(unix)]
#[tokio::test]
async fn tus_result_is_not_private_and_folders_keep_their_mode() {
    use std::os::unix::fs::PermissionsExt;

    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let root = app.root_dir.path();
    let mode = |path: &str| {
        std::fs::metadata(root.join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    let set_mode = |path: &str, mode: u32| {
        std::fs::set_permissions(root.join(path), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    app.write_file("shared/old.sh", b"old");
    app.write_file("shared/private.txt", b"old");
    set_mode("shared", 0o755);
    set_mode("shared/old.sh", 0o750);
    set_mode("shared/private.txt", 0o600);

    for name in ["new.txt", "old.sh", "private.txt"] {
        upload(
            &app,
            &token,
            b"data",
            &[("filename", name), ("destination", "shared")],
        )
        .await;
    }

    assert_eq!(mode("shared/new.txt"), 0o644);
    assert_eq!(mode("shared/old.sh"), 0o750);
    assert_eq!(mode("shared/private.txt"), 0o644);
    assert_eq!(mode("shared"), 0o755);
}

async fn execute_sql(app: &TestApp, sql: &'static str) {
    let conn = app.db.get().await.unwrap();
    conn.interact(move |c| c.execute_batch(sql))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn tus_does_not_overwrite_when_the_old_content_cannot_be_versioned() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"old");
    // A plain file where the version store should be makes the snapshot fail.
    let versions = app.data_dir.path().join("versions");
    std::fs::write(&versions, b"").unwrap();

    let url = location(&post_upload(&app, &token, 4, &[("filename", "a.txt")]).await);
    let resp = patch_upload(&app, &token, &url, 0, b"data".to_vec()).await;
    assert!(resp.status().is_server_error(), "{}", resp.status());
    assert_eq!(read(&app, "a.txt"), b"old");

    std::fs::remove_file(&versions).unwrap();
    let resp = patch_upload(&app, &token, &url, 4, Vec::new()).await;
    assert_eq!(resp.status(), 204);
    assert_eq!(read(&app, "a.txt"), b"data");
    assert_eq!(version_count(&app, "a.txt").await, 1);
}

/// Uploads `data` while the database refuses to record completion, so the file
/// is moved but the upload stays pending. Returns the upload URL.
async fn upload_moved_but_not_marked(app: &TestApp, token: &str, conflict: &str) -> String {
    let metadata = [("filename", "a.txt"), ("conflict", conflict)];
    let url = location(&post_upload(app, token, 4, &metadata).await);
    execute_sql(
        app,
        "CREATE TRIGGER block_completion BEFORE UPDATE OF completed ON uploads
         BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
    )
    .await;
    let resp = patch_upload(app, token, &url, 0, b"data".to_vec()).await;
    assert!(resp.status().is_server_error(), "{}", resp.status());
    execute_sql(app, "DROP TRIGGER block_completion;").await;
    url
}

fn root_names(app: &TestApp) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(app.root_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != ".rustyfile_shared")
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn tus_retry_completes_a_moved_but_unmarked_upload() {
    for (conflict, existing, stored) in [
        ("replace", true, "a.txt"),
        ("rename", true, "a (1).txt"),
        ("fail", false, "a.txt"),
    ] {
        for use_head in [false, true] {
            let app = TestApp::spawn().await;
            let token = app.create_admin().await;
            if existing {
                app.write_file("a.txt", b"same");
            }
            let url = upload_moved_but_not_marked(&app, &token, conflict).await;
            assert_eq!(read(&app, stored), b"data");
            let names = root_names(&app);

            if use_head {
                let resp = head_upload(&app, &token, &url).await;
                assert_eq!(resp.status(), 200, "{conflict}");
                assert_eq!(resp.headers()["upload-offset"], "4");
            } else {
                let resp = patch_upload(&app, &token, &url, 4, Vec::new()).await;
                assert_eq!(resp.status(), 204, "{conflict}");
            }

            assert_eq!(read(&app, stored), b"data");
            assert_eq!(root_names(&app), names, "no extra files ({conflict})");
            // Completed uploads accept no further PATCH.
            let resp = patch_upload(&app, &token, &url, 4, Vec::new()).await;
            assert_eq!(resp.status(), 404, "{conflict}");
        }
    }
}

/// The staged bytes are gone and a different file of the same size is at the
/// target: that file must not be claimed as this upload.
#[tokio::test]
async fn tus_retry_does_not_claim_an_unrelated_file_of_the_same_size() {
    for conflict in ["replace", "rename", "fail"] {
        let app = TestApp::spawn().await;
        let token = app.create_admin().await;
        let url = upload_moved_but_not_marked(&app, &token, conflict).await;
        std::fs::remove_file(app.root_dir.path().join("a.txt")).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        app.write_file("a.txt", b"else");

        let resp = head_upload(&app, &token, &url).await;
        assert_eq!(resp.status(), 404, "{conflict}");
        assert_eq!(read(&app, "a.txt"), b"else");
        assert_eq!(root_names(&app), ["a.txt"], "{conflict}");
    }
}

/// A HEAD that waits for the upload lock while the upload row disappears must not
/// answer offset == length, which clients read as success.
#[tokio::test]
async fn tus_head_reports_404_when_the_upload_disappears_under_it() {
    let app = std::sync::Arc::new(TestApp::spawn().await);
    let token = app.create_admin().await;
    let url = upload_with_blocked_destination(&app, &token).await;

    // A PATCH whose body has not ended yet holds the upload lock.
    let (end_body, body_end) = tokio::sync::oneshot::channel::<()>();
    let body = reqwest::Body::wrap_stream(futures_util::stream::once(async move {
        let _ = body_end.await;
        Ok::<_, std::io::Error>(Vec::new())
    }));
    let patch = tokio::spawn(
        app.client
            .patch(app.url(&url))
            .bearer_auth(&token)
            .header("Upload-Offset", "4")
            .header("Content-Type", "application/offset+octet-stream")
            .body(body)
            .send(),
    );
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(500));
    pause().await;

    let head = {
        let (app, token, url) = (app.clone(), token.clone(), url.clone());
        tokio::spawn(async move { head_upload(&app, &token, &url).await })
    };
    pause().await;
    execute_sql(&app, "DELETE FROM uploads").await;
    end_body.send(()).unwrap();

    assert_eq!(head.await.unwrap().status(), 404);
    let _ = patch.await;
}

/// `name:stream` writes an NTFS alternate data stream and hides the real
/// extension from the blocklist.
#[cfg(windows)]
#[tokio::test]
async fn tus_rejects_colons_in_filenames_on_windows() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for name in ["x.exe:s", "x.exe::$DATA", "a.txt:stream", "c:x.txt"] {
        let resp = post_upload(&app, &token, 0, &[("filename", name)]).await;
        assert_eq!(resp.status(), 400, "{name}");
    }
    assert!(root_names(&app).is_empty());
}

/// A credential revoked while the last bytes are in flight must not leave the
/// upload marked complete with no file.
#[tokio::test]
async fn tus_revoked_credential_at_completion_leaves_the_upload_retryable() {
    let app = TestApp::spawn().await;
    let session = app.create_admin().await;
    let created: serde_json::Value = app
        .client
        .post(app.url("/api/tokens"))
        .bearer_auth(&session)
        .json(&serde_json::json!({ "name": "uploader", "password": "supersecure1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let api_token = created["token"].as_str().unwrap();
    let url = location(&post_upload(&app, api_token, 4, &[("filename", "a.txt")]).await);

    // Send all the bytes but hold the body open, then revoke the token.
    let (end_body, body_end) = tokio::sync::oneshot::channel::<()>();
    let first = futures_util::stream::once(async { Ok::<_, std::io::Error>(b"data".to_vec()) });
    let last = futures_util::stream::once(async move {
        let _ = body_end.await;
        Ok::<_, std::io::Error>(Vec::new())
    });
    let patch = tokio::spawn(
        app.client
            .patch(app.url(&url))
            .bearer_auth(api_token)
            .header("Upload-Offset", "0")
            .header("Content-Type", "application/offset+octet-stream")
            .body(reqwest::Body::wrap_stream(futures_util::StreamExt::chain(
                first, last,
            )))
            .send(),
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let resp = app
        .client
        .delete(app.url(&format!("/api/tokens/{}", created["id"])))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    end_body.send(()).unwrap();

    assert_eq!(patch.await.unwrap().unwrap().status(), 401);
    assert!(!app.root_dir.path().join("a.txt").exists());

    // Another credential finishes it; offset == length now means a file exists.
    let resp = head_upload(&app, &session, &url).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["upload-offset"], "4");
    assert_eq!(read(&app, "a.txt"), b"data");
}

#[tokio::test]
async fn tus_cancel_waits_for_an_in_flight_patch() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = location(&post_upload(&app, &token, 4, &[("filename", "a.txt")]).await);

    let (end_body, body_end) = tokio::sync::oneshot::channel::<()>();
    let body = reqwest::Body::wrap_stream(futures_util::stream::once(async move {
        let _ = body_end.await;
        Ok::<_, std::io::Error>(Vec::new())
    }));
    let patch = tokio::spawn(
        app.client
            .patch(app.url(&url))
            .bearer_auth(&token)
            .header("Upload-Offset", "0")
            .header("Content-Type", "application/offset+octet-stream")
            .body(body)
            .send(),
    );
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(500));
    pause().await;

    let delete = tokio::spawn(app.client.delete(app.url(&url)).bearer_auth(&token).send());
    pause().await;
    assert!(
        !delete.is_finished(),
        "cancel must wait for the upload lock"
    );

    end_body.send(()).unwrap();
    assert_eq!(patch.await.unwrap().unwrap().status(), 204);
    assert_eq!(delete.await.unwrap().unwrap().status(), 204);
}

#[tokio::test]
async fn tus_completion_that_updates_no_row_is_not_reported_as_success() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = location(&post_upload(&app, &token, 4, &[("filename", "a.txt")]).await);
    execute_sql(
        &app,
        "CREATE TRIGGER skip_completion BEFORE UPDATE OF completed ON uploads
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .await;

    let resp = patch_upload(&app, &token, &url, 0, b"data".to_vec()).await;
    assert_eq!(resp.status(), 404);

    execute_sql(&app, "DROP TRIGGER skip_completion;").await;
    let resp = patch_upload(&app, &token, &url, 4, Vec::new()).await;
    assert_eq!(resp.status(), 204);
    assert_eq!(read(&app, "a.txt"), b"data");
}

async fn completed_flag(app: &TestApp) -> Option<bool> {
    let conn = app.db.get().await.unwrap();
    conn.interact(|c| {
        c.query_row("SELECT completed FROM uploads", [], |r| r.get(0))
            .ok()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn tus_cancel_of_a_stored_but_unmarked_upload_is_refused() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = upload_moved_but_not_marked(&app, &token, "replace").await;

    let resp = app
        .client
        .delete(app.url(&url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 409);
    assert_eq!(read(&app, "a.txt"), b"data");
    assert_eq!(completed_flag(&app).await, Some(true));
}

#[tokio::test]
async fn tus_expiry_completes_a_stored_but_unmarked_upload() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    upload_moved_but_not_marked(&app, &token, "replace").await;
    execute_sql(
        &app,
        "UPDATE uploads SET expires_at = '2000-01-01T00:00:00+00:00'",
    )
    .await;

    // The first tick runs immediately.
    let shutdown = tokio_util::sync::CancellationToken::new();
    let cache_dir = app.data_dir.path().join("cache");
    rustyfile::api::tus::spawn_cleanup_task(
        app.db.clone(),
        cache_dir.to_string_lossy().to_string(),
        shutdown.clone(),
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    shutdown.cancel();

    assert_eq!(completed_flag(&app).await, Some(true));
    assert_eq!(read(&app, "a.txt"), b"data");
}

/// The marker is only trusted for paths under the root.
#[tokio::test]
async fn tus_retry_ignores_a_marker_pointing_outside_the_root() {
    for absolute in [true, false] {
        let app = TestApp::spawn().await;
        let token = app.create_admin().await;
        let url = upload_moved_but_not_marked(&app, &token, "replace").await;
        let id = url.rsplit('/').next().unwrap();

        // Renaming keeps size and modification time, so only the path differs.
        let outside = app.data_dir.path().join("outside.txt");
        std::fs::rename(app.root_dir.path().join("a.txt"), &outside).unwrap();
        let target = if absolute {
            outside.to_string_lossy().into_owned()
        } else {
            let data_dir = app.data_dir.path().file_name().unwrap().to_string_lossy();
            format!("../{data_dir}/outside.txt")
        };
        let marker = app
            .data_dir
            .path()
            .join("cache/uploads")
            .join(format!("{id}.moving"));
        let written = std::fs::read_to_string(&marker).unwrap();
        let identity: Vec<&str> = written.splitn(3, '\n').take(2).collect();
        std::fs::write(&marker, format!("{}\n{target}", identity.join("\n"))).unwrap();

        let resp = head_upload(&app, &token, &url).await;
        assert_eq!(resp.status(), 404, "absolute: {absolute}");
    }
}

#[tokio::test]
async fn tus_retry_after_the_move_rejects_extra_bytes_and_checksums() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    let url = upload_moved_but_not_marked(&app, &token, "replace").await;

    let resp = patch_upload(&app, &token, &url, 4, b"more".to_vec()).await;
    assert_eq!(resp.status(), 400);

    let resp = app
        .client
        .patch(app.url(&url))
        .bearer_auth(&token)
        .header("Upload-Offset", "4")
        .header("Content-Type", "application/offset+octet-stream")
        .header("Upload-Checksum", format!("sha256 {}", b64(&[0u8; 32])))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    assert_eq!(completed_flag(&app).await, Some(false));

    let resp = patch_upload(&app, &token, &url, 4, Vec::new()).await;
    assert_eq!(resp.status(), 204);
    assert_eq!(read(&app, "a.txt"), b"data");
}
