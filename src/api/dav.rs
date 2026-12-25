//! WebDAV (RFC 4918, classes 1 and 2) at `/dav`.
//!
//! The router is merged outside the CORS, compression, timeout and origin
//! layers, so this module enforces everything itself, in this order for every
//! method: transport (no credentials over plain HTTP), no browser requests,
//! then an API token as the Basic password.
//!
//! Writes go through the same services as the REST API, so versions, trash,
//! the change journal, the search index and favorites stay correct.

mod locks;
mod xml;

use std::fmt::Write;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use base64::Engine;
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

use crate::api::middleware::auth::{authenticate_api_token, require_fresh_principal, Principal};
use crate::api::{download, extract_client_ip, files, parse_trusted_proxies};
use crate::db::token_repo;
use crate::error::AppError;
use crate::services::access::{self, Caller, ClientKind, Scope};
use crate::services::activity::{self, Action};
use crate::services::{file_ops, ops};
use crate::state::{new_rate_limiter, AppState, IpRateLimiter};

use locks::{Change, Lock, Locks, Test, MAX_TIMEOUT_SECS};
use xml::{escape, Element};

const ALLOW: &str =
    "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, MKCOL, COPY, MOVE, LOCK, UNLOCK";
/// Largest XML request body.
const XML_LIMIT_BYTES: usize = 64 * 1024;
/// How long a whole XML body may take to arrive.
const XML_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest silence inside an upload.
const UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Folders larger than this are refused, never cut short: a sync client would
/// take the missing files for deleted ones.
const MAX_CHILDREN: usize = 100_000;
/// Properties one PROPFIND may name. Each is repeated for every entry.
const MAX_PROPS: usize = 64;
/// Largest PROPFIND response; above what `MAX_CHILDREN` ordinary entries need.
const MAX_PROPFIND_BYTES: usize = 128 * 1024 * 1024;
/// Longest escaped lock owner. It is repeated for every entry the lock covers.
const MAX_OWNER_BYTES: usize = 1024;
/// Failed sign-ins per IP and minute before the answer becomes 429.
const AUTH_FAILURES_PER_MINUTE: u32 = 20;

const ALL_PROPS: [&str; 11] = [
    "resourcetype",
    "displayname",
    "getcontentlength",
    "getcontenttype",
    "getetag",
    "getlastmodified",
    "creationdate",
    "supportedlock",
    "lockdiscovery",
    "quota-available-bytes",
    "quota-used-bytes",
];

/// A failed request: a status of its own, or an error of the shared services.
#[derive(Debug)]
enum Fail {
    Status(StatusCode),
    App(AppError),
}

impl From<StatusCode> for Fail {
    fn from(status: StatusCode) -> Self {
        Self::Status(status)
    }
}

impl From<AppError> for Fail {
    fn from(error: AppError) -> Self {
        Self::App(error)
    }
}

impl From<std::io::Error> for Fail {
    fn from(error: std::io::Error) -> Self {
        // ENOSPC, or ERROR_HANDLE_DISK_FULL / ERROR_DISK_FULL on Windows.
        let full: &[i32] = if cfg!(windows) { &[39, 112] } else { &[28] };
        if error
            .raw_os_error()
            .is_some_and(|code| full.contains(&code))
        {
            return Self::Status(StatusCode::INSUFFICIENT_STORAGE);
        }
        Self::App(AppError::Io(error))
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Status(status) => status.into_response(),
            Self::App(error) => error.into_response(),
        }
    }
}

type Reply = Result<Response, Fail>;

struct Dav {
    state: AppState,
    locks: Locks,
    failures: Arc<IpRateLimiter>,
    /// Held while a request checks and changes the tree, so that conditions
    /// and locks still hold when the change is made.
    writes: tokio::sync::Mutex<()>,
}

/// One authenticated request.
struct Ctx {
    dav: Arc<Dav>,
    principal: Principal,
    caller: Caller,
    parts: Parts,
    /// Decoded path below `/dav`.
    segments: Vec<String>,
}

/// What a request path points at.
struct Item {
    /// Root-relative, spelled as on disk where it exists.
    rel: String,
    path: PathBuf,
    meta: Option<std::fs::Metadata>,
    /// The named entry is itself a link.
    link: bool,
}

impl Item {
    fn is_dir(&self) -> bool {
        self.meta.as_ref().is_some_and(std::fs::Metadata::is_dir)
    }

    fn name(&self) -> &str {
        self.path.file_name().and_then(|n| n.to_str()).unwrap_or("")
    }
}

/// The `/dav` routes, complete with their own state.
pub(crate) fn routes(state: AppState) -> Router {
    let failures = NonZeroU32::new(AUTH_FAILURES_PER_MINUTE).expect("non-zero");
    let dav = Arc::new(Dav {
        state,
        locks: Locks::default(),
        failures: new_rate_limiter(failures, 60),
        writes: tokio::sync::Mutex::new(()),
    });
    let handler = move |ConnectInfo(peer): ConnectInfo<SocketAddr>, request: Request| {
        let dav = dav.clone();
        async move {
            let mut response = handle(dav, peer, request)
                .await
                .unwrap_or_else(IntoResponse::into_response);
            response
                .headers_mut()
                .entry(header::CACHE_CONTROL)
                .or_insert(HeaderValue::from_static("no-store"));
            response
        }
    };
    Router::new()
        .route("/dav", any(handler.clone()))
        .route("/dav/", any(handler.clone()))
        .route("/dav/{*path}", any(handler))
}

async fn handle(dav: Arc<Dav>, peer: SocketAddr, request: Request) -> Reply {
    let (parts, body) = request.into_parts();
    let config = &dav.state.config;

    // Refused before the credentials are even read.
    if !config.dav_allow_insecure && !is_secure(&parts, peer, &config.trusted_proxies) {
        return Ok((
            StatusCode::FORBIDDEN,
            "WebDAV needs HTTPS. See dav_allow_insecure.",
        )
            .into_response());
    }
    // Browsers replay cached Basic credentials for other sites; native clients
    // send neither header.
    let foreign = matches!(
        header_str(&parts.headers, "sec-fetch-site"),
        Some("cross-site" | "same-site")
    );
    if foreign || parts.headers.contains_key(header::ORIGIN) {
        return Err(StatusCode::FORBIDDEN.into());
    }
    let Some((principal, caller)) = authenticate(&dav, &parts.headers).await? else {
        return Ok(challenge(&dav, &parts.headers, peer));
    };

    let segments = segments(parts.uri.path())?;
    let ctx = Arc::new(Ctx {
        dav,
        principal,
        caller,
        parts,
        segments,
    });
    match ctx.parts.method.as_str() {
        "OPTIONS" => Ok((
            [
                ("dav", "1, 2"),
                ("allow", ALLOW),
                ("ms-author-via", "DAV"),
                ("content-length", "0"),
            ],
            Body::empty(),
        )
            .into_response()),
        "PROPFIND" => propfind(&ctx, body).await,
        "GET" | "HEAD" => get(&ctx).await,
        "PUT" => put(ctx, body).await,
        "PROPPATCH" => {
            let body = read_xml_body(body).await?;
            let update = xml::parse(&body)?;
            detached(proppatch(ctx, update)).await
        }
        "MKCOL" => {
            require_empty(body).await?;
            detached(mkcol(ctx)).await
        }
        "DELETE" => detached(delete(ctx)).await,
        "MOVE" => detached(transfer(ctx, true)).await,
        "COPY" => detached(transfer(ctx, false)).await,
        "LOCK" => {
            let body = read_xml_body(body).await?;
            let info = if body.is_empty() {
                None
            } else {
                Some(xml::parse(&body)?)
            };
            detached(lock(ctx, info)).await
        }
        "UNLOCK" => unlock(&ctx).await,
        _ => Ok((StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, ALLOW)]).into_response()),
    }
}

/// Runs a mutation to its end even if the client goes away, so that a file
/// change and its bookkeeping are never split.
async fn detached(work: impl Future<Output = Reply> + Send + 'static) -> Reply {
    tokio::spawn(work)
        .await
        .map_err(|e| AppError::Internal(format!("WebDAV task failed: {e}")))?
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The authority the client addressed.
fn host_of(parts: &Parts) -> Option<&str> {
    parts
        .uri
        .authority()
        .map(|a| a.as_str())
        .or_else(|| header_str(&parts.headers, "host"))
}

/// Without a default port, for comparison.
fn normalized_authority(authority: &str) -> String {
    let lower = authority.to_ascii_lowercase();
    lower
        .strip_suffix(":443")
        .or_else(|| lower.strip_suffix(":80"))
        .unwrap_or(&lower)
        .to_string()
}

fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether the credentials did not cross a network in the clear: a trusted
/// proxy says the client used TLS, or the client is on this machine.
fn is_secure(parts: &Parts, peer: SocketAddr, trusted_proxies: &str) -> bool {
    let peer = peer.ip().to_canonical();
    let headers = &parts.headers;
    let trusted = parse_trusted_proxies(trusted_proxies)
        .iter()
        .any(|ip| ip.to_canonical() == peer);
    if trusted {
        let proto = headers
            .get_all("x-forwarded-proto")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next());
        if let Some(proto) = proto {
            return proto.trim().eq_ignore_ascii_case("https");
        }
    }
    // A forwarding header, or a public host name, means a proxy is in front.
    let forwarded = [
        "forwarded",
        "via",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
    ]
    .iter()
    .any(|name| headers.contains_key(*name));
    peer.is_loopback() && !forwarded && host_of(parts).is_some_and(is_loopback_host)
}

/// The principal of a valid API token sent as the Basic password. Account
/// passwords, session tokens and cookies are never accepted.
async fn authenticate(dav: &Dav, headers: &HeaderMap) -> Result<Option<(Principal, Caller)>, Fail> {
    let Some(token) = basic_password(headers) else {
        return Ok(None);
    };
    if !token.starts_with(token_repo::TOKEN_PREFIX) {
        return Ok(None);
    }
    match authenticate_api_token(&dav.state, &token).await {
        Ok((user, principal)) => {
            let caller = Caller::new(&dav.state, &user, ClientKind::WebDav);
            Ok(Some((principal, caller)))
        }
        Err(AppError::Unauthorized(_)) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn basic_password(headers: &HeaderMap) -> Option<String> {
    let value = header_str(headers, "authorization")?;
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    Some(decoded.split_once(':')?.1.to_string())
}

/// 401, or 429 once this IP has sent too many bad credentials. A request
/// without any is how clients start, and does not count.
fn challenge(dav: &Dav, headers: &HeaderMap, peer: SocketAddr) -> Response {
    if headers.contains_key(header::AUTHORIZATION) {
        let ip = extract_client_ip(headers, Some(peer), &dav.state.config.trusted_proxies);
        if dav.failures.len() > 10_000 {
            dav.failures.retain_recent();
        }
        if dav.failures.check_key(&ip).is_err() {
            tracing::warn!(client_ip = %ip, "Too many failed WebDAV sign-ins");
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Basic realm=\"RustyDrive\"")],
    )
        .into_response()
}

// ── Paths ────────────────────────────────────────────────────────────────────

/// Decodes one path segment, once. Anything that could name something other
/// than a plain child is refused, not repaired: repairing it would act on a
/// different file than the one named.
fn decode_segment(raw: &str) -> Result<String, StatusCode> {
    const BAD: StatusCode = StatusCode::BAD_REQUEST;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut input = raw.bytes();
    while let Some(byte) = input.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let mut hex = || input.next().and_then(|b| char::from(b).to_digit(16));
        let (Some(high), Some(low)) = (hex(), hex()) else {
            return Err(BAD);
        };
        bytes.push((high * 16 + low) as u8);
    }
    let name = String::from_utf8(bytes).map_err(|_| BAD)?;
    if name == "."
        || name == ".."
        || name.contains(|c: char| c == '/' || c == '\\' || c.is_control())
    {
        return Err(BAD);
    }
    Ok(name)
}

/// The decoded segments of a URL path under `/dav`. 502 for any other path.
fn segments(url_path: &str) -> Result<Vec<String>, StatusCode> {
    let below = url_path
        .strip_prefix("/dav")
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .ok_or(StatusCode::BAD_GATEWAY)?;
    below
        .split('/')
        .filter(|s| !s.is_empty())
        .map(decode_segment)
        .collect()
}

/// The segments of a `Destination` or `If` URL, which must be on this server.
fn url_segments(parts: &Parts, url: &str) -> Result<Vec<String>, StatusCode> {
    let path = if url.starts_with('/') {
        url
    } else {
        let rest = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .ok_or(StatusCode::BAD_GATEWAY)?;
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let here = host_of(parts).map(normalized_authority);
        if here != Some(normalized_authority(authority)) {
            return Err(StatusCode::BAD_GATEWAY);
        }
        path
    };
    if path.contains(['?', '#']) {
        return Err(StatusCode::BAD_REQUEST);
    }
    segments(path)
}

/// Windows opens these as devices whatever folder they are named in.
fn is_device_name(name: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    let number = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    number.is_some_and(|n| {
        let mut chars = n.chars();
        matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
    })
}

/// Names that are never listed, read or written.
fn is_hidden_name(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with(".rustyfile_") || is_device_name(name)
}

/// Metadata files macOS scatters; not worth a version or a place in the trash.
fn is_litter(name: &str) -> bool {
    name == ".DS_Store" || name.starts_with("._")
}

async fn resolve(state: &AppState, caller: &Caller, segments: &[String]) -> Result<Item, Fail> {
    let hidden = StatusCode::FORBIDDEN;
    if segments.iter().any(|s| is_hidden_name(s)) {
        return Err(hidden.into());
    }
    let root = &*state.canonical_root;
    let requested = segments.join("/");
    // Something like `C:` would replace the root instead of extending it.
    if Path::new(&requested)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    let access::Resolved { path, rel } = caller.scope.resolve(root, &requested)?;
    // Again after resolving: a link or a short name can lead to such a name.
    let seen = caller.scope.virtual_path(&rel).unwrap_or_default();
    if seen.split('/').any(is_hidden_name) {
        return Err(hidden.into());
    }
    let named = root.join(caller.scope.physical(&requested)?);
    let link = tokio::fs::symlink_metadata(&named)
        .await
        .is_ok_and(|m| m.file_type().is_symlink());
    let meta = tokio::fs::metadata(&path).await.ok();
    Ok(Item {
        rel,
        path,
        meta,
        link,
    })
}

/// 409 unless the folder that would hold `item` exists.
async fn require_parent(item: &Item) -> Result<(), Fail> {
    let parent = item.path.parent().ok_or(StatusCode::CONFLICT)?;
    if tokio::fs::metadata(parent).await.is_ok_and(|m| m.is_dir()) {
        Ok(())
    } else {
        Err(StatusCode::CONFLICT.into())
    }
}

fn require_allowed_name(state: &AppState, name: &str) -> Result<(), Fail> {
    file_ops::check_blocked_extension(name, &state.blocked_extensions)
        .map_err(|_| StatusCode::FORBIDDEN.into())
}

impl Ctx {
    async fn item(&self) -> Result<Item, Fail> {
        resolve(&self.dav.state, &self.caller, &self.segments).await
    }

    fn header(&self, name: &str) -> Option<&str> {
        header_str(&self.parts.headers, name)
    }

    async fn still_authorized(&self) -> Result<(), Fail> {
        require_fresh_principal(&self.dav.state, &self.principal).await?;
        Ok(())
    }

    /// Evaluates the `If` header (412 if false) and returns the lock tokens it
    /// submits.
    async fn submitted_tokens(&self, target: &Item) -> Result<Vec<String>, Fail> {
        let Some(value) = self.parts.headers.get("if") else {
            return Ok(Vec::new());
        };
        let lists = value
            .to_str()
            .ok()
            .and_then(locks::parse_if)
            .ok_or(StatusCode::PRECONDITION_FAILED)?;
        let mut matched = false;
        let mut tokens = Vec::new();
        for list in &lists {
            let tagged = match &list.resource {
                None => None,
                Some(url) => match url_segments(&self.parts, url) {
                    Ok(segments) => resolve(&self.dav.state, &self.caller, &segments).await.ok(),
                    Err(_) => None,
                },
            };
            let item = match &list.resource {
                None => Some(target),
                Some(_) => tagged.as_ref(),
            };
            let holds = item.is_some_and(|item| {
                let covering = self.dav.locks.covering(&item.rel);
                let etag = item.meta.as_ref().map(file_ops::etag);
                list.tests.iter().all(|(negated, test)| {
                    let passed = match test {
                        Test::Token(token) => covering
                            .iter()
                            .any(|l| l.user_id == self.caller.user_id && &l.token == token),
                        Test::Etag(wanted) => etag.as_ref() == Some(wanted),
                    };
                    passed != *negated
                })
            });
            matched |= holds;
            tokens.extend(list.tests.iter().filter_map(|test| match test {
                (false, Test::Token(token)) => Some(token.clone()),
                _ => None,
            }));
        }
        if !matched {
            return Err(StatusCode::PRECONDITION_FAILED.into());
        }
        Ok(self.dav.locks.owned(tokens, self.caller.user_id))
    }

    /// `If`, then `If-Match` / `If-None-Match`, then the locks in the way.
    async fn check(&self, item: &Item, changes: &[Change<'_>]) -> Result<(), Fail> {
        let tokens = self.submitted_tokens(item).await?;
        files::check_preconditions(&self.parts.headers, item.meta.as_ref())?;
        self.dav.locks.check(changes, &tokens)?;
        Ok(())
    }
}

// ── Reading ──────────────────────────────────────────────────────────────────

async fn get(ctx: &Ctx) -> Reply {
    let item = ctx.item().await?;
    let meta = item.meta.ok_or(StatusCode::NOT_FOUND)?;
    if meta.is_dir() {
        return if ctx.parts.method == "HEAD" {
            Ok(StatusCode::OK.into_response())
        } else {
            Ok((StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, ALLOW)]).into_response())
        };
    }
    let mut headers = ctx.parts.headers.clone();
    // A range of a file that has changed since would splice two versions.
    if let Some(if_range) = headers.get(header::IF_RANGE) {
        let modified = meta.modified().map(http_date).unwrap_or_default();
        if if_range.as_bytes() != file_ops::etag(&meta).as_bytes()
            && if_range.as_bytes() != modified.as_bytes()
        {
            headers.remove(header::RANGE);
        }
    }
    let mut response = download::stream_file_response(item.path, &headers, false).await?;
    // A stored page must never run on the app's origin.
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    Ok(response)
}

fn http_date(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(time)
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

async fn read_xml_body(body: Body) -> Result<Vec<u8>, Fail> {
    let read = async {
        let mut stream = body.into_data_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| StatusCode::BAD_REQUEST)?;
            if bytes.len() + chunk.len() > XML_LIMIT_BYTES {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    tokio::time::timeout(XML_TIMEOUT, read)
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(Fail::from)
}

/// 415 if there is any body at all.
async fn require_empty(body: Body) -> Result<(), Fail> {
    match read_xml_body(body).await {
        Ok(bytes) if bytes.is_empty() => Ok(()),
        _ => Err(StatusCode::UNSUPPORTED_MEDIA_TYPE.into()),
    }
}

/// What a PROPFIND asks for.
enum Wanted {
    Values(Vec<(String, String)>),
    Names,
}

fn wanted(body: &[u8]) -> Result<Wanted, Fail> {
    let all = || ALL_PROPS.map(|n| ("DAV:".to_string(), n.to_string()));
    if body.is_empty() {
        return Ok(Wanted::Values(all().into()));
    }
    let root = xml::parse(body)?;
    if !root.is_dav("propfind") {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    if root.child("propname").is_some() {
        return Ok(Wanted::Names);
    }
    let named = |element: Option<&Element>| -> Vec<(String, String)> {
        element
            .map(|e| {
                e.children
                    .iter()
                    .map(|c| (c.ns.clone(), c.name.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    if root.child("allprop").is_some() {
        let include = root.child("include");
        if include.is_some_and(|i| i.children.len() > MAX_PROPS) {
            return Err(StatusCode::PAYLOAD_TOO_LARGE.into());
        }
        let mut props: Vec<_> = all().into();
        for extra in named(include) {
            if !props.contains(&extra) {
                props.push(extra);
            }
        }
        return Ok(Wanted::Values(props));
    }
    match root.child("prop") {
        Some(prop) if prop.children.len() > MAX_PROPS => Err(StatusCode::PAYLOAD_TOO_LARGE.into()),
        Some(prop) => Ok(Wanted::Values(named(Some(prop)))),
        None => Err(StatusCode::BAD_REQUEST.into()),
    }
}

/// The entries of `folder` a client may see, with the metadata of what they
/// point at. Links leading out of the root, or nowhere, are left out.
fn list(
    root: &Path,
    folder: &Path,
    scope: &Scope,
) -> Result<Vec<(String, std::fs::Metadata)>, Fail> {
    let mut entries = Vec::new();
    // The shared folder appears at the top of the user's own folder.
    let at_home =
        file_ops::relative_path_string(folder.strip_prefix(root).unwrap_or(folder)) == scope.home();
    if at_home {
        if let Ok(meta) = std::fs::metadata(root.join(access::SHARED_DIR)) {
            entries.push((scope.shared_name().to_string(), meta));
        }
    }
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        // Names no request could address.
        if is_hidden_name(&name) || name.contains(|c: char| c == '\\' || c.is_control()) {
            continue;
        }
        if at_home && name.eq_ignore_ascii_case(scope.shared_name()) {
            continue;
        }
        // Gone again, or unreadable.
        let Ok(mut meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            let Ok(target) = entry.path().canonicalize() else {
                continue;
            };
            let below = target.strip_prefix(root);
            if !below.is_ok_and(|rel| scope.can_access(&file_ops::relative_path_string(rel))) {
                continue;
            }
            let Ok(followed) = std::fs::metadata(&target) else {
                continue;
            };
            meta = followed;
        }
        if entries.len() >= MAX_CHILDREN {
            return Err(StatusCode::INSUFFICIENT_STORAGE.into());
        }
        entries.push((name, meta));
    }
    Ok(entries)
}

fn encode_segment(out: &mut String, segment: &str) {
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

fn href<'a>(segments: impl Iterator<Item = &'a str>, is_dir: bool) -> String {
    let mut out = String::from("/dav");
    for segment in segments {
        out.push('/');
        encode_segment(&mut out, segment);
    }
    if is_dir {
        out.push('/');
    }
    out
}

/// An empty element named by the client, in its namespace.
fn empty_element(ns: &str, name: &str) -> String {
    match ns {
        "DAV:" => format!("<D:{name}/>"),
        "" => format!("<{name} xmlns=\"\"/>"),
        _ => format!("<x:{name} xmlns:x=\"{}\"/>", escape(ns)),
    }
}

/// A lock as `viewer` may see it: only its holder is told the token.
fn active_lock(lock: &Lock, viewer: &Caller) -> String {
    let token = if lock.user_id == viewer.user_id {
        format!("<D:locktoken><D:href>{}</D:href></D:locktoken>", lock.token)
    } else {
        String::new()
    };
    let root = viewer.scope.virtual_path(&lock.path).unwrap_or_default();
    format!(
        "<D:activelock><D:locktype><D:write/></D:locktype>\
         <D:lockscope><D:exclusive/></D:lockscope><D:depth>{}</D:depth>\
         <D:owner>{}</D:owner><D:timeout>Second-{}</D:timeout>\
         {}\
         <D:lockroot><D:href>{}</D:href></D:lockroot></D:activelock>",
        if lock.deep { "infinity" } else { "0" },
        lock.owner,
        lock.timeout.as_secs(),
        token,
        href(root.split('/').filter(|s| !s.is_empty()), false),
    )
}

struct Resource<'a> {
    href: String,
    name: &'a str,
    rel: String,
    meta: &'a std::fs::Metadata,
}

impl Resource<'_> {
    /// The content of a `DAV:` property, or `None` if it has no such property.
    fn property(&self, name: &str, ctx: &Ctx, quota: Option<(u64, u64)>) -> Option<String> {
        let meta = self.meta;
        let file = !meta.is_dir();
        Some(match name {
            "resourcetype" if file => String::new(),
            "resourcetype" => "<D:collection/>".into(),
            "displayname" => escape(self.name),
            "getcontentlength" if file => meta.len().to_string(),
            "getcontenttype" if file => escape(
                mime_guess::from_path(self.name)
                    .first_or_octet_stream()
                    .essence_str(),
            ),
            "getetag" if file => escape(&file_ops::etag(meta)),
            "getlastmodified" => http_date(meta.modified().ok()?),
            "creationdate" => chrono::DateTime::<chrono::Utc>::from(
                meta.created().or_else(|_| meta.modified()).ok()?,
            )
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "supportedlock" => "<D:lockentry><D:lockscope><D:exclusive/></D:lockscope>\
                 <D:locktype><D:write/></D:locktype></D:lockentry>"
                .into(),
            "lockdiscovery" => ctx
                .dav
                .locks
                .covering(&self.rel)
                .iter()
                .map(|lock| active_lock(lock, &ctx.caller))
                .collect(),
            "quota-available-bytes" if !file => quota?.0.to_string(),
            "quota-used-bytes" if !file => quota?.1.to_string(),
            _ => return None,
        })
    }

    fn write(&self, out: &mut String, wanted: &Wanted, ctx: &Ctx, quota: Option<(u64, u64)>) {
        let mut found = String::new();
        let mut missing = String::new();
        match wanted {
            Wanted::Names => {
                for name in ALL_PROPS {
                    if self.property(name, ctx, quota).is_some() {
                        found.push_str(&empty_element("DAV:", name));
                    }
                }
            }
            Wanted::Values(props) => {
                for (ns, name) in props {
                    let value = (ns == "DAV:")
                        .then(|| self.property(name, ctx, quota))
                        .flatten();
                    match value {
                        Some(value) => {
                            let _ = write!(found, "<D:{name}>{value}</D:{name}>");
                        }
                        None => missing.push_str(&empty_element(ns, name)),
                    }
                }
            }
        }
        out.push_str("<D:response><D:href>");
        out.push_str(&self.href);
        out.push_str("</D:href>");
        for (props, status) in [(found, "200 OK"), (missing, "404 Not Found")] {
            if !props.is_empty() {
                out.push_str(&propstat(&props, status));
            }
        }
        out.push_str("</D:response>");
    }
}

fn propstat(props: &str, status: &str) -> String {
    format!(
        "<D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 {status}</D:status></D:propstat>"
    )
}

fn xml_response(status: StatusCode, root: &str, content: &str) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:{root} xmlns:D=\"DAV:\">{content}</D:{root}>"
    );
    (
        status,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        body,
    )
        .into_response()
}

async fn propfind(ctx: &Ctx, body: Body) -> Reply {
    let body = read_xml_body(body).await?;
    let wanted = wanted(&body)?;
    let deep = match ctx.header("depth") {
        Some("0") => false,
        Some("1") => true,
        _ => {
            return Ok(xml_response(
                StatusCode::FORBIDDEN,
                "error",
                "<D:propfind-finite-depth/>",
            ))
        }
    };
    let item = ctx.item().await?;
    let meta = item.meta.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    let dav = &*ctx.dav;
    let space = if meta.is_dir() {
        &item.path
    } else {
        &*dav.state.canonical_root
    };
    let mut quota = match (fs4::available_space(space), fs4::total_space(space)) {
        (Ok(free), Ok(total)) => Some((free, total.saturating_sub(free))),
        _ => None,
    };
    // A user with a quota sees their own limit, not the size of the disk.
    if meta.is_dir() {
        let root = &dav.state.canonical_root;
        if let Some(left) = ctx.caller.quota_left(root, &item.rel).await? {
            let limit = ctx.caller.quota_bytes.unwrap_or(left);
            quota = Some((left, limit.saturating_sub(left)));
        }
    }
    let children = if deep && meta.is_dir() {
        let (root, folder) = (dav.state.canonical_root.clone(), item.path.clone());
        let scope = ctx.caller.scope.clone();
        tokio::task::spawn_blocking(move || list(&root, &folder, &scope))
            .await
            .map_err(|e| AppError::Internal(format!("listing task failed: {e}")))??
    } else {
        Vec::new()
    };

    let requested = ctx.segments.iter().map(String::as_str);
    let mut out = String::new();
    Resource {
        href: href(requested.clone(), meta.is_dir()),
        name: ctx.segments.last().map_or("", String::as_str),
        rel: item.rel.clone(),
        meta,
    }
    .write(&mut out, &wanted, ctx, quota);
    for (name, meta) in &children {
        let rel = if item.rel == ctx.caller.scope.home() && name == ctx.caller.scope.shared_name() {
            access::SHARED_DIR.to_string()
        } else if item.rel.is_empty() {
            name.clone()
        } else {
            format!("{}/{name}", item.rel)
        };
        Resource {
            href: href(
                requested.clone().chain(std::iter::once(name.as_str())),
                meta.is_dir(),
            ),
            name,
            rel,
            meta,
        }
        .write(&mut out, &wanted, ctx, quota);
        // Refused, not cut short, like a folder with too many entries.
        if out.len() > MAX_PROPFIND_BYTES {
            return Err(StatusCode::INSUFFICIENT_STORAGE.into());
        }
    }
    Ok(xml_response(StatusCode::MULTI_STATUS, "multistatus", &out))
}

/// Reports success and stores nothing: Windows fails a copy otherwise.
async fn proppatch(ctx: Arc<Ctx>, update: Element) -> Reply {
    if !update.is_dav("propertyupdate") {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    let _writes = ctx.dav.writes.lock().await;
    ctx.still_authorized().await?;
    let item = ctx.item().await?;
    let meta = item.meta.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    ctx.check(&item, &[Change::Item(&item.rel)]).await?;

    let props: String = update
        .children
        .iter()
        .filter(|c| c.is_dav("set") || c.is_dav("remove"))
        .filter_map(|c| c.child("prop"))
        .flat_map(|prop| &prop.children)
        .map(|p| empty_element(&p.ns, &p.name))
        .collect();
    let out = format!(
        "<D:response><D:href>{}</D:href>{}</D:response>",
        href(ctx.segments.iter().map(String::as_str), meta.is_dir()),
        propstat(&props, "200 OK"),
    );
    Ok(xml_response(StatusCode::MULTI_STATUS, "multistatus", &out))
}

// ── Writing ──────────────────────────────────────────────────────────────────

/// Removes the staged upload unless it was moved into place, also when the
/// request is dropped halfway.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %self.0.display(), "Failed to remove a partial upload: {e}");
            }
        }
    }
}

/// Everything that must hold to write a file at the request path.
async fn put_target(ctx: &Ctx) -> Result<Item, Fail> {
    let item = ctx.item().await?;
    // Writing would replace a link that leads nowhere.
    if item.link && item.meta.is_none() {
        return Err(StatusCode::FORBIDDEN.into());
    }
    if ctx.caller.scope.is_area_root(&item.rel) || item.is_dir() {
        return Err(StatusCode::METHOD_NOT_ALLOWED.into());
    }
    require_parent(&item).await?;
    require_allowed_name(&ctx.dav.state, item.name())?;
    let mut changes = vec![Change::Item(&item.rel)];
    if item.meta.is_none() {
        changes.push(Change::Member(&item.rel));
    }
    ctx.check(&item, &changes).await?;
    Ok(item)
}

async fn put(ctx: Arc<Ctx>, body: Body) -> Reply {
    // A partial PUT stored as a whole file would truncate it.
    if ctx.parts.headers.contains_key(header::CONTENT_RANGE) {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    let mut declared = Vec::new();
    for name in ["content-length", "x-expected-entity-length"] {
        if let Some(value) = ctx.parts.headers.get(name) {
            let length = value
                .to_str()
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok());
            declared.push(length.ok_or(StatusCode::BAD_REQUEST)?);
        }
    }
    let limit = match ctx.dav.state.config.max_file_bytes {
        0 => u64::MAX,
        limit => limit,
    };
    if declared.iter().any(|length| *length > limit) {
        return Err(StatusCode::PAYLOAD_TOO_LARGE.into());
    }

    let target = put_target(&ctx).await?;
    // Stop at the quota instead of filling the disk first.
    let replaced = target.meta.as_ref().map_or(0, |m| m.len());
    let allowance = ctx
        .caller
        .quota_left(&ctx.dav.state.canonical_root, &target.rel)
        .await?
        .map(|left| left.saturating_add(replaced));
    let over_quota = |length: u64| allowance.is_some_and(|allowance| length > allowance);
    if declared.iter().any(|length| over_quota(*length)) {
        return Err(AppError::QuotaExceeded.into());
    }
    let staged = Staged(
        target
            .path
            .with_file_name(format!(".rustyfile_tmp_{}", uuid::Uuid::new_v4())),
    );
    {
        let mut file = file_ops::create_replacement(&staged.0, &target.path).await?;
        let mut stream = body.into_data_stream();
        let mut total = 0u64;
        while let Some(chunk) = tokio::time::timeout(UPLOAD_IDLE_TIMEOUT, stream.next())
            .await
            .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        {
            let chunk = chunk.map_err(|_| StatusCode::BAD_REQUEST)?;
            total += chunk.len() as u64;
            if total > limit {
                return Err(StatusCode::PAYLOAD_TOO_LARGE.into());
            }
            if over_quota(total) {
                return Err(AppError::QuotaExceeded.into());
            }
            file.write_all(&chunk).await?;
        }
        if declared.iter().any(|length| *length != total) {
            return Err(StatusCode::BAD_REQUEST.into());
        }
        file.flush().await?;
        file.sync_all().await?;
    }

    detached(async move {
        let _writes = ctx.dav.writes.lock().await;
        ctx.still_authorized().await?;
        // The upload may have taken long; check again.
        let target = put_target(&ctx).await?;
        let history = !is_litter(target.name());
        let created = ops::publish_file(
            &ctx.dav.state,
            &ctx.caller,
            &staged.0,
            &target.path,
            history,
        )
        .await?;
        let meta = tokio::fs::metadata(&target.path).await?;
        let status = if created {
            StatusCode::CREATED
        } else {
            StatusCode::NO_CONTENT
        };
        Ok((status, [(header::ETAG, file_ops::etag(&meta))]).into_response())
    })
    .await
}

async fn mkcol(ctx: Arc<Ctx>) -> Reply {
    let _writes = ctx.dav.writes.lock().await;
    ctx.still_authorized().await?;
    let item = ctx.item().await?;
    if item.meta.is_some() || item.link {
        return Err(StatusCode::METHOD_NOT_ALLOWED.into());
    }
    require_parent(&item).await?;
    require_allowed_name(&ctx.dav.state, item.name())?;
    ctx.check(&item, &[Change::Item(&item.rel), Change::Member(&item.rel)])
        .await?;
    file_ops::create_directory(&item.path).await?;
    ops::record_write(&ctx.dav.state, &item.path, &item.rel, true).await;
    record_folder(&ctx, &item.rel).await;
    Ok(StatusCode::CREATED.into_response())
}

async fn record_folder(ctx: &Ctx, rel: &str) {
    activity::record(
        &ctx.dav.state.db,
        &ctx.caller,
        Action::CreateFolder,
        Some(rel),
        None,
    )
    .await;
}

/// How the client names a stored path.
fn seen(caller: &Caller, rel: &str) -> Result<String, Fail> {
    caller
        .scope
        .virtual_path(rel)
        .ok_or_else(|| StatusCode::FORBIDDEN.into())
}

/// An existing item that may be deleted or moved: not the user's root or the
/// shared folder, and not a link.
fn require_removable<'a>(caller: &Caller, item: &'a Item) -> Result<&'a std::fs::Metadata, Fail> {
    if caller.scope.is_area_root(&item.rel) || item.link {
        return Err(StatusCode::FORBIDDEN.into());
    }
    item.meta
        .as_ref()
        .ok_or_else(|| StatusCode::NOT_FOUND.into())
}

/// Into the trash, except macOS litter.
async fn remove(state: &AppState, caller: &Caller, item: &Item) -> Result<(), Fail> {
    let permanent = !item.is_dir() && is_litter(item.name());
    let path = seen(caller, &item.rel)?;
    files::remove_path(state, caller, &path, permanent, &HeaderMap::new()).await?;
    Ok(())
}

async fn delete(ctx: Arc<Ctx>) -> Reply {
    let _writes = ctx.dav.writes.lock().await;
    ctx.still_authorized().await?;
    let item = ctx.item().await?;
    require_removable(&ctx.caller, &item)?;
    if item.is_dir() && ctx.header("depth").is_some_and(|d| d != "infinity") {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    ctx.check(&item, &[Change::Tree(&item.rel), Change::Member(&item.rel)])
        .await?;
    remove(&ctx.dav.state, &ctx.caller, &item).await?;
    ctx.dav.locks.drop_tree(&item.rel);
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// MOVE and COPY.
async fn transfer(ctx: Arc<Ctx>, moving: bool) -> Reply {
    let state = &ctx.dav.state;
    let destination = ctx
        .header("destination")
        .map(str::to_string)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let segments = url_segments(&ctx.parts, &destination)?;
    let overwrite = match ctx.header("overwrite") {
        None | Some("T") => true,
        Some("F") => false,
        Some(_) => return Err(StatusCode::BAD_REQUEST.into()),
    };
    let shallow = match ctx.header("depth") {
        None | Some("infinity") => false,
        Some("0") if !moving => true,
        Some(_) => return Err(StatusCode::BAD_REQUEST.into()),
    };

    // Held until a COPY has published too: nothing may lock or write the
    // destination between the checks and that.
    let _writes = ctx.dav.writes.lock().await;
    ctx.still_authorized().await?;
    let source = ctx.item().await?;
    let source_is_dir = require_removable(&ctx.caller, &source)?.is_dir();
    let Some((name, parent)) = segments.split_last() else {
        return Err(StatusCode::FORBIDDEN.into());
    };
    let parent = resolve(state, &ctx.caller, parent).await?;
    if !parent.is_dir() {
        return Err(StatusCode::CONFLICT.into());
    }
    let mut target = resolve(state, &ctx.caller, &segments).await?;
    if target.link || ctx.caller.scope.is_area_root(&target.rel) {
        return Err(StatusCode::FORBIDDEN.into());
    }
    let spelled = if parent.rel.is_empty() {
        name.clone()
    } else {
        format!("{}/{name}", parent.rel)
    };
    if target.path == source.path {
        // Only a change of case, on a filesystem that ignores it.
        let renamed = file_ops::case_only_target(&source.path, target.path.clone(), &spelled);
        if !moving || renamed == source.path {
            return Err(StatusCode::FORBIDDEN.into());
        }
        target.meta = None;
        target.rel = spelled.clone();
    } else if target.path.starts_with(&source.path) || source.path.starts_with(&target.path) {
        // Into itself, or replacing a folder that holds the source.
        return Err(StatusCode::FORBIDDEN.into());
    }

    require_allowed_name(state, name)?;
    if source_is_dir && !shallow {
        ops::check_folder(state, &source.path)
            .await
            .map_err(|_| StatusCode::FORBIDDEN)?;
    }
    let existed = target.meta.is_some();
    if existed && !overwrite {
        return Err(StatusCode::PRECONDITION_FAILED.into());
    }
    let mut changes = vec![Change::Tree(&target.rel), Change::Member(&target.rel)];
    if moving {
        changes.push(Change::Tree(&source.rel));
        changes.push(Change::Member(&source.rel));
    }
    ctx.check(&source, &changes).await?;

    // A file replaces a file in place, and what it held becomes a version.
    // Anything else in the way goes to the trash first.
    let replace = existed && !source_is_dir && !target.is_dir();
    if existed && !replace {
        remove(state, &ctx.caller, &target).await?;
        ctx.dav.locks.drop_tree(&target.rel);
    }
    let destination = seen(&ctx.caller, if existed { &target.rel } else { &spelled })?;
    let from = seen(&ctx.caller, &source.rel)?;

    if moving {
        if replace && !is_litter(target.name()) {
            ops::replace_file(state, &ctx.caller, &from, target.path.clone()).await?;
        } else {
            files::rename_path(
                state,
                &ctx.caller,
                &from,
                &destination,
                replace,
                &HeaderMap::new(),
            )
            .await?;
        }
        ctx.dav.locks.drop_tree(&source.rel);
    } else if shallow && source_is_dir {
        file_ops::create_directory(&target.path).await?;
        ops::record_write(state, &target.path, &target.rel, true).await;
        record_folder(&ctx, &target.rel).await;
    } else {
        ops::copy_path(state, &ctx.caller, &from, &destination, replace).await?;
    }
    let status = if existed {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CREATED
    };
    Ok(status.into_response())
}

// ── Locking ──────────────────────────────────────────────────────────────────

/// The first timeout offered that means anything, at most an hour.
fn lock_timeout(header: Option<&str>) -> Duration {
    let requested = header
        .into_iter()
        .flat_map(|h| h.split(','))
        .find_map(|t| match t.trim() {
            "Infinite" => Some(MAX_TIMEOUT_SECS),
            t => t.strip_prefix("Second-")?.parse().ok(),
        });
    Duration::from_secs(
        requested
            .unwrap_or(MAX_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS),
    )
}

fn lock_response(status: StatusCode, lock: &Lock, caller: &Caller) -> Response {
    let content = format!(
        "<D:lockdiscovery>{}</D:lockdiscovery>",
        active_lock(lock, caller)
    );
    xml_response(status, "prop", &content)
}

async fn lock(ctx: Arc<Ctx>, info: Option<Element>) -> Reply {
    let state = &ctx.dav.state;
    let timeout = lock_timeout(ctx.header("timeout"));
    let _writes = ctx.dav.writes.lock().await;
    ctx.still_authorized().await?;
    let item = ctx.item().await?;
    let tokens = ctx.submitted_tokens(&item).await?;

    // No body: refresh a lock the client holds.
    let Some(info) = info else {
        let lock = ctx
            .dav
            .locks
            .refresh(&item.rel, &tokens, timeout)
            .ok_or(StatusCode::PRECONDITION_FAILED)?;
        return Ok(lock_response(StatusCode::OK, &lock, &ctx.caller));
    };

    let scope = info.child("lockscope");
    if !info.is_dav("lockinfo")
        || info
            .child("locktype")
            .and_then(|t| t.child("write"))
            .is_none()
    {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    if scope.and_then(|s| s.child("exclusive")).is_none() {
        return Err(StatusCode::NOT_IMPLEMENTED.into());
    }
    let deep = match ctx.header("depth") {
        None | Some("infinity") => true,
        Some("0") => false,
        Some(_) => return Err(StatusCode::BAD_REQUEST.into()),
    };
    let owner = match info.child("owner") {
        Some(owner) => match owner.child("href") {
            Some(link) => format!("<D:href>{}</D:href>", escape(link.text.trim())),
            None => escape(owner.text.trim()),
        },
        None => String::new(),
    };
    if owner.len() > MAX_OWNER_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE.into());
    }

    // It would stop every other user from writing there.
    if deep && item.rel == access::SHARED_DIR {
        return Err(StatusCode::FORBIDDEN.into());
    }

    let creating = item.meta.is_none();
    if creating {
        if item.link {
            return Err(StatusCode::FORBIDDEN.into());
        }
        require_parent(&item).await?;
        require_allowed_name(state, item.name())?;
        ctx.dav.locks.check(&[Change::Member(&item.rel)], &tokens)?;
    }
    let lock = Lock::new(ctx.caller.user_id, item.rel.clone(), deep, owner, timeout);
    ctx.dav.locks.add(lock.clone())?;
    if creating {
        // Never follows a link, and never truncates.
        let made = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&item.path)
            .await;
        if let Err(e) = made {
            ctx.dav
                .locks
                .release(&item.rel, &lock.token, ctx.caller.user_id);
            return Err(e.into());
        }
        ops::record_write(state, &item.path, &item.rel, true).await;
    }
    let status = if creating {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let mut response = lock_response(status, &lock, &ctx.caller);
    let token = HeaderValue::from_str(&format!("<{}>", lock.token))
        .expect("lock token is a valid header value");
    response.headers_mut().insert("lock-token", token);
    Ok(response)
}

async fn unlock(ctx: &Ctx) -> Reply {
    let token = ctx.header("lock-token").ok_or(StatusCode::BAD_REQUEST)?;
    let token = token.trim().trim_start_matches('<').trim_end_matches('>');
    ctx.still_authorized().await?;
    let item = ctx.item().await?;
    if ctx.dav.locks.release(&item.rel, token, ctx.caller.user_id) {
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        Err(StatusCode::CONFLICT.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_decode_once_and_refuse_tricks() {
        assert_eq!(segments("/dav").unwrap(), Vec::<String>::new());
        assert_eq!(segments("/dav//a%20b/%2541/").unwrap(), ["a b", "%41"]);
        assert_eq!(segments("/davx").unwrap_err(), StatusCode::BAD_GATEWAY);
        for bad in [
            "..", "%2e%2e", "a%2Fb", "a%5Cb", "a%00", "%", "%g0", "%+1", "%ff",
        ] {
            assert!(segments(&format!("/dav/{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn lock_timeouts_are_capped() {
        for (header, secs) in [
            (None, 3600),
            (Some("Second-5"), 5),
            (Some("Infinite, Second-5"), 3600),
            (Some("Second-99999999999"), 3600),
            (Some("nonsense"), 3600),
            (Some("Second-0"), 1),
        ] {
            assert_eq!(lock_timeout(header).as_secs(), secs, "{header:?}");
        }
    }

    #[test]
    fn only_loopback_hosts_count_as_local() {
        for host in ["localhost", "127.0.0.1:8080", "[::1]:8080", "LOCALHOST:1"] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["example.com", "127.0.0.1.example.com", "10.0.0.1", ""] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }
}
