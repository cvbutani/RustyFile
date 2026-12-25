use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{LazyLock, Mutex};

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use totp_rs::{Algorithm, Secret, TOTP};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::db::{session_repo, user_repo};
use crate::error::AppError;
use crate::services::access::{Caller, ClientKind};
use crate::services::activity::{self, Action};
use crate::state::AppState;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub(crate) struct Claims {
    pub sub: i64,
    pub role: String,
    /// Server-side session family id.
    pub sid: String,
    /// Current session key id (rotated on refresh).
    pub jti: String,
    pub exp: u64,
    pub iat: u64,
    pub iss: String,
    pub aud: String,
}

pub(crate) fn create_token(
    user_id: i64,
    role: &str,
    sid: &str,
    jti: &str,
    secret: &[u8],
    expiry_hours: u64,
) -> Result<String, AppError> {
    let now = chrono::Utc::now().timestamp() as u64;
    let exp = now + expiry_hours * 3600;

    let claims = Claims {
        sub: user_id,
        role: role.to_string(),
        sid: sid.to_string(),
        jti: jti.to_string(),
        exp,
        iat: now,
        iss: "rustyfile".to_string(),
        aud: "rustyfile".to_string(),
    };

    let header = Header::new(jsonwebtoken::Algorithm::HS256);
    let token = encode(&header, &claims, &EncodingKey::from_secret(secret))
        .map_err(|e| AppError::Internal(format!("Token creation error: {e}")))?;

    Ok(token)
}

/// Creates a persistent session row and returns a JWT bound to it.
pub(crate) async fn issue_session_token(
    state: &AppState,
    user_id: i64,
    role: &str,
    expected_epoch: i64,
) -> Result<(String, String), AppError> {
    let now = chrono::Utc::now().timestamp();
    let expires_at = now + (state.config.jwt_expiry_hours as i64) * 3600;
    let session = session_repo::create(&state.db, user_id, expected_epoch, expires_at, now)
        .await?
        .ok_or_else(|| AppError::Unauthorized("Credentials changed; please log in again".into()))?;
    let token = create_token(
        user_id,
        role,
        &session.id,
        &session.jti,
        &state.jwt_secret,
        state.config.jwt_expiry_hours,
    )?;
    Ok((token, session.id))
}

/// Verifies a JWT's signature, claims and current configured lifetime.
pub(crate) fn validate_token(
    token: &str,
    secret: &[u8],
    max_expiry_hours: u64,
) -> Result<Claims, AppError> {
    let mut validation = Validation::new(jsonwebtoken::Algorithm::HS256);
    validation.set_issuer(&["rustyfile"]);
    validation.set_audience(&["rustyfile"]);

    let token_data = decode::<Claims>(token, &DecodingKey::from_secret(secret), &validation)
        .map_err(|_| AppError::Unauthorized("Invalid or expired token".into()))?;

    let now = chrono::Utc::now().timestamp().max(0) as u64;
    // A shortened configured lifetime must also bound previously issued tokens.
    if now
        > token_data
            .claims
            .iat
            .saturating_add(max_expiry_hours.saturating_mul(3600))
    {
        return Err(AppError::Unauthorized("Token has expired".into()));
    }

    Ok(token_data.claims)
}

/// Validates a JWT and requires its server-side session/key still to be live.
pub(crate) async fn validate_session_token(
    state: &AppState,
    token: &str,
) -> Result<(Claims, user_repo::User), AppError> {
    let claims = validate_token(token, &state.jwt_secret, state.config.jwt_expiry_hours)?;
    let now = chrono::Utc::now().timestamp();
    if !session_repo::is_current(&state.db, &claims.sid, &claims.jti, now).await? {
        return Err(AppError::Unauthorized("Session expired or revoked".into()));
    }
    let user = user_repo::find_by_id(&state.db, claims.sub)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
    crate::api::middleware::auth::require_enabled(&user)?;
    Ok((claims, user))
}

pub(crate) fn extract_token(headers: &HeaderMap) -> Result<String, AppError> {
    if let Some(auth_header) = headers.get("authorization") {
        let auth_str = auth_header
            .to_str()
            .map_err(|_| AppError::Unauthorized("Invalid Authorization header".into()))?;

        if let Some(token) = auth_str.strip_prefix("Bearer ") {
            let token = token.trim();
            if !token.is_empty() {
                return Ok(token.to_string());
            }
        }
    }

    if let Some(cookie_header) = headers.get("cookie") {
        let cookie_str = cookie_header
            .to_str()
            .map_err(|_| AppError::Unauthorized("Invalid Cookie header".into()))?;

        for cookie in cookie_str.split(';') {
            let cookie = cookie.trim();
            if let Some(value) = cookie.strip_prefix("rustyfile_token=") {
                let value = value.trim();
                if !value.is_empty() {
                    return Ok(value.to_string());
                }
            }
        }
    }

    Err(AppError::Unauthorized(
        "No authentication token provided".into(),
    ))
}

pub(crate) fn build_auth_cookie(token: &str, jwt_expiry_hours: u64, secure: bool) -> String {
    let mut cookie = format!(
        "rustyfile_token={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        token,
        jwt_expiry_hours * 3600
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct LoginRequest {
    username: String,
    password: String,
    /// TOTP code, required when two-factor authentication is enabled.
    otp: Option<String>,
    /// One-time recovery code, an alternative to `otp`.
    recovery_code: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct AuthResponse {
    user: user_repo::User,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct RefreshResponse {
    user: user_repo::User,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct LogoutResponse {
    message: String,
}

/// Cap on remembered (username, client) pairs.
const MAX_KNOWN_CLIENTS: usize = 256;

/// Clients that have completed a sign-in since the server started.
static KNOWN_CLIENTS: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn is_known_client(client: &(String, String)) -> bool {
    KNOWN_CLIENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(client)
}

fn remember_client(client: (String, String)) {
    let mut known = KNOWN_CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if known.len() >= MAX_KNOWN_CLIENTS {
        known.clear();
    }
    known.insert(client);
}

#[utoipa::path(
    post,
    path = "/api/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, body = AuthResponse, description = "Sets the session cookie"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let client_ip =
        crate::api::extract_client_ip(&headers, Some(peer_addr), &state.config.trusted_proxies);

    if state
        .login_limiter
        .check_key(&crate::api::rate_limit_key(&client_ip))
        .is_err()
    {
        tracing::warn!(client_ip = %client_ip, "Login rate limit exceeded");
        return Err(AppError::TooManyRequests(
            "Too many login attempts. Please try again later.".into(),
        ));
    }

    // Bound credential fields before any expensive verification.
    let max_password = state.config.max_password_length;
    if body.username.len() > 64
        || body.password.is_empty()
        || body.password.len() > max_password
        || body.otp.as_deref().is_some_and(|v| v.len() > 16)
        || body.recovery_code.as_deref().is_some_and(|v| v.len() > 128)
    {
        return Err(AppError::Unauthorized(
            "Invalid username or password".into(),
        ));
    }

    // The cross-client ceiling skips clients that already signed in to this
    // account, so a distributed guessing run cannot lock the owner out of them.
    let client = (
        body.username.to_lowercase(),
        crate::api::rate_limit_key(&client_ip),
    );
    if !is_known_client(&client)
        && state
            .password_limiter
            .check_key(&format!("pw:{}", body.username.to_lowercase()))
            .is_err()
    {
        return Err(AppError::TooManyRequests(
            "Too many login attempts. Please try again later.".into(),
        ));
    }

    let maybe_user = user_repo::find_by_username(&state.db, &body.username).await?;

    match maybe_user {
        Some(user) => {
            if !verify_user_password(&user, &body.password).await? {
                return Err(AppError::Unauthorized(
                    "Invalid username or password".into(),
                ));
            }
            // Only said to someone who knows the password.
            crate::api::middleware::auth::require_enabled(&user)?;

            if let Some(two_factor) = user_repo::get_2fa(&state.db, user.id).await? {
                if two_factor.enabled {
                    let account_key = format!("otp-login:{}", user.id);
                    if state.account_limiter.check_key(&account_key).is_err() {
                        return Err(AppError::TooManyRequests(
                            "Too many verification attempts. Please try again later.".into(),
                        ));
                    }
                    let verified = match (&body.otp, &body.recovery_code) {
                        (Some(otp), _) => {
                            verify_totp_with_replay(
                                &state,
                                user.id,
                                &two_factor.secret,
                                &user.username,
                                otp,
                            )
                            .await?
                        }
                        (None, Some(code)) => verify_recovery_code(&state, user.id, code).await?,
                        _ => false,
                    };
                    if !verified {
                        return Err(AppError::Unauthorized(
                            "Two-factor code required or invalid".into(),
                        ));
                    }
                }
            }

            let (token, _sid) =
                issue_session_token(&state, user.id, &user.role, user.auth_epoch).await?;

            let cookie = build_auth_cookie(
                &token,
                state.config.jwt_expiry_hours,
                state.config.secure_cookie,
            );

            remember_client(client);
            let caller = Caller::new(&state, &user, ClientKind::Web);
            activity::record(&state.db, &caller, Action::SignIn, None, None).await;

            Ok((
                StatusCode::OK,
                [(axum::http::header::SET_COOKIE, cookie)],
                Json(AuthResponse { user }),
            ))
        }
        None => {
            // Constant-time failure: verify against pre-hashed dummy.
            verify_hash(&body.password, &state.dummy_hash).await?;

            Err(AppError::Unauthorized(
                "Invalid username or password".into(),
            ))
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/auth/logout",
    tag = "auth",
    responses((status = 200, body = LogoutResponse, description = "Clears the session cookie"))
)]
async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    // Only a valid, active session JWT can revoke anything; arbitrary or
    // unauthenticated token strings must not mutate server state.
    if let Ok(token) = extract_token(&headers) {
        if !token.starts_with(crate::db::token_repo::TOKEN_PREFIX) {
            if let Ok(claims) =
                validate_token(&token, &state.jwt_secret, state.config.jwt_expiry_hours)
            {
                let now = chrono::Utc::now().timestamp();
                // Only the currently active key may revoke the session family;
                // an already-rotated jti must not log the owner out. A failed
                // revocation is an error: reporting success would leave a
                // live session behind.
                if session_repo::is_current(&state.db, &claims.sid, &claims.jti, now).await?
                    && session_repo::revoke(&state.db, &claims.sid, claims.sub, now).await?
                {
                    if let Err(e) = crate::state::rotate_media_secret(&state).await {
                        tracing::error!("Failed to persist media secret on logout: {e}");
                    }
                }
            }
        }
    }

    let mut clear_cookie =
        "rustyfile_token=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0".to_string();
    if state.config.secure_cookie {
        clear_cookie.push_str("; Secure");
    }
    Ok((
        [(axum::http::header::SET_COOKIE, clear_cookie)],
        Json(LogoutResponse {
            message: "Logged out".into(),
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/auth/refresh",
    tag = "auth",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = RefreshResponse, description = "Rotates the session cookie"),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let token = extract_token(&headers)?;
    let claims = validate_token(&token, &state.jwt_secret, state.config.jwt_expiry_hours)?;
    let now = chrono::Utc::now().timestamp();

    if !session_repo::is_current(&state.db, &claims.sid, &claims.jti, now).await? {
        // Presenting a stale rotated key for an existing session family is
        // rotation reuse: revoke the family so a thief's descendant key dies.
        if session_repo::revoke(&state.db, &claims.sid, claims.sub, now).await? {
            if let Err(e) = crate::state::rotate_media_secret(&state).await {
                tracing::error!("Failed to persist media secret on refresh reuse: {e}");
            }
        }
        return Err(AppError::Unauthorized(
            "Session already rotated or revoked".into(),
        ));
    }

    let user = user_repo::find_by_id(&state.db, claims.sub)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
    crate::api::middleware::auth::require_enabled(&user)?;
    let new_jti = uuid::Uuid::new_v4().to_string();
    let new_expires_at = now + (state.config.jwt_expiry_hours as i64) * 3600;
    if !session_repo::rotate(
        &state.db,
        &claims.sid,
        &claims.jti,
        &new_jti,
        new_expires_at,
        now,
        state.config.session_max_age_hours,
    )
    .await?
    {
        return Err(AppError::Unauthorized(
            "Session already rotated or revoked".into(),
        ));
    }

    let new_token = create_token(
        user.id,
        &user.role,
        &claims.sid,
        &new_jti,
        &state.jwt_secret,
        state.config.jwt_expiry_hours,
    )?;

    let cookie = build_auth_cookie(
        &new_token,
        state.config.jwt_expiry_hours,
        state.config.secure_cookie,
    );

    Ok((
        [(axum::http::header::SET_COOKIE, cookie)],
        Json(RefreshResponse { user }),
    ))
}

// ── Password and two-factor authentication ────────────────────────────────

const TOTP_ISSUER: &str = "RustyDrive";
const RECOVERY_CODE_COUNT: usize = 8;

fn require_jwt(principal: &Principal) -> Result<(), AppError> {
    if principal.is_jwt() {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "This operation requires a web session".into(),
        ))
    }
}

fn totp_for(secret: &str, account: &str) -> Result<TOTP, AppError> {
    let bytes = Secret::Encoded(secret.to_string())
        .to_bytes()
        .map_err(|e| AppError::Internal(format!("Invalid TOTP secret: {e}")))?;

    TOTP::new(
        Algorithm::SHA1,
        6,
        0,
        30,
        bytes,
        Some(TOTP_ISSUER.to_string()),
        account.to_string(),
    )
    .map_err(|e| AppError::Internal(format!("TOTP setup error: {e}")))
}

/// Finds the exact matching time-step within one step of `now_secs`. The TOTP
/// is constructed with skew 0 so `check` tests only the supplied step.
fn matching_totp_step_at(
    secret: &str,
    account: &str,
    code: &str,
    now_secs: u64,
) -> Result<Option<i64>, AppError> {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let totp = totp_for(secret, account)?;
    let current_step = (now_secs / 30) as i64;
    for step in [current_step - 1, current_step, current_step + 1] {
        if step < 0 {
            continue;
        }
        if totp.check(code, (step as u64) * 30) {
            return Ok(Some(step));
        }
    }
    Ok(None)
}

/// Finds the time-step matching `code` within a one-step skew in each direction.
fn matching_totp_step(secret: &str, account: &str, code: &str) -> Result<Option<i64>, AppError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    matching_totp_step_at(secret, account, code, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_replay_records_the_true_step() {
        let secret = Secret::generate_secret().to_encoded().to_string();
        let account = "admin";
        let totp = totp_for(&secret, account).unwrap();
        let now = 1_700_000_000u64;
        let step = (now / 30) as i64;
        let code = totp.generate((step as u64) * 30);
        assert_eq!(
            matching_totp_step_at(&secret, account, &code, now).unwrap(),
            Some(step)
        );
    }
}

/// Verifies a TOTP code and atomically consumes its time-step so the same
/// code cannot be accepted again (login, enable, disable share this state).
async fn verify_totp_with_replay(
    state: &AppState,
    user_id: i64,
    secret: &str,
    account: &str,
    code: &str,
) -> Result<bool, AppError> {
    let Some(step) = matching_totp_step(secret, account, code)? else {
        return Ok(false);
    };
    session_repo::consume_totp_step(&state.db, user_id, step).await
}

async fn verify_recovery_code(
    state: &AppState,
    user_id: i64,
    code: &str,
) -> Result<bool, AppError> {
    let code = code.trim();
    if code.is_empty() || code.len() > 128 {
        return Ok(false);
    }
    let candidates = user_repo::unused_recovery_codes(&state.db, user_id).await?;

    for (id, hash) in candidates {
        if verify_hash(code, &hash).await? {
            return user_repo::mark_recovery_code_used(&state.db, id).await;
        }
    }

    Ok(false)
}

/// Argon2 is deliberately expensive: run it off the async workers, a few at a
/// time, so a burst of attempts cannot stall the server or exhaust memory.
static ARGON2_PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

async fn verify_hash(password: &str, hash: &str) -> Result<bool, AppError> {
    let _permit = ARGON2_PERMITS
        .acquire()
        .await
        .map_err(|_| AppError::Internal("Password verifier unavailable".into()))?;
    let password = password.to_string();
    let hash = hash.to_string();
    tokio::task::spawn_blocking(move || {
        let parsed = PasswordHash::new(&hash)
            .map_err(|e| AppError::Internal(format!("Password hash parse error: {e}")))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await
    .map_err(|e| AppError::Internal(format!("Password verify task failed: {e}")))?
}

async fn verify_user_password(user: &user_repo::User, password: &str) -> Result<bool, AppError> {
    verify_hash(password, &user.password_hash).await
}

/// Requires the owner's password again before an action that would let a
/// stolen session keep access. Fails with 403 so clients do not treat a
/// mistyped password as an expired session.
pub(crate) async fn reauthenticate(
    state: &AppState,
    headers: &HeaderMap,
    peer_addr: SocketAddr,
    user_id: i64,
    password: &str,
) -> Result<(), AppError> {
    let client_ip =
        crate::api::extract_client_ip(headers, Some(peer_addr), &state.config.trusted_proxies);
    if state
        .login_limiter
        .check_key(&crate::api::rate_limit_key(&client_ip))
        .is_err()
        || state
            .account_limiter
            .check_key(&format!("reauth:{user_id}"))
            .is_err()
    {
        return Err(AppError::TooManyRequests(
            "Too many attempts. Please try again later.".into(),
        ));
    }
    if password.len() > state.config.max_password_length {
        return Err(AppError::Forbidden("Password is incorrect".into()));
    }
    let user = user_repo::find_by_id(&state.db, user_id)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
    if !verify_user_password(&user, password).await? {
        return Err(AppError::Forbidden("Password is incorrect".into()));
    }
    Ok(())
}

fn generate_recovery_code() -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    format!("{}-{}", &raw[..5], &raw[5..10])
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
    /// Also revoke all API tokens (signs the mobile app out).
    #[serde(default)]
    revoke_tokens: bool,
}

#[utoipa::path(
    post,
    path = "/api/auth/password",
    tag = "auth",
    security(("bearer_auth" = [])),
    request_body = ChangePasswordRequest,
    responses(
        (status = 204, description = "Password changed"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody, description = "Requires a web session"),
    )
)]
async fn change_password(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<ChangePasswordRequest>,
) -> Result<StatusCode, AppError> {
    require_jwt(&principal)?;
    require_fresh_principal(&state, &principal).await?;

    let client_ip =
        crate::api::extract_client_ip(&headers, Some(peer_addr), &state.config.trusted_proxies);
    if state
        .login_limiter
        .check_key(&crate::api::rate_limit_key(&client_ip))
        .is_err()
        || state
            .account_limiter
            .check_key(&format!("pw-reauth:{}", user.id))
            .is_err()
    {
        return Err(AppError::TooManyRequests(
            "Too many attempts. Please try again later.".into(),
        ));
    }

    if body.current_password.len() > state.config.max_password_length
        || body.new_password.len() > state.config.max_password_length
    {
        return Err(AppError::BadRequest(format!(
            "Password must not exceed {} characters",
            state.config.max_password_length
        )));
    }

    let fresh_user = user_repo::find_by_id(&state.db, user.id)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
    if !verify_user_password(&fresh_user, &body.current_password).await? {
        return Err(AppError::Unauthorized(
            "Current password is incorrect".into(),
        ));
    }
    if body.new_password.len() < state.config.min_password_length {
        return Err(AppError::BadRequest(format!(
            "Password must be at least {} characters",
            state.config.min_password_length
        )));
    }

    let hash = user_repo::hash_password(&body.new_password)?;
    let now = chrono::Utc::now().timestamp();
    let changed = user_repo::update_password_and_revoke(
        &state.db,
        user.id,
        &fresh_user.password_hash,
        &hash,
        now,
    )
    .await?;
    if !changed {
        return Err(AppError::Unauthorized(
            "Password changed concurrently; please retry".into(),
        ));
    }

    // Credential change invalidates every existing session, API token and
    // signed media URL. The `revoke_tokens` flag is kept for API compatibility;
    // revocation is now always performed.
    let _ = body.revoke_tokens;
    if let Err(e) = crate::state::rotate_media_secret(&state).await {
        tracing::error!("Failed to persist media secret on password change: {e}");
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TwoFactorSetupResponse {
    /// Base32 TOTP secret (also embedded in `otpauth_uri`).
    secret: String,
    otpauth_uri: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct SetupTwoFactorRequest {
    /// The account password, re-entered.
    password: String,
}

#[utoipa::path(
    post,
    path = "/api/auth/2fa/setup",
    tag = "auth",
    request_body = SetupTwoFactorRequest,
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TwoFactorSetupResponse, description = "Scan the URI with an authenticator app, then confirm with /2fa/enable"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody, description = "Requires a web session"),
        (status = 409, body = crate::api::openapi::ErrorBody, description = "2FA already enabled"),
    )
)]
async fn setup_2fa(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<SetupTwoFactorRequest>,
) -> Result<Json<TwoFactorSetupResponse>, AppError> {
    require_jwt(&principal)?;
    reauthenticate(&state, &headers, peer_addr, user.id, &body.password).await?;
    require_fresh_principal(&state, &principal).await?;

    if let Some(existing) = user_repo::get_2fa(&state.db, user.id).await? {
        if existing.enabled {
            return Err(AppError::Conflict(
                "Two-factor authentication is already enabled".into(),
            ));
        }
    }

    let secret = Secret::generate_secret().to_encoded().to_string();
    user_repo::upsert_2fa_secret(&state.db, user.id, &secret).await?;

    let totp = totp_for(&secret, &user.username)?;

    Ok(Json(TwoFactorSetupResponse {
        otpauth_uri: totp.get_url(),
        secret,
    }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct EnableTwoFactorRequest {
    code: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct EnableTwoFactorResponse {
    /// Shown exactly once; each code works once instead of a TOTP code.
    recovery_codes: Vec<String>,
}

#[utoipa::path(
    post,
    path = "/api/auth/2fa/enable",
    tag = "auth",
    security(("bearer_auth" = [])),
    request_body = EnableTwoFactorRequest,
    responses(
        (status = 200, body = EnableTwoFactorResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
async fn enable_2fa(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<EnableTwoFactorRequest>,
) -> Result<Json<EnableTwoFactorResponse>, AppError> {
    require_jwt(&principal)?;
    require_fresh_principal(&state, &principal).await?;

    let client_ip =
        crate::api::extract_client_ip(&headers, Some(peer_addr), &state.config.trusted_proxies);
    if state
        .login_limiter
        .check_key(&crate::api::rate_limit_key(&client_ip))
        .is_err()
    {
        return Err(AppError::TooManyRequests(
            "Too many verification attempts. Please try again later.".into(),
        ));
    }

    let two_factor = user_repo::get_2fa(&state.db, user.id)
        .await?
        .ok_or_else(|| AppError::BadRequest("Start two-factor setup first".into()))?;

    if two_factor.enabled {
        return Err(AppError::Conflict(
            "Two-factor authentication is already enabled".into(),
        ));
    }

    let account_key = format!("2fa-enable:{}", user.id);
    if state.account_limiter.check_key(&account_key).is_err() {
        return Err(AppError::TooManyRequests(
            "Too many verification attempts. Please try again later.".into(),
        ));
    }
    if body.code.len() > 16
        || !verify_totp_with_replay(
            &state,
            user.id,
            &two_factor.secret,
            &user.username,
            &body.code,
        )
        .await?
    {
        return Err(AppError::Unauthorized("Invalid two-factor code".into()));
    }

    let recovery_codes: Vec<String> = (0..RECOVERY_CODE_COUNT)
        .map(|_| generate_recovery_code())
        .collect();
    let mut hashes = Vec::with_capacity(recovery_codes.len());
    for code in &recovery_codes {
        hashes.push(user_repo::hash_password(code)?);
    }
    user_repo::complete_2fa_enable(&state.db, user.id, hashes).await?;

    // A security-setting change invalidates pre-existing sessions and signed URLs.
    if let Err(e) = crate::state::rotate_media_secret(&state).await {
        tracing::error!("Failed to persist media secret on 2FA enable: {e}");
    }

    Ok(Json(EnableTwoFactorResponse { recovery_codes }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct DisableTwoFactorRequest {
    password: String,
    otp: Option<String>,
    recovery_code: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/auth/2fa/disable",
    tag = "auth",
    security(("bearer_auth" = [])),
    request_body = DisableTwoFactorRequest,
    responses(
        (status = 204, description = "Two-factor authentication disabled"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
async fn disable_2fa(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<DisableTwoFactorRequest>,
) -> Result<StatusCode, AppError> {
    require_jwt(&principal)?;
    require_fresh_principal(&state, &principal).await?;

    let client_ip =
        crate::api::extract_client_ip(&headers, Some(peer_addr), &state.config.trusted_proxies);
    let account_key = format!("2fa-disable:{}", user.id);
    if state
        .login_limiter
        .check_key(&crate::api::rate_limit_key(&client_ip))
        .is_err()
        || state.account_limiter.check_key(&account_key).is_err()
    {
        return Err(AppError::TooManyRequests(
            "Too many verification attempts. Please try again later.".into(),
        ));
    }
    if body.password.len() > state.config.max_password_length
        || body.otp.as_deref().is_some_and(|v| v.len() > 16)
        || body.recovery_code.as_deref().is_some_and(|v| v.len() > 128)
    {
        return Err(AppError::BadRequest("Invalid verification input".into()));
    }

    let fresh_user = user_repo::find_by_id(&state.db, user.id)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;
    if !verify_user_password(&fresh_user, &body.password).await? {
        return Err(AppError::Unauthorized("Password is incorrect".into()));
    }

    let two_factor = user_repo::get_2fa(&state.db, user.id)
        .await?
        .filter(|two_factor| two_factor.enabled)
        .ok_or_else(|| AppError::BadRequest("Two-factor authentication is not enabled".into()))?;

    let verified = match (&body.otp, &body.recovery_code) {
        (Some(otp), _) => {
            verify_totp_with_replay(&state, user.id, &two_factor.secret, &user.username, otp)
                .await?
        }
        (None, Some(code)) => verify_recovery_code(&state, user.id, code).await?,
        _ => false,
    };
    if !verified {
        return Err(AppError::Unauthorized(
            "Two-factor code required or invalid".into(),
        ));
    }

    let now = chrono::Utc::now().timestamp();
    let changed = user_repo::disable_2fa_if_password_matches(
        &state.db,
        user.id,
        &fresh_user.password_hash,
        now,
    )
    .await?;
    if !changed {
        return Err(AppError::Unauthorized(
            "Password changed concurrently; please retry".into(),
        ));
    }
    if let Err(e) = crate::state::rotate_media_secret(&state).await {
        tracing::error!("Failed to persist media secret on 2FA disable: {e}");
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct MeResponse {
    user: user_repo::User,
    /// Name of the shared folder in this user's root.
    shared_folder: String,
}

#[utoipa::path(
    get,
    path = "/api/auth/me",
    tag = "auth",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = MeResponse, description = "The signed-in user"),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn me(
    State(state): State<AppState>,
    Extension(user): Extension<user_repo::User>,
) -> Json<MeResponse> {
    Json(MeResponse {
        user,
        shared_folder: state.shared_name.to_string(),
    })
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TwoFactorStatusResponse {
    enabled: bool,
}

#[utoipa::path(
    get,
    path = "/api/auth/2fa/status",
    tag = "auth",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TwoFactorStatusResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
async fn two_factor_status(
    State(state): State<AppState>,
    Extension(user): Extension<user_repo::User>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<TwoFactorStatusResponse>, AppError> {
    require_jwt(&principal)?;

    let enabled = user_repo::get_2fa(&state.db, user.id)
        .await?
        .map(|two_factor| two_factor.enabled)
        .unwrap_or(false);

    Ok(Json(TwoFactorStatusResponse { enabled }))
}

pub fn routes(state: AppState) -> Router<AppState> {
    let protected = Router::new()
        .route("/me", get(me))
        .route("/password", post(change_password))
        .route("/2fa/status", get(two_factor_status))
        .route("/2fa/setup", post(setup_2fa))
        .route("/2fa/enable", post(enable_2fa))
        .route("/2fa/disable", post(disable_2fa))
        .route_layer(middleware::from_fn_with_state(state, require_auth));

    Router::new()
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/refresh", post(refresh))
        .merge(protected)
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024))
}
