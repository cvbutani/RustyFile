use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::auth;
use crate::db::user_repo;
use crate::error::AppError;
use crate::state::AppState;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct SetupStatusResponse {
    setup_required: bool,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateAdminRequest {
    username: String,
    password: String,
    password_confirm: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct CreateAdminResponse {
    user: user_repo::User,
}

#[utoipa::path(
    get,
    path = "/api/setup/status",
    tag = "setup",
    responses((status = 200, body = SetupStatusResponse))
)]
pub(crate) async fn setup_status(State(state): State<AppState>) -> Json<SetupStatusResponse> {
    Json(SetupStatusResponse {
        setup_required: state.setup_guard.is_setup_required(),
    })
}

pub(crate) fn validate_username(username: &str) -> Result<(), AppError> {
    if username.len() < 3 || username.len() > 32 {
        return Err(AppError::BadRequest(
            "Username must be between 3 and 32 characters".into(),
        ));
    }
    if !username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(AppError::BadRequest(
            "Username may only contain letters, numbers, and underscores".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_password(state: &AppState, password: &str) -> Result<(), AppError> {
    // Prevents Argon2 DoS.
    if password.len() < state.config.min_password_length {
        return Err(AppError::BadRequest(format!(
            "Password must be at least {} characters",
            state.config.min_password_length
        )));
    }
    if password.len() > state.config.max_password_length {
        return Err(AppError::BadRequest(format!(
            "Password must not exceed {} characters",
            state.config.max_password_length
        )));
    }
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/setup/admin",
    tag = "setup",
    request_body = CreateAdminRequest,
    responses(
        (status = 201, body = CreateAdminResponse),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
        (status = 410, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create_admin(
    State(state): State<AppState>,
    Json(body): Json<CreateAdminRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    if !state.setup_guard.is_setup_allowed() {
        if !state.setup_guard.is_setup_required() {
            return Err(AppError::Conflict("Admin account already exists".into()));
        }
        return Err(AppError::SetupExpired);
    }

    let username = body.username.trim();
    validate_username(username)?;
    validate_password(&state, &body.password)?;

    if body.password != body.password_confirm {
        return Err(AppError::BadRequest("Passwords do not match".into()));
    }

    // Atomically claim the single setup slot before hashing so concurrent
    // unauthenticated requests cannot create multiple admins or pile up Argon2.
    if !state.setup_guard.try_claim() {
        if user_repo::admin_exists(&state.db).await? {
            return Err(AppError::Conflict("Admin account already exists".into()));
        }
        return Err(AppError::Conflict(
            "Setup is already in progress or complete".into(),
        ));
    }

    if user_repo::admin_exists(&state.db).await? {
        state.setup_guard.mark_complete();
        return Err(AppError::Conflict("Admin account already exists".into()));
    }

    let password_hash = match user_repo::hash_password(&body.password) {
        Ok(hash) => hash,
        Err(e) => {
            state.setup_guard.release_claim();
            return Err(e);
        }
    };
    // The first admin's private folder is the storage root itself.
    let created =
        user_repo::create_user(&state.db, username, &password_hash, "admin", "", None).await;
    let user = match created {
        Ok(user) => user,
        Err(AppError::Database(ref e)) if e.to_string().contains("UNIQUE constraint failed") => {
            state.setup_guard.release_claim();
            return Err(AppError::Conflict("Username already taken".into()));
        }
        Err(e) => {
            state.setup_guard.release_claim();
            return Err(e);
        }
    };

    state.setup_guard.mark_complete();

    let (token, _sid) =
        auth::issue_session_token(&state, user.id, &user.role, user.auth_epoch).await?;

    let cookie = auth::build_auth_cookie(
        &token,
        state.config.jwt_expiry_hours,
        state.config.secure_cookie,
    );

    Ok((
        StatusCode::CREATED,
        [(axum::http::header::SET_COOKIE, cookie)],
        Json(CreateAdminResponse { user }),
    ))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/status", get(setup_status))
        .route("/admin", post(create_admin))
        .route_layer(axum::middleware::from_fn_with_state(
            state,
            crate::api::middleware::rate_limit::api_rate_limit,
        ))
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024))
}
