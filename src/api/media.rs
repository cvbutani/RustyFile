use axum::extract::{Extension, Query, State};
use axum::routing::get;
use axum::{middleware, Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::media_sign::{
    build_signed_download_url, clamp_ttl, normalize_media_path, now_unix, sign_for_user,
};
use crate::state::AppState;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SignMediaQuery {
    /// File or HLS source path relative to the storage root.
    path: String,
    /// Requested lifetime in seconds (60-21600, default 300). HLS clients
    /// need a lifetime covering the whole video.
    ttl_secs: Option<u64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct SignMediaResponse {
    /// Signed download URL (path and query string).
    pub url: String,
    /// Unix timestamp when the signature expires.
    pub expires_at: u64,
}

#[utoipa::path(
    get,
    path = "/api/media/sign",
    tag = "media",
    security(("bearer_auth" = [])),
    params(SignMediaQuery),
    responses(
        (status = 200, description = "Short-lived signed media URL", body = SignMediaResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn sign_media(
    State(state): State<AppState>,
    Query(query): Query<SignMediaQuery>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<SignMediaResponse>, AppError> {
    let path = normalize_media_path(&query.path);
    if path.is_empty() {
        return Err(AppError::BadRequest("path must not be empty".into()));
    }
    // Access is checked again when the URL is used; this only fails early.
    caller.scope.physical(path)?;

    let now = now_unix();
    let mut ttl = clamp_ttl(query.ttl_secs);
    // A signed URL must not outlive the credential that minted it.
    if let Some(expires_at) = principal.expires_at() {
        ttl = ttl.min(expires_at.saturating_sub(now));
    }
    let secret = state.media_secret_bytes();
    require_fresh_principal(&state, &principal).await?;
    let (expires_at, sig) = sign_for_user(&secret, caller.user_id, path, now, ttl);

    Ok(Json(SignMediaResponse {
        url: build_signed_download_url(path, expires_at, &sig),
        expires_at,
    }))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/sign", get(sign_media))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
