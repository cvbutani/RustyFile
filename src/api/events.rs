//! Server-Sent Events endpoint streaming live filesystem change events.

use crate::error::AppError;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

use axum::extract::{Extension, State};
use axum::middleware;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::Router;
use futures_util::stream::Stream;
use tokio::sync::broadcast::error::RecvError;

use crate::api::middleware::auth::{principal_is_active, require_auth, Principal};
use crate::services::access::{Caller, Scope};
use crate::services::watcher::FsEvent;
use crate::state::AppState;

/// Keep-alive comment interval; keeps proxies and browsers from timing out
/// the stream during quiet periods.
const KEEP_ALIVE_SECS: u64 = 15;

/// Concurrent event streams: far above what one owner's devices need.
static STREAM_PERMITS: Semaphore = Semaphore::const_new(64);

/// Streams one user may hold, so that no one can use up everyone's.
const STREAMS_PER_USER: usize = 16;
static USER_STREAMS: LazyLock<Mutex<HashMap<i64, usize>>> = LazyLock::new(Mutex::default);

/// One of a user's streams, given back when dropped.
struct UserStream(i64);

impl UserStream {
    fn open(user_id: i64) -> Result<Self, AppError> {
        let mut streams = USER_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        let open = streams.entry(user_id).or_default();
        if *open >= STREAMS_PER_USER {
            return Err(AppError::TooManyRequests(
                "Too many open event streams".into(),
            ));
        }
        *open += 1;
        Ok(Self(user_id))
    }
}

impl Drop for UserStream {
    fn drop(&mut self) {
        let mut streams = USER_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(open) = streams.get_mut(&self.0) {
            *open = open.saturating_sub(1);
        }
    }
}

/// `GET /api/events` — long-lived SSE stream of filesystem change events.
///
/// Each event's data field is a JSON-serialized [`crate::services::watcher::FsEvent`],
/// e.g. `{"type":"dir_changed","path":"some/dir"}`. Lagged receivers skip
/// missed events rather than erroring; the stream ends only when the
/// broadcast channel closes (shutdown).
#[utoipa::path(
    get,
    path = "/api/events",
    tag = "events",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, description = "Server-Sent Events stream of filesystem changes (`FsEvent` JSON payloads)", content_type = "text/event-stream"),
        (status = 401, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn stream_events(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(principal): Extension<Principal>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, AppError> {
    let permit = (
        UserStream::open(caller.user_id)?,
        STREAM_PERMITS
            .try_acquire()
            .map_err(|_| AppError::TooManyRequests("Too many open event streams".into()))?,
    );
    let rx = state.fs_events.subscribe();
    let mut check = tokio::time::interval(Duration::from_secs(KEEP_ALIVE_SECS));
    check.tick().await;

    let stream = futures_util::stream::unfold(
        (rx, state, principal, check, permit, caller.scope),
        |(mut rx, state, principal, mut check, permit, scope)| async move {
            loop {
                tokio::select! {
                    _ = check.tick() => {
                        if !principal_is_active(&state, &principal).await {
                            return None;
                        }
                    }
                    msg = rx.recv() => match msg {
                        Ok(fs_event) => {
                            // Other users' folders make no sound.
                            let Some(fs_event) = seen_by(&scope, fs_event) else {
                                continue;
                            };
                            match Event::default().json_data(&fs_event) {
                                Ok(event) => return Some((Ok(event), (rx, state, principal, check, permit, scope))),
                                Err(e) => {
                                    tracing::error!("Failed to serialize fs event: {e}");
                                    continue;
                                }
                            }
                        }
                        // Missed events are fine: the client refetches the listing
                        // on the next event it does see.
                        Err(RecvError::Lagged(skipped)) => {
                            tracing::debug!(skipped, "SSE subscriber lagged; skipping events");
                            continue;
                        }
                        Err(RecvError::Closed) => return None,
                    }
                }
            }
        },
    );

    Ok(
        Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(KEEP_ALIVE_SECS))),
    )
}

/// The event as this user may see it.
fn seen_by(scope: &Scope, event: FsEvent) -> Option<FsEvent> {
    match event {
        FsEvent::DirChanged { path } => scope
            .virtual_path(&path)
            .map(|path| FsEvent::DirChanged { path }),
    }
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(stream_events))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
