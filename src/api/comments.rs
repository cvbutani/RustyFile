//! Flat comments on a file or folder. Whoever can access the item reads and
//! adds them; the author edits and deletes their own, an administrator may
//! delete any on an item they can access.

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{get, patch};
use axum::{Json, Router};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::api::annotated;
use crate::api::middleware::auth::require_auth;
use crate::db;
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::activity::{self, Action};
use crate::state::AppState;

const MAX_BODY_CHARS: usize = 4000;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct Comment {
    id: i64,
    username: String,
    body: String,
    created_at: i64,
    /// When the author last changed it.
    updated_at: Option<i64>,
    can_edit: bool,
    can_delete: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct CommentListResponse {
    comments: Vec<Comment>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CommentRequest {
    body: String,
}

fn check_body(body: &str) -> Result<String, AppError> {
    let body = body.trim();
    if body.is_empty() || body.chars().count() > MAX_BODY_CHARS || body.contains('\0') {
        return Err(AppError::BadRequest(format!(
            "A comment takes 1 to {MAX_BODY_CHARS} characters"
        )));
    }
    Ok(body.to_string())
}

fn not_found() -> AppError {
    AppError::NotFound("Comment not found".into())
}

/// A comment on an item the caller can access, with its stored path. Ids are
/// global, so any other answers as if it did not exist.
async fn find(state: &AppState, caller: &Caller, id: i64) -> Result<(Comment, String), AppError> {
    let (user_id, is_admin) = (caller.user_id, caller.is_admin);
    let (comment, stored) = db::interact(&state.db, move |conn| {
        conn.query_row(
            "SELECT id, username, body, created_at, updated_at, user_id, path \
             FROM comments WHERE id = ?1 AND trash_id = 0",
            params![id],
            |row| {
                let own = row.get::<_, i64>(5)? == user_id;
                Ok((
                    Comment {
                        id: row.get(0)?,
                        username: row.get(1)?,
                        body: row.get(2)?,
                        created_at: row.get(3)?,
                        updated_at: row.get(4)?,
                        can_edit: own,
                        can_delete: own || is_admin,
                    },
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .optional()
    })
    .await?
    .ok_or_else(not_found)?;
    let path = caller.scope.virtual_path(&stored).ok_or_else(not_found)?;
    annotated::item(state, caller, &path)
        .await
        .map_err(|_| not_found())?;
    Ok((comment, stored))
}

#[utoipa::path(
    get,
    path = "/api/comments/files/{path}",
    tag = "comments",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "File or folder")),
    responses(
        (status = 200, body = CommentListResponse, description = "Oldest first"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_comments(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(path): Path<String>,
) -> Result<Json<CommentListResponse>, AppError> {
    let rel = annotated::item(&state, &caller, &path).await?;
    let (user_id, is_admin) = (caller.user_id, caller.is_admin);
    let comments = db::interact(&state.db, move |conn| {
        let mut stmt = conn.prepare(
            "SELECT id, username, body, created_at, updated_at, user_id FROM comments \
             WHERE path = ?1 AND trash_id = 0 ORDER BY id",
        )?;
        let comments = stmt
            .query_map(params![rel], |row| {
                let own = row.get::<_, i64>(5)? == user_id;
                Ok(Comment {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    body: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                    can_edit: own,
                    can_delete: own || is_admin,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(comments)
    })
    .await?;
    Ok(Json(CommentListResponse { comments }))
}

#[utoipa::path(
    post,
    path = "/api/comments/files/{path}",
    tag = "comments",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "File or folder")),
    request_body = CommentRequest,
    responses(
        (status = 201, body = Comment),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn add_comment(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(path): Path<String>,
    Json(request): Json<CommentRequest>,
) -> Result<(StatusCode, Json<Comment>), AppError> {
    let body = check_body(&request.body)?;
    let rel = annotated::item(&state, &caller, &path).await?;
    let now = chrono::Utc::now().timestamp();
    let (user_id, username) = (caller.user_id, caller.username.clone());
    let (stored, author, text) = (rel.clone(), username.clone(), body.clone());
    let id = db::interact(&state.db, move |conn| {
        conn.execute(
            "INSERT INTO comments (path, user_id, username, body, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![stored, user_id, author, text, now],
        )?;
        Ok(conn.last_insert_rowid())
    })
    .await?;
    activity::record(&state.db, &caller, Action::Comment, Some(&rel), None).await;
    let comment = Comment {
        id,
        username,
        body,
        created_at: now,
        updated_at: None,
        can_edit: true,
        can_delete: true,
    };
    Ok((StatusCode::CREATED, Json(comment)))
}

#[utoipa::path(
    patch,
    path = "/api/comments/{id}",
    tag = "comments",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "Comment id")),
    request_body = CommentRequest,
    responses(
        (status = 200, body = Comment),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn edit_comment(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
    Json(request): Json<CommentRequest>,
) -> Result<Json<Comment>, AppError> {
    let body = check_body(&request.body)?;
    let (mut comment, rel) = find(&state, &caller, id).await?;
    if !comment.can_edit {
        return Err(AppError::Forbidden(
            "Only the author edits a comment".into(),
        ));
    }
    let now = chrono::Utc::now().timestamp();
    let text = body.clone();
    db::interact(&state.db, move |conn| {
        conn.execute(
            "UPDATE comments SET body = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, text, now],
        )
    })
    .await?;
    activity::record(&state.db, &caller, Action::EditComment, Some(&rel), None).await;
    comment.body = body;
    comment.updated_at = Some(now);
    Ok(Json(comment))
}

#[utoipa::path(
    delete,
    path = "/api/comments/{id}",
    tag = "comments",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "Comment id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn delete_comment(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let (comment, rel) = find(&state, &caller, id).await?;
    if !comment.can_delete {
        return Err(AppError::Forbidden(
            "Only the author or an administrator deletes a comment".into(),
        ));
    }
    db::interact(&state.db, move |conn| {
        conn.execute("DELETE FROM comments WHERE id = ?1", params![id])
    })
    .await?;
    activity::record(&state.db, &caller, Action::DeleteComment, Some(&rel), None).await;
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/files/{*path}", get(list_comments).post(add_comment))
        .route("/{id}", patch(edit_comment).delete(delete_comment))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
