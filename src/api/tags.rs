//! Tags: one shared list of names and colors, attached to files and folders.
//! Anyone may create a tag and put it on an item they can access; only its
//! creator or an administrator may rename, recolor or delete it.

use std::collections::BTreeMap;

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{get, patch, put};
use axum::{Json, Router};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::api::annotated;
use crate::api::middleware::auth::require_auth;
use crate::db;
use crate::error::AppError;
use crate::services::access::{Caller, SHARED_DIR};
use crate::services::activity::{self, Action};
use crate::state::AppState;

const MAX_NAME_CHARS: usize = 50;
const MAX_TAGS: i64 = 200;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct Tag {
    id: i64,
    name: String,
    /// `#rrggbb`.
    color: String,
    /// Whether the caller may rename, recolor or delete it.
    can_edit: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TagListResponse {
    tags: Vec<Tag>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TaggedItem {
    path: String,
    is_dir: bool,
    tag_ids: Vec<i64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct TaggedResponse {
    items: Vec<TaggedItem>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct CreateTagRequest {
    name: String,
    color: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub(crate) struct UpdateTagRequest {
    name: Option<String>,
    color: Option<String>,
}

fn check_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(AppError::BadRequest(format!(
            "A tag name takes 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    Ok(name.to_string())
}

fn check_color(color: &str) -> Result<String, AppError> {
    match color.strip_prefix('#') {
        Some(hex) if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Ok(color.to_ascii_lowercase())
        }
        _ => Err(AppError::BadRequest("A color is written #rrggbb".into())),
    }
}

fn not_found() -> AppError {
    AppError::NotFound("Tag not found".into())
}

fn taken() -> AppError {
    AppError::Conflict("A tag with this name already exists".into())
}

/// The tag `id`, with `can_edit` as it is for the caller.
async fn find(state: &AppState, caller: &Caller, id: i64) -> Result<Tag, AppError> {
    let (user_id, is_admin) = (caller.user_id, caller.is_admin);
    db::interact(&state.db, move |conn| {
        conn.query_row(
            "SELECT id, name, color, created_by FROM tags WHERE id = ?1",
            params![id],
            |row| {
                Ok(Tag {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    color: row.get(2)?,
                    can_edit: is_admin || row.get::<_, i64>(3)? == user_id,
                })
            },
        )
        .optional()
    })
    .await?
    .ok_or_else(not_found)
}

#[utoipa::path(
    get,
    path = "/api/tags",
    tag = "tags",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TagListResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_tags(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<TagListResponse>, AppError> {
    let (user_id, is_admin) = (caller.user_id, caller.is_admin);
    let tags = db::interact(&state.db, move |conn| {
        let mut stmt =
            conn.prepare("SELECT id, name, color, created_by FROM tags ORDER BY name")?;
        let tags = stmt
            .query_map([], |row| {
                Ok(Tag {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    color: row.get(2)?,
                    can_edit: is_admin || row.get::<_, i64>(3)? == user_id,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tags)
    })
    .await?;
    Ok(Json(TagListResponse { tags }))
}

#[utoipa::path(
    post,
    path = "/api/tags",
    tag = "tags",
    security(("bearer_auth" = [])),
    request_body = CreateTagRequest,
    responses(
        (status = 201, body = Tag),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn create_tag(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<CreateTagRequest>,
) -> Result<(StatusCode, Json<Tag>), AppError> {
    let name = check_name(&body.name)?;
    let color = check_color(&body.color)?;
    let user_id = caller.user_id;
    let now = chrono::Utc::now().timestamp();
    let (stored_name, stored_color) = (name.clone(), color.clone());
    let (count, id) = db::interact(&state.db, move |conn| {
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))?;
        if count >= MAX_TAGS {
            return Ok((count, None));
        }
        let added = conn.execute(
            "INSERT OR IGNORE INTO tags (name, color, created_by, created_at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![stored_name, stored_color, user_id, now],
        )?;
        Ok((count, (added > 0).then(|| conn.last_insert_rowid())))
    })
    .await?;
    let Some(id) = id else {
        return Err(if count >= MAX_TAGS {
            AppError::Conflict(format!("No more than {MAX_TAGS} tags"))
        } else {
            taken()
        });
    };
    activity::record(&state.db, &caller, Action::CreateTag, None, None).await;
    let tag = Tag {
        id,
        name,
        color,
        can_edit: true,
    };
    Ok((StatusCode::CREATED, Json(tag)))
}

#[utoipa::path(
    patch,
    path = "/api/tags/{id}",
    tag = "tags",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "Tag id")),
    request_body = UpdateTagRequest,
    responses(
        (status = 200, body = Tag),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 409, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn update_tag(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateTagRequest>,
) -> Result<Json<Tag>, AppError> {
    let name = body.name.as_deref().map(check_name).transpose()?;
    let color = body.color.as_deref().map(check_color).transpose()?;
    if !find(&state, &caller, id).await?.can_edit {
        return Err(AppError::Forbidden(
            "This tag is not yours to change".into(),
        ));
    }
    let changed = db::interact(&state.db, move |conn| {
        conn.execute(
            "UPDATE OR IGNORE tags SET name = COALESCE(?2, name), color = COALESCE(?3, color) \
             WHERE id = ?1",
            params![id, name, color],
        )
    })
    .await?;
    if changed == 0 {
        return Err(taken());
    }
    activity::record(&state.db, &caller, Action::UpdateTag, None, None).await;
    Ok(Json(find(&state, &caller, id).await?))
}

#[utoipa::path(
    delete,
    path = "/api/tags/{id}",
    tag = "tags",
    security(("bearer_auth" = [])),
    params(("id" = i64, Path, description = "Tag id")),
    responses(
        (status = 204, description = "Deleted, and taken off every item"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn delete_tag(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if !find(&state, &caller, id).await?.can_edit {
        return Err(AppError::Forbidden(
            "This tag is not yours to delete".into(),
        ));
    }
    db::interact(&state.db, move |conn| {
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM tagged WHERE tag_id = ?1", params![id])?;
        tx.execute("DELETE FROM tags WHERE id = ?1", params![id])?;
        tx.commit()
    })
    .await?;
    activity::record(&state.db, &caller, Action::DeleteTag, None, None).await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/tags/assignments",
    tag = "tags",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = TaggedResponse, description = "Every tagged item the caller can access"),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_tagged(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<TaggedResponse>, AppError> {
    // Filtered in the query, so that other users' rows are not even read.
    let (condition, mut values) = caller.scope.sql_condition("path");
    // The condition covers what is inside the shared folder, not the folder.
    values.push(SHARED_DIR.to_string());
    let rows = db::interact(&state.db, move |conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT path, tag_id FROM tagged WHERE trash_id = 0 AND ({condition} OR path = ?) \
             ORDER BY path, tag_id"
        ))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
    .await?;

    let mut by_path: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for (path, tag_id) in rows {
        by_path.entry(path).or_default().push(tag_id);
    }

    // An item changed outside the server may be gone.
    let mut items = Vec::with_capacity(by_path.len());
    for (stored, tag_ids) in by_path {
        let Some(path) = caller.scope.virtual_path(&stored).filter(|p| !p.is_empty()) else {
            continue;
        };
        let Ok(resolved) = caller.scope.resolve(&state.canonical_root, &path) else {
            continue;
        };
        if let Ok(metadata) = tokio::fs::symlink_metadata(&resolved.path).await {
            items.push(TaggedItem {
                path,
                is_dir: metadata.is_dir(),
                tag_ids,
            });
        }
    }
    Ok(Json(TaggedResponse { items }))
}

#[utoipa::path(
    put,
    path = "/api/tags/{id}/files/{path}",
    tag = "tags",
    security(("bearer_auth" = [])),
    params(
        ("id" = i64, Path, description = "Tag id"),
        ("path" = String, Path, description = "File or folder to tag")
    ),
    responses(
        (status = 204, description = "Tagged"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn tag_item(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path((id, path)): Path<(i64, String)>,
) -> Result<StatusCode, AppError> {
    let rel = annotated::item(&state, &caller, &path).await?;
    find(&state, &caller, id).await?;
    let stored = rel.clone();
    let added = db::interact(&state.db, move |conn| {
        conn.execute(
            "INSERT OR IGNORE INTO tagged (tag_id, path) VALUES (?1, ?2)",
            params![id, stored],
        )
    })
    .await?;
    if added > 0 {
        activity::record(&state.db, &caller, Action::Tag, Some(&rel), None).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/api/tags/{id}/files/{path}",
    tag = "tags",
    security(("bearer_auth" = [])),
    params(
        ("id" = i64, Path, description = "Tag id"),
        ("path" = String, Path, description = "File or folder to untag")
    ),
    responses(
        (status = 204, description = "Untagged"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 403, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn untag_item(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path((id, path)): Path<(i64, String)>,
) -> Result<StatusCode, AppError> {
    let rel = annotated::item(&state, &caller, &path).await?;
    let stored = rel.clone();
    let removed = db::interact(&state.db, move |conn| {
        conn.execute(
            "DELETE FROM tagged WHERE tag_id = ?1 AND path = ?2 AND trash_id = 0",
            params![id, stored],
        )
    })
    .await?;
    if removed > 0 {
        activity::record(&state.db, &caller, Action::Untag, Some(&rel), None).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_tags).post(create_tag))
        .route("/assignments", get(list_tagged))
        .route("/{id}", patch(update_tag).delete(delete_tag))
        .route("/{id}/files/{*path}", put(tag_item).delete(untag_item))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
