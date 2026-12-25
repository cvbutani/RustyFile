//! Delta sync: the incremental change feed mobile clients replay after being
//! offline. Each entry has a monotonic id that doubles as the cursor.

use axum::extract::{Extension, Query, State};
use axum::middleware;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::middleware::auth::require_auth;
use crate::error::AppError;
use crate::services::access::{Caller, Scope};
use crate::services::change_log::{self, Change};
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 500;
const MAX_LIMIT: u32 = 1000;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ChangesQuery {
    /// Return entries with id greater than this cursor (0 = from the beginning).
    since: Option<i64>,
    /// Maximum entries to return (1-1000, default 500).
    limit: Option<u32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct ChangesResponse {
    /// Oldest first. Apply in order; entries are idempotent.
    changes: Vec<Change>,
    /// Cursor to pass as `since` on the next request.
    next_cursor: i64,
    has_more: bool,
    /// The cursor is too old (journal rows were pruned) or ahead of the
    /// journal. Discard the local cache and do a full resync from the
    /// filesystem API, then continue from `next_cursor`.
    reset: bool,
}

#[utoipa::path(
    get,
    path = "/api/changes",
    tag = "files",
    security(("bearer_auth" = [])),
    params(ChangesQuery),
    responses(
        (status = 200, body = ChangesResponse),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn list_changes(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<ChangesResponse>, AppError> {
    let since = query.since.unwrap_or(0).max(0);
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let min_id = change_log::min_id(&state.db).await?;
    let max_id = change_log::max_id(&state.db).await?.unwrap_or(0);

    // Cursor behind the pruned floor (or ahead of the journal) can't be
    // replayed; tell the client to resync.
    let reset = since > max_id || min_id.is_some_and(|min| since + 1 < min);

    if reset {
        return Ok(Json(ChangesResponse {
            changes: Vec::new(),
            next_cursor: max_id,
            has_more: false,
            reset: true,
        }));
    }

    let (changes, has_more) = change_log::list_since(&state.db, since, limit).await?;
    let next_cursor = changes.last().map(|c| c.id).unwrap_or(since);

    // The cursor counts every row, so a page may hold fewer than `limit`.
    let changes = changes
        .into_iter()
        .filter_map(|change| seen_by(&caller.scope, change))
        .collect();

    Ok(Json(ChangesResponse {
        changes,
        next_cursor,
        has_more,
        reset: false,
    }))
}

/// The change as this user may see it. A rename into their folders reads as
/// a creation and one out of them as a deletion, so neither names the far end.
fn seen_by(scope: &Scope, mut change: Change) -> Option<Change> {
    let visible = |path: &str| scope.virtual_path(path).filter(|p| !p.is_empty());
    let new = visible(&change.path);
    let old = change.old_path.as_deref().and_then(visible);
    let was_rename = change.old_path.is_some();
    match (new, old) {
        (Some(new), old) => {
            if was_rename && old.is_none() {
                change.kind = "created".into();
            }
            change.path = new;
            change.old_path = old;
        }
        (None, Some(old)) => {
            change.kind = "deleted".into();
            change.path = old;
            change.old_path = None;
        }
        (None, None) => return None,
    }
    Some(change)
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(list_changes))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
