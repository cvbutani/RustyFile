use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, Response, StatusCode};
use axum::middleware;
use axum::routing::get;
use axum::{body::Body, Router};
use serde::Deserialize;
use tokio_util::io::ReaderStream;

use crate::api::middleware::auth::require_auth;
use crate::error::AppError;
use crate::services::access::Caller;
use crate::services::thumbnail::ThumbnailGenerator;
use crate::state::AppState;

/// Thumbnails are content-addressed by source path, so clients may cache for a
/// day, but only privately (never in shared caches).
const THUMB_CACHE_CONTROL: &str = "private, max-age=86400, immutable";

/// Thumbnail edge sizes the server is willing to generate.
const ALLOWED_SIZES: [u32; 5] = [64, 128, 256, 300, 512];
const DEFAULT_SIZE: u32 = 300;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ThumbQuery {
    /// Longest edge in pixels: 64, 128, 256, 300 (default) or 512.
    size: Option<u32>,
}

#[utoipa::path(
    get,
    path = "/api/thumbs/{path}",
    tag = "media",
    security(("bearer_auth" = [])),
    params(
        ("path" = String, Path, description = "Image or video path relative to the storage root"),
        ThumbQuery
    ),
    responses(
        (status = 200, description = "JPEG thumbnail (cached)", content_type = "image/jpeg"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
        (status = 429, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn thumbnail(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Query(query): Query<ThumbQuery>,
    Extension(caller): Extension<Caller>,
) -> Result<Response<Body>, AppError> {
    let size = query.size.unwrap_or(DEFAULT_SIZE);
    if !ALLOWED_SIZES.contains(&size) {
        return Err(AppError::BadRequest(format!(
            "Unsupported thumbnail size {size}; allowed: {ALLOWED_SIZES:?}"
        )));
    }

    let resolved = caller
        .scope
        .resolve(&state.canonical_root, &user_path)?
        .path;

    let thumb_path = state.thumb_worker.get_or_generate(&resolved, size).await?;

    let file = tokio::fs::File::open(&thumb_path)
        .await
        .map_err(AppError::Io)?;
    let meta = file.metadata().await.map_err(AppError::Io)?;
    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CONTENT_LENGTH, meta.len())
        .header(header::CACHE_CONTROL, THUMB_CACHE_CONTROL)
        // The same path is another file for another user of this browser.
        .header(header::VARY, "Cookie, Authorization")
        .body(body)?)
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/{*path}", get(thumbnail))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
