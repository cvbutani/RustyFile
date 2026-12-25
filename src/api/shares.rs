//! Share links of the signed-in user: create, list and revoke. What a link
//! opens is served by [`crate::api::public_shares`].

use std::collections::HashMap;

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{delete, get};
use axum::{Json, Router};
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::db::{token_repo, user_repo};
use crate::error::AppError;
use crate::services::access::{Caller, ClientKind, SHARED_DIR};
use crate::services::activity::{self, Action};
use crate::services::shares::{self, NewShare, Share};
use crate::state::AppState;

const MAX_EXPIRES_IN_HOURS: u64 = 24 * 365 * 10;
const MAX_DOWNLOAD_LIMIT: u32 = 1_000_000;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateShareRequest {
    path: String,
    password: Option<String>,
    /// Absent: the link does not expire.
    expires_in_hours: Option<u64>,
    /// Absent: unlimited. A limited link offers no previews.
    max_downloads: Option<u32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ShareView {
    id: i64,
    /// `null` when the caller can no longer see what the link points to.
    path: Option<String>,
    is_dir: bool,
    has_password: bool,
    expires_at: Option<i64>,
    max_downloads: Option<i64>,
    download_count: i64,
    created_at: i64,
    created_by: String,
    /// Whether the link opens now.
    active: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct CreatedShare {
    #[serde(flatten)]
    share: ShareView,
    /// Shown once: only its hash is kept. The link is `<server>/s/<token>`.
    token: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ShareListResponse {
    shares: Vec<ShareView>,
}

/// Whether the link's creator can still reach what it points to.
async fn is_reachable(state: &AppState, creator: &user_repo::User, share: &Share) -> bool {
    let owner = Caller::new(state, creator, ClientKind::SignedUrl);
    crate::api::public_shares::resolve_target(state, &owner, share)
        .await
        .is_some()
}

async fn view(
    state: &AppState,
    caller: &Caller,
    creator: Option<&user_repo::User>,
    share: Share,
) -> ShareView {
    let active = match creator {
        Some(user) => {
            !user.disabled
                && !share.is_expired(chrono::Utc::now().timestamp())
                && !share.is_used_up()
                && is_reachable(state, user, &share).await
        }
        None => false,
    };
    ShareView {
        id: share.id,
        path: caller.scope.virtual_path(&share.path),
        is_dir: share.is_dir,
        has_password: share.password_hash.is_some(),
        expires_at: share.expires_at,
        max_downloads: share.max_downloads,
        download_count: share.download_count,
        created_at: share.created_at,
        created_by: creator.map(|u| u.username.clone()).unwrap_or_default(),
        active,
    }
}

/// A user's own links; an administrator also manages those into the shared
/// folder.
fn manages(caller: &Caller, share: &Share) -> bool {
    share.user_id == caller.user_id
        || (caller.is_admin
            && share
                .path
                .strip_prefix(SHARED_DIR)
                .is_some_and(|rest| rest.starts_with('/')))
}

#[utoipa::path(
    get,
    path = "/api/shares",
    tag = "shares",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = ShareListResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_shares(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<ShareListResponse>, AppError> {
    let users: HashMap<i64, user_repo::User> = user_repo::list(&state.db)
        .await?
        .into_iter()
        .map(|user| (user.id, user))
        .collect();
    let mut views = Vec::new();
    for share in shares::list(&state.db).await? {
        if manages(&caller, &share) {
            let creator = users.get(&share.user_id);
            views.push(view(&state, &caller, creator, share).await);
        }
    }
    Ok(Json(ShareListResponse { shares: views }))
}

#[utoipa::path(
    post,
    path = "/api/shares",
    tag = "shares",
    security(("bearer_auth" = [])),
    request_body = CreateShareRequest,
    responses(
        (status = 201, body = CreatedShare),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create_share(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Extension(user): Extension<user_repo::User>,
    Json(body): Json<CreateShareRequest>,
) -> Result<(StatusCode, Json<CreatedShare>), AppError> {
    require_fresh_principal(&state, &principal).await?;
    let resolved = caller.scope.resolve(&state.canonical_root, &body.path)?;
    if caller.scope.is_area_root(&resolved.rel) {
        return Err(AppError::Forbidden(
            "Share a file or folder, not a whole drive or the shared folder".into(),
        ));
    }
    let metadata = tokio::fs::symlink_metadata(&resolved.path)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(AppError::BadRequest(
            "Only files and folders can be shared".into(),
        ));
    }

    let expires_at = match body.expires_in_hours {
        None => None,
        Some(hours) if (1..=MAX_EXPIRES_IN_HOURS).contains(&hours) => {
            Some(chrono::Utc::now().timestamp() + (hours * 3600) as i64)
        }
        Some(_) => {
            return Err(AppError::BadRequest(format!(
                "expires_in_hours must be 1 to {MAX_EXPIRES_IN_HOURS}"
            )))
        }
    };
    if body
        .max_downloads
        .is_some_and(|max| !(1..=MAX_DOWNLOAD_LIMIT).contains(&max))
    {
        return Err(AppError::BadRequest(format!(
            "max_downloads must be 1 to {MAX_DOWNLOAD_LIMIT}"
        )));
    }
    let password_hash = match body.password.filter(|p| !p.is_empty()) {
        Some(password) => {
            if password.len() > state.config.max_password_length {
                return Err(AppError::BadRequest("Password is too long".into()));
            }
            let hash = tokio::task::spawn_blocking(move || user_repo::hash_password(&password))
                .await
                .map_err(|e| AppError::Internal(format!("password task failed: {e}")))??;
            Some(hash)
        }
        None => None,
    };

    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

    let share = shares::create(
        &state.db,
        NewShare {
            token_hash: token_repo::hash_token(&token),
            user_id: caller.user_id,
            path: resolved.rel,
            is_dir: metadata.is_dir(),
            password_hash,
            expires_at,
            max_downloads: body.max_downloads.map(i64::from),
        },
    )
    .await?;
    activity::record(&state.db, &caller, Action::Share, Some(&share.path), None).await;

    let share = view(&state, &caller, Some(&user), share).await;
    Ok((StatusCode::CREATED, Json(CreatedShare { share, token })))
}

#[utoipa::path(
    delete,
    path = "/api/shares/{id}",
    tag = "shares",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "Share id")),
    responses(
        (status = 204, description = "Revoked"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn revoke_share(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    require_fresh_principal(&state, &principal).await?;
    let share = shares::list(&state.db)
        .await?
        .into_iter()
        .find(|share| share.id == id && manages(&caller, share))
        .ok_or_else(|| AppError::NotFound("Share not found".into()))?;
    shares::delete(&state.db, share.id).await?;
    activity::record(&state.db, &caller, Action::Unshare, Some(&share.path), None).await;
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_shares).post(create_share))
        .route("/{id}", delete(revoke_share))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
