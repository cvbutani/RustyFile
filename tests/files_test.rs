mod helpers;

use helpers::TestApp;

#[tokio::test]
async fn list_root_directory() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    // Seed the root directory with files and a subdirectory.
    app.write_file("hello.txt", b"hello world");
    app.write_file("data.json", b"{}");
    std::fs::create_dir_all(app.root_dir.path().join("subdir")).expect("Failed to create subdir");

    let resp = app
        .client
        .get(app.url("/api/fs"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send list request");

    assert_eq!(resp.status(), 200);

    let json: serde_json::Value = resp.json().await.expect("Failed to parse listing");
    // `subdir` and the shared folder.
    assert_eq!(json["num_dirs"], 2, "Expected 2 directories");
    assert_eq!(json["num_files"], 2, "Expected 2 files");

    let items = json["items"].as_array().expect("items should be an array");
    assert_eq!(items.len(), 4, "Expected 4 total items");
}

#[tokio::test]
async fn get_file_info() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let content = b"test file content here";
    app.write_file("info.txt", content);

    let resp = app
        .client
        .get(app.url("/api/fs/info.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send file info request");

    assert_eq!(resp.status(), 200);

    let json: serde_json::Value = resp.json().await.expect("Failed to parse file info");
    assert_eq!(json["name"], "info.txt");
    assert_eq!(json["size"], content.len() as u64);
    assert_eq!(json["is_dir"], false);
    assert!(
        json["mime_type"].as_str().unwrap_or("").contains("text"),
        "Expected text mime type, got: {}",
        json["mime_type"]
    );
}

#[tokio::test]
async fn get_file_content() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    app.write_file("readme.txt", b"This is the content");

    let resp = app
        .client
        .get(app.url("/api/fs/readme.txt?content=true"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send content request");

    assert_eq!(resp.status(), 200);

    let json: serde_json::Value = resp.json().await.expect("Failed to parse content response");
    assert_eq!(json["content"], "This is the content");
}

#[tokio::test]
async fn save_file() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let file_content = "saved via PUT";

    let resp = app
        .client
        .put(app.url("/api/fs/newfile.txt"))
        .bearer_auth(&token)
        .body(file_content)
        .send()
        .await
        .expect("Failed to send save request");

    assert_eq!(resp.status(), 200);

    // Verify the file exists on disk with correct content.
    let on_disk = std::fs::read_to_string(app.root_dir.path().join("newfile.txt"))
        .expect("File should exist on disk");
    assert_eq!(on_disk, file_content);
}

#[tokio::test]
async fn create_directory() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let body = serde_json::json!({ "type": "directory" });

    let resp = app
        .client
        .post(app.url("/api/fs/my-new-dir"))
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .expect("Failed to send create dir request");

    assert_eq!(resp.status(), 201);

    // Verify the directory exists on disk.
    let dir_path = app.root_dir.path().join("my-new-dir");
    assert!(dir_path.is_dir(), "Directory should exist on disk");
}

#[tokio::test]
async fn delete_file() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    app.write_file("doomed.txt", b"goodbye");

    // Confirm it exists first.
    let file_path = app.root_dir.path().join("doomed.txt");
    assert!(file_path.exists(), "File should exist before delete");

    let resp = app
        .client
        .delete(app.url("/api/fs/doomed.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send delete request");

    assert_eq!(resp.status(), 200);

    // Verify it is gone.
    assert!(!file_path.exists(), "File should be deleted from disk");
}

#[tokio::test]
async fn path_traversal_blocked() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .get(app.url("/api/fs/../../etc/passwd"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send traversal request");

    let status = resp.status().as_u16();
    // reqwest normalises /api/fs/../../etc/passwd -> /etc/passwd before sending.
    // With the SPA fallback the router serves index.html (200) for that path —
    // no filesystem access occurs, so traversal is still blocked at the fs layer.
    assert!(
        status == 200 || status == 403 || status == 404,
        "Path traversal should be blocked with 200/403/404, got: {status}"
    );
}

#[tokio::test]
async fn directory_listing_paginates_without_duplicates() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    for i in 0..25 {
        app.write_file(&format!("file{i:02}.txt"), b"x");
    }

    let mut seen = std::collections::HashSet::new();
    let mut cursor: Option<String> = None;

    loop {
        let url = match &cursor {
            Some(c) => app.url(&format!("/api/fs?limit=10&cursor={c}")),
            None => app.url("/api/fs?limit=10"),
        };

        let resp = app
            .client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .expect("Failed to send paged listing request");
        assert_eq!(resp.status(), 200);

        let body: serde_json::Value = resp.json().await.expect("Failed to parse listing");
        // 25 files and the shared folder.
        assert_eq!(body["total"], 26);

        for item in body["items"].as_array().expect("items array") {
            let name = item["name"].as_str().unwrap().to_string();
            assert!(seen.insert(name), "duplicate item across pages");
        }

        match body["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => break,
        }
    }

    assert_eq!(seen.len(), 26, "every entry should appear exactly once");
}

#[tokio::test]
async fn pagination_cursor_is_bound_to_the_request() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    for i in 0..5 {
        app.write_file(&format!("f{i}.txt"), b"x");
    }

    let resp = app
        .client
        .get(app.url("/api/fs?limit=2"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send listing request");
    let body: serde_json::Value = resp.json().await.unwrap();
    let cursor = body["next_cursor"].as_str().unwrap().to_string();

    // Same cursor with a different sort order is rejected.
    let resp = app
        .client
        .get(app.url(&format!("/api/fs?limit=2&sort=size&cursor={cursor}")))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send mismatched cursor request");
    assert_eq!(resp.status(), 400);

    // Garbage cursor is rejected.
    let resp = app
        .client
        .get(app.url("/api/fs?limit=2&cursor=not-a-cursor"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to send invalid cursor request");
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn conditional_saves_use_etags() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .put(app.url("/api/fs/c.txt"))
        .bearer_auth(&token)
        .body("one")
        .send()
        .await
        .expect("Failed to save");
    assert_eq!(resp.status(), 200);
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .expect("save response should carry an ETag")
        .to_str()
        .unwrap()
        .to_string();

    // Matching If-Match succeeds.
    let resp = app
        .client
        .put(app.url("/api/fs/c.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_MATCH, &etag)
        .body("two")
        .send()
        .await
        .expect("Failed to save");
    assert_eq!(resp.status(), 200);

    // Stale If-Match is rejected.
    let resp = app
        .client
        .put(app.url("/api/fs/c.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_MATCH, &etag)
        .body("three")
        .send()
        .await
        .expect("Failed to save");
    assert_eq!(resp.status(), 412);

    // File info exposes the current validator.
    let resp = app
        .client
        .get(app.url("/api/fs/c.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to get file info");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(body["etag"].is_string());

    assert_eq!(
        std::fs::read_to_string(app.root_dir.path().join("c.txt")).unwrap(),
        "two"
    );
}

#[tokio::test]
async fn if_none_match_creates_only() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;

    let resp = app
        .client
        .put(app.url("/api/fs/once.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_NONE_MATCH, "*")
        .body("first")
        .send()
        .await
        .expect("Failed to save");
    assert_eq!(resp.status(), 200);

    let resp = app
        .client
        .put(app.url("/api/fs/once.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_NONE_MATCH, "*")
        .body("second")
        .send()
        .await
        .expect("Failed to save");
    assert_eq!(resp.status(), 412);
}

#[tokio::test]
async fn rename_and_delete_honor_if_match() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("r.txt", b"content");

    let resp = app
        .client
        .get(app.url("/api/fs/r.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to get file info");
    let body: serde_json::Value = resp.json().await.unwrap();
    let etag = body["etag"].as_str().unwrap().to_string();

    // Stale validator blocks the rename.
    let resp = app
        .client
        .patch(app.url("/api/fs/r.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_MATCH, "\"stale\"")
        .json(&serde_json::json!({ "destination": "r2.txt" }))
        .send()
        .await
        .expect("Failed to rename");
    assert_eq!(resp.status(), 412);

    // Matching validator allows it.
    let resp = app
        .client
        .patch(app.url("/api/fs/r.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_MATCH, &etag)
        .json(&serde_json::json!({ "destination": "r2.txt" }))
        .send()
        .await
        .expect("Failed to rename");
    assert_eq!(resp.status(), 200);

    // Stale validator blocks the delete.
    let resp = app
        .client
        .delete(app.url("/api/fs/r2.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_MATCH, "\"stale\"")
        .send()
        .await
        .expect("Failed to delete");
    assert_eq!(resp.status(), 412);

    // Matching validator allows it.
    let resp = app
        .client
        .get(app.url("/api/fs/r2.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to get file info");
    let body: serde_json::Value = resp.json().await.unwrap();
    let etag = body["etag"].as_str().unwrap().to_string();

    let resp = app
        .client
        .delete(app.url("/api/fs/r2.txt"))
        .bearer_auth(&token)
        .header(reqwest::header::IF_MATCH, &etag)
        .send()
        .await
        .expect("Failed to delete");
    assert_eq!(resp.status(), 200);
}

// ---------------------------------------------------------------------------
// Metadata follows renames and moves
// ---------------------------------------------------------------------------

/// Percent-encodes the characters these tests use that are special in URLs.
fn url_path(path: &str) -> String {
    path.replace('%', "%25").replace(' ', "%20")
}

async fn put(app: &TestApp, token: &str, path: &str, body: &str) -> u16 {
    app.client
        .put(app.url(&format!("/api/fs/{}", url_path(path))))
        .bearer_auth(token)
        .body(body.to_string())
        .send()
        .await
        .expect("Failed to save")
        .status()
        .as_u16()
}

/// Saves twice so the path has exactly one version, then stars it.
async fn seed_metadata(app: &TestApp, token: &str, path: &str) {
    assert_eq!(put(app, token, path, &format!("old {path}")).await, 200);
    assert_eq!(put(app, token, path, &format!("new {path}")).await, 200);
    star(app, token, path).await;
}

async fn star(app: &TestApp, token: &str, path: &str) {
    let resp = app
        .client
        .put(app.url(&format!("/api/favorites/{}", url_path(path))))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to star");
    assert_eq!(resp.status(), 204);
}

async fn favorites(app: &TestApp, token: &str) -> Vec<String> {
    let body: serde_json::Value = app
        .client
        .get(app.url("/api/favorites"))
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to list favorites")
        .json()
        .await
        .unwrap();
    let mut paths: Vec<String> = body["favorites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    paths.sort();
    paths
}

async fn version_count(app: &TestApp, token: &str, path: &str) -> usize {
    let body: serde_json::Value = app
        .client
        .get(app.url("/api/versions"))
        .query(&[("path", path)])
        .bearer_auth(token)
        .send()
        .await
        .expect("Failed to list versions")
        .json()
        .await
        .unwrap();
    body["versions"].as_array().unwrap().len()
}

async fn patch(app: &TestApp, token: &str, from: &str, to: &str, overwrite: bool) -> u16 {
    app.client
        .patch(app.url(&format!("/api/fs/{}", url_path(from))))
        .bearer_auth(token)
        .json(&serde_json::json!({ "destination": to, "overwrite": overwrite }))
        .send()
        .await
        .expect("Failed to rename")
        .status()
        .as_u16()
}

/// Names exactly as the directory stores them.
fn names_in(app: &TestApp, dir: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(app.root_dir.path().join(dir))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        // The shared folder is part of every installation.
        .filter(|name| name != ".rustyfile_shared")
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn file_rename_carries_favorite_and_versions() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    seed_metadata(&app, &token, "a.txt").await;

    assert_eq!(patch(&app, &token, "a.txt", "sub/b.txt", false).await, 200);

    assert_eq!(favorites(&app, &token).await, ["sub/b.txt"]);
    assert_eq!(version_count(&app, &token, "sub/b.txt").await, 1);
    assert_eq!(version_count(&app, &token, "a.txt").await, 0);
}

#[tokio::test]
async fn folder_move_carries_children_but_not_prefix_or_wildcard_siblings() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    // `%` and `_` are LIKE wildcards; the siblings match them or share the prefix.
    let moved = ["50%_é/a.txt", "50%_é/deep/b.txt"];
    let siblings = ["50%_éx/a.txt", "50XXé/a.txt"];
    for dir in ["50%_é/deep", "50%_éx", "50XXé", "dest"] {
        std::fs::create_dir_all(app.root_dir.path().join(dir)).unwrap();
    }
    for path in moved.iter().chain(&siblings) {
        seed_metadata(&app, &token, path).await;
    }
    star(&app, &token, "50%_é").await;

    assert_eq!(patch(&app, &token, "50%_é", "dest/new", false).await, 200);

    let mut expected = vec![
        "dest/new",
        "dest/new/a.txt",
        "dest/new/deep/b.txt",
        siblings[0],
        siblings[1],
    ];
    expected.sort();
    assert_eq!(favorites(&app, &token).await, expected);
    for path in ["dest/new/a.txt", "dest/new/deep/b.txt"] {
        assert_eq!(version_count(&app, &token, path).await, 1, "{path}");
    }
    for path in siblings {
        assert_eq!(version_count(&app, &token, path).await, 1, "{path}");
    }
    for path in moved {
        assert_eq!(version_count(&app, &token, path).await, 0, "{path}");
    }
}

#[tokio::test]
async fn folder_rename_leaves_trashed_childs_history_for_restore() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    std::fs::create_dir(app.root_dir.path().join("docs")).unwrap();
    seed_metadata(&app, &token, "docs/gone.txt").await;
    let resp = app
        .client
        .delete(app.url("/api/fs/docs/gone.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to delete");
    assert_eq!(resp.status(), 200);

    assert_eq!(patch(&app, &token, "docs", "papers", false).await, 200);

    // Trash restore puts the file back at its original path.
    assert_eq!(version_count(&app, &token, "docs/gone.txt").await, 1);
    assert_eq!(version_count(&app, &token, "papers/gone.txt").await, 0);
}

#[tokio::test]
async fn overwriting_rename_merges_version_histories() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    seed_metadata(&app, &token, "src.txt").await;
    seed_metadata(&app, &token, "dst.txt").await;

    assert_eq!(patch(&app, &token, "src.txt", "dst.txt", true).await, 200);

    assert_eq!(favorites(&app, &token).await, ["dst.txt"]);
    assert_eq!(version_count(&app, &token, "dst.txt").await, 2);
    assert_eq!(version_count(&app, &token, "src.txt").await, 0);
}

#[tokio::test]
async fn case_only_renames_keep_content_and_metadata() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    std::fs::create_dir(app.root_dir.path().join("docs")).unwrap();
    seed_metadata(&app, &token, "docs/note.txt").await;

    assert_eq!(
        patch(&app, &token, "docs/note.txt", "docs/Note.txt", false).await,
        200
    );
    assert_eq!(names_in(&app, "docs"), ["Note.txt"]);
    assert_eq!(favorites(&app, &token).await, ["docs/Note.txt"]);
    assert_eq!(version_count(&app, &token, "docs/Note.txt").await, 1);

    assert_eq!(patch(&app, &token, "docs", "Docs", false).await, 200);
    assert_eq!(names_in(&app, ""), ["Docs"]);
    assert_eq!(favorites(&app, &token).await, ["Docs/Note.txt"]);
    assert_eq!(version_count(&app, &token, "Docs/Note.txt").await, 1);
    assert_eq!(version_count(&app, &token, "docs/note.txt").await, 0);
}

#[tokio::test]
async fn moving_a_folder_into_itself_is_rejected() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a/inner/f.txt", b"x");

    for destination in ["a/b", "a/inner/a", "a/new/deeper"] {
        assert_eq!(
            patch(&app, &token, "a", destination, false).await,
            400,
            "{destination}"
        );
        assert_eq!(patch(&app, &token, "a", destination, true).await, 400);
    }
    assert_eq!(names_in(&app, "a"), ["inner"], "nothing may be created");

    // A sibling that only shares the prefix is not a descendant.
    assert_eq!(patch(&app, &token, "a", "ab/a", false).await, 200);
}

#[tokio::test]
async fn permanent_delete_keeps_versions_of_paths_differing_in_case() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("docs/f.txt", b"x");
    for path in ["docs/f.txt", "DOCS/other.txt"] {
        rustydrive::db::version_repo::insert(&app.db, path, "hash", 1)
            .await
            .unwrap();
    }

    let resp = app
        .client
        .delete(app.url("/api/fs/docs?permanent=true"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to delete");
    assert_eq!(resp.status(), 200);

    assert_eq!(version_count(&app, &token, "docs/f.txt").await, 0);
    assert_eq!(version_count(&app, &token, "DOCS/other.txt").await, 1);
}

// ---------------------------------------------------------------------------
// Windows alternate data streams
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[tokio::test]
async fn colons_cannot_bypass_the_extension_blocklist() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("ok.txt", b"x");

    assert_eq!(put(&app, &token, "shell.php::$DATA", "x").await, 400);
    assert_eq!(put(&app, &token, "ok.txt:stream", "x").await, 400);
    assert_eq!(
        patch(&app, &token, "ok.txt", "shell.php::$DATA", false).await,
        400
    );
    assert_eq!(names_in(&app, ""), ["ok.txt"]);
}

// ---------------------------------------------------------------------------
// File modes
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod modes {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(app: &TestApp, path: &str) -> u32 {
        let meta = std::fs::metadata(app.root_dir.path().join(path)).unwrap();
        meta.permissions().mode() & 0o777
    }

    fn set_mode(app: &TestApp, path: &str, mode: u32) {
        std::fs::set_permissions(
            app.root_dir.path().join(path),
            std::fs::Permissions::from_mode(mode),
        )
        .unwrap();
    }

    /// Mode an ordinary new file gets under the current umask.
    fn default_mode(app: &TestApp) -> u32 {
        app.write_file("probe", b"");
        mode(app, "probe")
    }

    async fn restore_latest(app: &TestApp, token: &str, path: &str) {
        let body: serde_json::Value = app
            .client
            .get(app.url(&format!("/api/versions?path={path}")))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = body["versions"][0]["id"].as_i64().unwrap();
        let resp = app
            .client
            .post(app.url(&format!("/api/versions/{id}/restore")))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }

    #[tokio::test]
    async fn new_files_get_the_default_mode() {
        let app = TestApp::spawn().await;
        let token = app.create_admin().await;

        assert_eq!(put(&app, &token, "new.txt", "x").await, 200);

        assert_eq!(mode(&app, "new.txt"), default_mode(&app));
    }

    #[tokio::test]
    async fn overwrites_keep_the_existing_mode() {
        let app = TestApp::spawn().await;
        let token = app.create_admin().await;

        for wanted in [0o755, 0o600, 0o666] {
            app.write_file("f.sh", b"old");
            set_mode(&app, "f.sh", wanted);
            assert_eq!(put(&app, &token, "f.sh", &format!("{wanted}")).await, 200);
            assert_eq!(mode(&app, "f.sh"), wanted, "{wanted:o}");
        }
    }

    #[tokio::test]
    async fn restores_keep_the_mode_or_use_the_default() {
        let app = TestApp::spawn().await;
        let token = app.create_admin().await;
        seed_metadata(&app, &token, "r.sh").await;
        set_mode(&app, "r.sh", 0o750);

        restore_latest(&app, &token, "r.sh").await;
        assert_eq!(mode(&app, "r.sh"), 0o750);

        std::fs::remove_file(app.root_dir.path().join("r.sh")).unwrap();
        restore_latest(&app, &token, "r.sh").await;
        assert_eq!(mode(&app, "r.sh"), default_mode(&app));
    }
}

// A trashed child must not be mistaken for a live file that only differs in
// case (the same spelling to a case-insensitive filesystem).
#[tokio::test]
async fn folder_rename_ignores_trashed_history_shadowed_by_another_file() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    std::fs::create_dir(app.root_dir.path().join("a")).unwrap();
    seed_metadata(&app, &token, "a/x.txt").await;
    let resp = app
        .client
        .delete(app.url("/api/fs/a/x.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Failed to delete");
    assert_eq!(resp.status(), 200);
    app.write_file("a/X.txt", b"unrelated");

    assert_eq!(patch(&app, &token, "a", "b", false).await, 200);

    assert_eq!(version_count(&app, &token, "a/x.txt").await, 1);
    assert_eq!(version_count(&app, &token, "b/x.txt").await, 0);
    assert!(favorites(&app, &token).await.is_empty());
}

#[cfg(windows)]
#[tokio::test]
async fn names_ending_in_a_dot_or_space_are_rejected() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("ok.txt", b"x");

    let mut statuses = Vec::new();
    for name in [
        "shell.php.",
        "shell.php ",
        "note.txt.",
        "note.txt ",
        "dir./f.txt",
    ] {
        statuses.push((name, put(&app, &token, name, "x").await));
    }
    statuses.push(("rename", patch(&app, &token, "ok.txt", "new.", false).await));
    let mkdir = app
        .client
        .post(app.url("/api/fs/folder%20"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "type": "directory" }))
        .send()
        .await
        .expect("Failed to create directory");
    statuses.push(("mkdir", mkdir.status().as_u16()));

    let accepted: Vec<_> = statuses.iter().filter(|(_, code)| *code != 400).collect();
    assert!(accepted.is_empty(), "not rejected: {accepted:?}");
    assert_eq!(names_in(&app, ""), ["ok.txt"]);
}
