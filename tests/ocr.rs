//! OCR against stand-ins for tesseract and pdftoppm, so no real ones are needed.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use rustydrive::config::AppConfig;
use rustydrive::db::{create_pool, run_migrations};
use rustydrive::services::ocr::OcrWorker;
use rustydrive::services::search_index::{SearchIndexer, SearchQuery, SearchScope};
use rustydrive::services::SearchIndex;
use tempfile::TempDir;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";

/// A script that runs `unix` or `windows`, whichever this system understands.
fn script(dir: &Path, name: &str, unix: &str, windows: &str) -> OsString {
    if cfg!(windows) {
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo off\r\n{windows}\r\n")).unwrap();
        path.into()
    } else {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{unix}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        path.into()
    }
}

struct Setup {
    root: TempDir,
    _data: TempDir,
    indexer: SearchIndexer,
    worker: OcrWorker,
}

async fn setup() -> Setup {
    let root = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    let config = AppConfig {
        data_dir: data.path().to_string_lossy().into_owned(),
        cache_dir: data.path().join("cache").to_string_lossy().into_owned(),
        ocr_enabled: true,
        ..AppConfig::default()
    };
    let pool = create_pool(&config).unwrap();
    run_migrations(&pool).await.unwrap();
    let canonical = Arc::new(root.path().canonicalize().unwrap());
    let tesseract = script(
        data.path(),
        "tesseract",
        "echo zebra invoice",
        "echo zebra invoice",
    );
    let pdftoppm = script(
        data.path(),
        "pdftoppm",
        r#"for a; do last=$a; done; : > "$last-1.png""#,
        "for %%a in (%*) do set last=%%~a\r\necho x> \"%last%-1.png\"",
    );
    let worker = OcrWorker::from_config(&config, pool.clone(), canonical.clone())
        .unwrap()
        .with_programs(tesseract, pdftoppm);
    Setup {
        indexer: SearchIndexer::new(pool, canonical),
        root,
        _data: data,
        worker,
    }
}

async fn found(indexer: &SearchIndexer, term: &str) -> Vec<String> {
    let query = SearchQuery {
        q: term.into(),
        scope: SearchScope::Content,
        file_type: None,
        min_size: None,
        max_size: None,
        after: None,
        before: None,
        path: None,
        tag: None,
        limit: 50,
        offset: 0,
    };
    let scope = rustydrive::services::access::Scope::new("", "Shared".into());
    let results = indexer.search(query, &scope).await.unwrap().results;
    let mut paths: Vec<String> = results.into_iter().map(|hit| hit.entry.path).collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn images_and_scanned_pdfs_become_searchable() {
    let s = setup().await;
    std::fs::write(s.root.path().join("receipt.png"), PNG).unwrap();
    std::fs::write(s.root.path().join("scan.pdf"), b"%PDF-1.4 no text layer").unwrap();
    s.indexer.full_reindex().await.unwrap();
    assert!(found(&s.indexer, "zebra").await.is_empty());

    assert_eq!(s.worker.process_pending().await.unwrap(), 2);
    assert_eq!(
        found(&s.indexer, "zebra").await,
        ["receipt.png", "scan.pdf"]
    );
    assert_eq!(s.worker.process_pending().await.unwrap(), 0);

    // A changed file is read again.
    let changed = [PNG, b"more"].concat();
    std::fs::write(s.root.path().join("receipt.png"), changed).unwrap();
    s.indexer.upsert("receipt.png").await.unwrap();
    assert_eq!(s.worker.process_pending().await.unwrap(), 1);
}

#[tokio::test]
async fn a_file_that_is_not_an_image_is_never_handed_to_tesseract() {
    let s = setup().await;
    // Tesseract would read this as a list of images to open.
    std::fs::write(s.root.path().join("list.png"), b"/etc/secret.png\n").unwrap();
    s.indexer.full_reindex().await.unwrap();

    assert_eq!(s.worker.process_pending().await.unwrap(), 1);
    assert!(found(&s.indexer, "zebra").await.is_empty());
    // Marked as read, so it is not tried again.
    assert_eq!(s.worker.process_pending().await.unwrap(), 0);
}
