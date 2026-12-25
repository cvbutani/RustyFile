//! Favorites (starred paths) and the recent-files feed.

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{get, put};
use axum::{Json, Router};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::require_auth;
use crate::db;
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::file_ops;
use crate::state::AppState;

const DEFAULT_RECENT_LIMIT: u32 = 50;
const MAX_RECENT_LIMIT: u32 = 200;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct FavoritesResponse {
    favorites: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct RecentEntry {
    path: String,
    kind: String,
    ts: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct RecentResponse {
    entries: Vec<RecentEntry>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RecentQuery {
    /// Maximum entries to return (1-200, default 50).
    limit: Option<u32>,
}

/// Favorites on `from`, or below it, whose file is there now.
pub(crate) async fn live_favorites(
    pool: &deadpool_sqlite::Pool,
    canonical_root: &std::path::Path,
    from: &str,
) -> Result<Vec<String>, AppError> {
    let paths = db::interact(pool, |conn| {
        let mut stmt = conn.prepare("SELECT DISTINCT path FROM favorites")?;
        let paths = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(paths)
    })
    .await?;
    Ok(file_ops::live_under(canonical_root, paths, from).await)
}

/// Carries `paths`, taken from [`live_favorites`], over to `to` after a rename.
pub(crate) async fn move_favorites(
    pool: &deadpool_sqlite::Pool,
    paths: Vec<String>,
    from: &str,
    to: &str,
) -> Result<(), AppError> {
    let moves = file_ops::rekeyed(paths, from, to);
    db::interact(pool, move |conn| {
        let tx = conn.transaction()?;
        for (old, new) in &moves {
            tx.execute(
                "UPDATE OR REPLACE favorites SET path = ?2 WHERE path = ?1",
                params![old, new],
            )?;
        }
        tx.commit()
    })
    .await
}

#[utoipa::path(
    get,
    path = "/api/favorites",
    tag = "files",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, body = FavoritesResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_favorites(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<FavoritesResponse>, AppError> {
    let user_id = caller.user_id;
    let paths = db::interact(&state.db, move |conn| {
        let mut stmt = conn
            .prepare("SELECT path FROM favorites WHERE user_id = ?1 ORDER BY created_at DESC")?;
        let paths = stmt
            .query_map(params![user_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(paths)
    })
    .await?;

    // Hide favorites whose file was deleted or is no longer the user's to see.
    let mut alive = Vec::with_capacity(paths.len());
    for path in paths {
        let Some(path) = caller.scope.virtual_path(&path) else {
            continue;
        };
        if let Ok(resolved) = caller.scope.resolve(&state.canonical_root, &path) {
            if tokio::fs::symlink_metadata(&resolved.path).await.is_ok() {
                alive.push(path);
            }
        }
    }

    Ok(Json(FavoritesResponse { favorites: alive }))
}

#[utoipa::path(
    put,
    path = "/api/favorites/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "Path to star")),
    responses(
        (status = 204, description = "Favorited"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn add_favorite(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(path): Path<String>,
) -> Result<StatusCode, AppError> {
    let resolved = caller.scope.resolve(&state.canonical_root, &path)?;
    tokio::fs::symlink_metadata(&resolved.path)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;

    let now = chrono::Utc::now().timestamp();
    let user_id = caller.user_id;
    let path = caller.scope.physical(&path)?;
    db::interact(&state.db, move |conn| {
        conn.execute(
            "INSERT OR IGNORE INTO favorites (user_id, path, created_at) VALUES (?1, ?2, ?3)",
            params![user_id, path, now],
        )?;
        Ok(())
    })
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/api/favorites/{path}",
    tag = "files",
    security(("bearer_auth" = [])),
    params(("path" = String, Path, description = "Path to unstar")),
    responses(
        (status = 204, description = "Removed from favorites"),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn remove_favorite(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(path): Path<String>,
) -> Result<StatusCode, AppError> {
    let path = caller.scope.physical(&path)?;
    let user_id = caller.user_id;
    db::interact(&state.db, move |conn| {
        conn.execute(
            "DELETE FROM favorites WHERE user_id = ?1 AND path = ?2",
            params![user_id, path],
        )?;
        Ok(())
    })
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/recent",
    tag = "files",
    security(("bearer_auth" = [])),
    params(RecentQuery),
    responses(
        (status = 200, body = RecentResponse, description = "Most recently changed existing paths, newest first"),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_recent(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<RecentQuery>,
) -> Result<Json<RecentResponse>, AppError> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_RECENT_LIMIT)
        .clamp(1, MAX_RECENT_LIMIT);

    // Filtered in the query, so that other users' changes do not eat the limit.
    let (condition, mut values) = caller.scope.sql_condition("c.path");
    values.push(limit.to_string());
    let entries = db::interact(&state.db, move |conn| {
        // Latest journal row per path, excluding paths whose latest event is
        // a deletion.
        let mut stmt = conn.prepare(&format!(
            "SELECT c.path, c.kind, c.ts FROM changes c \
             JOIN (SELECT path, MAX(id) AS max_id FROM changes GROUP BY path) latest \
               ON latest.max_id = c.id \
             WHERE c.kind != 'deleted' AND c.path != '' AND {condition} \
             ORDER BY c.id DESC LIMIT CAST(? AS INTEGER)"
        ))?;
        let entries = stmt
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok(RecentEntry {
                    path: row.get(0)?,
                    kind: row.get(1)?,
                    ts: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(entries)
    })
    .await?;

    let entries = entries
        .into_iter()
        .filter_map(|mut entry| {
            entry.path = caller
                .scope
                .virtual_path(&entry.path)
                .filter(|path| !path.is_empty())?;
            Some(entry)
        })
        .collect();

    Ok(Json(RecentResponse { entries }))
}

pub fn favorite_routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_favorites))
        .route("/{*path}", put(add_favorite).delete(remove_favorite))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}

pub fn recent_routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_recent))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
