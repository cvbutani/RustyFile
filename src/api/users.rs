//! User administration. Every route needs an administrator signed in with a
//! web session: an API token cannot create accounts or reset passwords.
//!
//! The first admin owns the storage root. Only they may change their own
//! account, and it cannot be disabled, demoted or deleted.

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{get, patch};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::{require_auth, require_fresh_principal, Principal};
use crate::api::setup::{validate_password, validate_username};
use crate::db::user_repo::{self, User, UserUpdate};
use crate::db::{self, trash_repo};
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::activity::{self, Action};
use crate::services::annotations;
use crate::services::search_index::SearchIndex;
use crate::services::{trash, versions};
use crate::state::AppState;

const ROLES: [&str; 2] = ["admin", "user"];

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct UserEntry {
    #[serde(flatten)]
    user: User,
    /// The first admin, whose folder is the storage root.
    owner: bool,
}

impl From<User> for UserEntry {
    fn from(user: User) -> Self {
        let owner = user.home.is_empty();
        Self { user, owner }
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct UserListResponse {
    users: Vec<UserEntry>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateUserRequest {
    username: String,
    password: String,
    /// `admin` or `user` (default).
    role: Option<String>,
    /// Largest size of the private folder; absent or 0 is unlimited.
    quota_bytes: Option<u64>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct UpdateUserRequest {
    role: Option<String>,
    disabled: Option<bool>,
    /// Resets the password and signs the user out everywhere.
    password: Option<String>,
    /// 0 removes the quota.
    quota_bytes: Option<u64>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteUserQuery {
    /// Also delete the private folder with its history and trash. Without
    /// this the folder stays on disk, out of every user's reach.
    delete_files: Option<bool>,
}

/// The gate of every route here.
pub(crate) async fn require_admin(
    state: &AppState,
    caller: &Caller,
    principal: &Principal,
) -> Result<(), AppError> {
    caller.require_admin()?;
    if !principal.is_jwt() {
        return Err(AppError::Forbidden(
            "Administration needs a web session".into(),
        ));
    }
    require_fresh_principal(state, principal).await
}

fn check_role(role: &str) -> Result<(), AppError> {
    if ROLES.contains(&role) {
        Ok(())
    } else {
        Err(AppError::BadRequest("Role must be admin or user".into()))
    }
}

async fn hash(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || user_repo::hash_password(&password))
        .await
        .map_err(|e| AppError::Internal(format!("password task failed: {e}")))?
}

async fn find(state: &AppState, id: i64) -> Result<User, AppError> {
    user_repo::find_by_id(&state.db, id)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".into()))
}

#[utoipa::path(
    get,
    path = "/api/users",
    tag = "users",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = UserListResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_users(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<UserListResponse>, AppError> {
    require_admin(&state, &caller, &principal).await?;
    let users = user_repo::list(&state.db)
        .await?
        .into_iter()
        .map(UserEntry::from)
        .collect();
    Ok(Json(UserListResponse { users }))
}

#[utoipa::path(
    post,
    path = "/api/users",
    tag = "users",
    security(("bearer_auth" = [])),
    request_body = CreateUserRequest,
    responses(
        (status = 201, body = UserEntry),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create_user(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<CreateUserRequest>,
) -> Result<(StatusCode, Json<UserEntry>), AppError> {
    require_admin(&state, &caller, &principal).await?;
    let username = body.username.trim();
    validate_username(username)?;
    validate_password(&state, &body.password)?;
    let role = body.role.as_deref().unwrap_or("user");
    check_role(role)?;
    // Without regard to case: two such accounts could not be told apart.
    let taken = user_repo::list(&state.db)
        .await?
        .iter()
        .any(|user| user.username.eq_ignore_ascii_case(username));
    if taken {
        return Err(AppError::Conflict("Username is already taken".into()));
    }

    let password_hash = hash(body.password).await?;
    let home = user_repo::new_home();
    tokio::fs::create_dir_all(state.canonical_root.join(&home)).await?;
    let user = user_repo::create_user(
        &state.db,
        username,
        &password_hash,
        role,
        &home,
        body.quota_bytes.filter(|bytes| *bytes > 0),
    )
    .await?;
    record(&state, &caller, Action::CreateUser, &user.username).await;

    Ok((StatusCode::CREATED, Json(user.into())))
}

#[utoipa::path(
    patch,
    path = "/api/users/{id}",
    tag = "users",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "User id")),
    request_body = UpdateUserRequest,
    responses(
        (status = 200, body = UserEntry),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn update_user(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateUserRequest>,
) -> Result<Json<UserEntry>, AppError> {
    require_admin(&state, &caller, &principal).await?;
    let user = find(&state, id).await?;
    let myself = user.id == caller.user_id;
    let owner = user.home.is_empty();
    if owner && !myself {
        return Err(AppError::Forbidden(
            "Only the first admin can change that account".into(),
        ));
    }
    let demoted = body.role.as_deref().is_some_and(|role| role != "admin");
    if (owner || myself) && (demoted || body.disabled == Some(true)) {
        return Err(AppError::Forbidden(
            "This account cannot be disabled or demoted".into(),
        ));
    }
    if myself && body.password.is_some() {
        return Err(AppError::BadRequest(
            "Change your own password under Settings".into(),
        ));
    }
    if let Some(role) = &body.role {
        check_role(role)?;
    }
    let password_hash = match body.password {
        Some(password) => {
            validate_password(&state, &password)?;
            Some(hash(password).await?)
        }
        None => None,
    };

    let revokes = password_hash.is_some() || body.disabled == Some(true);
    user_repo::update(
        &state.db,
        id,
        UserUpdate {
            role: body.role,
            disabled: body.disabled,
            quota_bytes: body.quota_bytes.map(|bytes| (bytes > 0).then_some(bytes)),
            password_hash,
        },
    )
    .await?;
    if revokes {
        // Ends the signed media URLs handed out before.
        if let Err(e) = crate::state::rotate_media_secret(&state).await {
            tracing::error!("Failed to persist media secret after a user change: {e}");
        }
    }
    record(&state, &caller, Action::UpdateUser, &user.username).await;

    Ok(Json(find(&state, id).await?.into()))
}

#[utoipa::path(
    delete,
    path = "/api/users/{id}",
    tag = "users",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "User id"), DeleteUserQuery),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn delete_user(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<i64>,
    Query(query): Query<DeleteUserQuery>,
) -> Result<StatusCode, AppError> {
    require_admin(&state, &caller, &principal).await?;
    let user = find(&state, id).await?;
    if user.home.is_empty() || user.id == caller.user_id {
        return Err(AppError::Forbidden("This account cannot be deleted".into()));
    }

    let delete_files_too = query.delete_files.unwrap_or(false);
    if delete_files_too {
        // Shut out first: if removing the files fails, the request can be
        // repeated, and nothing is written into the folder meanwhile.
        let disable = UserUpdate {
            disabled: Some(true),
            ..UserUpdate::default()
        };
        user_repo::update(&state.db, id, disable).await?;
        delete_files(&state, &user.home).await?;
    }
    // Ids can be reused, and the next holder must not inherit these.
    crate::services::shares::delete_by_user(&state.db, id).await?;
    user_repo::delete(&state.db, id).await?;
    if let Err(e) = crate::state::rotate_media_secret(&state).await {
        tracing::error!("Failed to persist media secret after deleting a user: {e}");
    }
    record(&state, &caller, Action::DeleteUser, &user.username).await;

    Ok(StatusCode::NO_CONTENT)
}

/// Removes a private folder and what the server remembers about it.
async fn delete_files(state: &AppState, home: &str) -> Result<(), AppError> {
    // Never the root: an empty folder name is the first admin's.
    if home.is_empty() {
        return Err(AppError::Forbidden("This folder cannot be deleted".into()));
    }
    let folder = state.canonical_root.join(home);
    let prefix = format!("{home}/");

    for entry in trash_repo::list(&state.db).await? {
        if entry.original_path.starts_with(&prefix) {
            trash::purge(
                &state.db,
                &state.config.data_dir,
                &state.canonical_root,
                entry.id,
            )
            .await?;
        }
    }
    match tokio::fs::remove_dir_all(&folder).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(AppError::Io(e)),
        _ => {}
    }
    versions::purge_path_versions(&state.db, &state.config.data_dir, home, None).await?;
    annotations::remove(&state.db, home).await?;
    crate::services::shares::remove_under(&state.db, home).await;

    let (low, high) = (prefix, format!("{home}0"));
    db::interact(&state.db, move |conn| {
        conn.execute(
            "DELETE FROM changes WHERE path >= ?1 AND path < ?2",
            rusqlite::params![low, high],
        )
    })
    .await?;
    crate::api::hls::evict_hls_sources(state, &folder, true).await;
    state.dir_cache.invalidate(&folder.to_string_lossy()).await;
    if let Err(e) = state.search_indexer.remove_prefix(home).await {
        tracing::warn!("Failed to drop a deleted user's files from the index: {e}");
    }
    Ok(())
}

async fn record(state: &AppState, caller: &Caller, action: Action, username: &str) {
    activity::record(&state.db, caller, action, Some(username), None).await;
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_users).post(create_user))
        .route("/{id}", patch(update_user).delete(delete_user))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
