use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Response, StatusCode};
use axum::routing::get;
use axum::{body::Body, Router};
use serde::Deserialize;
use tokio_util::io::ReaderStream;

use crate::api::middleware::auth::{authorize_media_request, MediaAuth, SignedMediaParams};
use crate::error::AppError;
use crate::services::file_ops;
use crate::services::media_sign::{normalize_media_path, rewrite_playlist_segments};
use crate::services::transcoder::VideoTranscoder;
use crate::state::AppState;

/// Segments are immutable for a given source, so clients may cache for a day.
/// Only signed-URL responses may be stored by shared caches.
const SEGMENT_CACHE_CONTROL_PRIVATE: &str = "private, max-age=86400, immutable";

fn segment_cache_control(auth: MediaAuth, exp: Option<u64>, now: u64) -> String {
    match auth {
        MediaAuth::SignedUrl => {
            let max_age = exp.unwrap_or(now).saturating_sub(now).min(86_400);
            format!("public, max-age={max_age}, immutable")
        }
        MediaAuth::Session => SEGMENT_CACHE_CONTROL_PRIVATE.to_string(),
    }
}

/// Drops cached HLS sources and their segment directories for a removed or
/// renamed path (exact match, or descendants when `recursive` is set).
pub(crate) async fn evict_hls_sources(
    state: &AppState,
    removed: &std::path::Path,
    recursive: bool,
) {
    let removed = removed.to_path_buf();
    let keys: Vec<String> = state
        .hls_sources
        .iter()
        .filter_map(|(key, source)| {
            let matches =
                source.path == removed || (recursive && source.path.starts_with(&removed));
            matches.then(|| key.as_ref().clone())
        })
        .collect();
    for key in keys {
        state.hls_sources.remove(&key).await;
        let dir = state.transcoder.segment_dir().join(&key);
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct HlsMediaQuery {
    /// Root-relative source path covered by the signed URL.
    path: Option<String>,
    /// Expiry timestamp of a signed media URL.
    exp: Option<u64>,
    /// Hex signature of a signed media URL.
    sig: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/hls/playlist/{path}",
    tag = "media",
    security(("bearer_auth" = [])),
    params(
        ("path" = String, Path, description = "Video path relative to the storage root"),
        HlsMediaQuery
    ),
    responses(
        (status = 200, description = "HLS playlist (M3U8)", content_type = "application/vnd.apple.mpegurl"),
        (status = 400, body = crate::api::openapi::ErrorBody),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn playlist(
    State(state): State<AppState>,
    Path(user_path): Path<String>,
    Query(query): Query<HlsMediaQuery>,
    headers: HeaderMap,
) -> Result<Response<Body>, AppError> {
    let source_path = normalize_media_path(&user_path);
    let signed = match (query.exp, query.sig.as_deref()) {
        (Some(exp), Some(sig)) => {
            let claimed = normalize_media_path(query.path.as_deref().unwrap_or(source_path));
            (claimed == source_path).then_some(SignedMediaParams {
                path: claimed,
                exp,
                sig,
            })
        }
        _ => None,
    };
    let (auth, caller) = authorize_media_request(&state, &headers, signed.as_ref()).await?;

    let resolved = caller
        .scope
        .resolve(&state.canonical_root, source_path)?
        .path;

    let meta = tokio::fs::metadata(&resolved)
        .await
        .map_err(|_| AppError::NotFound("File not found".into()))?;

    if meta.is_dir() {
        return Err(AppError::BadRequest("Cannot transcode a directory".into()));
    }

    let transcoder = state.transcoder.clone();
    let resolved_for_key = resolved.clone();
    let source_key = tokio::task::spawn_blocking(move || transcoder.source_key(&resolved_for_key))
        .await
        .map_err(|e| AppError::Internal(format!("spawn_blocking join error: {e}")))??;
    let canonical_rel = file_ops::relative_path_string(
        resolved
            .strip_prefix(&*state.canonical_root)
            .unwrap_or(&resolved),
    );

    // Cache the source only once the probe has accepted it, so the segment
    // route never transcodes a file the playlist route rejected.
    let m3u8 = state.transcoder.playlist(&resolved, &source_key).await?;
    state
        .hls_sources
        .insert(
            source_key.clone(),
            crate::state::HlsSource {
                path: resolved.clone(),
                rel_path: canonical_rel.clone(),
                segment_count: m3u8.matches("#EXTINF").count() as u32,
            },
        )
        .await;

    let m3u8 = match (auth, signed) {
        (MediaAuth::SignedUrl, Some(signed)) => {
            let path = caller
                .scope
                .virtual_path(&canonical_rel)
                .unwrap_or_default();
            rewrite_playlist_segments(&m3u8, &path, signed.exp, signed.sig)
        }
        _ => m3u8,
    };

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(m3u8))?)
}

#[utoipa::path(
    get,
    path = "/api/hls/segment/{source_key}/{index}",
    tag = "media",
    security(("bearer_auth" = [])),
    params(
        ("source_key" = String, Path, description = "Source key from the playlist URL"),
        ("index" = u64, Path, description = "Segment index"),
        HlsMediaQuery
    ),
    responses(
        (status = 200, description = "MPEG-TS segment", content_type = "video/mp2t"),
        (status = 401, body = crate::api::openapi::ErrorBody),
        (status = 404, body = crate::api::openapi::ErrorBody),
    )
)]
pub(crate) async fn segment(
    State(state): State<AppState>,
    Path((source_key, index_raw)): Path<(String, String)>,
    Query(query): Query<HlsMediaQuery>,
    headers: HeaderMap,
) -> Result<Response<Body>, AppError> {
    let signed_path = query.path.as_deref().map(normalize_media_path);
    let signed = match (signed_path, query.exp, query.sig.as_deref()) {
        (Some(path), Some(exp), Some(sig)) => Some(SignedMediaParams { path, exp, sig }),
        _ => None,
    };
    let (auth, caller) = authorize_media_request(&state, &headers, signed.as_ref()).await?;
    if let Some(path) = signed_path {
        file_ops::reject_parent_segments(path)?;
    }
    let signed_exp = signed.as_ref().map(|s| s.exp);

    let index_str = index_raw.strip_suffix(".ts").unwrap_or(&index_raw);

    let segment_index: u32 = index_str
        .parse()
        .map_err(|_| AppError::BadRequest("Invalid segment index".into()))?;

    let source_path = state
        .hls_sources
        .get(&source_key)
        .await
        .ok_or_else(|| AppError::NotFound("Unknown HLS source".into()))?;

    // A source key says nothing about who may watch it.
    let source_as_seen = caller
        .scope
        .virtual_path(&source_path.rel_path)
        .ok_or_else(|| AppError::NotFound("Unknown HLS source".into()))?;

    // Every index costs an ffmpeg run and a cache file: only serve real ones.
    if segment_index >= source_path.segment_count {
        return Err(AppError::NotFound("Segment out of range".into()));
    }

    // A signed URL is scoped to one source path; never let it fetch segments
    // of a different cached source via its source_key.
    if auth == MediaAuth::SignedUrl {
        match signed_path {
            Some(path) if path == source_as_seen => {}
            _ => {
                return Err(AppError::Forbidden(
                    "Signed URL is not valid for this HLS source".into(),
                ))
            }
        }
    }

    // Cached segments must not outlive the underlying source file, and stale
    // mappings (e.g. after rename) are evicted on access.
    let status = tokio::fs::metadata(&source_path.path)
        .await
        .ok()
        .filter(|m| m.is_file()); // existence check
    if status.is_none() {
        state.hls_sources.remove(&source_key).await;
        let _ = tokio::fs::remove_dir_all(state.transcoder.segment_dir().join(&source_key)).await;
        return Err(AppError::NotFound("HLS source no longer exists".into()));
    }
    let fresh_key = {
        let transcoder = state.transcoder.clone();
        let path = source_path.path.clone();
        tokio::task::spawn_blocking(move || transcoder.source_key(&path))
            .await
            .map_err(|e| AppError::Internal(format!("spawn_blocking join error: {e}")))?
            .ok()
    };
    if fresh_key.as_deref() != Some(source_key.as_str()) {
        state.hls_sources.remove(&source_key).await;
        let _ = tokio::fs::remove_dir_all(state.transcoder.segment_dir().join(&source_key)).await;
        return Err(AppError::NotFound("HLS source has changed".into()));
    }
    let segment_path = state
        .transcoder
        .segment(&source_path.path, &source_key, segment_index)
        .await?;

    let file = tokio::fs::File::open(&segment_path)
        .await
        .map_err(AppError::Io)?;
    let meta = file.metadata().await.map_err(AppError::Io)?;
    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);
    let cache_control =
        segment_cache_control(auth, signed_exp, crate::services::media_sign::now_unix());

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp2t")
        .header(header::CONTENT_LENGTH, meta.len())
        .header(header::CACHE_CONTROL, cache_control)
        .body(body)?)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/playlist/{*path}", get(playlist))
        .route("/segment/{source_key}/{index}", get(segment))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_cache_control_is_bounded_by_expiry() {
        assert_eq!(
            segment_cache_control(MediaAuth::SignedUrl, Some(1_060), 1_000),
            "public, max-age=60, immutable"
        );
        assert_eq!(
            segment_cache_control(MediaAuth::SignedUrl, Some(900), 1_000),
            "public, max-age=0, immutable"
        );
    }
}
