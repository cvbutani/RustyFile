//! Contract of the bulk file operations (`/api/ops`).

mod helpers;

use helpers::TestApp;
use serde_json::{json, Value};

fn requests() -> [(&'static str, Value); 3] {
    [
        (
            "/api/ops/copy",
            json!({ "paths": ["a.txt"], "destination": "" }),
        ),
        (
            "/api/ops/move",
            json!({ "paths": ["a.txt"], "destination": "d", "conflict": "rename" }),
        ),
        ("/api/ops/delete", json!({ "paths": ["a.txt"] })),
    ]
}

async fn post(app: &TestApp, token: &str, url: &str, body: &Value) -> u16 {
    app.client
        .post(app.url(url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .expect("Failed to send request")
        .status()
        .as_u16()
}

#[tokio::test]
async fn ops_require_auth() {
    let app = TestApp::spawn().await;
    for (url, body) in requests() {
        assert_eq!(post(&app, "nope", url, &body).await, 401, "{url}");
    }
}

#[tokio::test]
async fn ops_limit_items_and_body_size() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    for (url, mut body) in requests() {
        body["paths"] = json!([]);
        assert_eq!(post(&app, &token, url, &body).await, 400, "{url} empty");
        body["paths"] = json!(vec!["a"; 1001]);
        assert_eq!(post(&app, &token, url, &body).await, 400, "{url} too many");
        body["paths"] = json!(["a".repeat(1024 * 1024)]);
        assert_eq!(post(&app, &token, url, &body).await, 413, "{url} too large");
    }
}

/// Sends a bulk request that must be accepted and returns its results.
async fn run(app: &TestApp, token: &str, op: &str, body: Value) -> Vec<Value> {
    let res = app
        .client
        .post(app.url(&format!("/api/ops/{op}")))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .expect("Failed to send request");
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    body["results"].as_array().unwrap().clone()
}

fn statuses(results: &[Value]) -> Vec<u64> {
    results
        .iter()
        .map(|r| r["status"].as_u64().unwrap())
        .collect()
}

fn read(app: &TestApp, path: &str) -> String {
    std::fs::read_to_string(app.root_dir.path().join(path)).unwrap()
}

fn exists(app: &TestApp, path: &str) -> bool {
    app.root_dir.path().join(path).symlink_metadata().is_ok()
}

fn mkdir(app: &TestApp, path: &str) {
    std::fs::create_dir_all(app.root_dir.path().join(path)).unwrap();
}

/// No staging file or folder was left behind in `dir`.
fn assert_no_temp(app: &TestApp, dir: &str) {
    for entry in std::fs::read_dir(app.root_dir.path().join(dir)).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".rustyfile_tmp_"), "{name}");
    }
}

async fn count(app: &TestApp, sql: &'static str) -> i64 {
    let conn = app.db.get().await.unwrap();
    conn.interact(move |conn| conn.query_row(sql, [], |row| row.get(0)))
        .await
        .unwrap()
        .unwrap()
}

async fn setup() -> (TestApp, String) {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    (app, token)
}

#[tokio::test]
async fn copy_reports_each_item_in_order() {
    let (app, token) = setup().await;
    app.write_file("a.txt", b"a");
    app.write_file("tree/sub/b.txt", b"b");
    mkdir(&app, "out");

    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["a.txt", "missing", "", "tree"], "destination": "out" }),
    )
    .await;

    assert_eq!(statuses(&results), [201, 404, 403, 201]);
    assert_eq!(results[0]["path"], "a.txt");
    assert_eq!(results[0]["target"], "out/a.txt");
    assert!(results[1]["error"].is_string());
    assert_eq!(read(&app, "out/a.txt"), "a");
    assert_eq!(read(&app, "out/tree/sub/b.txt"), "b");
    assert_eq!(read(&app, "a.txt"), "a");
    assert_no_temp(&app, "out");
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM changes WHERE path = 'out/a.txt' AND kind = 'created'"
        )
        .await
        .min(1),
        1
    );
}

#[tokio::test]
async fn copy_conflicts_fail_rename_and_replace() {
    let (app, token) = setup().await;
    app.write_file("a.txt", b"new");
    app.write_file("dir/x", b"x");
    app.write_file("out/a.txt", b"old");
    mkdir(&app, "out/dir");
    let body = |conflict: &str| json!({ "paths": ["a.txt", "dir"], "destination": "out", "conflict": conflict });

    let results = run(&app, &token, "copy", body("fail")).await;
    assert_eq!(statuses(&results), [409, 409]);
    assert_eq!(read(&app, "out/a.txt"), "old");

    let results = run(&app, &token, "copy", body("rename")).await;
    assert_eq!(statuses(&results), [201, 201]);
    assert_eq!(results[0]["target"], "out/a (1).txt");
    assert_eq!(results[1]["target"], "out/dir (1)");
    assert_eq!(read(&app, "out/dir (1)/x"), "x");

    let results = run(&app, &token, "copy", body("replace")).await;
    assert_eq!(statuses(&results), [200, 409]);
    assert_eq!(read(&app, "out/a.txt"), "new");
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM file_versions WHERE path = 'out/a.txt'"
        )
        .await,
        1
    );
    assert_no_temp(&app, "out");
}

#[tokio::test]
async fn an_item_is_safe_from_itself() {
    let (app, token) = setup().await;
    app.write_file("d/a.txt", b"a");
    mkdir(&app, "d/inner");

    for op in ["copy", "move"] {
        for destination in ["d", "d/inner"] {
            let results = run(
                &app,
                &token,
                op,
                json!({ "paths": ["d"], "destination": destination, "conflict": "rename" }),
            )
            .await;
            assert_eq!(statuses(&results), [400], "{op} into {destination}");
        }
    }
    // Onto itself.
    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["d/a.txt"], "destination": "d", "conflict": "replace" }),
    )
    .await;
    assert_eq!(statuses(&results), [400]);
    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["d/a.txt"], "destination": "d" }),
    )
    .await;
    assert_eq!(statuses(&results), [409]);
    // Moving to where it already is changes nothing.
    for conflict in ["fail", "rename", "replace"] {
        let results = run(
            &app,
            &token,
            "move",
            json!({ "paths": ["d/a.txt"], "destination": "d", "conflict": conflict }),
        )
        .await;
        assert_eq!(statuses(&results), [200]);
        assert_eq!(results[0]["target"], "d/a.txt");
    }
    // Duplicating is a copy in place with `rename`.
    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["d/a.txt"], "destination": "d", "conflict": "rename" }),
    )
    .await;
    assert_eq!(results[0]["target"], "d/a (1).txt");
    assert_eq!(read(&app, "d/a.txt"), "a");
}

#[tokio::test]
async fn a_bad_destination_fails_the_whole_request() {
    let (app, token) = setup().await;
    app.write_file("a.txt", b"a");
    app.write_file("file", b"f");
    for op in ["copy", "move"] {
        for (destination, status) in [("nope", 404), ("file", 400), ("a/../nope", 400)] {
            let body = json!({ "paths": ["a.txt"], "destination": destination });
            assert_eq!(
                post(&app, &token, &format!("/api/ops/{op}"), &body).await,
                status,
                "{op} {destination}"
            );
        }
    }
    assert!(!exists(&app, "nope"));
    assert!(exists(&app, "a.txt"));
}

#[tokio::test]
async fn move_keeps_favorites_and_replaced_content() {
    let (app, token) = setup().await;
    app.write_file("a.txt", b"new");
    app.write_file("out/a.txt", b"old");
    app.write_file("tree/b.txt", b"b");
    let star = app
        .client
        .put(app.url("/api/favorites/a.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(star.status().is_success());

    let results = run(
        &app,
        &token,
        "move",
        json!({ "paths": ["a.txt", "tree"], "destination": "out" }),
    )
    .await;
    assert_eq!(statuses(&results), [409, 200]);
    assert_eq!(read(&app, "a.txt"), "new");
    assert_eq!(read(&app, "out/a.txt"), "old");
    assert_eq!(read(&app, "out/tree/b.txt"), "b");
    assert!(!exists(&app, "tree"));

    let results = run(
        &app,
        &token,
        "move",
        json!({ "paths": ["a.txt"], "destination": "out", "conflict": "replace" }),
    )
    .await;
    assert_eq!(statuses(&results), [200]);
    assert!(!exists(&app, "a.txt"));
    assert_eq!(read(&app, "out/a.txt"), "new");
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM file_versions WHERE path = 'out/a.txt'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM favorites WHERE path = 'out/a.txt'"
        )
        .await,
        1
    );

    app.write_file("a.txt", b"third");
    let results = run(
        &app,
        &token,
        "move",
        json!({ "paths": ["a.txt"], "destination": "out", "conflict": "rename" }),
    )
    .await;
    assert_eq!(results[0]["target"], "out/a (1).txt");
    assert_eq!(read(&app, "out/a.txt"), "new");
    assert_eq!(read(&app, "out/a (1).txt"), "third");
}

#[tokio::test]
async fn copy_takes_no_favorites_and_is_searchable() {
    let (app, token) = setup().await;
    app.write_file("tree/zebra.txt", b"stripes");
    mkdir(&app, "out");
    let star = app
        .client
        .put(app.url("/api/favorites/tree/zebra.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(star.status().is_success());

    run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["tree"], "destination": "out" }),
    )
    .await;

    assert_eq!(count(&app, "SELECT COUNT(*) FROM favorites").await, 1);
    let mut indexed = 0;
    for _ in 0..50 {
        indexed = count(
            &app,
            "SELECT COUNT(*) FROM file_index WHERE path = 'out/tree/zebra.txt'",
        )
        .await;
        if indexed == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(indexed, 1);
}

#[tokio::test]
async fn blocked_names_are_never_written() {
    let (app, token) = setup().await;
    app.write_file("tree/ok.txt", b"ok");
    app.write_file("tree/sub/shell.php", b"no");
    mkdir(&app, "out");
    for op in ["copy", "move"] {
        let results = run(
            &app,
            &token,
            op,
            json!({ "paths": ["tree", "tree/sub/shell.php"], "destination": "out" }),
        )
        .await;
        assert_eq!(statuses(&results), [400, 400], "{op}");
    }
    assert!(exists(&app, "tree/sub/shell.php"));
    assert_eq!(
        std::fs::read_dir(app.root_dir.path().join("out"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn copy_stops_at_the_depth_limit_without_leftovers() {
    let (app, token) = setup().await;
    app.write_file(&format!("deep/{}f", "d/".repeat(70)), b"f");
    mkdir(&app, "out");
    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["deep"], "destination": "out" }),
    )
    .await;
    assert_eq!(statuses(&results), [400]);
    assert_eq!(
        std::fs::read_dir(app.root_dir.path().join("out"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn delete_trashes_or_removes_each_item() {
    let (app, token) = setup().await;
    app.write_file("a.txt", b"a");
    app.write_file("d/b.txt", b"b");
    app.write_file("c.txt", b"c");

    let results = run(
        &app,
        &token,
        "delete",
        json!({ "paths": ["a.txt", "nope", "", "d", "x/../c.txt"] }),
    )
    .await;
    assert_eq!(statuses(&results), [200, 404, 403, 200, 400]);
    assert!(results[0].get("target").is_none());
    assert!(!exists(&app, "a.txt"));
    assert!(!exists(&app, "d"));
    assert!(exists(&app, "c.txt"));
    assert_eq!(count(&app, "SELECT COUNT(*) FROM trash").await, 2);

    let results = run(
        &app,
        &token,
        "delete",
        json!({ "paths": ["c.txt"], "permanent": true }),
    )
    .await;
    assert_eq!(statuses(&results), [200]);
    assert!(!exists(&app, "c.txt"));
    assert_eq!(count(&app, "SELECT COUNT(*) FROM trash").await, 2);
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_are_never_followed() {
    let (app, token) = setup().await;
    app.write_file("real/keep.txt", b"keep");
    app.write_file("tree/a.txt", b"a");
    app.write_file("src/keep.txt", b"other");
    mkdir(&app, "out");
    let root = app.root_dir.path();
    std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("tree/inside")).unwrap();
    std::os::unix::fs::symlink(root.join("real/keep.txt"), root.join("out/keep.txt")).unwrap();

    for op in ["copy", "move"] {
        let results = run(
            &app,
            &token,
            op,
            json!({ "paths": ["link"], "destination": "out" }),
        )
        .await;
        assert_eq!(statuses(&results), [403], "{op}");
    }
    let results = run(
        &app,
        &token,
        "delete",
        json!({ "paths": ["link"], "permanent": true }),
    )
    .await;
    assert_eq!(statuses(&results), [403]);

    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["tree"], "destination": "out" }),
    )
    .await;
    assert_eq!(statuses(&results), [201]);
    assert!(!exists(&app, "out/tree/inside"));

    for op in ["copy", "move"] {
        let results = run(
            &app,
            &token,
            op,
            json!({ "paths": ["src/keep.txt"], "destination": "out", "conflict": "replace" }),
        )
        .await;
        assert_eq!(statuses(&results), [409], "{op} over a link");
    }
    assert_eq!(read(&app, "real/keep.txt"), "keep");
}

#[cfg(windows)]
#[tokio::test]
async fn another_case_of_the_same_name_is_the_same_item() {
    let (app, token) = setup().await;
    app.write_file("d/a.txt", b"a");
    let results = run(
        &app,
        &token,
        "move",
        json!({ "paths": ["D/A.TXT"], "destination": "d", "conflict": "replace" }),
    )
    .await;
    assert_eq!(statuses(&results), [200]);
    let results = run(
        &app,
        &token,
        "copy",
        json!({ "paths": ["D/A.TXT"], "destination": "d", "conflict": "replace" }),
    )
    .await;
    assert_eq!(statuses(&results), [400]);
    assert_eq!(read(&app, "d/a.txt"), "a");
}

#[tokio::test]
async fn a_replaced_file_outlives_the_history_moved_onto_it() {
    let (app, token) = setup().await;
    app.write_file("a.txt", b"0");
    for n in 1..=11 {
        let res = app
            .client
            .put(app.url("/api/fs/a.txt"))
            .bearer_auth(&token)
            .body(n.to_string())
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
    }
    app.write_file("out/a.txt", b"old");

    let results = run(
        &app,
        &token,
        "move",
        json!({ "paths": ["a.txt"], "destination": "out", "conflict": "replace" }),
    )
    .await;
    assert_eq!(statuses(&results), [200]);
    let data_dir = app.data_dir.path().to_str().unwrap();
    rustydrive::services::versions::prune(&app.db, data_dir, 10, 0)
        .await
        .unwrap();

    let hash = blake3::hash(b"old").to_hex().to_string();
    let conn = app.db.get().await.unwrap();
    let kept: i64 = conn
        .interact(move |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM file_versions WHERE path = 'out/a.txt' AND content_hash = ?1",
                [hash],
                |row| row.get(0),
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept, 1);
    assert_no_temp(&app, "out");
}
