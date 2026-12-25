//! Guards the OpenAPI contract the mobile client is generated from.

use utoipa::OpenApi;

/// Every route registered in `src/api/mod.rs`, with the methods it serves.
/// Update this list (and the spec) whenever a route is added or removed.
const EXPECTED_ROUTES: &[(&str, &[&str])] = &[
    ("/api/health", &["get"]),
    ("/api/setup/status", &["get"]),
    ("/api/setup/admin", &["post"]),
    ("/api/auth/login", &["post"]),
    ("/api/auth/logout", &["post"]),
    ("/api/auth/refresh", &["post"]),
    ("/api/tokens", &["get", "post"]),
    ("/api/tokens/{id}", &["delete"]),
    ("/api/fs", &["get"]),
    ("/api/fs/{path}", &["get", "put", "post", "delete", "patch"]),
    ("/api/fs/search", &["get"]),
    ("/api/fs/download/{path}", &["get"]),
    ("/api/media/sign", &["get"]),
    ("/api/tus", &["post", "options"]),
    ("/api/tus/{id}", &["head", "patch", "delete"]),
    ("/api/hls/playlist/{path}", &["get"]),
    ("/api/hls/segment/{source_key}/{index}", &["get"]),
    ("/api/thumbs/{path}", &["get"]),
    ("/api/archive/download", &["post", "get"]),
    ("/api/archive/extract", &["post"]),
    ("/api/events", &["get"]),
    ("/api/openapi.json", &["get"]),
    ("/api/system/disk", &["get"]),
    ("/api/ops/copy", &["post"]),
    ("/api/ops/move", &["post"]),
    ("/api/ops/delete", &["post"]),
    ("/api/trash", &["get", "delete"]),
    ("/api/trash/restore", &["post"]),
    ("/api/tags", &["get", "post"]),
    ("/api/tags/{id}", &["patch", "delete"]),
    ("/api/tags/assignments", &["get"]),
    ("/api/tags/{id}/files/{path}", &["put", "delete"]),
    ("/api/comments/files/{path}", &["get", "post"]),
    ("/api/comments/{id}", &["patch", "delete"]),
];

#[test]
fn every_route_is_documented() {
    let doc = rustydrive::api::openapi::ApiDoc::openapi();
    let value = serde_json::to_value(&doc).expect("OpenAPI document serializes");
    let paths = value["paths"]
        .as_object()
        .expect("OpenAPI document has paths");

    for (path, methods) in EXPECTED_ROUTES {
        let item = paths
            .get(*path)
            .unwrap_or_else(|| panic!("route {path} is missing from the OpenAPI document"));
        for method in *methods {
            assert!(
                item.get(*method).is_some(),
                "operation {method} {path} is missing from the OpenAPI document"
            );
        }
    }
}

#[test]
fn openapi_snapshot_is_current() {
    let spec = rustydrive::api::openapi::ApiDoc::openapi();
    let json = serde_json::to_string_pretty(&spec).expect("OpenAPI document serializes");
    let committed = include_str!("fixtures/openapi.json");

    assert_eq!(
        json.trim(),
        committed.trim(),
        "OpenAPI snapshot drifted. Regenerate with: cargo test openapi_write_snapshot -- --ignored"
    );
}

/// Regenerates `docs/openapi.json`. Ignored by default because it writes to
/// the working tree; run explicitly after an intentional API change.
#[test]
#[ignore = "writes docs/openapi.json; run explicitly to regenerate"]
fn openapi_write_snapshot() {
    let spec = rustydrive::api::openapi::ApiDoc::openapi();
    let json = serde_json::to_string_pretty(&spec).expect("OpenAPI document serializes");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("openapi.json");
    std::fs::create_dir_all(path.parent().expect("docs dir")).expect("create docs dir");
    std::fs::write(&path, format!("{json}\n")).expect("write OpenAPI snapshot");
}
