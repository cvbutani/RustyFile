//! WebDAV at `/dav` (RFC 4918 classes 1 and 2).

mod helpers;

use base64::Engine;
use helpers::TestApp;
use reqwest::{Method, Response};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Dav {
    app: TestApp,
    jwt: String,
    token: String,
    token_id: i64,
}

impl Dav {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(adjust: impl FnOnce(&mut rustydrive::config::AppConfig)) -> Self {
        let app = TestApp::spawn_with(|config| {
            config.dav_enabled = true;
            adjust(config);
        })
        .await;
        let jwt = app.create_admin().await;
        let body: Value = app
            .client
            .post(app.url("/api/tokens"))
            .bearer_auth(&jwt)
            .json(&json!({ "name": "dav", "password": "supersecure1" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = body["token"].as_str().expect("token").to_string();
        let token_id = body["id"].as_i64().expect("token id");
        Self {
            app,
            jwt,
            token,
            token_id,
        }
    }

    /// An authenticated request for `path` below `/dav`.
    fn req(&self, method: &str, path: &str) -> reqwest::RequestBuilder {
        self.app
            .client
            .request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                self.app.url(&format!("/dav{path}")),
            )
            .basic_auth("me", Some(&self.token))
    }

    async fn status(&self, method: &str, path: &str) -> u16 {
        status(self.req(method, path)).await
    }

    async fn put(&self, path: &str, body: &str) -> u16 {
        status(self.req("PUT", path).body(body.to_string())).await
    }

    fn dest(&self, path: &str) -> String {
        self.app.url(&format!("/dav{path}"))
    }

    async fn transfer(&self, method: &str, from: &str, to: &str, overwrite: bool) -> u16 {
        let flag = if overwrite { "T" } else { "F" };
        status(
            self.req(method, from)
                .header("Destination", self.dest(to))
                .header("Overwrite", flag),
        )
        .await
    }

    async fn propfind(&self, path: &str, depth: &str) -> (u16, String) {
        let res = send(self.req("PROPFIND", path).header("Depth", depth)).await;
        (res.status().as_u16(), res.text().await.unwrap())
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.app.root_dir.path().join(path)).unwrap()
    }

    fn exists(&self, path: &str) -> bool {
        self.app.root_dir.path().join(path).exists()
    }

    async fn api(&self, path: &str) -> Value {
        self.app
            .client
            .get(self.app.url(path))
            .bearer_auth(&self.jwt)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    /// Sizes of the stored versions of `path`, newest first.
    async fn versions(&self, path: &str) -> Vec<i64> {
        let path = path.to_string();
        let conn = self.app.db.get().await.unwrap();
        conn.interact(move |conn| -> rusqlite::Result<Vec<i64>> {
            let mut stmt = conn.prepare(
                "SELECT size_bytes FROM file_versions WHERE path = ?1 ORDER BY version DESC",
            )?;
            let sizes = stmt
                .query_map([path], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            Ok(sizes)
        })
        .await
        .unwrap()
        .unwrap()
    }

    /// Takes an exclusive lock and returns its token as `<...>`.
    async fn lock(&self, path: &str) -> (u16, String) {
        let res = send(self.req("LOCK", path).body(LOCKINFO)).await;
        let token = res
            .headers()
            .get("lock-token")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        (res.status().as_u16(), token)
    }

    /// Sends a request without the client's URL normalization.
    async fn raw(&self, method: &str, target: &str, extra: &str, body: &str) -> String {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("me:{}", self.token));
        let request = format!(
            "{method} {target} HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {auth}\r\n\
             Connection: close\r\n{extra}\r\n{body}",
            self.app.addr
        );
        let mut stream = tokio::net::TcpStream::connect(&self.app.addr)
            .await
            .unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        // A body shorter than declared ends with the connection's write half.
        if !body.is_empty() {
            stream.shutdown().await.unwrap();
        }
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response).await;
        String::from_utf8_lossy(&response).into_owned()
    }
}

const LOCKINFO: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope>
<D:locktype><D:write/></D:locktype><D:owner><D:href>me</D:href></D:owner></D:lockinfo>"#;

async fn send(request: reqwest::RequestBuilder) -> Response {
    request.send().await.expect("request failed")
}

async fn status(request: reqwest::RequestBuilder) -> u16 {
    send(request).await.status().as_u16()
}

#[tokio::test]
async fn disabled_by_default() {
    let app = TestApp::spawn().await;
    let res = send(
        app.client
            .request(Method::OPTIONS, app.url("/dav/"))
            .basic_auth("me", Some("rf_x")),
    )
    .await;
    assert!(res.headers().get("dav").is_none());
}

#[tokio::test]
async fn options_advertises_class_2() {
    let dav = Dav::new().await;
    for path in ["", "/", "/missing"] {
        let res = send(dav.req("OPTIONS", path)).await;
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["dav"], "1, 2");
        assert_eq!(res.headers()["ms-author-via"], "DAV");
        assert!(res.headers()["allow"].to_str().unwrap().contains("LOCK"));
    }
}

const METHODS: [&str; 13] = [
    "OPTIONS",
    "PROPFIND",
    "PROPPATCH",
    "GET",
    "HEAD",
    "PUT",
    "MKCOL",
    "DELETE",
    "MOVE",
    "COPY",
    "LOCK",
    "UNLOCK",
    "POST",
];

#[tokio::test]
async fn every_method_needs_an_api_token() {
    let dav = Dav::new().await;
    dav.app.write_file("a.txt", b"a");
    for method in METHODS {
        let request = || {
            dav.app.client.request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                dav.app.url("/dav/a.txt"),
            )
        };
        let res = send(request()).await;
        assert_eq!(res.status(), 401, "{method} without credentials");
        assert_eq!(
            res.headers()["www-authenticate"],
            "Basic realm=\"RustyDrive\""
        );
        for password in ["supersecure1", dav.jwt.as_str(), "rf_wrong"] {
            let code = status(request().basic_auth("admin", Some(password))).await;
            assert!(code == 401 || code == 429, "{method}: {code}");
        }
        let bearer = status(request().bearer_auth(&dav.token)).await;
        assert!(bearer == 401 || bearer == 429, "{method} bearer");
        let cookie = request().header("Cookie", format!("rustyfile_token={}", dav.jwt));
        assert_eq!(status(cookie).await, 401, "{method} cookie");
    }
    assert!(dav.exists("a.txt"));
}

#[tokio::test]
async fn revoked_token_is_refused_and_failures_are_limited() {
    let dav = Dav::new().await;
    // Many good requests are never limited.
    for _ in 0..40 {
        assert_eq!(dav.status("OPTIONS", "/").await, 200);
    }
    let revoke = dav
        .app
        .client
        .delete(dav.app.url(&format!("/api/tokens/{}", dav.token_id)))
        .bearer_auth(&dav.jwt);
    assert!(status(revoke).await < 300);
    assert_eq!(dav.put("/a.txt", "x").await, 401);
    assert!(!dav.exists("a.txt"));
    let mut codes = Vec::new();
    for _ in 0..40 {
        codes.push(dav.status("OPTIONS", "/").await);
    }
    assert_eq!(codes.last(), Some(&429));
}

#[tokio::test]
async fn plain_http_is_only_accepted_locally() {
    let dav = Dav::new().await;
    for header in [
        "x-forwarded-for",
        "x-forwarded-proto",
        "forwarded",
        "x-real-ip",
    ] {
        let request = dav.req("OPTIONS", "/").header(header, "http");
        assert_eq!(status(request).await, 403, "{header}");
    }
    let request = dav.req("OPTIONS", "/").header("host", "files.example.com");
    assert_eq!(status(request).await, 403);
    // An untrusted peer cannot claim TLS.
    let request = dav.req("OPTIONS", "/").header("x-forwarded-proto", "https");
    assert_eq!(status(request).await, 403);

    let proxied = Dav::with(|c| c.trusted_proxies = "127.0.0.1".into()).await;
    let request = proxied
        .req("OPTIONS", "/")
        .header("host", "files.example.com")
        .header("x-forwarded-proto", "https");
    assert_eq!(status(request).await, 200);
    let request = proxied
        .req("OPTIONS", "/")
        .header("x-forwarded-proto", "http");
    assert_eq!(status(request).await, 403);

    let open = Dav::with(|c| c.dav_allow_insecure = true).await;
    let request = open.req("OPTIONS", "/").header("host", "nas.lan");
    assert_eq!(status(request).await, 200);
}

#[tokio::test]
async fn browser_requests_are_refused() {
    let dav = Dav::new().await;
    dav.app.write_file("a.txt", b"a");
    for method in METHODS {
        let same = dav.app.url("");
        for origin in ["https://evil.example", "null", same.as_str()] {
            let request = dav.req(method, "/a.txt").header("Origin", origin);
            assert_eq!(status(request).await, 403, "{method} {origin}");
        }
        let request = dav
            .req(method, "/a.txt")
            .header("Sec-Fetch-Site", "cross-site");
        assert_eq!(status(request).await, 403, "{method}");
    }
    assert_eq!(dav.read("a.txt"), "a");
}

#[tokio::test]
async fn get_and_head_serve_attachments() {
    let dav = Dav::new().await;
    dav.app.write_file("page.html", b"<script>x()</script>");
    let res = send(dav.req("GET", "/page.html")).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-security-policy"], "sandbox");
    assert!(res.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .starts_with("attachment"));
    let etag = res.headers()["etag"].to_str().unwrap().to_string();
    assert_eq!(res.text().await.unwrap(), "<script>x()</script>");

    let res = send(dav.req("HEAD", "/page.html")).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-length"], "20");
    let request = dav.req("GET", "/page.html").header("If-None-Match", &etag);
    assert_eq!(status(request).await, 304);
    let res = send(dav.req("GET", "/page.html").header("Range", "bytes=1-6")).await;
    assert_eq!(res.status(), 206);
    assert_eq!(res.text().await.unwrap(), "script");
    let request = dav
        .req("GET", "/page.html")
        .header("Range", "bytes=1-6")
        .header("If-Range", "\"stale\"");
    assert_eq!(status(request).await, 200);
    assert_eq!(dav.status("GET", "/nope").await, 404);
}

#[tokio::test]
async fn propfind_lists_and_escapes() {
    let dav = Dav::new().await;
    // Windows cannot store `<` or `>`.
    let (odd, odd_href, odd_name) = if cfg!(windows) {
        (
            "a & 'b' #1%.txt",
            "a%20%26%20%27b%27%20%231%25.txt",
            "a &amp; 'b' #1%.txt",
        )
    } else {
        (
            "a & <b> #1%.txt",
            "a%20%26%20%3Cb%3E%20%231%25.txt",
            "a &amp; &lt;b&gt; #1%.txt",
        )
    };
    dav.app.write_file(&format!("dir/{odd}"), b"hello");
    dav.app.write_file("dir/sub/deep.txt", b"x");
    dav.app.write_file("dir/.rustyfile_tmp_abc", b"x");

    let (code, xml) = dav.propfind("/dir", "1").await;
    assert_eq!(code, 207);
    assert!(xml.contains("<D:href>/dav/dir/</D:href>"), "{xml}");
    assert!(xml.contains(&format!("/dav/dir/{odd_href}")), "{xml}");
    assert!(xml.contains(odd_name));
    assert!(xml.contains("/dav/dir/sub/"));
    assert!(xml.contains("<D:getcontentlength>5</D:getcontentlength>"));
    assert!(xml.contains("getetag"));
    assert!(xml.contains("quota-available-bytes"));
    assert!(!xml.contains("deep.txt"));
    assert!(!xml.contains("rustyfile_tmp"));

    let (code, xml) = dav.propfind("/dir", "0").await;
    assert_eq!(code, 207);
    assert!(!xml.contains("sub"));
    assert_eq!(dav.propfind("/", "infinity").await.0, 403);
    assert_eq!(dav.status("PROPFIND", "/").await, 403);
    assert_eq!(dav.propfind("/nope", "0").await.0, 404);
    assert_eq!(dav.propfind("/.rustyfile_tmp_abc", "0").await.0, 403);

    let body = r#"<?xml version="1.0"?><propfind xmlns="DAV:" xmlns:z="urn:z"><prop>
        <getcontentlength/><z:custom/></prop></propfind>"#;
    let res = send(
        dav.req("PROPFIND", "/dir/sub/deep.txt")
            .header("Depth", "0")
            .body(body),
    )
    .await;
    let xml = res.text().await.unwrap();
    assert!(xml.contains("404 Not Found"), "{xml}");
    assert!(xml.contains("urn:z"));
    assert!(!xml.contains("getetag"));
}

#[tokio::test]
async fn xml_bodies_are_bounded_and_dtds_refused() {
    let dav = Dav::new().await;
    let bomb = r#"<?xml version="1.0"?><!DOCTYPE p [<!ENTITY a "aaaaaaaaaa">
        <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">]><D:propfind xmlns:D="DAV:"><D:allprop/></D:propfind>"#;
    let entity = r#"<D:propfind xmlns:D="DAV:"><D:prop>&a;</D:prop></D:propfind>"#;
    let huge = format!(
        "<D:propfind xmlns:D=\"DAV:\">{}</D:propfind>",
        " ".repeat(70_000)
    );
    let many = format!(
        "<D:propfind xmlns:D=\"DAV:\"><D:prop>{}</D:prop></D:propfind>",
        "<D:p/>".repeat(1000)
    );
    for (body, expected) in [
        (bomb.to_string(), 400),
        (entity.to_string(), 400),
        ("<not xml".to_string(), 400),
        (huge, 413),
        (many, 413),
    ] {
        for method in ["PROPFIND", "PROPPATCH", "LOCK"] {
            let request = dav.req(method, "/").header("Depth", "0").body(body.clone());
            assert_eq!(status(request).await, expected, "{method} {body:.60}");
        }
    }
}

#[tokio::test]
async fn proppatch_claims_success() {
    let dav = Dav::new().await;
    dav.app.write_file("a.txt", b"a");
    let body = r#"<D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:">
        <D:set><D:prop><Z:Win32LastModifiedTime>x</Z:Win32LastModifiedTime></D:prop></D:set>
        </D:propertyupdate>"#;
    let res = send(dav.req("PROPPATCH", "/a.txt").body(body)).await;
    assert_eq!(res.status(), 207);
    let xml = res.text().await.unwrap();
    assert!(xml.contains("Win32LastModifiedTime"));
    assert!(xml.contains("200 OK"));
}

#[tokio::test]
async fn put_writes_and_keeps_versions() {
    let dav = Dav::new().await;
    assert_eq!(dav.put("/a.txt", "").await, 201);
    assert_eq!(dav.put("/a.txt", "one").await, 204);
    assert!(dav.versions("a.txt").await.is_empty(), "empty is not kept");
    assert_eq!(dav.put("/a.txt", "second").await, 204);
    assert_eq!(dav.read("a.txt"), "second");
    assert_eq!(dav.versions("a.txt").await, [3]);
    assert_eq!(dav.put("/no/a.txt", "x").await, 409);
    assert!(!dav.exists("no"));
    assert_eq!(dav.status("MKCOL", "/d").await, 201);
    assert_eq!(dav.put("/d", "x").await, 405);
    let request = dav
        .req("PUT", "/a.txt")
        .header("Content-Range", "bytes 0-0/9")
        .body("x");
    assert_eq!(status(request).await, 400);
    assert_eq!(dav.read("a.txt"), "second");
}

#[tokio::test]
async fn put_honors_conditions_and_limits() {
    let dav = Dav::with(|c| c.max_file_bytes = 8).await;
    assert_eq!(dav.put("/a.txt", "one").await, 201);
    let stale = dav
        .req("PUT", "/a.txt")
        .header("If-Match", "\"no\"")
        .body("x");
    assert_eq!(status(stale).await, 412);
    let create = dav
        .req("PUT", "/a.txt")
        .header("If-None-Match", "*")
        .body("x");
    assert_eq!(status(create).await, 412);
    assert_eq!(dav.put("/a.txt", "123456789").await, 413);
    // Chunked, so no declared length to refuse up front.
    let chunks = ["12345", "6789"].map(Ok::<_, std::io::Error>);
    let body = reqwest::Body::wrap_stream(futures_util::stream::iter(chunks));
    assert_eq!(status(dav.req("PUT", "/a.txt").body(body)).await, 413);
    // Finder declares the length of a chunked body separately.
    let request = dav
        .req("PUT", "/a.txt")
        .header("X-Expected-Entity-Length", "7")
        .body("abc");
    assert_eq!(status(request).await, 400);
    // A body cut off before its declared length.
    let reply = dav
        .raw("PUT", "/dav/a.txt", "Content-Length: 7\r\n", "abc")
        .await;
    assert!(!reply.starts_with("HTTP/1.1 2"), "{reply}");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(dav.read("a.txt"), "one");
    let left: Vec<_> = std::fs::read_dir(dav.app.root_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|name| name != ".rustyfile_shared")
        .collect();
    assert_eq!(left, ["a.txt"]);
}

async fn eventually_found(dav: &Dav, name: &str, expected: &[&str]) {
    let mut paths = Vec::new();
    for _ in 0..100 {
        let body = dav.api(&format!("/api/fs/search?q={name}")).await;
        paths = body["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        if paths == expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("search for {name}: {paths:?}, expected {expected:?}");
}

#[tokio::test]
async fn bookkeeping_follows_dav_writes() {
    let dav = Dav::new().await;
    assert_eq!(dav.status("MKCOL", "/d").await, 201);
    assert_eq!(dav.put("/d/zebra.txt", "one").await, 201);
    assert_eq!(dav.put("/d/zebra.txt", "three").await, 204);
    eventually_found(&dav, "zebra", &["d/zebra.txt"]).await;
    let favorite = dav
        .app
        .client
        .put(dav.app.url("/api/favorites/d/zebra.txt"))
        .bearer_auth(&dav.jwt);
    assert!(status(favorite).await < 300);

    assert_eq!(dav.transfer("MOVE", "/d", "/e", true).await, 201);
    assert!(dav.exists("e/zebra.txt") && !dav.exists("d"));
    assert_eq!(dav.versions("e/zebra.txt").await, [3]);
    assert!(dav
        .api("/api/favorites")
        .await
        .to_string()
        .contains("e/zebra.txt"));
    eventually_found(&dav, "zebra", &["e/zebra.txt"]).await;

    assert_eq!(dav.transfer("COPY", "/e", "/f", true).await, 201);
    assert_eq!(dav.read("f/zebra.txt"), "three");
    eventually_found(&dav, "zebra", &["e/zebra.txt", "f/zebra.txt"]).await;

    assert_eq!(dav.status("DELETE", "/e/").await, 204);
    assert!(!dav.exists("e"));
    assert!(dav.api("/api/trash").await.to_string().contains("\"e\""));
    eventually_found(&dav, "zebra", &["f/zebra.txt"]).await;

    let changes = dav.api("/api/changes?since=0").await.to_string();
    for expected in [
        "created",
        "modified",
        "renamed",
        "deleted",
        "f",
        "d/zebra.txt",
    ] {
        assert!(changes.contains(expected), "{expected}: {changes}");
    }
}

#[tokio::test]
async fn finder_litter_is_not_kept() {
    let dav = Dav::new().await;
    for name in ["/.DS_Store", "/._a.txt"] {
        assert_eq!(dav.put(name, "one").await, 201);
        assert_eq!(dav.put(name, "two").await, 204);
        assert!(dav.versions(&name[1..]).await.is_empty());
        assert_eq!(dav.status("DELETE", name).await, 204);
    }
    assert!(!dav.api("/api/trash").await.to_string().contains("DS_Store"));
}

#[tokio::test]
async fn mkcol_and_delete_rules() {
    let dav = Dav::new().await;
    assert_eq!(dav.status("MKCOL", "/a/b").await, 409);
    assert_eq!(dav.status("MKCOL", "/a/").await, 201);
    assert_eq!(dav.status("MKCOL", "/a").await, 405);
    assert_eq!(status(dav.req("MKCOL", "/b").body("x")).await, 415);
    assert_eq!(dav.status("DELETE", "/").await, 403);
    assert_eq!(dav.status("DELETE", "").await, 403);
    assert_eq!(dav.status("DELETE", "/nope").await, 404);
    assert_eq!(dav.status("POST", "/a").await, 405);
}

#[tokio::test]
async fn move_and_copy_overwrite_rules() {
    let dav = Dav::new().await;
    for method in ["MOVE", "COPY"] {
        dav.app.write_file("src.txt", b"new content");
        dav.app.write_file("dst.txt", b"old");
        assert_eq!(
            dav.transfer(method, "/src.txt", "/dst.txt", false).await,
            412
        );
        assert_eq!(dav.read("dst.txt"), "old");
        assert_eq!(
            dav.transfer(method, "/src.txt", "/dst.txt", true).await,
            204
        );
        assert_eq!(dav.read("dst.txt"), "new content");
        assert_eq!(dav.versions("dst.txt").await.first(), Some(&3), "{method}");
        std::fs::remove_file(dav.app.root_dir.path().join("dst.txt")).unwrap();
        let _ = std::fs::remove_file(dav.app.root_dir.path().join("src.txt"));
    }

    // Anything else in the way goes to the trash.
    for method in ["MOVE", "COPY"] {
        dav.app.write_file(&format!("{method}/dir/in.txt"), b"x");
        dav.app.write_file(&format!("{method}/file"), b"f");
        let (from, to) = (format!("/{method}/file"), format!("/{method}/dir"));
        assert_eq!(dav.transfer(method, &from, &to, true).await, 204);
        assert_eq!(dav.read(&format!("{method}/dir")), "f");
    }
    assert!(dav.api("/api/trash").await.to_string().contains("MOVE/dir"));

    dav.app.write_file("tree/sub/x.txt", b"x");
    for method in ["MOVE", "COPY"] {
        for to in ["/tree/in", "/tree/sub/in", "/tree"] {
            assert_eq!(dav.transfer(method, "/tree", to, true).await, 403, "{to}");
        }
        // Replacing an ancestor would take the source with it.
        assert_eq!(dav.transfer(method, "/tree/sub", "/tree", true).await, 403);
        assert_eq!(dav.transfer(method, "/tree", "/no/where", true).await, 409);
        assert_eq!(dav.transfer(method, "/tree", "/", true).await, 403);
        assert_eq!(dav.transfer(method, "/", "/other", true).await, 403);
        assert_eq!(dav.transfer(method, "/nope", "/other", true).await, 404);
        assert_eq!(dav.status(method, "/tree").await, 400);
        for foreign in [
            "http://evil.example/dav/x",
            "/api/fs/x",
            &dav.app.url("/other/x"),
        ] {
            let request = dav.req(method, "/tree").header("Destination", foreign);
            assert_eq!(status(request).await, 502, "{foreign}");
        }
    }
    assert!(dav.exists("tree/sub/x.txt") && !dav.exists("no"));

    let request = dav
        .req("COPY", "/tree")
        .header("Destination", "/dav/shallow")
        .header("Depth", "0");
    assert_eq!(status(request).await, 201);
    assert!(dav.exists("shallow") && !dav.exists("shallow/sub"));

    // A change of case only is a rename, also where case is ignored.
    assert_eq!(
        dav.transfer("MOVE", "/shallow", "/Shallow", true).await,
        201
    );
    let names: Vec<_> = std::fs::read_dir(dav.app.root_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(names.iter().any(|n| n == "Shallow"), "{names:?}");
    assert!(!names.iter().any(|n| n == "shallow"), "{names:?}");
}

#[tokio::test]
async fn paths_cannot_escape_or_touch_reserved_names() {
    let dav = Dav::with(|_| {}).await;
    dav.app.write_file("a.txt", b"a");
    for target in [
        "/dav/../a.txt",
        "/dav/%2e%2e/a.txt",
        "/dav/x/%2E%2E/a.txt",
        "/dav/./a.txt",
        "/dav/x%2f..%2fa.txt",
        "/dav/x%5c..%5ca.txt",
        "/dav/a.txt%00",
        "/dav/%zz",
        "/dav/%ff",
        "/dav/a%0ab",
    ] {
        for method in ["GET", "DELETE", "PUT"] {
            let reply = dav.raw(method, target, "Content-Length: 0\r\n", "").await;
            assert!(
                reply.starts_with("HTTP/1.1 400"),
                "{method} {target}: {reply}"
            );
        }
        let extra = format!("Destination: http://{}{target}\r\n", dav.app.addr);
        let reply = dav.raw("MOVE", "/dav/a.txt", &extra, "").await;
        assert!(
            reply.starts_with("HTTP/1.1 400"),
            "Destination {target}: {reply}"
        );
    }
    assert_eq!(dav.read("a.txt"), "a");

    for name in [
        "/.rustyfile_tmp_x",
        "/.rustyfile_extract_x",
        "/.RustyFile_tmp_x",
    ] {
        assert_eq!(dav.put(name, "x").await, 403, "{name}");
        assert_eq!(dav.status("MKCOL", name).await, 403, "{name}");
        assert_eq!(dav.lock(name).await.0, 403, "{name}");
        assert_eq!(dav.transfer("MOVE", "/a.txt", name, true).await, 403);
    }
    if cfg!(windows) {
        for name in [
            "/CON",
            "/nul.txt",
            "/com1",
            "/a.txt::$DATA",
            "/a.txt.",
            "/a.txt%20",
        ] {
            let code = dav.put(name, "x").await;
            assert!(code == 403 || code == 400, "{name}: {code}");
        }
    }
    assert_eq!(dav.read("a.txt"), "a");
}

#[tokio::test]
async fn blocked_extensions_apply_to_names_and_trees() {
    let dav = Dav::new().await;
    dav.app.write_file("a.txt", b"a");
    dav.app.write_file("d/evil.php", b"x");
    assert_eq!(dav.put("/x.php", "x").await, 403);
    assert_eq!(dav.lock("/x.php").await.0, 403);
    for method in ["MOVE", "COPY"] {
        assert_eq!(dav.transfer(method, "/a.txt", "/a.php", true).await, 403);
        assert_eq!(dav.transfer(method, "/d", "/e", true).await, 403);
    }
    assert!(dav.exists("a.txt") && dav.exists("d/evil.php"));
    assert!(!dav.exists("x.php") && !dav.exists("e"));
}

#[cfg(unix)]
#[tokio::test]
async fn links_never_leave_the_root() {
    use std::os::unix::fs::symlink;
    let dav = Dav::new().await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), b"secret").unwrap();
    dav.app.write_file("real.txt", b"r");
    let root = dav.app.root_dir.path();
    symlink(outside.path(), root.join("out")).unwrap();
    symlink(outside.path().join("new"), root.join("dangling")).unwrap();
    symlink(root.join("real.txt"), root.join("alias")).unwrap();

    let (_, xml) = dav.propfind("/", "1").await;
    assert!(xml.contains("/dav/alias"));
    assert!(!xml.contains("/dav/out") && !xml.contains("dangling"));
    assert_eq!(dav.status("GET", "/out/secret").await, 403);
    assert_eq!(dav.put("/out/new", "x").await, 403);
    dav.lock("/dangling").await;
    dav.put("/dangling", "x").await;
    assert!(!outside.path().join("new").exists());
    assert_eq!(dav.status("DELETE", "/alias").await, 403);
    assert_eq!(dav.transfer("MOVE", "/alias", "/b", true).await, 403);
    assert_eq!(dav.transfer("COPY", "/real.txt", "/alias", true).await, 403);
    assert_eq!(dav.read("real.txt"), "r");
}

#[tokio::test]
async fn locks_guard_dav_writes() {
    let dav = Dav::new().await;
    assert_eq!(dav.status("MKCOL", "/d").await, 201);
    let (code, token) = dav.lock("/d/new.txt").await;
    assert_eq!(code, 201);
    assert!(token.starts_with("<opaquelocktoken:"), "{token}");
    assert_eq!(dav.read("d/new.txt"), "");
    assert_eq!(dav.lock("/d/new.txt").await.0, 423);
    assert_eq!(dav.lock("/d").await.0, 423);

    assert_eq!(dav.put("/d/new.txt", "x").await, 423);
    assert_eq!(dav.status("DELETE", "/d/new.txt").await, 423);
    let patch = dav
        .req("PROPPATCH", "/d/new.txt")
        .body(r#"<D:propertyupdate xmlns:D="DAV:"/>"#);
    assert_eq!(status(patch).await, 423);
    assert_eq!(dav.status("DELETE", "/d").await, 423);
    assert_eq!(dav.transfer("MOVE", "/d", "/e", true).await, 423);
    let (_, xml) = dav.propfind("/d/new.txt", "0").await;
    assert!(xml.contains(token.trim_matches(['<', '>'])), "{xml}");

    let held = format!("({token})");
    let put = dav.req("PUT", "/d/new.txt").header("If", &held).body("x");
    assert_eq!(status(put).await, 204);
    let tagged = format!("<{}> ({token})", dav.dest("/d/new.txt"));
    let put = dav.req("PUT", "/d/new.txt").header("If", tagged).body("y");
    assert_eq!(status(put).await, 204);
    for wrong in [
        "(<opaquelocktoken:00000000-0000-0000-0000-000000000000>)",
        "(<DAV:no-lock>)",
        "([\"stale\"])",
        "garbage",
    ] {
        let put = dav.req("PUT", "/d/new.txt").header("If", wrong).body("z");
        assert_eq!(status(put).await, 412, "{wrong}");
    }
    assert_eq!(dav.read("d/new.txt"), "y");

    let res = send(
        dav.req("LOCK", "/d/new.txt")
            .header("If", &held)
            .header("Timeout", "Second-4100000000"),
    )
    .await;
    assert_eq!(res.status(), 200);
    assert!(res.text().await.unwrap().contains("Second-3600"));

    let unlock = |t: &str| {
        dav.req("UNLOCK", "/d/new.txt")
            .header("Lock-Token", t.to_string())
    };
    assert_eq!(status(unlock("<opaquelocktoken:nope>")).await, 409);
    assert_eq!(dav.status("UNLOCK", "/d/new.txt").await, 400);
    assert_eq!(status(unlock(&token)).await, 204);
    assert_eq!(dav.put("/d/new.txt", "free").await, 204);
}

#[tokio::test]
async fn locks_expire_and_go_with_their_file() {
    let dav = Dav::new().await;
    let request = dav
        .req("LOCK", "/a")
        .header("Timeout", "Second-1")
        .body(LOCKINFO);
    assert_eq!(status(request).await, 201);
    assert_eq!(dav.put("/a", "x").await, 423);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    assert_eq!(dav.put("/a", "x").await, 204);

    let (_, token) = dav.lock("/a").await;
    let delete = dav.req("DELETE", "/a").header("If", format!("({token})"));
    assert_eq!(status(delete).await, 204);
    assert_eq!(dav.put("/a", "again").await, 201);

    let shared = LOCKINFO.replace("exclusive", "shared");
    assert_eq!(status(dav.req("LOCK", "/b").body(shared)).await, 501);
    assert!(!dav.exists("b"));
}

/// The request sequences real clients send when saving a new file.
#[tokio::test]
async fn client_sequences() {
    let dav = Dav::new().await;
    // Windows Explorer.
    assert_eq!(dav.status("OPTIONS", "/").await, 200);
    assert_eq!(dav.propfind("/win.txt", "0").await.0, 404);
    assert_eq!(dav.put("/win.txt", "").await, 201);
    let (code, token) = dav.lock("/win.txt").await;
    assert_eq!(code, 200);
    let held = format!("({token})");
    let patch = dav.req("PROPPATCH", "/win.txt").header("If", &held).body(
        r#"<D:propertyupdate xmlns:D="DAV:"><D:set><D:prop><D:x/></D:prop></D:set></D:propertyupdate>"#,
    );
    assert_eq!(status(patch).await, 207);
    let put = dav.req("PUT", "/win.txt").header("If", &held).body("data");
    assert_eq!(status(put).await, 204);
    let unlock = dav.req("UNLOCK", "/win.txt").header("Lock-Token", &token);
    assert_eq!(status(unlock).await, 204);

    // macOS Finder: chunked body with the length declared separately.
    let (code, token) = dav.lock("/mac.txt").await;
    assert_eq!(code, 201);
    let body = reqwest::Body::wrap_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(
        "data",
    )]));
    let put = dav
        .req("PUT", "/mac.txt")
        .header("If", format!("({token})"))
        .header("X-Expected-Entity-Length", "4")
        .body(body);
    assert_eq!(status(put).await, 204);
    let unlock = dav.req("UNLOCK", "/mac.txt").header("Lock-Token", &token);
    assert_eq!(status(unlock).await, 204);

    // rclone.
    assert_eq!(dav.propfind("/", "1").await.0, 207);
    assert_eq!(dav.status("MKCOL", "/rc/").await, 201);
    assert_eq!(dav.put("/rc/r.txt", "data").await, 201);
    assert_eq!(dav.propfind("/rc/r.txt", "0").await.0, 207);
    assert_eq!(
        dav.transfer("MOVE", "/rc/r.txt", "/rc/s.txt", true).await,
        201
    );
    for name in ["win.txt", "mac.txt", "rc/s.txt"] {
        assert_eq!(dav.read(name), "data", "{name}");
    }
}

/// Junctions need no privilege, unlike symlinks.
#[cfg(windows)]
#[tokio::test]
async fn junctions_never_leave_the_root() {
    let dav = Dav::new().await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), b"secret").unwrap();
    let link = dav.app.root_dir.path().join("out");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&link, &outside.path().to_path_buf()])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    dav.app.write_file("a.txt", b"a");

    let (_, xml) = dav.propfind("/", "1").await;
    assert!(!xml.contains("/dav/out"), "{xml}");
    for method in ["GET", "DELETE"] {
        assert_eq!(dav.status(method, "/out/secret").await, 403, "{method}");
    }
    assert_eq!(dav.put("/out/new", "x").await, 403);
    assert_eq!(dav.transfer("MOVE", "/a.txt", "/out/a", true).await, 403);
    assert_eq!(dav.status("DELETE", "/out").await, 403);
    assert!(outside.path().join("secret").exists());
    assert!(!outside.path().join("new").exists());
}

#[tokio::test]
async fn propfind_output_is_bounded() {
    let dav = Dav::new().await;
    let include = format!(
        "<D:propfind xmlns:D=\"DAV:\"><D:allprop/><D:include>{}</D:include></D:propfind>",
        "<D:p/>".repeat(65)
    );
    let request = dav.req("PROPFIND", "/").header("Depth", "0").body(include);
    assert_eq!(status(request).await, 413);

    // Every property asked for is repeated for every entry.
    for n in 0..5000 {
        dav.app.write_file(&format!("many/{n}"), b"");
    }
    let props: String = (0..64)
        .map(|n| format!("<x:{}{n}/>", "p".repeat(240)))
        .collect();
    let body = format!(
        "<D:propfind xmlns:D=\"DAV:\" xmlns:x=\"{}\"><D:prop>{props}</D:prop></D:propfind>",
        "n".repeat(250)
    );
    let request = dav.req("PROPFIND", "/many").header("Depth", "1").body(body);
    assert_eq!(status(request).await, 507);
    assert_eq!(dav.propfind("/many", "1").await.0, 207);
}

#[tokio::test]
async fn lock_owners_are_bounded() {
    let dav = Dav::new().await;
    for owner in ["o".repeat(1025), "&amp;".repeat(300)] {
        let body = LOCKINFO.replace("<D:href>me</D:href>", &owner);
        assert_eq!(status(dav.req("LOCK", "/a").body(body)).await, 413);
        assert!(!dav.exists("a"));
    }
    let body = LOCKINFO.replace("me", &"o".repeat(900));
    assert_eq!(status(dav.req("LOCK", "/a").body(body)).await, 201);
}

/// A lock granted while a COPY is staging would not stop it from publishing.
#[tokio::test]
async fn copy_and_locks_do_not_interleave() {
    const SIZE: u64 = 256 * 1024 * 1024;
    let dav = Dav::new().await;
    let root = dav.app.root_dir.path().to_path_buf();
    std::fs::File::create(root.join("big"))
        .unwrap()
        .set_len(SIZE)
        .unwrap();
    dav.app.write_file("old", b"old");
    dav.app.write_file("tree/keep", b"");
    std::fs::hard_link(root.join("big"), root.join("tree/big")).unwrap();

    for (from, to, result, size) in [
        ("/big", "/old", 204, "old"),
        ("/big", "/new", 201, "new"),
        ("/tree", "/copy", 201, "copy/big"),
    ] {
        let copy = dav.req("COPY", from).header("Destination", dav.dest(to));
        let copy = tokio::spawn(status(copy));
        while !std::fs::read_dir(&root).unwrap().any(|e| {
            let name = e.unwrap().file_name();
            name.to_string_lossy().starts_with(".rustyfile_tmp_")
        }) {
            assert!(!copy.is_finished(), "{to}: copy was never seen staging");
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        let (code, _) = dav.lock(to).await;
        // Granted only once the copy is in place.
        let published = std::fs::metadata(root.join(size)).map(|m| m.len()).ok();
        assert_eq!(published, Some(SIZE), "{to}: locked before publish");
        assert_eq!(code, 200, "{to}");
        assert_eq!(copy.await.unwrap(), result, "{to}");
    }
}
