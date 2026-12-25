//! Every entry point is confined to the folders of the signed-in user: their
//! private folder and the shared one. One test per entry point.

mod helpers;

use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use helpers::TestApp;
use reqwest::{Method, RequestBuilder, StatusCode};
use rustydrive::services::watcher::FsEvent;
use serde_json::{json, Value};

const PASSWORD: &str = "supersecure1";

/// A signed-in user of the app.
#[derive(Clone)]
struct User {
    id: i64,
    name: &'static str,
    jwt: String,
}

/// The first admin, whose folder is the storage root, and an ordinary user.
struct Drive {
    app: TestApp,
    admin: User,
    bob: User,
}

impl Drive {
    async fn new() -> Self {
        let app = TestApp::spawn_with(|config| config.dav_enabled = true).await;
        let admin = User {
            id: 1,
            name: "admin",
            jwt: app.create_admin().await,
        };
        let bob = create_user(&app, &admin, "bob").await;
        // Files of the admin that no one else may reach in any way.
        app.write_file("adminsecret.txt", b"top secret zebra");
        app.write_file("admindir/nested.txt", b"also secret zebra");
        Self { app, admin, bob }
    }

    fn req(&self, user: &User, method: Method, path: &str) -> RequestBuilder {
        self.app
            .client
            .request(method, self.app.url(path))
            .bearer_auth(&user.jwt)
    }

    async fn get(&self, user: &User, path: &str) -> (StatusCode, Value) {
        send(self.req(user, Method::GET, path)).await
    }

    async fn post(&self, user: &User, path: &str, body: Value) -> (StatusCode, Value) {
        send(self.req(user, Method::POST, path).json(&body)).await
    }

    async fn put(&self, user: &User, path: &str, body: &str) -> StatusCode {
        let url = format!("/api/fs/{path}");
        send(self.req(user, Method::PUT, &url).body(body.to_string()))
            .await
            .0
    }

    async fn delete(&self, user: &User, path: &str) -> (StatusCode, Value) {
        send(self.req(user, Method::DELETE, path)).await
    }

    async fn rename(&self, user: &User, from: &str, to: &str) -> StatusCode {
        let url = format!("/api/fs/{from}");
        let request = self.req(user, Method::PATCH, &url);
        send(request.json(&json!({ "destination": to }))).await.0
    }

    async fn status(&self, user: &User, path: &str) -> StatusCode {
        self.get(user, path).await.0
    }

    /// The user's private folder on disk.
    async fn home(&self, user: &User) -> String {
        let id = user.id;
        let conn = self.app.db.get().await.unwrap();
        conn.interact(move |conn| {
            conn.query_row("SELECT home FROM users WHERE id = ?1", [id], |row| {
                row.get::<_, String>(0)
            })
        })
        .await
        .unwrap()
        .unwrap()
    }

    fn disk(&self, path: &str) -> std::path::PathBuf {
        self.app.root_dir.path().join(path)
    }
}

async fn send(request: RequestBuilder) -> (StatusCode, Value) {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.bytes().await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn login(app: &TestApp, name: &str, password: &str) -> (StatusCode, String) {
    let response = app
        .client
        .post(app.url("/api/auth/login"))
        .json(&json!({ "username": name, "password": password }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let token = response
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookie| cookie.split(';').next())
        .and_then(|pair| pair.strip_prefix("rustyfile_token="))
        .unwrap_or_default()
        .to_string();
    (status, token)
}

async fn create_user(app: &TestApp, admin: &User, name: &'static str) -> User {
    let (status, body) = send(
        app.client
            .post(app.url("/api/users"))
            .bearer_auth(&admin.jwt)
            .json(&json!({ "username": name, "password": PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, jwt) = login(app, name, PASSWORD).await;
    assert_eq!(status, StatusCode::OK);
    User {
        id: body["id"].as_i64().unwrap(),
        name,
        jwt,
    }
}

async fn api_token(app: &TestApp, user: &User) -> String {
    let (status, body) = send(
        app.client
            .post(app.url("/api/tokens"))
            .bearer_auth(&user.jwt)
            .json(&json!({ "name": "device", "password": PASSWORD })),
    )
    .await;
    assert!(status.is_success(), "{body}");
    body["token"].as_str().unwrap().to_string()
}

fn names(listing: &Value) -> Vec<String> {
    let mut names: Vec<String> = listing["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

/// Fails if a response tells anything about the admin's files or the layout on
/// disk.
#[track_caller]
fn assert_no_leak(body: &Value) {
    let text = body.to_string();
    for hidden in ["adminsecret", "admindir", "rustyfile_", "zebra"] {
        assert!(!text.contains(hidden), "{hidden} leaked in {text}");
    }
}

#[tokio::test]
async fn rest_is_confined_to_the_users_folders() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let home = drive.home(bob).await;

    let (_, root) = drive.get(bob, "/api/fs").await;
    assert_eq!(names(&root), ["Shared"]);
    assert_eq!(root["path"], "");
    assert_eq!(root["items"][0]["path"], "Shared");
    let (_, admins) = drive.get(admin, "/api/fs").await;
    assert_eq!(names(&admins), ["Shared", "admindir", "adminsecret.txt"]);

    assert_eq!(drive.put(bob, "mine.txt", "bob's").await, StatusCode::OK);
    assert!(drive.disk(&home).join("mine.txt").is_file());
    assert_eq!(
        drive.put(bob, "Shared/ours.txt", "both").await,
        StatusCode::OK
    );
    let (status, shared) = drive.get(admin, "/api/fs/Shared").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shared["path"], "Shared");
    assert_eq!(shared["items"][0]["path"], "Shared/ours.txt");
    assert_eq!(
        drive.status(admin, "/api/fs/mine.txt").await,
        StatusCode::NOT_FOUND
    );

    // The admin's paths name nothing for bob.
    assert_eq!(
        drive
            .status(bob, "/api/fs/adminsecret.txt?content=true")
            .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        drive.status(bob, "/api/fs/admindir").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        drive.delete(bob, "/api/fs/adminsecret.txt").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        drive.rename(bob, "adminsecret.txt", "stolen.txt").await,
        StatusCode::NOT_FOUND
    );

    // Nor can anyone spell the folders on disk.
    for path in [
        ".rustyfile_users".to_string(),
        ".rustyfile_shared".to_string(),
        ".RustyFile_Users".to_string(),
        home.clone(),
        format!("Shared/{home}"),
    ] {
        for user in [admin, bob] {
            let url = format!("/api/fs/{path}");
            assert_eq!(
                drive.status(user, &url).await,
                StatusCode::FORBIDDEN,
                "{path}"
            );
            assert_eq!(
                drive.put(user, &format!("{path}/x.txt"), "x").await,
                StatusCode::FORBIDDEN,
                "{path}"
            );
        }
    }
    for escape in ["..%2Fadminsecret.txt", "Shared%2F..%2F..%2Fadminsecret.txt"] {
        let status = drive.status(bob, &format!("/api/fs/{escape}")).await;
        assert!(status.is_client_error(), "{escape}: {status}");
    }
    assert_eq!(
        drive.rename(bob, "mine.txt", "../mine.txt").await,
        StatusCode::BAD_REQUEST
    );

    // The shared folder itself stays.
    assert_eq!(
        drive.delete(bob, "/api/fs/Shared").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        drive.rename(bob, "Shared", "mine").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        drive.rename(bob, "mine.txt", "shared").await,
        StatusCode::FORBIDDEN
    );

    // Bulk operations go through the same check.
    let (status, body) = drive
        .post(
            bob,
            "/api/ops/copy",
            json!({ "paths": ["adminsecret.txt", home], "destination": "" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["status"], 404);
    assert_eq!(body["results"][1]["status"], 403);
    let (_, body) = drive
        .post(
            bob,
            "/api/ops/move",
            json!({ "paths": ["mine.txt"], "destination": "Shared" }),
        )
        .await;
    assert_eq!(body["results"][0]["target"], "Shared/mine.txt");
    let (_, body) = drive
        .post(bob, "/api/ops/delete", json!({ "paths": ["Shared"] }))
        .await;
    assert_eq!(body["results"][0]["status"], 403);
    let (status, _) = drive
        .post(
            bob,
            "/api/ops/copy",
            json!({ "paths": ["Shared/mine.txt"], "destination": ".rustyfile_users" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn downloads_and_signed_urls_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let download = "/api/fs/download/adminsecret.txt";

    assert_eq!(drive.status(bob, download).await, StatusCode::NOT_FOUND);
    assert_eq!(
        drive
            .status(bob, "/api/fs/download/.rustyfile_shared")
            .await,
        StatusCode::FORBIDDEN
    );

    // A URL bob signs for that path is good only for bob's own folders.
    let sign = "/api/media/sign?path=adminsecret.txt";
    let (_, signed) = drive.get(bob, sign).await;
    let url = signed["url"].as_str().unwrap().to_string();
    let anonymous = |url: String| send(drive.app.client.get(drive.app.url(&url)));
    assert_eq!(anonymous(url.clone()).await.0, StatusCode::NOT_FOUND);
    // Claiming to be the admin breaks the signature.
    let forged = url.replace(&format!("sig={}.", bob.id), &format!("sig={}.", admin.id));
    assert_ne!(forged, url);
    assert_eq!(anonymous(forged).await.0, StatusCode::UNAUTHORIZED);

    let (_, signed) = drive.get(admin, sign).await;
    let url = signed["url"].as_str().unwrap().to_string();
    assert_eq!(anonymous(url).await.0, StatusCode::OK);
}

#[tokio::test]
async fn tus_uploads_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let home = drive.home(bob).await;

    let create = |user: &User, filename: &str, destination: &str| {
        let metadata = format!(
            "filename {},destination {}",
            STANDARD.encode(filename),
            STANDARD.encode(destination)
        );
        drive
            .req(user, Method::POST, "/api/tus")
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Length", "4")
            .header("Upload-Metadata", metadata)
            .send()
    };

    for (filename, destination) in [
        ("x.txt", ".rustyfile_users"),
        ("x.txt", home.as_str()),
        ("x.txt", "../"),
        (".rustyfile_x", ""),
        ("Shared", ""),
    ] {
        let status = create(bob, filename, destination).await.unwrap().status();
        assert!(
            status.is_client_error(),
            "{filename} in {destination}: {status}"
        );
    }

    let response = create(bob, "up.txt", "").await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let location = response.headers()["location"].to_str().unwrap().to_string();

    // To anyone else the upload does not exist.
    let patch = |user: &User| {
        drive
            .req(user, Method::PATCH, &location)
            .header("Content-Type", "application/offset+octet-stream")
            .header("Upload-Offset", "0")
            .body("data")
            .send()
    };
    for method in [Method::HEAD, Method::DELETE] {
        let response = drive.req(admin, method, &location).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(patch(admin).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(patch(bob).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert!(drive.disk(&home).join("up.txt").is_file());
    assert!(!drive.disk("up.txt").exists());

    let response = create(bob, "up.txt", "Shared").await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn search_is_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(bob, "bobs-zebra.txt", "mine").await;
    drive.put(bob, "Shared/our-zebra.txt", "ours").await;
    drive.app.reindex().await;

    async fn search(drive: &Drive, user: &User, query: &str) -> (StatusCode, Value) {
        drive.get(user, &format!("/api/fs/search?{query}")).await
    }
    let paths = |body: &Value| {
        let mut paths: Vec<String> = body["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        paths
    };

    // By content and by name: the admin's files hold "zebra" too.
    let (_, found) = search(&drive, bob, "q=zebra&scope=both").await;
    assert_eq!(paths(&found), ["Shared/our-zebra.txt", "bobs-zebra.txt"]);
    assert_eq!(found["total"], 2);
    assert!(!found.to_string().contains("rustyfile_"), "{found}");
    let (_, found) = search(&drive, bob, "q=secret&scope=both").await;
    assert_eq!(found["total"], 0);
    let (_, found) = search(&drive, bob, "q=zebra&path=Shared").await;
    assert_eq!(paths(&found), ["Shared/our-zebra.txt"]);
    let (_, found) = search(&drive, bob, "q=nested&path=admindir").await;
    assert_eq!(found["total"], 0);
    let (status, _) = search(&drive, bob, "q=zebra&path=.rustyfile_users").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, found) = search(&drive, admin, "q=zebra").await;
    assert_eq!(paths(&found), ["Shared/our-zebra.txt"]);
    let (_, found) = search(&drive, admin, "q=rustyfile").await;
    assert_eq!(found["total"], 0);
}

#[tokio::test]
async fn events_are_confined() {
    let drive = Drive::new().await;
    let bob_home = drive.home(&drive.bob).await;
    let carol = create_user(&drive.app, &drive.admin, "carol").await;
    let carol_home = drive.home(&carol).await;
    // Let the watcher finish with the folders made so far.
    tokio::time::sleep(Duration::from_secs(2)).await;

    let mut stream = drive
        .req(&drive.bob, Method::GET, "/api/events")
        .send()
        .await
        .unwrap();
    for path in [
        String::new(),
        "admindir".into(),
        carol_home,
        ".rustyfile_shared".into(),
        format!("{bob_home}/marker"),
    ] {
        drive
            .app
            .state
            .fs_events
            .send(FsEvent::DirChanged { path })
            .unwrap();
    }

    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !seen.contains("\"marker\"") {
            let chunk = stream.chunk().await.unwrap().expect("stream ended");
            seen.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    })
    .await
    .expect("the user's own event never arrived");
    assert!(seen.contains("\"Shared\""), "{seen}");
    for hidden in ["admindir", "rustyfile", "\"path\":\"\""] {
        assert!(!seen.contains(hidden), "{seen}");
    }
}

#[tokio::test]
async fn the_change_journal_and_recent_files_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(admin, "adminsecret2.txt", "a").await;
    drive.put(admin, "Shared/s.txt", "s").await;
    drive.put(bob, "bobfile.txt", "b").await;

    let (_, body) = drive.get(bob, "/api/changes").await;
    assert_no_leak(&body);
    let text = body.to_string();
    assert!(text.contains("\"bobfile.txt\""), "{text}");
    assert!(text.contains("\"Shared/s.txt\""), "{text}");
    let cursor = body["next_cursor"].as_i64().unwrap();

    // Into the shared folder it is new; out of it, gone.
    drive
        .rename(admin, "adminsecret2.txt", "Shared/given.txt")
        .await;
    drive
        .rename(admin, "Shared/s.txt", "adminsecret3.txt")
        .await;
    let (_, body) = drive
        .get(bob, &format!("/api/changes?since={cursor}"))
        .await;
    assert_no_leak(&body);
    let changes = body["changes"].as_array().unwrap();
    let has = |kind: &str, path: &str| {
        changes
            .iter()
            .any(|c| c["kind"] == kind && c["path"] == path && c["old_path"].is_null())
    };
    assert!(has("created", "Shared/given.txt"), "{body}");
    assert!(has("deleted", "Shared/s.txt"), "{body}");

    let (_, recent) = drive.get(bob, "/api/recent").await;
    assert_no_leak(&recent);
    assert!(recent.to_string().contains("bobfile.txt"), "{recent}");
    let (_, recent) = drive.get(admin, "/api/recent").await;
    assert!(!recent.to_string().contains("bobfile"), "{recent}");
}

#[tokio::test]
async fn favorites_belong_to_their_user() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let star = |user: &User, path: &str| {
        send(drive.req(user, Method::PUT, &format!("/api/favorites/{path}")))
    };
    async fn list(drive: &Drive, user: &User) -> (StatusCode, Value) {
        drive.get(user, "/api/favorites").await
    }
    drive.put(admin, "Shared/s.txt", "s").await;

    assert_eq!(
        star(admin, "adminsecret.txt").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(star(admin, "Shared/s.txt").await.0, StatusCode::NO_CONTENT);
    assert_eq!(star(bob, "Shared/s.txt").await.0, StatusCode::NO_CONTENT);
    assert_eq!(star(bob, "adminsecret.txt").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        star(bob, ".rustyfile_shared").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        list(&drive, bob).await.1["favorites"],
        json!(["Shared/s.txt"])
    );

    // Unstarring is the user's own business.
    drive.delete(bob, "/api/favorites/adminsecret.txt").await;
    drive.delete(bob, "/api/favorites/Shared/s.txt").await;
    assert_eq!(list(&drive, bob).await.1["favorites"], json!([]));
    assert_eq!(
        list(&drive, admin).await.1["favorites"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // A shared file renamed by one stays starred by the other.
    star(bob, "Shared/s.txt").await;
    drive.rename(admin, "Shared/s.txt", "Shared/t.txt").await;
    assert_eq!(
        list(&drive, bob).await.1["favorites"],
        json!(["Shared/t.txt"])
    );
}

#[tokio::test]
async fn trash_is_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.delete(admin, "/api/fs/adminsecret.txt").await;
    let (_, trash) = drive.get(admin, "/api/trash").await;
    let id = trash["entries"][0]["id"].as_i64().unwrap();

    let (_, body) = drive.get(bob, "/api/trash").await;
    assert_eq!(body["entries"], json!([]));
    let restore = format!("/api/trash/{id}/restore");
    assert_eq!(
        drive.post(bob, &restore, json!({})).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        drive.delete(bob, &format!("/api/trash/{id}")).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, body) = drive
        .post(bob, "/api/trash/restore", json!({ "ids": [id] }))
        .await;
    assert_eq!(body["results"][0]["status"], 404);
    assert_no_leak(&body);
    let (_, body) = drive.delete(bob, "/api/trash").await;
    assert_eq!(body["results"], json!([]));

    let (status, body) = drive.post(admin, &restore, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["path"], "adminsecret.txt");

    // What is trashed in the shared folder is everyone's.
    drive.put(admin, "Shared/s.txt", "s").await;
    drive.delete(admin, "/api/fs/Shared/s.txt").await;
    let (_, body) = drive.get(bob, "/api/trash").await;
    assert_eq!(body["entries"][0]["original_path"], "Shared/s.txt");
}

#[tokio::test]
async fn versions_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(admin, "adminsecret.txt", "newer").await;
    let list = "/api/versions?path=adminsecret.txt";
    let (_, body) = drive.get(admin, list).await;
    let id = body["versions"][0]["id"].as_i64().unwrap();

    let (_, body) = drive.get(bob, list).await;
    assert_eq!(body["versions"], json!([]));
    assert_eq!(
        drive
            .status(bob, "/api/versions?path=.rustyfile_shared/x")
            .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        drive
            .status(bob, &format!("/api/versions/{id}/download"))
            .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        drive
            .post(bob, &format!("/api/versions/{id}/restore"), json!({}))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        std::fs::read(drive.disk("adminsecret.txt")).unwrap(),
        b"newer"
    );
}

#[tokio::test]
async fn thumbnails_are_confined() {
    let drive = Drive::new().await;
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(8, 8)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    drive.app.write_file("adminsecret.png", &png);

    let response = drive
        .req(&drive.admin, Method::GET, "/api/thumbs/adminsecret.png")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // A browser shared by two users must not reuse it.
    assert!(response
        .headers()
        .get_all("vary")
        .iter()
        .any(|v| v.to_str().unwrap().contains("Cookie")));
    assert_eq!(
        drive
            .status(&drive.bob, "/api/thumbs/adminsecret.png")
            .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        drive
            .status(&drive.bob, "/api/thumbs/.rustyfile_shared/x.png")
            .await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn hls_is_confined() {
    let drive = Drive::new().await;
    drive
        .app
        .write_file("adminsecret.mp4", b"not really a video");
    assert_eq!(
        drive
            .status(&drive.bob, "/api/hls/playlist/adminsecret.mp4")
            .await,
        StatusCode::NOT_FOUND
    );

    // A source the admin has opened: its key is no pass.
    let path = drive.disk("adminsecret.mp4").canonicalize().unwrap();
    drive
        .app
        .state
        .hls_sources
        .insert(
            "key".into(),
            rustydrive::state::HlsSource {
                path,
                rel_path: "adminsecret.mp4".into(),
                segment_count: 1,
            },
        )
        .await;
    let segment = "/api/hls/segment/key/0.ts";
    let (status, body) = drive.get(&drive.bob, segment).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Unknown HLS source", "{body}");
    // The owner gets past the check, to a source key that does not match.
    let (_, body) = drive.get(&drive.admin, segment).await;
    assert!(!body.to_string().contains("Unknown HLS source"), "{body}");
}

#[tokio::test]
async fn archives_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(bob, "bobfile.txt", "b").await;
    drive.put(bob, "Shared/s.txt", "s").await;

    let zip = |user: &User, path: &str| {
        let url = format!("/api/archive/download?path={path}");
        drive.req(user, Method::GET, &url).send()
    };
    for (path, status) in [
        ("adminsecret.txt", StatusCode::NOT_FOUND),
        (".rustyfile_users", StatusCode::FORBIDDEN),
    ] {
        assert_eq!(zip(bob, path).await.unwrap().status(), status, "{path}");
    }

    // The admin's whole root: no other user's folder is in it.
    let response = zip(admin, "").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.bytes().await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("adminsecret.txt"));
    assert!(text.contains("Shared/s.txt"));
    assert!(!text.contains("bobfile"));
    assert!(!text.contains("rustyfile_"));

    async fn extract(drive: &Drive, user: &User, body: Value) -> (StatusCode, Value) {
        drive.post(user, "/api/archive/extract", body).await
    }
    drive.app.write_file("adminsecret.zip", &bytes);
    assert_eq!(
        extract(&drive, bob, json!({ "path": "adminsecret.zip" }))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    std::fs::copy(
        drive.disk("adminsecret.zip"),
        drive.disk(&drive.home(bob).await).join("a.zip"),
    )
    .unwrap();
    assert_eq!(
        extract(
            &drive,
            bob,
            json!({ "path": "a.zip", "dest": ".rustyfile_users" })
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // The archive holds a `Shared` folder, which must not hide behind the real one.
    let (status, body) = extract(&drive, bob, json!({ "path": "a.zip", "dest": "out" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dest"], "out");
}

#[tokio::test]
async fn webdav_is_confined() {
    let drive = Drive::new().await;
    let home = drive.home(&drive.bob).await;
    let admin_token = api_token(&drive.app, &drive.admin).await;
    let bob_token = api_token(&drive.app, &drive.bob).await;
    let dav = |token: &str, method: &str, path: &str| {
        drive
            .app
            .client
            .request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                drive.app.url(&format!("/dav{path}")),
            )
            .basic_auth("me", Some(token))
    };
    let status = |request: RequestBuilder| async { request.send().await.unwrap().status() };

    let listing = dav(&bob_token, "PROPFIND", "/")
        .header("Depth", "1")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        listing.contains("<D:href>/dav/Shared/</D:href>"),
        "{listing}"
    );
    assert!(!listing.contains("adminsecret"), "{listing}");
    assert!(!listing.contains("rustyfile_"), "{listing}");

    for method in ["GET", "DELETE", "PROPFIND"] {
        let request = dav(&bob_token, method, "/adminsecret.txt").header("Depth", "0");
        assert_eq!(status(request).await, StatusCode::NOT_FOUND, "{method}");
    }
    for path in [format!("/{home}"), "/.rustyfile_shared/x".into()] {
        for token in [&admin_token, &bob_token] {
            let request = dav(token, "GET", &path);
            assert_eq!(status(request).await, StatusCode::FORBIDDEN, "{path}");
        }
    }
    assert_eq!(
        status(dav(&bob_token, "DELETE", "/Shared")).await,
        StatusCode::FORBIDDEN
    );
    let copy = dav(&bob_token, "COPY", "/adminsecret.txt")
        .header("Destination", drive.app.url("/dav/copy.txt"));
    assert_eq!(status(copy).await, StatusCode::NOT_FOUND);

    let put = dav(&bob_token, "PUT", "/mine.txt").body("m");
    assert_eq!(status(put).await, StatusCode::CREATED);
    assert!(drive.disk(&home).join("mine.txt").is_file());
    let moved = dav(&bob_token, "MOVE", "/mine.txt")
        .header("Destination", drive.app.url("/dav/Shared/mine.txt"));
    assert_eq!(status(moved).await, StatusCode::CREATED);
    assert!(drive.disk(".rustyfile_shared/mine.txt").is_file());

    // A lock is its holder's: the token is not shown and does not work for
    // anyone else.
    let lockinfo = r#"<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockinfo>"#;
    let locked = dav(&admin_token, "LOCK", "/Shared/mine.txt")
        .body(lockinfo)
        .send()
        .await
        .unwrap();
    let token = locked.headers()["lock-token"].to_str().unwrap().to_string();
    let seen = dav(&bob_token, "PROPFIND", "/Shared/mine.txt")
        .header("Depth", "0")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(seen.contains("<D:activelock>"), "{seen}");
    assert!(!seen.contains("opaquelocktoken"), "{seen}");
    let stolen = dav(&bob_token, "PUT", "/Shared/mine.txt")
        .header("If", format!("({token})"))
        .body("x");
    assert!(status(stolen).await.is_client_error());
    let unlock = dav(&bob_token, "UNLOCK", "/Shared/mine.txt").header("Lock-Token", token.clone());
    assert_eq!(status(unlock).await, StatusCode::CONFLICT);

    // The admin's lock on their root does not freeze bob's folder.
    let locked = dav(&admin_token, "LOCK", "/").body(lockinfo);
    assert_eq!(status(locked).await, StatusCode::OK);
    let put = dav(&bob_token, "PUT", "/after.txt").body("a");
    assert_eq!(status(put).await, StatusCode::CREATED);
}

#[tokio::test]
async fn disabling_a_user_cuts_every_way_in() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(bob, "mine.txt", "m").await;
    let token = api_token(&drive.app, bob).await;
    let (_, signed) = drive.get(bob, "/api/media/sign?path=mine.txt").await;
    let url = drive.app.url(signed["url"].as_str().unwrap());

    let update = |user: &User, id: i64, body: Value| {
        send(
            drive
                .req(user, Method::PATCH, &format!("/api/users/{id}"))
                .json(&body),
        )
    };
    assert_eq!(
        update(admin, bob.id, json!({ "disabled": true })).await.0,
        StatusCode::OK
    );

    assert_eq!(drive.status(bob, "/api/fs").await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        login(&drive.app, bob.name, PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );
    let dav = drive
        .app
        .client
        .request(Method::GET, drive.app.url("/dav/mine.txt"))
        .basic_auth("me", Some(&token));
    assert_eq!(send(dav).await.0, StatusCode::UNAUTHORIZED);
    let signed = drive.app.client.get(url);
    assert_eq!(send(signed).await.0, StatusCode::UNAUTHORIZED);

    update(admin, bob.id, json!({ "disabled": false })).await;
    assert_eq!(
        login(&drive.app, bob.name, PASSWORD).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn only_an_administrator_manages_users() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let new = json!({ "username": "eve", "password": PASSWORD, "role": "admin" });

    assert_eq!(drive.status(bob, "/api/users").await, StatusCode::FORBIDDEN);
    assert_eq!(
        drive.post(bob, "/api/users", new.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    // Not even with an admin's API token.
    let token = api_token(&drive.app, admin).await;
    let request = drive
        .app
        .client
        .post(drive.app.url("/api/users"))
        .bearer_auth(token)
        .json(&new);
    assert_eq!(send(request).await.0, StatusCode::FORBIDDEN);
    let taken = json!({ "username": "BOB", "password": PASSWORD });
    assert_eq!(
        drive.post(admin, "/api/users", taken).await.0,
        StatusCode::CONFLICT
    );

    // The first admin cannot be locked out, not even by another admin.
    let (status, eve) = drive.post(admin, "/api/users", new).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(eve["owner"], false);
    let (_, jwt) = login(&drive.app, "eve", PASSWORD).await;
    let eve = User {
        id: eve["id"].as_i64().unwrap(),
        name: "eve",
        jwt,
    };
    let owner = format!("/api/users/{}", admin.id);
    for user in [admin, &eve] {
        assert_eq!(drive.delete(user, &owner).await.0, StatusCode::FORBIDDEN);
        let disable = drive
            .req(user, Method::PATCH, &owner)
            .json(&json!({ "disabled": true }));
        assert_eq!(send(disable).await.0, StatusCode::FORBIDDEN);
    }
    // Being an admin gives no way into another user's folder.
    drive.put(bob, "bobfile.txt", "b").await;
    assert_eq!(
        drive.status(&eve, "/api/fs/bobfile.txt").await,
        StatusCode::NOT_FOUND
    );

    let (_, me) = drive.get(bob, "/api/auth/me").await;
    assert_eq!(me["user"]["username"], "bob");
    assert_eq!(me["shared_folder"], "Shared");
    assert!(me["user"].get("home").is_none());

    // Deleting with the files removes the folder and its history.
    let home = drive.home(bob).await;
    drive.put(bob, "bobfile.txt", "c").await;
    let url = format!("/api/users/{}?delete_files=true", bob.id);
    assert_eq!(drive.delete(admin, &url).await.0, StatusCode::NO_CONTENT);
    assert!(!drive.disk(&home).exists());
    assert_eq!(drive.status(bob, "/api/fs").await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_quota_limits_the_private_folder_only() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let big = "x".repeat(40);
    drive.put(admin, "Shared/big.txt", &big).await;
    let quota = drive
        .req(admin, Method::PATCH, &format!("/api/users/{}", bob.id))
        .json(&json!({ "quota_bytes": 20 }));
    assert_eq!(send(quota).await.0, StatusCode::OK);

    let over = StatusCode::INSUFFICIENT_STORAGE;
    assert_eq!(drive.put(bob, "a.txt", &big).await, over);
    assert_eq!(drive.put(bob, "a.txt", "0123456789").await, StatusCode::OK);
    assert_eq!(drive.put(bob, "b.txt", "0123456789x").await, over);
    assert_eq!(drive.rename(bob, "Shared/big.txt", "big.txt").await, over);
    let (_, body) = drive
        .post(
            bob,
            "/api/ops/copy",
            json!({ "paths": ["Shared/big.txt"], "destination": "" }),
        )
        .await;
    assert_eq!(body["results"][0]["status"], 507);
    let upload = drive
        .req(bob, Method::POST, "/api/tus")
        .header("Tus-Resumable", "1.0.0")
        .header("Upload-Length", "40")
        .header(
            "Upload-Metadata",
            format!("filename {}", STANDARD.encode("t.txt")),
        );
    assert_eq!(send(upload).await.0, over);
    let token = api_token(&drive.app, bob).await;
    let put = drive
        .app
        .client
        .put(drive.app.url("/dav/d.txt"))
        .basic_auth("me", Some(token))
        .body(big.clone());
    assert_eq!(send(put).await.0, over);

    let (_, disk) = drive.get(bob, "/api/system/disk").await;
    assert_eq!(disk["disk_total_bytes"], 20);
    // The shared folder does not count.
    assert_eq!(
        drive.put(bob, "Shared/more.txt", &big).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_activity_log_shows_each_user_what_they_may_see() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(admin, "adminsecret.txt", "v2").await;
    drive.put(admin, "Shared/s.txt", "s").await;
    drive.put(bob, "bobfile.txt", "b").await;
    let token = api_token(&drive.app, bob).await;
    let put = drive
        .app
        .client
        .put(drive.app.url("/dav/dav.txt"))
        .basic_auth("me", Some(token))
        .body("d");
    send(put).await;
    drive
        .rename(admin, "adminsecret.txt", "Shared/given.txt")
        .await;
    drive.delete(bob, "/api/fs/bobfile.txt").await;

    let entry = |body: &Value, action: &str, path: &str| -> Option<Value> {
        body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["action"] == action && e["path"] == path)
            .cloned()
    };

    let (_, seen) = drive.get(bob, "/api/activity").await;
    assert_no_leak(&seen);
    assert_eq!(
        entry(&seen, "upload", "Shared/s.txt").unwrap()["username"],
        "admin"
    );
    assert_eq!(
        entry(&seen, "upload", "bobfile.txt").unwrap()["client"],
        "web"
    );
    assert_eq!(
        entry(&seen, "upload", "dav.txt").unwrap()["client"],
        "webdav"
    );
    assert!(entry(&seen, "trash", "bobfile.txt").is_some());
    // The move into the shared folder names only the end bob can see.
    let moved = seen["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "move")
        .unwrap();
    assert_eq!(moved["dest_path"], "Shared/given.txt");
    assert!(moved["path"].is_null(), "{moved}");

    let (_, all) = drive.get(admin, "/api/activity").await;
    assert!(entry(&all, "upload", "bob/bobfile.txt").is_some(), "{all}");
    assert!(entry(&all, "edit", "adminsecret.txt").is_some(), "{all}");
    assert!(entry(&all, "create_user", "bob").is_some(), "{all}");
    assert!(all["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "sign_in" && e["username"] == "bob"));

    let (_, page) = drive.get(admin, "/api/activity?limit=2").await;
    assert_eq!(page["entries"].as_array().unwrap().len(), 2);
    let before = page["next_before"].as_i64().unwrap();
    let (_, older) = drive
        .get(admin, &format!("/api/activity?limit=2&before={before}"))
        .await;
    assert!(older["entries"][0]["id"].as_i64().unwrap() < before);
}

#[tokio::test]
async fn sharing_a_file_does_not_share_its_history() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    drive.put(bob, "f.txt", "password=hunter2").await;
    drive.put(bob, "f.txt", "clean").await;
    drive.rename(bob, "f.txt", "Shared/f.txt").await;

    let list = "/api/versions?path=Shared/f.txt";
    assert_eq!(drive.get(admin, list).await.1["versions"], json!([]));
    // It is still the author's, where the file was.
    let (_, own) = drive.get(bob, "/api/versions?path=f.txt").await;
    assert_eq!(own["versions"].as_array().unwrap().len(), 1);
}

/// An installation from before there were users keeps its files and favorites,
/// which become the first admin's.
#[tokio::test]
async fn upgrading_keeps_the_existing_files_for_the_admin() {
    let data = tempfile::tempdir().unwrap();
    let pool = deadpool_sqlite::Config::new(data.path().join("old.db"))
        .create_pool(deadpool_sqlite::Runtime::Tokio1)
        .unwrap();
    let conn = pool.get().await.unwrap();
    conn.interact(|conn| {
        conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);")?;
        for sql in [
            include_str!("../migrations/V1__initial_schema.sql"),
            include_str!("../migrations/V2__tus_and_cache.sql"),
            include_str!("../migrations/V3__search_index.sql"),
            include_str!("../migrations/V4__shares.sql"),
            include_str!("../migrations/V5__content_fts.sql"),
            include_str!("../migrations/V6__drop_shares.sql"),
            include_str!("../migrations/V7__api_tokens.sql"),
            include_str!("../migrations/V8__changes.sql"),
            include_str!("../migrations/V9__trash.sql"),
            include_str!("../migrations/V10__file_versions.sql"),
            include_str!("../migrations/V11__favorites.sql"),
            include_str!("../migrations/V12__two_factor.sql"),
            include_str!("../migrations/V13__sessions_and_totp.sql"),
            include_str!("../migrations/V14__auth_epoch.sql"),
        ] {
            conn.execute_batch(sql)?;
        }
        conn.execute_batch(
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 14);
             INSERT INTO users (username, password_hash, role) VALUES ('first', 'x', 'admin');
             INSERT INTO favorites (path, created_at) VALUES ('docs/a.txt', 1);",
        )
    })
    .await
    .unwrap()
    .unwrap();
    drop(conn);

    rustydrive::db::run_migrations(&pool).await.unwrap();

    let conn = pool.get().await.unwrap();
    let (home, favorite): (String, i64) = conn
        .interact(|conn| {
            conn.query_row(
                "SELECT u.home, f.user_id FROM users u JOIN favorites f ON f.user_id = u.id
                 WHERE f.path = 'docs/a.txt'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!((home.as_str(), favorite), ("", 1));

    // A `Shared` folder that was already there is not hidden by the new one.
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("shared")).unwrap();
    let name = rustydrive::services::access::ensure_shared_folder(&pool, root.path())
        .await
        .unwrap();
    assert_eq!(&*name, "Shared (2)");

    // Nor is one that is only in the trash.
    let conn = pool.get().await.unwrap();
    conn.interact(|conn| {
        conn.execute_batch(
            "DELETE FROM settings WHERE key = 'shared_name';
             INSERT INTO trash (original_path, trashed_name, is_dir, trashed_at)
             VALUES ('Shared', 'x', 1, 1);",
        )
    })
    .await
    .unwrap()
    .unwrap();
    let empty = tempfile::tempdir().unwrap();
    let name = rustydrive::services::access::ensure_shared_folder(&pool, empty.path())
        .await
        .unwrap();
    assert_eq!(&*name, "Shared (2)");
}

/// The shared folder is an item like any other: its own tags must be listed.
#[tokio::test]
async fn the_shared_folder_lists_its_own_tags() {
    let drive = Drive::new().await;
    let id = new_tag(&drive, &drive.admin, "team").await;
    assert_eq!(
        tag(&drive, &drive.admin, id, "Shared").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(tagged(&drive, &drive.admin).await, ["Shared"]);
    assert_eq!(tagged(&drive, &drive.bob).await, ["Shared"]);
}

/// The paths `user` sees as tagged.
async fn tagged(drive: &Drive, user: &User) -> Vec<String> {
    let (status, body) = drive.get(user, "/api/tags/assignments").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().to_string())
        .collect()
}

async fn new_tag(drive: &Drive, user: &User, name: &str) -> i64 {
    let (status, body) = drive
        .post(
            user,
            "/api/tags",
            json!({ "name": name, "color": "#AA0000" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_i64().unwrap()
}

async fn tag(drive: &Drive, user: &User, id: i64, path: &str) -> StatusCode {
    let url = format!("/api/tags/{id}/files/{path}");
    send(drive.req(user, Method::PUT, &url)).await.0
}

async fn comment(drive: &Drive, user: &User, path: &str, body: &str) -> (StatusCode, Value) {
    let url = format!("/api/comments/files/{path}");
    drive.post(user, &url, json!({ "body": body })).await
}

/// The comment bodies `user` reads on `path`.
async fn comments(drive: &Drive, user: &User, path: &str) -> Vec<String> {
    let (status, body) = drive
        .get(user, &format!("/api/comments/files/{path}"))
        .await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["body"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn tags_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let id = new_tag(&drive, admin, "Important").await;
    assert_eq!(
        tag(&drive, admin, id, "adminsecret.txt").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        tag(&drive, admin, id, "admindir").await,
        StatusCode::NO_CONTENT
    );

    assert_eq!(tagged(&drive, bob).await, Vec::<String>::new());
    let home = drive.home(admin).await;
    assert_eq!(home, "");
    for path in [
        "adminsecret.txt",
        ".rustyfile_shared",
        "Shared/%2e%2e/adminsecret.txt",
    ] {
        assert!(tag(&drive, bob, id, path).await.is_client_error(), "{path}");
        let url = format!("/api/tags/{id}/files/{path}");
        assert!(drive.delete(bob, &url).await.0.is_client_error(), "{path}");
    }
    assert_eq!(tagged(&drive, admin).await, ["admindir", "adminsecret.txt"]);

    // Only the creator or an admin changes a tag; anyone may apply it.
    let url = format!("/api/tags/{id}");
    let rename = drive
        .req(bob, Method::PATCH, &url)
        .json(&json!({ "name": "x" }));
    assert_eq!(send(rename).await.0, StatusCode::FORBIDDEN);
    assert_eq!(drive.delete(bob, &url).await.0, StatusCode::FORBIDDEN);
    let (status, _) = drive
        .post(
            bob,
            "/api/tags",
            json!({ "name": "important", "color": "#000000" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(drive.put(bob, "mine.txt", "x").await, StatusCode::OK);
    assert_eq!(
        tag(&drive, bob, id, "mine.txt").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(tagged(&drive, bob).await, ["mine.txt"]);
    let mine = new_tag(&drive, bob, "Mine").await;
    assert_eq!(
        drive.delete(admin, &format!("/api/tags/{mine}")).await.0,
        StatusCode::NO_CONTENT
    );

    drive.app.reindex().await;
    let query = format!("/api/fs/search?q=a&tag={id}");
    let (status, found) = drive.get(bob, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_no_leak(&found);
    let (_, found) = drive.get(admin, &query).await;
    assert_eq!(found["total"], 2, "{found}");

    assert_eq!(drive.delete(admin, &url).await.0, StatusCode::NO_CONTENT);
    assert_eq!(tagged(&drive, admin).await, Vec::<String>::new());
}

#[tokio::test]
async fn comments_are_confined() {
    let drive = Drive::new().await;
    let (admin, bob) = (&drive.admin, &drive.bob);
    let (status, private) = comment(&drive, admin, "adminsecret.txt", "zebra note").await;
    assert_eq!(status, StatusCode::CREATED, "{private}");
    let private = private["id"].as_i64().unwrap();

    let (status, body) = drive.get(bob, "/api/comments/files/adminsecret.txt").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_no_leak(&body);
    assert!(comment(&drive, bob, "adminsecret.txt", "hi")
        .await
        .0
        .is_client_error());
    let url = format!("/api/comments/{private}");
    let edit = drive
        .req(bob, Method::PATCH, &url)
        .json(&json!({ "body": "x" }));
    assert_eq!(send(edit).await.0, StatusCode::NOT_FOUND);
    assert_eq!(drive.delete(bob, &url).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        comment(&drive, bob, "Shared", "  ").await.0,
        StatusCode::BAD_REQUEST
    );

    // In the shared folder: everyone reads, only the author edits, the author
    // and an admin delete.
    assert_eq!(drive.put(admin, "Shared/a.txt", "x").await, StatusCode::OK);
    let (_, theirs) = comment(&drive, admin, "Shared/a.txt", "from admin").await;
    let (_, own) = comment(&drive, bob, "Shared/a.txt", "from bob").await;
    assert_eq!(
        comments(&drive, bob, "Shared/a.txt").await,
        ["from admin", "from bob"]
    );
    let theirs = format!("/api/comments/{}", theirs["id"]);
    let own = format!("/api/comments/{}", own["id"]);
    for (user, url, expected) in [
        (bob, &theirs, StatusCode::FORBIDDEN),
        (admin, &own, StatusCode::FORBIDDEN),
        (bob, &own, StatusCode::OK),
    ] {
        let edit = drive
            .req(user, Method::PATCH, url)
            .json(&json!({ "body": "edited" }));
        assert_eq!(send(edit).await.0, expected, "{url}");
    }
    assert_eq!(drive.delete(bob, &theirs).await.0, StatusCode::FORBIDDEN);
    assert_eq!(drive.delete(admin, &own).await.0, StatusCode::NO_CONTENT);

    let (_, log) = drive.get(admin, "/api/activity").await;
    let actions: Vec<&str> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["action"].as_str())
        .collect();
    for action in ["comment", "edit_comment", "delete_comment"] {
        assert!(actions.contains(&action), "{action} in {actions:?}");
    }
}

#[tokio::test]
async fn tags_and_comments_follow_their_item() {
    let drive = Drive::new().await;
    let admin = &drive.admin;
    let id = new_tag(&drive, admin, "Keep").await;
    assert_eq!(drive.put(admin, "Shared/a.txt", "x").await, StatusCode::OK);
    tag(&drive, admin, id, "admindir/nested.txt").await;
    comment(&drive, admin, "admindir/nested.txt", "note").await;
    comment(&drive, admin, "admindir", "folder note").await;

    // Rename and move carry a folder and what is below it.
    assert_eq!(
        drive.rename(admin, "admindir", "Shared/moved").await,
        StatusCode::OK
    );
    assert_eq!(tagged(&drive, admin).await, ["Shared/moved/nested.txt"]);
    assert_eq!(
        comments(&drive, admin, "Shared/moved").await,
        ["folder note"]
    );

    // Trash sets them aside: a new item at the same path starts clean.
    let (status, _) = drive.delete(admin, "/api/fs/Shared/moved").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tagged(&drive, admin).await, Vec::<String>::new());
    std::fs::create_dir_all(drive.disk(".rustyfile_shared/moved")).unwrap();
    std::fs::write(drive.disk(".rustyfile_shared/moved/nested.txt"), b"new").unwrap();
    assert_eq!(tagged(&drive, admin).await, Vec::<String>::new());
    assert_eq!(
        comments(&drive, admin, "Shared/moved/nested.txt").await,
        Vec::<String>::new()
    );

    // Restoring under another name brings them along.
    let (_, trash) = drive.get(admin, "/api/trash").await;
    let entry = trash["entries"][0]["id"].as_i64().unwrap();
    let (status, restored) = drive
        .post(
            admin,
            &format!("/api/trash/{entry}/restore?rename=true"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    let restored = restored["path"].as_str().unwrap().to_string();
    assert_ne!(restored, "Shared/moved");
    let file = format!("{restored}/nested.txt");
    assert_eq!(tagged(&drive, admin).await, std::slice::from_ref(&file));
    assert_eq!(comments(&drive, admin, &file).await, ["note"]);

    // A permanent delete drops them.
    let url = format!("/api/fs/{restored}?permanent=true");
    assert_eq!(drive.delete(admin, &url).await.0, StatusCode::OK);
    let conn = drive.app.db.get().await.unwrap();
    let left: i64 = conn
        .interact(|conn| {
            conn.query_row(
                "SELECT (SELECT COUNT(*) FROM tagged) + (SELECT COUNT(*) FROM comments)",
                [],
                |row| row.get(0),
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_rename_outside_the_server_keeps_tags_and_comments() {
    let drive = Drive::new().await;
    let admin = &drive.admin;
    let id = new_tag(&drive, admin, "Keep").await;
    tag(&drive, admin, id, "adminsecret.txt").await;
    // Lets the watcher settle on the files the test started with.
    tokio::time::sleep(Duration::from_secs(1)).await;

    std::fs::rename(drive.disk("adminsecret.txt"), drive.disk("renamed.txt")).unwrap();
    for _ in 0..50 {
        if tagged(&drive, admin).await == ["renamed.txt"] {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the tag did not follow: {:?}", tagged(&drive, admin).await);
}
