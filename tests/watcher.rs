//! Changes made to the served root from outside the app must reach the search
//! index.
//!
//! Notification backends report a moved or renamed directory as a single event
//! for the directory itself (Windows `ReadDirectoryChangesW` and Linux inotify
//! alike), so these tests move whole trees with `std::fs::rename`.

mod helpers;

use std::path::Path;
use std::time::Duration;

use helpers::TestApp;
use rustydrive::services::search_index::{SearchQuery, SearchScope};
use rustydrive::services::SearchIndex;
use tempfile::TempDir;

/// "Searchable within seconds": debounce (500ms) plus indexing.
const INDEX_TIMEOUT: Duration = Duration::from_secs(10);

/// Long enough for a debounced batch to be delivered and processed.
const SETTLE: Duration = Duration::from_millis(2000);

fn query(q: &str, scope: SearchScope) -> SearchQuery {
    SearchQuery {
        q: q.to_string(),
        scope,
        file_type: None,
        min_size: None,
        max_size: None,
        after: None,
        before: None,
        path: None,
        tag: None,
        limit: 200,
        offset: 0,
    }
}

fn owner_scope() -> rustydrive::services::access::Scope {
    rustydrive::services::access::Scope::new("", "Shared".into())
}

async fn paths(app: &TestApp, q: &str, scope: SearchScope) -> Vec<String> {
    let results = app
        .search_indexer
        .search(query(q, scope), &owner_scope())
        .await
        .expect("search failed");
    let mut paths: Vec<String> = results.results.into_iter().map(|h| h.entry.path).collect();
    paths.sort();
    paths
}

/// Every indexed path (the empty name query matches all rows).
async fn indexed(app: &TestApp) -> Vec<String> {
    paths(app, "", SearchScope::Names).await
}

/// Polls until the index holds exactly `expected`.
async fn wait_for_index(app: &TestApp, expected: &[&str]) {
    let mut expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
    expected.sort();
    let deadline = tokio::time::Instant::now() + INDEX_TIMEOUT;
    loop {
        let actual = indexed(app).await;
        if actual == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "index did not converge.\n  expected: {expected:?}\n  actual:   {actual:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_for_content(app: &TestApp, term: &str, expected: &[&str]) {
    let deadline = tokio::time::Instant::now() + INDEX_TIMEOUT;
    loop {
        let actual = paths(app, term, SearchScope::Content).await;
        if actual == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "content search {term:?}: expected {expected:?}, got {actual:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn write(base: &Path, rel: &str, content: &[u8]) {
    let full = base.join(rel);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

/// A directory outside the served root, on the same volume.
fn outside() -> TempDir {
    TempDir::new().unwrap()
}

/// Links `link` to the directory `target`. Windows uses a junction, which
/// (unlike a symlink) needs no special privilege.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
}

fn move_into_root(app: &TestApp, staging: &TempDir, name: &str) {
    std::fs::rename(staging.path().join(name), app.root_dir.path().join(name)).unwrap();
}

fn rename_in_root(app: &TestApp, from: &str, to: &str) {
    let root = app.root_dir.path();
    std::fs::rename(root.join(from), root.join(to)).unwrap();
}

/// Moves a two-level tree into the root and waits until it is indexed.
async fn move_in_tree(app: &TestApp) {
    let staging = outside();
    write(staging.path(), "album/cover.txt", b"zebracontent");
    write(staging.path(), "album/disc1/track.txt", b"quaggacontent");
    move_into_root(app, &staging, "album");

    wait_for_index(
        app,
        &[
            "album",
            "album/cover.txt",
            "album/disc1",
            "album/disc1/track.txt",
        ],
    )
    .await;
}

#[tokio::test]
async fn moved_in_tree_is_searchable() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;

    wait_for_content(&app, "zebracontent", &["album/cover.txt"]).await;
    wait_for_content(&app, "quaggacontent", &["album/disc1/track.txt"]).await;
}

#[tokio::test]
async fn large_moved_in_tree_is_searchable() {
    let app = TestApp::spawn().await;
    let staging = outside();
    // 1 top + 20 dirs + 1200 files.
    for d in 0..20 {
        for f in 0..60 {
            write(
                staging.path(),
                &format!("big/d{d}/f{f}.txt"),
                b"manycontent",
            );
        }
    }
    move_into_root(&app, &staging, "big");
    let started = std::time::Instant::now();

    // Search caps a page at 200, so compare totals.
    let deadline = tokio::time::Instant::now() + INDEX_TIMEOUT;
    for (q, scope, want) in [
        ("", SearchScope::Names, 1221),
        ("manycontent", SearchScope::Content, 1200),
    ] {
        loop {
            let total = app
                .search_indexer
                .search(query(q, scope), &owner_scope())
                .await
                .unwrap()
                .total;
            if total == want {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected {want} hits for {q:?}, got {total}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    println!("1221 entries indexed in {:?}", started.elapsed());
}

#[tokio::test]
async fn moved_out_tree_leaves_no_stale_entries() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;

    let elsewhere = outside();
    std::fs::rename(
        app.root_dir.path().join("album"),
        elsewhere.path().join("album"),
    )
    .unwrap();

    wait_for_index(&app, &[]).await;
    wait_for_content(&app, "quaggacontent", &[]).await;
}

#[tokio::test]
async fn renamed_tree_is_reindexed_under_new_name() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;

    rename_in_root(&app, "album", "record");

    wait_for_index(
        &app,
        &[
            "record",
            "record/cover.txt",
            "record/disc1",
            "record/disc1/track.txt",
        ],
    )
    .await;
    wait_for_content(&app, "quaggacontent", &["record/disc1/track.txt"]).await;
}

#[tokio::test]
async fn file_replacing_a_tree_drops_its_children() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;

    let elsewhere = outside();
    std::fs::rename(
        app.root_dir.path().join("album"),
        elsewhere.path().join("album"),
    )
    .unwrap();
    app.write_file("album", b"now a file");

    wait_for_index(&app, &["album"]).await;
    wait_for_content(&app, "quaggacontent", &[]).await;
}

#[tokio::test]
async fn case_only_rename_drops_old_spelling() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;

    rename_in_root(&app, "album", "Album");

    wait_for_index(
        &app,
        &[
            "Album",
            "Album/cover.txt",
            "Album/disc1",
            "Album/disc1/track.txt",
        ],
    )
    .await;
    wait_for_content(&app, "zebracontent", &["Album/cover.txt"]).await;
}

#[tokio::test]
async fn temp_and_staging_files_are_not_indexed() {
    let app = TestApp::spawn().await;
    let staging = outside();
    write(staging.path(), "in/keep.txt", b"keep");
    write(staging.path(), "in/.rustyfile_tmp_abc", b"partial");
    write(
        staging.path(),
        "in/.rustyfile_extract_abc/x.txt",
        b"partial",
    );
    move_into_root(&app, &staging, "in");
    app.write_file(".rustyfile_tmp_top", b"partial");

    tokio::time::sleep(SETTLE).await;
    assert_eq!(indexed(&app).await, ["in", "in/keep.txt"]);

    app.reindex().await;
    assert_eq!(indexed(&app).await, ["in", "in/keep.txt"]);

    app.search_indexer
        .upsert(".rustyfile_tmp_top")
        .await
        .unwrap();
    assert_eq!(indexed(&app).await, ["in", "in/keep.txt"]);
}

#[tokio::test]
async fn links_out_of_root_are_never_indexed() {
    let app = TestApp::spawn().await;
    let secret = outside();
    write(secret.path(), "secret.txt", b"outsidecontent");

    let staging = outside();
    write(staging.path(), "in/keep.txt", b"keep");
    link_dir(secret.path(), &staging.path().join("in").join("escape"));
    move_into_root(&app, &staging, "in");
    link_dir(secret.path(), &app.root_dir.path().join("direct"));

    wait_for_index(&app, &["in", "in/keep.txt"]).await;

    // The walkers rely on a junction reporting itself as a symlink.
    for link in ["direct", "in/escape"] {
        let meta = std::fs::symlink_metadata(app.root_dir.path().join(link)).unwrap();
        assert!(meta.file_type().is_symlink(), "{link} not seen as a link");
    }
    app.reindex().await;
    assert_eq!(indexed(&app).await, ["in", "in/keep.txt"]);

    // A write through the link must not index anything outside the root.
    write(secret.path(), "later.txt", b"outsidecontent");
    tokio::time::sleep(SETTLE).await;
    assert_eq!(indexed(&app).await, ["in", "in/keep.txt"]);
    assert!(paths(&app, "outsidecontent", SearchScope::Content)
        .await
        .is_empty());
}

/// Denies listing of a directory until dropped.
struct Unlistable(std::path::PathBuf);

impl Unlistable {
    /// `None` when the restriction has no effect (running as root).
    fn new(dir: std::path::PathBuf) -> Option<Self> {
        set_listable(&dir, false);
        let guard = Self(dir);
        std::fs::read_dir(&guard.0).is_err().then_some(guard)
    }
}

impl Drop for Unlistable {
    fn drop(&mut self) {
        set_listable(&self.0, true);
    }
}

fn set_listable(dir: &Path, listable: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if listable { 0o755 } else { 0o000 };
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(windows)]
    {
        // S-1-1-0 is "Everyone"; RD is "list directory".
        let args: &[&str] = if listable {
            &["/remove:d", "*S-1-1-0"]
        } else {
            &["/deny", "*S-1-1-0:(RD)"]
        };
        let status = std::process::Command::new("icacls")
            .arg(dir)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "icacls failed");
    }
}

#[tokio::test]
async fn full_reindex_keeps_rows_it_cannot_read() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;
    wait_for_content(&app, "quaggacontent", &["album/disc1/track.txt"]).await;

    let Some(_locked) = Unlistable::new(app.root_dir.path().join("album").join("disc1")) else {
        return;
    };
    app.reindex().await;

    assert!(indexed(&app)
        .await
        .contains(&"album/disc1/track.txt".to_string()));
    assert_eq!(
        paths(&app, "quaggacontent", SearchScope::Content).await,
        ["album/disc1/track.txt"]
    );
}

#[tokio::test]
async fn subtree_walk_keeps_rows_it_cannot_read() {
    let app = TestApp::spawn().await;
    move_in_tree(&app).await;
    wait_for_content(&app, "quaggacontent", &["album/disc1/track.txt"]).await;

    let album = app.root_dir.path().join("album");
    let Some(mut locked) = Unlistable::new(album.join("disc1")) else {
        return;
    };
    // Move out and straight back, so the watcher walks `album` again. The new
    // file has no event of its own: seeing it proves the walk ran.
    let elsewhere = outside();
    let away = elsewhere.path().join("album");
    std::fs::rename(&album, &away).unwrap();
    write(&away, "new.txt", b"new");
    std::fs::rename(&away, &album).unwrap();
    locked.0 = album.join("disc1");

    wait_for_index(
        &app,
        &[
            "album",
            "album/cover.txt",
            "album/disc1",
            "album/disc1/track.txt",
            "album/new.txt",
        ],
    )
    .await;
    wait_for_content(&app, "quaggacontent", &["album/disc1/track.txt"]).await;
}

async fn insert_paths(app: &TestApp, paths: &'static [&'static str]) {
    app.db
        .get()
        .await
        .unwrap()
        .interact(move |conn| {
            for path in paths {
                conn.execute(
                    "INSERT INTO file_index (path, name, is_dir, size, modified, indexed_at) \
                     VALUES (?1, ?1, 0, 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    [path],
                )
                .unwrap();
            }
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn rename_prefix_replaces_the_destination() {
    let app = TestApp::spawn().await;
    insert_paths(&app, &["src", "src/a", "dst", "dst/a", "dst/b"]).await;

    app.search_indexer
        .rename_prefix("src", "dst")
        .await
        .unwrap();
    assert_eq!(indexed(&app).await, ["dst", "dst/a"]);

    // Nothing left to move (the watcher got there first): keep the result.
    app.search_indexer
        .rename_prefix("src", "dst")
        .await
        .unwrap();
    assert_eq!(indexed(&app).await, ["dst", "dst/a"]);
}

#[tokio::test]
async fn prefix_operations_are_case_sensitive() {
    let app = TestApp::spawn().await;
    // Rows are inserted directly: only Linux roots can hold both spellings.
    insert_paths(&app, &["docs", "docs/a", "Docs", "Docs/b"]).await;

    app.search_indexer
        .rename_prefix("docs", "moved")
        .await
        .unwrap();
    assert_eq!(indexed(&app).await, ["Docs", "Docs/b", "moved", "moved/a"]);

    app.search_indexer.remove_prefix("docs").await.unwrap();
    app.search_indexer.remove_prefix("Moved").await.unwrap();
    assert_eq!(indexed(&app).await, ["Docs", "Docs/b", "moved", "moved/a"]);
}

#[tokio::test]
async fn rename_prefix_handles_non_ascii_names() {
    let app = TestApp::spawn().await;
    app.write_file("été/note.txt", b"note");
    app.reindex().await;

    app.search_indexer
        .rename_prefix("été", "summer")
        .await
        .unwrap();
    // Checked at once: the watcher saw no filesystem change to repair it.
    assert!(indexed(&app).await.contains(&"summer/note.txt".to_string()));
}

/// inotify reports reads too; they must not count as changes.
#[tokio::test]
async fn reading_a_file_is_not_a_change() {
    let app = TestApp::spawn().await;
    app.write_file("a.txt", b"hello");
    tokio::time::sleep(SETTLE).await;

    async fn latest_change(app: &TestApp) -> i64 {
        app.db
            .get()
            .await
            .unwrap()
            .interact(|conn| {
                conn.query_row("SELECT COALESCE(MAX(id), 0) FROM changes", [], |row| {
                    row.get(0)
                })
            })
            .await
            .unwrap()
            .unwrap()
    }

    let before = latest_change(&app).await;
    std::fs::read(app.root_dir.path().join("a.txt")).unwrap();
    tokio::time::sleep(SETTLE).await;
    assert_eq!(latest_change(&app).await, before);
}

/// A file deleted on disk must not hand its tags and comments to the next file
/// of the same name.
#[tokio::test]
async fn deleting_on_disk_drops_tags_and_comments() {
    let app = TestApp::spawn().await;
    let token = app.create_admin().await;
    app.write_file("a.txt", b"one");
    // A file created and deleted within one debounce window raises no event.
    tokio::time::sleep(SETTLE).await;
    let tag: serde_json::Value = app
        .client
        .post(app.url("/api/tags"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "name": "keep", "color": "#112233" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tagged = app
        .client
        .put(app.url(&format!("/api/tags/{}/files/a.txt", tag["id"])))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(tagged.status().is_success());
    let commented = app
        .client
        .post(app.url("/api/comments/files/a.txt"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "body": "old remark" }))
        .send()
        .await
        .unwrap();
    assert!(commented.status().is_success());

    async fn rows(app: &TestApp) -> i64 {
        app.db
            .get()
            .await
            .unwrap()
            .interact(|conn| {
                conn.query_row(
                    "SELECT (SELECT COUNT(*) FROM tagged) + (SELECT COUNT(*) FROM comments)",
                    [],
                    |row| row.get(0),
                )
            })
            .await
            .unwrap()
            .unwrap()
    }
    assert_eq!(rows(&app).await, 2);

    std::fs::remove_file(app.root_dir.path().join("a.txt")).unwrap();
    let deadline = tokio::time::Instant::now() + INDEX_TIMEOUT;
    while rows(&app).await != 0 {
        assert!(tokio::time::Instant::now() < deadline, "still attached");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
