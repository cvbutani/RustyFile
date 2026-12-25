//! Personal API token management for non-browser clients (the mobile app).
//!
//! The plaintext token is returned exactly once by `POST /api/tokens`; only
//! its blake3 hash is stored. All routes require an authenticated principal
//! (session JWT from the web UI, or an existing token).

use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::extract::{Extension, Path, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{delete, get};
use axum::{Json, Router};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::db::{token_repo, user_repo};
use crate::error::AppError;
use crate::state::AppState;

/// Sanity cap on caller-selected token lifetime (10 years).
const MAX_EXPIRY_DAYS: u64 = 3650;
const MAX_NAME_LEN: usize = 100;
/// Characters of the token kept in cleartext for display: `rf_` + 8.
const DISPLAY_PREFIX_LEN: usize = 11;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TokenView {
    id: i64,
    name: String,
    prefix: String,
    created_at: i64,
    last_used_at: Option<i64>,
    expires_at: Option<i64>,
}

impl From<token_repo::ApiToken> for TokenView {
    fn from(token: token_repo::ApiToken) -> Self {
        Self {
            id: token.id,
            name: token.name,
            prefix: token.token_prefix,
            created_at: token.created_at,
            last_used_at: token.last_used_at,
            expires_at: token.expires_at,
        }
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TokenListResponse {
    tokens: Vec<TokenView>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct CreatedTokenView {
    #[serde(flatten)]
    view: TokenView,
    /// Plaintext token. Returned only here; it cannot be retrieved again.
    token: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateTokenRequest {
    name: String,
    /// The account password, re-entered.
    password: String,
    /// Lifetime in days. Omitted uses the configured default; 0 = never.
    expires_in_days: Option<u64>,
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!(
        "{}{}",
        token_repo::TOKEN_PREFIX,
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    )
}

#[utoipa::path(
    get,
    path = "/api/tokens",
    tag = "tokens",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TokenListResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
async fn list_tokens(
    State(state): State<AppState>,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<TokenListResponse>, AppError> {
    if !principal.is_jwt() {
        return Err(AppError::Forbidden(
            "Token management requires a web session".into(),
        ));
    }
    let rows = token_repo::list_by_user(&state.db, user.id).await?;
    Ok(Json(TokenListResponse {
        tokens: rows.into_iter().map(TokenView::from).collect(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/tokens",
    tag = "tokens",
    security(("bearer_auth" = [])),
    request_body = CreateTokenRequest,
    responses(
        (status = 201, body = CreatedTokenView, description = "Plaintext token is returned only here"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody, description = "Requires a web session JWT"),
    )
)]
async fn create_token(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<CreateTokenRequest>,
) -> Result<(StatusCode, Json<CreatedTokenView>), AppError> {
    // Minting requires a web session: a leaked API token must not be able to
    // create further tokens.
    if !principal.is_jwt() {
        return Err(AppError::Forbidden(
            "API token creation requires a web session".into(),
        ));
    }
    crate::api::auth::reauthenticate(&state, &headers, peer_addr, user.id, &body.password).await?;
    require_fresh_principal(&state, &principal).await?;
    let (sid, jti) = match &principal {
        Principal::Jwt { sid, jti, .. } => (sid.clone(), jti.clone()),
        Principal::ApiToken { .. } => {
            return Err(AppError::Forbidden(
                "API token creation requires a web session".into(),
            ))
        }
    };

    let name = body.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Token name is required".into()));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(AppError::BadRequest(format!(
            "Token name exceeds maximum length of {MAX_NAME_LEN} characters"
        )));
    }

    let days = body
        .expires_in_days
        .unwrap_or(state.config.api_token_expiry_days);
    if days > MAX_EXPIRY_DAYS {
        return Err(AppError::BadRequest(format!(
            "expires_in_days must be at most {MAX_EXPIRY_DAYS}"
        )));
    }
    let expires_at = if days == 0 {
        None
    } else {
        Some(chrono::Utc::now().timestamp() + (days * 86_400) as i64)
    };

    let token = generate_token();
    let hash = token_repo::hash_token(&token);
    let prefix: String = token.chars().take(DISPLAY_PREFIX_LEN).collect();

    let row = token_repo::create_for_jwt_session(
        &state.db, user.id, name, &prefix, &hash, expires_at, &sid, &jti,
    )
    .await?
    .ok_or_else(|| AppError::Unauthorized("Session expired or revoked".into()))?;

    tracing::info!(token_id = row.id, name = %row.name, "API token created");

    Ok((
        StatusCode::CREATED,
        Json(CreatedTokenView {
            view: TokenView::from(row),
            token,
        }),
    ))
}

#[utoipa::path(
    delete,
    path = "/api/tokens/{id}",
    tag = "tokens",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "API token id")),
    responses(
        (status = 204, description = "Token revoked"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
async fn revoke_token(
    State(state): State<AppState>,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if !principal.is_jwt() {
        return Err(AppError::Forbidden(
            "Token management requires a web session".into(),
        ));
    }
    if token_repo::revoke(&state.db, user.id, id).await? {
        tracing::info!(token_id = id, "API token revoked");
        if let Err(e) = crate::state::rotate_media_secret(&state).await {
            tracing::error!("Failed to persist media secret after token revoke: {e}");
        }
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound("API token not found".into()))
    }
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_tokens).post(create_token))
        .route("/{id}", delete(revoke_token))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_are_prefixed_unique_and_high_entropy() {
        let a = generate_token();
        let b = generate_token();
        assert!(a.starts_with(token_repo::TOKEN_PREFIX));
        assert_ne!(a, b);
        // 32 random bytes base64url-encoded ≈ 43 chars + prefix.
        assert!(a.len() >= 46);
    }

    #[test]
    fn display_prefix_hides_most_of_the_token() {
        let token = generate_token();
        let prefix: String = token.chars().take(DISPLAY_PREFIX_LEN).collect();
        assert!(token.starts_with(&prefix));
        assert!(prefix.len() < token.len());
    }
}
