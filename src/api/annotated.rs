//! The access check shared by the tag and comment routes.

use crate::error::AppError;
use crate::services::access::Caller;
use crate::state::AppState;

/// The stored path of an existing item the caller may tag or comment on. The
/// caller's own root has no name to attach anything to.
pub(crate) async fn item(
    state: &AppState,
    caller: &Caller,
    path: &str,
) -> Result<String, AppError> {
    let resolved = caller.scope.resolve(&state.canonical_root, path)?;
    if resolved.rel.is_empty() || resolved.rel == caller.scope.home() {
        return Err(AppError::BadRequest(
            "The root folder cannot be tagged or commented on".into(),
        ));
    }
    tokio::fs::symlink_metadata(&resolved.path)
        .await
        .map_err(|_| AppError::NotFound("Path not found".into()))?;
    Ok(resolved.rel)
}
