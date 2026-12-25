//! What a share link opens. No sign-in: the token is the credential.
//!
//! - An unknown, revoked, expired or used-up link, one whose creator lost
//!   access, and a missing file all get the same 404.
//! - A link acts with its creator's access, checked on every request.
//! - Below a shared folder no link is followed and no reserved name is served.
//! - A password is exchanged for a short-lived grant, which goes in the query
//!   string so that the browser can download and play files natively.
//! - Every route is rate limited per address; password attempts also per link.

use std::net::SocketAddr;
use std::path::{Component, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, Method, Response};
use axum::middleware;
use axum::routing::{get, post};
use axum::{Json, Router};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::sync::Semaphore;

use crate::db::{token_repo, user_repo};
use crate::error::AppError;
use crate::services::access::{is_reserved_name, Caller, ClientKind};
use crate::services::activity::{self, Action};
use crate::services::archive::ZipSource;
use crate::services::shares::{self, Share};
use crate::state::AppState;

const TOKEN_LENGTH: usize = 64;
const GRANT_TTL_SECS: i64 = 60 * 60;
const UNLOCK_BODY_LIMIT_BYTES: usize = 4 * 1024;
/// Anonymous ZIP downloads at once, apart from those of signed-in users.
const MAX_PUBLIC_ZIPS: usize = 2;
/// Repeated requests for one file from one address within this time are one
/// download in the log: a player asks for a video in many ranges.
const SAME_DOWNLOAD: Duration = Duration::from_secs(10 * 60);

static PUBLIC_ZIPS: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(MAX_PUBLIC_ZIPS)));

static SEEN_DOWNLOADS: LazyLock<moka::future::Cache<(String, i64, String), ()>> =
    LazyLock::new(|| {
        moka::future::Cache::builder()
            .max_capacity(10_000)
            .time_to_live(SAME_DOWNLOAD)
            .build()
    });

fn not_found() -> AppError {
    AppError::NotFound("This link does not exist or no longer works".into())
}

/// Where the shared item is, if `owner` can still reach it: the same path, of
/// the same kind, with no link in the way.
pub(crate) async fn resolve_target(
    state: &AppState,
    owner: &Caller,
    share: &Share,
) -> Option<PathBuf> {
    let virtual_path = owner.scope.virtual_path(&share.path)?;
    let resolved = owner
        .scope
        .resolve(&state.canonical_root, &virtual_path)
        .ok()?;
    if resolved.rel != share.path || owner.scope.is_area_root(&resolved.rel) {
        return None;
    }
    let metadata = tokio::fs::symlink_metadata(&resolved.path).await.ok()?;
    let same_kind = if share.is_dir {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    same_kind.then_some(resolved.path)
}

/// A link that opens now.
struct Opened {
    share: Share,
    /// The creator, as whom the link acts.
    owner: Caller,
    path: PathBuf,
}

async fn open(state: &AppState, token: &str) -> Result<Opened, AppError> {
    if token.len() != TOKEN_LENGTH {
        return Err(not_found());
    }
    let share = shares::find_by_hash(&state.db, token_repo::hash_token(token))
        .await?
        .filter(|share| !share.is_expired(chrono::Utc::now().timestamp()) && !share.is_used_up())
        .ok_or_else(not_found)?;
    let user = user_repo::find_by_id(&state.db, share.user_id)
        .await?
        .filter(|user| !user.disabled)
        .ok_or_else(not_found)?;
    let owner = Caller::new(state, &user, ClientKind::ShareLink);
    let path = resolve_target(state, &owner, &share)
        .await
        .ok_or_else(not_found)?;
    Ok(Opened { share, owner, path })
}

/// The item `sub` names below a shared folder, and its stored path. Every
/// segment must be the thing itself: no `..`, no link, no reserved name.
async fn child(opened: &Opened, sub: &str) -> Result<(PathBuf, String), AppError> {
    let mut path = opened.path.clone();
    let mut rel = opened.share.path.clone();
    let segments: Vec<&str> = sub.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Ok((path, rel));
    }
    if !opened.share.is_dir {
        return Err(not_found());
    }
    for segment in segments {
        // Exactly one plain name: not `..`, and not a drive such as `C:`.
        let mut parts = std::path::Path::new(segment).components();
        let plain = matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(_)), None)
        );
        if !plain || segment.contains(['\\', '\0']) {
            return Err(not_found());
        }
        if is_reserved_name(segment) {
            return Err(not_found());
        }
        path.push(segment);
        rel.push('/');
        rel.push_str(segment);
    }
    let canonical = tokio::fs::canonicalize(&path)
        .await
        .map_err(|_| not_found())?;
    if canonical != path {
        return Err(not_found());
    }
    // Opening a pipe or a device would hang or worse.
    let metadata = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|_| not_found())?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(not_found());
    }
    Ok((path, rel))
}

fn grant_mac(state: &AppState, share: &Share, expires: i64) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(&state.jwt_secret).expect("HMAC accepts any key length");
    let password = share.password_hash.as_deref().unwrap_or_default();
    mac.update(format!("share-grant\0{}\0{password}\0{expires}", share.id).as_bytes());
    mac
}

fn make_grant(state: &AppState, share: &Share) -> String {
    let expires = chrono::Utc::now().timestamp() + GRANT_TTL_SECS;
    let signature: String = grant_mac(state, share, expires)
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{expires}.{signature}")
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).ok())
        .collect()
}

fn is_unlocked(state: &AppState, share: &Share, grant: Option<&str>) -> bool {
    if share.password_hash.is_none() {
        return true;
    }
    let Some((expires, signature)) = grant.and_then(|g| g.split_once('.')) else {
        return false;
    };
    let (Ok(expires), Some(signature)) = (expires.parse::<i64>(), decode_hex(signature)) else {
        return false;
    };
    expires > chrono::Utc::now().timestamp()
        && grant_mac(state, share, expires)
            .verify_slice(&signature)
            .is_ok()
}

fn require_unlocked(state: &AppState, share: &Share, grant: Option<&str>) -> Result<(), AppError> {
    if is_unlocked(state, share, grant) {
        Ok(())
    } else {
        Err(AppError::Unauthorized("Password required".into()))
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicQuery {
    /// From `unlock`, for a link with a password.
    grant: Option<String>,
    /// Item below a shared folder.
    path: Option<String>,
    /// Show in the page instead of saving, where the link and file type allow.
    inline: Option<bool>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct PublicShare {
    /// Nothing else is told until the password is given.
    password_required: bool,
    name: Option<String>,
    is_dir: Option<bool>,
    size: Option<u64>,
    expires_at: Option<i64>,
    downloads_left: Option<i64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct PublicItem {
    name: String,
    is_dir: bool,
    size: u64,
    modified: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct PublicListing {
    items: Vec<PublicItem>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct UnlockRequest {
    password: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct UnlockResponse {
    grant: String,
}

#[utoipa::path(
    get,
    path = "/api/public/shares/{token}",
    tag = "public shares",
    params(("token" = String, Path, description = "Link token"), PublicQuery),
    responses(
        (status = 200, body = PublicShare),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn describe(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Result<Json<PublicShare>, AppError> {
    let opened = open(&state, &token).await?;
    let share = &opened.share;
    if !is_unlocked(&state, share, query.grant.as_deref()) {
        return Ok(Json(PublicShare {
            password_required: true,
            name: None,
            is_dir: None,
            size: None,
            expires_at: None,
            downloads_left: None,
        }));
    }
    let size = if share.is_dir {
        None
    } else {
        Some(tokio::fs::metadata(&opened.path).await?.len())
    };
    Ok(Json(PublicShare {
        password_required: false,
        name: share.path.rsplit('/').next().map(str::to_string),
        is_dir: Some(share.is_dir),
        size,
        expires_at: share.expires_at,
        downloads_left: share.max_downloads.map(|max| max - share.download_count),
    }))
}

#[utoipa::path(
    post,
    path = "/api/public/shares/{token}/unlock",
    tag = "public shares",
    params(("token" = String, Path, description = "Link token")),
    request_body = UnlockRequest,
    responses(
        (status = 200, body = UnlockResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn unlock(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Json(body): Json<UnlockRequest>,
) -> Result<Json<UnlockResponse>, AppError> {
    let opened = open(&state, &token).await?;
    let share = opened.share;
    let ip = client_key(&state, &headers, peer);
    // Per address first, so that one address cannot use up the link's budget.
    if state
        .account_limiter
        .check_key(&format!("share:{}:{ip}", share.id))
        .is_err()
        || state
            .password_limiter
            .check_key(&format!("share:{}", share.id))
            .is_err()
    {
        return Err(AppError::TooManyRequests(
            "Too many password attempts. Try again later.".into(),
        ));
    }
    let wrong = || AppError::Unauthorized("Wrong password".into());
    let Some(hash) = share.password_hash.clone() else {
        return Ok(Json(UnlockResponse {
            grant: make_grant(&state, &share),
        }));
    };
    if body.password.len() > state.config.max_password_length {
        return Err(wrong());
    }
    let matches = tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash).is_ok_and(|parsed| {
            Argon2::default()
                .verify_password(body.password.as_bytes(), &parsed)
                .is_ok()
        })
    })
    .await
    .map_err(|e| AppError::Internal(format!("password task failed: {e}")))?;
    if !matches {
        return Err(wrong());
    }
    Ok(Json(UnlockResponse {
        grant: make_grant(&state, &share),
    }))
}

#[utoipa::path(
    get,
    path = "/api/public/shares/{token}/files",
    tag = "public shares",
    params(("token" = String, Path, description = "Link token"), PublicQuery),
    responses(
        (status = 200, body = PublicListing),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_files(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Result<Json<PublicListing>, AppError> {
    let opened = open(&state, &token).await?;
    require_unlocked(&state, &opened.share, query.grant.as_deref())?;
    let (folder, _) = child(&opened, query.path.as_deref().unwrap_or_default()).await?;

    let mut entries = tokio::fs::read_dir(&folder)
        .await
        .map_err(|_| not_found())?;
    let mut items = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        if items.len() >= state.config.max_listing_items {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // Neither follows a link.
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if is_reserved_name(&name) || !(metadata.is_file() || metadata.is_dir()) {
            continue;
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs() as i64);
        items.push(PublicItem {
            name,
            is_dir: metadata.is_dir(),
            size: if metadata.is_dir() { 0 } else { metadata.len() },
            modified,
        });
    }
    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(Json(PublicListing { items }))
}

/// Types a browser shows without running anything from them.
fn is_previewable(path: &std::path::Path) -> bool {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    match mime.type_().as_str() {
        "image" => mime.subtype() != "svg",
        "video" | "audio" => true,
        _ => matches!(mime.essence_str(), "application/pdf" | "text/plain"),
    }
}

fn client_key(state: &AppState, headers: &HeaderMap, peer: SocketAddr) -> String {
    let ip = crate::api::extract_client_ip(headers, Some(peer), &state.config.trusted_proxies);
    crate::api::rate_limit_key(&ip)
}

/// Takes a download from the link and logs it.
async fn count(state: &AppState, opened: &Opened, rel: &str) -> Result<(), AppError> {
    if !shares::count_download(&state.db, opened.share.id).await? {
        return Err(not_found());
    }
    activity::record(&state.db, &opened.owner, Action::Download, Some(rel), None).await;
    Ok(())
}

#[utoipa::path(
    get,
    path = "/api/public/shares/{token}/download",
    tag = "public shares",
    params(("token" = String, Path, description = "Link token"), PublicQuery),
    responses(
        (status = 200, description = "The file, or a folder as a ZIP", content_type = "application/octet-stream"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn download(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(token): Path<String>,
    Query(query): Query<PublicQuery>,
    method: Method,
    mut headers: HeaderMap,
) -> Result<Response<Body>, AppError> {
    let opened = open(&state, &token).await?;
    require_unlocked(&state, &opened.share, query.grant.as_deref())?;
    let (path, rel) = child(&opened, query.path.as_deref().unwrap_or_default()).await?;
    let is_head = method == Method::HEAD;
    let limited = opened.share.max_downloads.is_some();

    let response = if tokio::fs::metadata(&path).await?.is_dir() {
        // Nothing to say about a ZIP without building it.
        if is_head {
            return Ok(Response::builder()
                .header(header::CONTENT_TYPE, "application/zip")
                .body(Body::empty())?);
        }
        let name = rel.rsplit('/').next().unwrap_or("shared").to_string();
        let permit = PUBLIC_ZIPS.clone().try_acquire_owned().map_err(|_| {
            AppError::TooManyRequests("Too many downloads at once. Try again shortly.".into())
        })?;
        count(&state, &opened, &rel).await?;
        let zip_name = format!("{name}.zip");
        let source = ZipSource {
            abs_path: path,
            entry_name: name,
        };
        crate::api::archive::zip_response(vec![source], &zip_name, permit)?
    } else {
        // A limited link gives whole files only, one for each request: parts
        // and previews would get round the limit.
        if limited {
            for name in [
                header::RANGE,
                header::IF_NONE_MATCH,
                header::IF_MODIFIED_SINCE,
            ] {
                headers.remove(name);
            }
        }
        let inline = !limited && query.inline.unwrap_or(false) && is_previewable(&path);
        let response = crate::api::download::stream_file_response(path, &headers, inline).await?;
        if !is_head && response.status().is_success() {
            let key = (token_repo::hash_token(&token), opened.share.id, {
                format!("{}\0{inline}\0{rel}", client_key(&state, &headers, peer))
            });
            if limited || SEEN_DOWNLOADS.get(&key).await.is_none() {
                count(&state, &opened, &rel).await?;
                SEEN_DOWNLOADS.insert(key, ()).await;
            }
        }
        response
    };
    Ok(response)
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/{token}", get(describe))
        .route(
            "/{token}/unlock",
            post(unlock).layer(DefaultBodyLimit::max(UNLOCK_BODY_LIMIT_BYTES)),
        )
        .route("/{token}/files", get(list_files))
        .route("/{token}/download", get(download))
        .route_layer(middleware::from_fn_with_state(
            state,
            crate::api::middleware::rate_limit::api_rate_limit,
        ))
}
