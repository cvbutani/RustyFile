use axum::extract::State;
use axum::http::{HeaderMap, Request};
use axum::middleware::Next;
use axum::response::Response;

use crate::api::auth::extract_token;
use crate::db::{session_repo, token_repo, user_repo};
use crate::error::AppError;
use crate::services::access::{Caller, ClientKind};
use crate::services::media_sign::{now_unix, verify_for_user};
use crate::state::AppState;

/// How the current request authenticated.
#[derive(Debug, Clone)]
pub(crate) enum Principal {
    /// Short-lived session JWT (web UI); carries the session family/key ids.
    Jwt {
        sid: String,
        jti: String,
        media_epoch: u64,
        expires_at: u64,
    },
    /// Personal API token (mobile clients); carries the token row id.
    ApiToken {
        id: i64,
        media_epoch: u64,
        /// `None` for a token that never expires.
        expires_at: Option<u64>,
    },
}

impl Principal {
    pub(crate) fn is_jwt(&self) -> bool {
        matches!(self, Self::Jwt { .. })
    }

    /// When the credential itself stops being valid (unix seconds).
    pub(crate) fn expires_at(&self) -> Option<u64> {
        match self {
            Self::Jwt { expires_at, .. } => Some(*expires_at),
            Self::ApiToken { expires_at, .. } => *expires_at,
        }
    }

    pub(crate) fn media_epoch(&self) -> u64 {
        match self {
            Self::Jwt { media_epoch, .. } | Self::ApiToken { media_epoch, .. } => *media_epoch,
        }
    }
}

/// Query parameters from a short-lived signed media URL.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SignedMediaParams<'a> {
    pub path: &'a str,
    pub exp: u64,
    pub sig: &'a str,
}

/// How a download/HLS GET was authorized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaAuth {
    SignedUrl,
    Session,
}

pub(crate) async fn authenticate_headers(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(user_repo::User, Principal), AppError> {
    let token = extract_token(headers)?;

    // API tokens are opaque random strings; session tokens are JWTs. The
    // prefix tells them apart without attempting both validations.
    if token.starts_with(token_repo::TOKEN_PREFIX) {
        return authenticate_api_token(state, &token).await;
    }
    let media_epoch = state.media_secret_epoch();
    let (claims, user) = crate::api::auth::validate_session_token(state, &token).await?;

    Ok((
        user,
        Principal::Jwt {
            sid: claims.sid,
            jti: claims.jti,
            media_epoch,
            expires_at: claims.exp,
        },
    ))
}

/// Validates a personal API token and records its use. Shared with WebDAV,
/// which receives the token as a Basic password.
pub(crate) async fn authenticate_api_token(
    state: &AppState,
    token: &str,
) -> Result<(user_repo::User, Principal), AppError> {
    let media_epoch = state.media_secret_epoch();
    let now = chrono::Utc::now().timestamp();
    let hash = token_repo::hash_token(token);
    let api_token = token_repo::find_valid_by_hash(&state.db, &hash, now)
        .await?
        .ok_or_else(|| AppError::Unauthorized("Invalid or expired API token".into()))?;

    token_repo::touch_last_used(&state.db, api_token.id, now).await?;

    let user = user_repo::find_by_id(&state.db, api_token.user_id)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
    require_enabled(&user)?;

    Ok((
        user,
        Principal::ApiToken {
            id: api_token.id,
            media_epoch,
            expires_at: api_token.expires_at.map(|at| at.max(0) as u64),
        },
    ))
}

pub(crate) fn require_enabled(user: &user_repo::User) -> Result<(), AppError> {
    if user.disabled {
        return Err(AppError::Unauthorized("Account is disabled".into()));
    }
    Ok(())
}

/// Re-checks that the credential behind an established request (e.g. a
/// long-lived SSE stream) is still valid.
pub(crate) async fn principal_is_active(state: &AppState, principal: &Principal) -> bool {
    let now = chrono::Utc::now().timestamp();
    match principal {
        // The request proved the current key when it arrived. A refresh since
        // then rotates the key but leaves the session alive; only revocation or
        // expiry ends it.
        Principal::Jwt { sid, .. } => session_repo::is_active(&state.db, sid, now)
            .await
            .unwrap_or(false),
        Principal::ApiToken { id, .. } => token_repo::is_active_by_id(&state.db, *id, now)
            .await
            .unwrap_or(false),
    }
}

/// Revalidates after body extraction / before mutation and rejects credentials
/// whose revocation also rotated the media-signing generation.
pub(crate) async fn require_fresh_principal(
    state: &AppState,
    principal: &Principal,
) -> Result<(), AppError> {
    if principal.media_epoch() != state.media_secret_epoch()
        || !principal_is_active(state, principal).await
    {
        return Err(AppError::Unauthorized(
            "Credential expired or revoked".into(),
        ));
    }
    Ok(())
}

/// Authorizes read-only media GETs with either a valid signed URL or normal
/// bearer/cookie authentication, and says which user they act for. Invalid or
/// expired signatures fall through to normal auth.
pub(crate) async fn authorize_media_request(
    state: &AppState,
    headers: &HeaderMap,
    signed: Option<&SignedMediaParams<'_>>,
) -> Result<(MediaAuth, Caller), AppError> {
    if let Some(params) = signed {
        let path = crate::services::media_sign::normalize_media_path(params.path);
        let secret = state.media_secret_bytes();
        if let Some(user_id) = verify_for_user(&secret, path, params.exp, params.sig, now_unix()) {
            let user = user_repo::find_by_id(&state.db, user_id)
                .await?
                .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
            require_enabled(&user)?;
            let caller = Caller::new(state, &user, ClientKind::SignedUrl);
            return Ok((MediaAuth::SignedUrl, caller));
        }
    }

    let (user, principal) = authenticate_headers(state, headers).await?;
    let caller = Caller::from_principal(state, &user, &principal);
    Ok((MediaAuth::Session, caller))
}

pub async fn require_auth(
    State(state): State<AppState>,
    mut request: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, AppError> {
    let (user, principal) = authenticate_headers(&state, request.headers()).await?;

    request
        .extensions_mut()
        .insert(Caller::from_principal(&state, &user, &principal));
    request.extensions_mut().insert(principal);
    request.extensions_mut().insert(user);

    Ok(next.run(request).await)
}
