//! The activity feed. An admin sees every row; others see what they did and
//! what happened in the shared folder.

use std::collections::HashMap;

use axum::extract::{Extension, Query, State};
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::require_auth;
use crate::db::user_repo;
use crate::error::AppError;
use crate::services::access::{Caller, USERS_DIR};
use crate::services::activity::{self, Row};
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 100;
const MAX_LIMIT: u32 = 500;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ActivityQuery {
    /// Return rows older than this id (the previous response's `next_before`).
    before: Option<i64>,
    /// Maximum rows to return (1-500, default 100).
    limit: Option<u32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ActivityEntry {
    id: i64,
    ts: i64,
    username: String,
    /// `upload`, `edit`, `move`, `trash`, `download`, `sign_in` and so on.
    action: String,
    /// The file as the reader names it, or for a user change the account.
    /// Absent when there is none or the reader may not see it. An admin sees
    /// another user's private file as `<username>/<path>`.
    path: Option<String>,
    /// Where a copy, move or extraction went.
    dest_path: Option<String>,
    /// `web`, `api_token`, `webdav` or `signed_url`.
    client: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ActivityResponse {
    /// Newest first.
    entries: Vec<ActivityEntry>,
    /// Pass as `before` for older rows; absent when there are none.
    next_before: Option<i64>,
}

/// Names stored paths for one reader.
struct Names<'a> {
    caller: &'a Caller,
    /// Private folder to username; filled for admins only.
    homes: HashMap<String, String>,
}

impl Names<'_> {
    fn path(&self, stored: &str) -> Option<String> {
        if let Some(path) = self.caller.scope.virtual_path(stored) {
            return Some(path);
        }
        if !self.caller.is_admin {
            return None;
        }
        let (home, rest) = match stored.strip_prefix(USERS_DIR) {
            Some(below) => {
                let folder = below.trim_start_matches('/').split('/').next()?;
                let home = format!("{USERS_DIR}/{folder}");
                let rest = stored.strip_prefix(&home)?;
                (home, rest.trim_start_matches('/'))
            }
            None => (String::new(), stored),
        };
        let owner = self
            .homes
            .get(&home)
            .map_or("(deleted user)", String::as_str);
        Some(if rest.is_empty() {
            owner.to_string()
        } else {
            format!("{owner}/{rest}")
        })
    }

    fn entry(&self, row: Row) -> ActivityEntry {
        // Account changes name a user, not a file.
        let account = row.action.ends_with("_user");
        let show = |value: Option<String>| match value {
            Some(value) if account => Some(value),
            Some(value) => self.path(&value),
            None => None,
        };
        ActivityEntry {
            id: row.id,
            ts: row.ts,
            username: row.username,
            path: show(row.path),
            dest_path: show(row.dest_path),
            action: row.action,
            client: row.client,
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/activity",
    tag = "activity",
    security(("bearer_auth" = [])),
    params(ActivityQuery),
    responses(
        (status = 200, body = ActivityResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_activity(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ActivityQuery>,
) -> Result<Json<ActivityResponse>, AppError> {
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let only = (!caller.is_admin).then_some(&caller);
    let mut rows = activity::list(&state.db, only, query.before, limit + 1).await?;
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_before = if more {
        rows.last().map(|row| row.id)
    } else {
        None
    };

    let homes = if caller.is_admin {
        user_repo::list(&state.db)
            .await?
            .into_iter()
            .map(|user| (user.home, user.username))
            .collect()
    } else {
        HashMap::new()
    };
    let names = Names {
        caller: &caller,
        homes,
    };
    let entries = rows.into_iter().map(|row| names.entry(row)).collect();

    Ok(Json(ActivityResponse {
        entries,
        next_before,
    }))
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_activity))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
