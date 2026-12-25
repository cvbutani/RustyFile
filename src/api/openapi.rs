//! OpenAPI document for the HTTP API.
//!
//! This document is the contract the Kotlin Multiplatform client generates
//! its models from. A snapshot lives in `tests/fixtures/openapi.json` and is
//! checked by `tests/openapi.rs`; regenerate it with:
//!
//! ```text
//! cargo test openapi_write_snapshot -- --ignored
//! ```

use axum::middleware;
use axum::routing::get;
use axum::Router;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::api::middleware::auth::require_auth;
use crate::api::{
    activity, archive, auth, backups, changes, comments, download, events, favorites, files,
    health, hls, media, ops, public_shares, search, setup, shares, system, tags, thumbs, tokens,
    trash, tus, users, versions,
};
use crate::services::file_ops;
use crate::services::search_index::{FileType, SearchHit, SearchResults, SearchScope};
use crate::state::AppState;

/// Body of every error response (see `AppError`).
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct ErrorBody {
    pub error: String,
}

struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "bearer_auth",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .bearer_format("JWT or rf_ API token")
                        .build(),
                ),
            );
        }
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "RustyDrive API",
        version = env!("CARGO_PKG_VERSION"),
        description = "Self-hosted file drive. Each user has a private folder and everyone shares one. \
                       Authenticate protected requests with \
                       `Authorization: Bearer <session-jwt-or-api-token>`. API tokens are created in \
                       the web UI (Settings) and are the recommended credential for mobile clients."
    ),
    paths(
        health::health_check,
        setup::setup_status,
        setup::create_admin,
        auth::login,
        auth::logout,
        auth::refresh,
        auth::change_password,
        auth::setup_2fa,
        auth::enable_2fa,
        auth::disable_2fa,
        auth::two_factor_status,
        tokens::list_tokens,
        tokens::create_token,
        tokens::revoke_token,
        auth::me,
        users::list_users,
        users::create_user,
        users::update_user,
        users::delete_user,
        activity::list_activity,
        shares::list_shares,
        shares::create_share,
        shares::revoke_share,
        public_shares::describe,
        public_shares::unlock,
        public_shares::list_files,
        public_shares::download,
        files::browse_root,
        files::browse,
        files::save_file,
        files::create,
        files::remove,
        files::rename_item,
        ops::copy_items,
        ops::move_items,
        ops::delete_items,
        search::search,
        changes::list_changes,
        favorites::list_favorites,
        favorites::add_favorite,
        favorites::remove_favorite,
        favorites::list_recent,
        system::system_stats,
        system::disk_space,
        backups::list_backups,
        backups::create_backup,
        trash::list_trash,
        trash::restore_entry,
        trash::purge_entry,
        trash::restore_entries,
        trash::empty_trash,
        versions::list_versions,
        versions::download_version,
        versions::restore_version,
        download::download,
        media::sign_media,
        tus::tus_options,
        tus::create_upload,
        tus::query_offset,
        tus::append_chunk,
        tus::cancel_upload,
        hls::playlist,
        hls::segment,
        thumbs::thumbnail,
        archive::download_post,
        archive::download_get,
        archive::extract,
        events::stream_events,
        tags::list_tags,
        tags::create_tag,
        tags::update_tag,
        tags::delete_tag,
        tags::list_tagged,
        tags::tag_item,
        tags::untag_item,
        comments::list_comments,
        comments::add_comment,
        comments::edit_comment,
        comments::delete_comment,
        openapi_json,
    ),
    components(schemas(
        ErrorBody,
        backups::BackupList,
        crate::services::backup::Snapshot,
        setup::SetupStatusResponse,
        setup::CreateAdminRequest,
        setup::CreateAdminResponse,
        auth::LoginRequest,
        auth::AuthResponse,
        auth::RefreshResponse,
        auth::LogoutResponse,
        auth::ChangePasswordRequest,
        auth::SetupTwoFactorRequest,
        auth::TwoFactorSetupResponse,
        auth::EnableTwoFactorRequest,
        auth::EnableTwoFactorResponse,
        auth::DisableTwoFactorRequest,
        auth::TwoFactorStatusResponse,
        tokens::TokenView,
        tokens::TokenListResponse,
        tokens::CreatedTokenView,
        tokens::CreateTokenRequest,
        auth::MeResponse,
        users::UserEntry,
        users::UserListResponse,
        users::CreateUserRequest,
        users::UpdateUserRequest,
        activity::ActivityEntry,
        activity::ActivityResponse,
        shares::CreateShareRequest,
        shares::ShareView,
        shares::CreatedShare,
        shares::ShareListResponse,
        public_shares::PublicShare,
        public_shares::PublicItem,
        public_shares::PublicListing,
        public_shares::UnlockRequest,
        public_shares::UnlockResponse,
        crate::db::user_repo::User,
        file_ops::FileEntry,
        file_ops::DirListing,
        files::FileInfoResponse,
        files::MutationResponse,
        files::CreateBody,
        files::CreateKind,
        files::RenameBody,
        ops::Conflict,
        ops::BulkTransferRequest,
        ops::BulkDeleteRequest,
        ops::BulkItemResult,
        ops::BulkResponse,
        SearchResults,
        SearchHit,
        SearchScope,
        FileType,
        archive::DownloadBody,
        archive::ExtractBody,
        archive::ExtractResponse,
        media::SignMediaResponse,
        changes::ChangesResponse,
        crate::services::change_log::Change,
        favorites::FavoritesResponse,
        favorites::RecentEntry,
        favorites::RecentResponse,
        system::SystemStats,
        system::DiskSpace,
        trash::TrashListResponse,
        trash::RestoreResponse,
        trash::BulkRestoreRequest,
        trash::TrashItemResult,
        trash::TrashBulkResponse,
        crate::db::trash_repo::TrashEntry,
        versions::VersionListResponse,
        versions::RestoreVersionResponse,
        crate::db::version_repo::VersionEntry,
        tags::Tag,
        tags::TagListResponse,
        tags::TaggedItem,
        tags::TaggedResponse,
        tags::CreateTagRequest,
        tags::UpdateTagRequest,
        comments::Comment,
        comments::CommentListResponse,
        comments::CommentRequest,
    )),
    modifiers(&SecurityAddon),
    tags(
        (name = "system", description = "Health and API metadata"),
        (name = "setup", description = "First-run onboarding"),
        (name = "auth", description = "Web session authentication"),
        (name = "tokens", description = "Personal API tokens for mobile clients"),
        (name = "users", description = "User administration"),
        (name = "activity", description = "Who did what"),
        (name = "tags", description = "Labels on files and folders"),
        (name = "comments", description = "Comments on files and folders"),
        (name = "shares", description = "Share links of the signed-in user"),
        (name = "public shares", description = "What a share link opens, without signing in"),
        (name = "files", description = "File browsing, editing and search"),
        (name = "uploads", description = "TUS 1.0.0 resumable uploads"),
        (name = "media", description = "Thumbnails and HLS video streaming"),
        (name = "archive", description = "ZIP download and extraction"),
        (name = "events", description = "Live filesystem events"),
    )
)]
pub struct ApiDoc;

/// `GET /api/openapi.json` — the API contract as JSON.
#[utoipa::path(
    get,
    path = "/api/openapi.json",
    tag = "system",
    security(("bearer_auth" = [])),
    responses((status = 200, description = "OpenAPI document"))
)]
pub(crate) async fn openapi_json() -> axum::Json<utoipa::openapi::OpenApi> {
    axum::Json(ApiDoc::openapi())
}

pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(openapi_json))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
