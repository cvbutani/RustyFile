//! Share links: what the public routes give out, and what they refuse.

mod helpers;

use helpers::TestApp;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

struct Drive {
    app: TestApp,
    admin: String,
}

impl Drive {
    async fn new() -> Self {
        let app = TestApp::spawn().await;
        let admin = app.create_admin().await;
        app.write_file("docs/a.txt", b"alpha");
        app.write_file("docs/sub/b.txt", b"bravo");
        app.write_file("secret.txt", b"top secret");
        Self { app, admin }
    }

    async fn send(&self, token: &str, method: Method, path: &str, body: Value) -> (u16, Value) {
        let mut request = self
            .app
            .client
            .request(method, self.app.url(path))
            .bearer_auth(token);
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn share(&self, user: &str, body: Value) -> (i64, String) {
        let (status, share) = self.send(user, Method::POST, "/api/shares", body).await;
        assert_eq!(status, 201, "{share}");
        (
            share["id"].as_i64().unwrap(),
            share["token"].as_str().unwrap().to_string(),
        )
    }

    /// A request without any credential but what the URL carries.
    async fn public(&self, token: &str, rest: &str) -> reqwest::Response {
        self.app
            .client
            .get(self.app.url(&format!("/api/public/shares/{token}{rest}")))
            .send()
            .await
            .unwrap()
    }

    async fn status(&self, token: &str, rest: &str) -> StatusCode {
        self.public(token, rest).await.status()
    }

    async fn text(&self, token: &str, rest: &str) -> String {
        self.public(token, rest).await.text().await.unwrap()
    }

    /// Another account and its session token.
    async fn user(&self, name: &str) -> (i64, String) {
        let body = json!({ "username": name, "password": "supersecure1" });
        let (status, user) = self
            .send(&self.admin, Method::POST, "/api/users", body.clone())
            .await;
        assert_eq!(status, 201, "{user}");
        let response = self
            .app
            .client
            .post(self.app.url("/api/auth/login"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let cookie = response.headers()["set-cookie"].to_str().unwrap();
        let jwt = cookie
            .split(';')
            .next()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_string();
        (user["id"].as_i64().unwrap(), jwt)
    }

    async fn rename(&self, user: &str, from: &str, to: &str) {
        let url = format!("/api/fs/{from}");
        let body = json!({ "destination": to });
        let (status, reply) = self.send(user, Method::PATCH, &url, body).await;
        assert_eq!(status, 200, "{reply}");
    }
}

#[tokio::test]
async fn a_file_link_opens_that_file_and_stores_no_token() {
    let drive = Drive::new().await;
    let (_, token) = drive
        .share(&drive.admin, json!({ "path": "docs/a.txt" }))
        .await;
    assert_eq!(token.len(), 64);

    let info: Value = drive.public(&token, "").await.json().await.unwrap();
    assert_eq!(info["name"], "a.txt");
    assert_eq!(info["size"], 5);
    let response = drive.public(&token, "/download").await;
    assert!(response.headers()["cache-control"]
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert_eq!(response.text().await.unwrap(), "alpha");
    assert_eq!(drive.status(&token, "/download?path=x").await, 404);
    assert_eq!(drive.status(&token, "/files").await, 404);

    let stored: String = rusqlite_value(&drive, "SELECT token_hash FROM shares").await;
    assert_ne!(stored, token);
    let (_, list) = drive
        .send(&drive.admin, Method::GET, "/api/shares", Value::Null)
        .await;
    assert!(!list.to_string().contains(&token));
    assert!(!list.to_string().contains(&stored));
}

async fn rusqlite_value(drive: &Drive, sql: &'static str) -> String {
    drive
        .app
        .db
        .get()
        .await
        .unwrap()
        .interact(move |conn| conn.query_row(sql, [], |row| row.get(0)))
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_folder_link_cannot_leave_the_folder() {
    let drive = Drive::new().await;
    let (_, token) = drive.share(&drive.admin, json!({ "path": "docs" })).await;

    let list: Value = drive.public(&token, "/files").await.json().await.unwrap();
    let names: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["sub", "a.txt"]);
    assert_eq!(
        drive.text(&token, "/download?path=sub/b.txt").await,
        "bravo"
    );

    for attempt in [
        "..%2Fsecret.txt",
        "sub%2F..%2F..%2Fsecret.txt",
        "%2E%2E%2Fsecret.txt",
        "..%5Csecret.txt",
        ".rustyfile_shared",
        "a.txt%2Fx",
        "missing",
        "a.txt.",
    ] {
        for route in ["download", "files"] {
            let status = drive
                .status(&token, &format!("/{route}?path={attempt}"))
                .await;
            assert_eq!(status, 404, "{route} {attempt}");
        }
    }
    // A leading slash stays inside the folder.
    assert_eq!(
        drive.status(&token, "/download?path=%2Fsecret.txt").await,
        404
    );

    let zip = drive.public(&token, "/download").await;
    assert_eq!(zip.status(), 200);
    let bytes = zip.bytes().await.unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(text.contains("docs/sub/b.txt"));
    assert!(!text.contains("secret.txt"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_link_follows_no_symlink() {
    let drive = Drive::new().await;
    let root = drive.app.root_dir.path();
    std::os::unix::fs::symlink(root.join("secret.txt"), root.join("docs/link")).unwrap();
    std::os::unix::fs::symlink(root, root.join("docs/up")).unwrap();
    let (_, token) = drive.share(&drive.admin, json!({ "path": "docs" })).await;

    for path in ["link", "up", "up/secret.txt"] {
        let status = drive
            .status(&token, &format!("/download?path={path}"))
            .await;
        assert_eq!(status, 404, "{path}");
    }
    let list = drive.text(&token, "/files").await;
    assert!(!list.contains("link") && !list.contains("\"up\""));
}

#[tokio::test]
async fn whole_drives_and_the_shared_folder_cannot_be_shared() {
    let drive = Drive::new().await;
    let (_, bob) = drive.user("bob").await;
    for path in ["", "/", "Shared", ".rustyfile_users", "../x"] {
        for user in [&drive.admin, &bob] {
            let (status, _) = drive
                .send(user, Method::POST, "/api/shares", json!({ "path": path }))
                .await;
            assert!(matches!(status, 400 | 403), "{path}: {status}");
        }
    }
    let body = json!({ "path": "secret.txt" });
    let (status, _) = drive.send(&bob, Method::POST, "/api/shares", body).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_password_guards_everything_about_the_link() {
    let drive = Drive::new().await;
    let body = json!({ "path": "docs", "password": "open sesame" });
    let (_, token) = drive.share(&drive.admin, body).await;

    let info = drive.text(&token, "").await;
    assert!(info.contains("\"password_required\":true") && !info.contains("docs"));
    for rest in ["/files", "/download", "/download?path=a.txt&grant=1.00"] {
        assert_eq!(drive.status(&token, rest).await, 401, "{rest}");
    }

    let url = format!("/api/public/shares/{token}/unlock");
    let wrong = json!({ "password": "guess" });
    assert_eq!(drive.send("", Method::POST, &url, wrong).await.0, 401);
    let right = json!({ "password": "open sesame" });
    let (status, unlocked) = drive.send("", Method::POST, &url, right.clone()).await;
    assert_eq!(status, 200);
    let grant = unlocked["grant"].as_str().unwrap();
    let rest = format!("/download?path=a.txt&grant={grant}");
    assert_eq!(drive.text(&token, &rest).await, "alpha");

    // A grant opens only its own link.
    let body = json!({ "path": "docs", "password": "open sesame" });
    let (_, other) = drive.share(&drive.admin, body).await;
    assert_eq!(drive.status(&other, &rest).await, 401);

    // Guessing is cut off: use up what this address has for the link.
    let limiter = &drive.app.state.account_limiter;
    while limiter.check_key(&"share:1:127.0.0.1".to_string()).is_ok() {}
    assert_eq!(drive.send("", Method::POST, &url, right).await.0, 429);
}

#[tokio::test]
async fn a_download_limit_cannot_be_got_round() {
    let drive = Drive::new().await;
    let body = json!({ "path": "docs/a.txt", "max_downloads": 2 });
    let (_, token) = drive.share(&drive.admin, body).await;

    // A range and a preview each cost a whole download and get the whole file.
    let ranged = drive
        .app
        .client
        .get(
            drive
                .app
                .url(&format!("/api/public/shares/{token}/download?inline=true")),
        )
        .header("range", "bytes=1-")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), 200);
    assert!(ranged.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .starts_with("attachment"));
    assert_eq!(ranged.text().await.unwrap(), "alpha");
    assert_eq!(drive.text(&token, "/download").await, "alpha");
    assert_eq!(drive.status(&token, "/download").await, 404);
    assert_eq!(drive.status(&token, "").await, 404);
}

#[tokio::test]
async fn expiry_and_revocation_end_a_link() {
    let drive = Drive::new().await;
    let body = json!({ "path": "docs/a.txt", "expires_in_hours": 1 });
    let (_, expiring) = drive.share(&drive.admin, body).await;
    let (id, revoked) = drive
        .share(&drive.admin, json!({ "path": "docs/a.txt" }))
        .await;
    assert_eq!(drive.status(&expiring, "").await, 200);
    drive
        .app
        .db
        .get()
        .await
        .unwrap()
        .interact(|conn| conn.execute("UPDATE shares SET expires_at = 1 WHERE expires_at > 0", []))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(drive.status(&expiring, "/download").await, 404);

    let (_, bob) = drive.user("bob").await;
    let url = format!("/api/shares/{id}");
    assert_eq!(
        drive.send(&bob, Method::DELETE, &url, Value::Null).await.0,
        404
    );
    let admin = drive.admin.clone();
    assert_eq!(
        drive
            .send(&admin, Method::DELETE, &url, Value::Null)
            .await
            .0,
        204
    );
    assert_eq!(drive.status(&revoked, "/download").await, 404);
}

#[tokio::test]
async fn a_link_stops_when_its_creator_loses_access() {
    let drive = Drive::new().await;
    let (bob_id, bob) = drive.user("bob").await;
    drive
        .app
        .write_file(".rustyfile_shared/plan.txt", b"the plan");
    let (_, token) = drive
        .share(&bob, json!({ "path": "Shared/plan.txt" }))
        .await;
    assert_eq!(drive.text(&token, "/download").await, "the plan");

    // Moved into another user's private folder.
    let admin = drive.admin.clone();
    drive.rename(&admin, "Shared/plan.txt", "plan.txt").await;
    assert_eq!(drive.status(&token, "/download").await, 404);
    let (_, list) = drive
        .send(&bob, Method::GET, "/api/shares", Value::Null)
        .await;
    assert_eq!(list["shares"][0]["path"], Value::Null);
    assert_eq!(list["shares"][0]["active"], false);
    drive.rename(&admin, "plan.txt", "Shared/plan.txt").await;
    assert_eq!(drive.status(&token, "/download").await, 200);

    let url = format!("/api/users/{bob_id}");
    let disable = json!({ "disabled": true });
    assert_eq!(
        drive.send(&admin, Method::PATCH, &url, disable).await.0,
        200
    );
    assert_eq!(drive.status(&token, "/download").await, 404);
    assert_eq!(
        drive
            .send(&admin, Method::DELETE, &url, Value::Null)
            .await
            .0,
        204
    );
    assert_eq!(drive.status(&token, "/download").await, 404);
}

#[tokio::test]
async fn links_follow_renames_and_end_with_removal() {
    let drive = Drive::new().await;
    let (_, file) = drive
        .share(&drive.admin, json!({ "path": "docs/sub/b.txt" }))
        .await;
    let admin = drive.admin.clone();
    drive.rename(&admin, "docs", "papers").await;
    assert_eq!(drive.text(&file, "/download").await, "bravo");

    let (status, _) = drive
        .send(&admin, Method::DELETE, "/api/fs/papers", Value::Null)
        .await;
    assert_eq!(status, 200);
    // A new file at the old place does not inherit the link.
    drive.app.write_file("papers/sub/b.txt", b"something else");
    assert_eq!(drive.status(&file, "/download").await, 404);
}

#[tokio::test]
async fn share_downloads_are_logged_once_per_file() {
    let drive = Drive::new().await;
    let (_, token) = drive
        .share(&drive.admin, json!({ "path": "docs/a.txt" }))
        .await;
    for _ in 0..3 {
        assert_eq!(drive.text(&token, "/download").await, "alpha");
    }
    let (_, log) = drive
        .send(&drive.admin, Method::GET, "/api/activity", Value::Null)
        .await;
    let entries = log["entries"].as_array().unwrap();
    let downloads: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["action"] == "download")
        .collect();
    assert_eq!(downloads.len(), 1, "{log}");
    assert_eq!(downloads[0]["client"], "share_link");
    assert_eq!(downloads[0]["path"], "docs/a.txt");
    assert!(entries.iter().any(|entry| entry["action"] == "share"));
}

#[tokio::test]
async fn a_file_removed_on_disk_takes_its_link_with_it() {
    let drive = Drive::new().await;
    let (_, token) = drive
        .share(&drive.admin, json!({ "path": "docs/a.txt" }))
        .await;
    // The watcher drops a file that comes and goes within one batch.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    std::fs::remove_file(drive.app.root_dir.path().join("docs/a.txt")).unwrap();

    let mut left = String::new();
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        left = rusqlite_value(&drive, "SELECT CAST(COUNT(*) AS TEXT) FROM shares").await;
        if left == "0" {
            break;
        }
    }
    assert_eq!(left, "0");
    drive.app.write_file("docs/a.txt", b"something else");
    assert_eq!(drive.status(&token, "/download").await, 404);
}
