//! The one place that decides which files a user may touch.
//!
//! Two spellings of a path exist:
//!
//! - **physical**: relative to the storage root. The database stores these.
//! - **virtual**: what one user sends and receives.
//!
//! The first admin's folder is the storage root itself, so files that were
//! there before users existed stay where they are. Every other user has a
//! folder under [`USERS_DIR`]. Everyone shares [`SHARED_DIR`], which appears
//! as a folder at the root of each user's view.
//!
//! Every entry point translates a client path with [`Scope::resolve`] and
//! every stored path back with [`Scope::virtual_path`]. A stored path that has
//! no virtual spelling for a user must not reach that user in any form.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use deadpool_sqlite::Pool;
use rusqlite::{params, OptionalExtension};

use crate::api::middleware::auth::Principal;
use crate::db;
use crate::db::user_repo::User;
use crate::error::AppError;
use crate::services::file_ops::{self, FileEntry};
use crate::state::AppState;

/// Names starting with this belong to the server: other users' folders, the
/// shared folder and temporary files. No client path may contain one.
pub const RESERVED_PREFIX: &str = ".rustyfile_";
/// Holds the private folder of every user but the first admin.
pub const USERS_DIR: &str = ".rustyfile_users";
/// The folder every user shares.
pub const SHARED_DIR: &str = ".rustyfile_shared";
const DEFAULT_SHARED_NAME: &str = "Shared";
const SHARED_NAME_KEY: &str = "shared_name";

pub(crate) fn is_reserved_name(name: &str) -> bool {
    // Some filesystems fold more than ASCII: a long s is an s to them.
    name.to_uppercase()
        .to_lowercase()
        .get(..RESERVED_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(RESERVED_PREFIX))
}

fn has_reserved_segment(path: &str) -> bool {
    path.split('/').any(is_reserved_name)
}

/// `path` with `prefix` and its separator removed, when `path` is `prefix`
/// itself or lies below it.
fn below<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(prefix)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix('/')
    }
}

fn join(folder: &str, rest: &str) -> String {
    match (folder.is_empty(), rest.is_empty()) {
        (true, _) => rest.to_string(),
        (_, true) => folder.to_string(),
        _ => format!("{folder}/{rest}"),
    }
}

/// The folders one user may access.
#[derive(Debug, Clone)]
pub struct Scope {
    /// Physical path of the private folder; empty for the first admin.
    home: String,
    /// Name the shared folder has in a user's root.
    shared_name: Arc<str>,
}

/// A client path that passed the access check.
#[derive(Debug, Clone)]
pub struct Resolved {
    /// Canonical filesystem path.
    pub path: PathBuf,
    /// Physical path relative to the storage root.
    pub rel: String,
}

impl Scope {
    pub fn new(home: impl Into<String>, shared_name: Arc<str>) -> Self {
        Self {
            home: home.into(),
            shared_name,
        }
    }

    /// Physical path of the private folder; empty for the first admin.
    pub fn home(&self) -> &str {
        &self.home
    }

    pub fn shared_name(&self) -> &str {
        &self.shared_name
    }

    /// The physical spelling of a client path, without looking at the disk.
    pub fn physical(&self, virtual_path: &str) -> Result<String, AppError> {
        if virtual_path.as_bytes().contains(&0) {
            return Err(AppError::BadRequest(
                "Invalid path: null bytes not allowed".into(),
            ));
        }
        if virtual_path.contains('\\') {
            return Err(AppError::BadRequest(
                "Invalid path: backslashes not allowed".into(),
            ));
        }
        file_ops::reject_parent_segments(virtual_path)?;
        let parts: Vec<&str> = virtual_path
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        if parts.iter().any(|part| is_reserved_name(part)) {
            return Err(AppError::Forbidden("This name is reserved".into()));
        }
        Ok(match parts.split_first() {
            // Ignoring case, so that no second folder can look like this one.
            Some((first, rest)) if first.eq_ignore_ascii_case(&self.shared_name) => {
                join(SHARED_DIR, &rest.join("/"))
            }
            _ => join(&self.home, &parts.join("/")),
        })
    }

    /// How this user names a stored path, or `None` if they may not see it.
    pub fn virtual_path(&self, physical: &str) -> Option<String> {
        if let Some(rest) = below(physical, SHARED_DIR) {
            return (!has_reserved_segment(rest)).then(|| join(&self.shared_name, rest));
        }
        let rest = if self.home.is_empty() {
            physical
        } else {
            below(physical, &self.home)?
        };
        (!has_reserved_segment(rest)).then(|| rest.to_string())
    }

    /// Whether an entry stored at `physical` would be hidden behind the shared
    /// folder in this user's root. Client paths cannot spell one; names taken
    /// from other files can.
    pub fn shadows_shared(&self, physical: &str) -> bool {
        below(physical, &self.home)
            .or_else(|| self.home.is_empty().then_some(physical))
            .is_some_and(|rest| rest.eq_ignore_ascii_case(&self.shared_name))
    }

    pub fn can_access(&self, physical: &str) -> bool {
        self.virtual_path(physical).is_some()
    }

    /// Whether `physical` is the private or the shared folder itself. Neither
    /// may be renamed, removed or replaced.
    pub fn is_area_root(&self, physical: &str) -> bool {
        physical == self.home || physical == SHARED_DIR
    }

    /// The access check for a client path. Links are followed first, so one
    /// that leads out of the user's folders is refused.
    pub fn resolve(&self, root: &Path, virtual_path: &str) -> Result<Resolved, AppError> {
        let physical = self.physical(virtual_path)?;
        let path = file_ops::safe_resolve(root, &physical)?;
        let rel = file_ops::relative_path_string(path.strip_prefix(root).unwrap_or(&path));
        if !self.can_access(&rel) {
            return Err(AppError::Forbidden("Path is outside your folders".into()));
        }
        Ok(Resolved { path, rel })
    }

    /// Like [`Scope::resolve`], for something about to be written over, moved
    /// or removed.
    pub fn resolve_mutable(&self, root: &Path, virtual_path: &str) -> Result<Resolved, AppError> {
        let resolved = self.resolve(root, virtual_path)?;
        if self.is_area_root(&resolved.rel) {
            return Err(AppError::Forbidden(
                "Cannot change the root directory or the shared folder itself".into(),
            ));
        }
        Ok(resolved)
    }

    /// Rewrites an entry's physical path for this user. False if they may not
    /// see it.
    pub fn present(&self, entry: &mut FileEntry) -> bool {
        let Some(path) = self.virtual_path(&entry.path) else {
            return false;
        };
        if entry.path == SHARED_DIR {
            entry.name = self.shared_name.to_string();
        }
        entry.path = path;
        true
    }

    /// SQL limiting `column` to stored paths this user may see, with the
    /// values its `?` placeholders take. The user's own folder rows are left
    /// out, as is everything reserved at the storage root.
    pub(crate) fn sql_condition(&self, column: &str) -> (String, Vec<String>) {
        let shared = format!("({column} >= ? AND {column} < ?)");
        let bounds = |folder: &str| [format!("{folder}/"), format!("{folder}0")];
        if self.home.is_empty() {
            (
                format!("({shared} OR {column} NOT LIKE '.rustyfile\\_%' ESCAPE '\\')"),
                bounds(SHARED_DIR).to_vec(),
            )
        } else {
            (
                format!("({shared} OR {shared})"),
                [bounds(&self.home), bounds(SHARED_DIR)].concat(),
            )
        }
    }
}

/// Where a request came from, for the activity log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKind {
    Web,
    ApiToken,
    WebDav,
    SignedUrl,
    /// Someone holding a share link, acting with its creator's access.
    ShareLink,
}

impl ClientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::ApiToken => "api_token",
            Self::WebDav => "webdav",
            Self::SignedUrl => "signed_url",
            Self::ShareLink => "share_link",
        }
    }
}

/// The signed-in user behind a request.
#[derive(Debug, Clone)]
pub struct Caller {
    pub user_id: i64,
    pub username: String,
    pub is_admin: bool,
    pub quota_bytes: Option<u64>,
    pub scope: Scope,
    pub client: ClientKind,
}

impl Caller {
    pub fn new(state: &AppState, user: &User, client: ClientKind) -> Self {
        Self {
            user_id: user.id,
            username: user.username.clone(),
            is_admin: user.role == "admin",
            quota_bytes: user.quota_bytes,
            scope: Scope::new(user.home.clone(), state.shared_name.clone()),
            client,
        }
    }

    pub(crate) fn from_principal(state: &AppState, user: &User, principal: &Principal) -> Self {
        let client = if principal.is_jwt() {
            ClientKind::Web
        } else {
            ClientKind::ApiToken
        };
        Self::new(state, user, client)
    }

    pub fn require_admin(&self) -> Result<(), AppError> {
        if self.is_admin {
            Ok(())
        } else {
            Err(AppError::Forbidden("Administrator access required".into()))
        }
    }

    /// Bytes still free in the private folder for a write to `target`, or
    /// `None` when no quota applies to it.
    pub(crate) async fn quota_left(
        &self,
        root: &Path,
        target: &str,
    ) -> Result<Option<u64>, AppError> {
        let Some(quota) = self.quota_bytes else {
            return Ok(None);
        };
        let home = self.scope.home();
        let in_home = if home.is_empty() {
            !has_reserved_segment(target)
        } else {
            below(target, home).is_some()
        };
        if !in_home {
            return Ok(None);
        }
        let folder = root.join(home);
        let used = tokio::task::spawn_blocking(move || folder_size(&folder))
            .await
            .map_err(|e| AppError::Internal(format!("quota task failed: {e}")))?;
        Ok(Some(quota.saturating_sub(used)))
    }

    /// Refuses a write of `added` more bytes to `target` over the quota.
    pub(crate) async fn check_quota(
        &self,
        root: &Path,
        target: &str,
        added: u64,
    ) -> Result<(), AppError> {
        match self.quota_left(root, target).await? {
            Some(left) if added > left => Err(AppError::QuotaExceeded),
            _ => Ok(()),
        }
    }
}

/// Bytes of the files below `folder`, not following links and skipping what is
/// reserved.
pub(crate) fn folder_size(folder: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_reserved_name(&entry.file_name().to_string_lossy()) {
                continue;
            }
            match entry.metadata() {
                Ok(metadata) if metadata.is_dir() => stack.push(entry.path()),
                Ok(metadata) if metadata.is_file() => total += metadata.len(),
                _ => {}
            }
        }
    }
    total
}

/// Creates the shared folder and returns the name it has in users' roots. The
/// name is chosen once, so that a `Shared` folder the owner already had is not
/// hidden behind it.
pub async fn ensure_shared_folder(pool: &Pool, root: &Path) -> Result<Arc<str>, AppError> {
    tokio::fs::create_dir_all(root.join(SHARED_DIR)).await?;
    let stored: Option<String> = db::interact(pool, |conn| {
        conn.query_row(
            "SELECT CAST(value AS TEXT) FROM settings WHERE key = ?1",
            params![SHARED_NAME_KEY],
            |row| row.get(0),
        )
        .optional()
    })
    .await?;
    if let Some(name) = stored {
        return Ok(name.into());
    }

    let mut taken = Vec::new();
    let mut entries = tokio::fs::read_dir(root).await?;
    while let Some(entry) = entries.next_entry().await? {
        taken.push(entry.file_name().to_string_lossy().to_lowercase());
    }
    // A trashed or starred `Shared` of the first admin's must stay reachable.
    let remembered: Vec<String> = db::interact(pool, |conn| {
        let mut stmt = conn.prepare(
            "SELECT original_path FROM trash UNION SELECT path FROM file_versions \
             UNION SELECT path FROM favorites",
        )?;
        let paths = stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(paths)
    })
    .await?;
    taken.extend(
        remembered
            .iter()
            .filter_map(|path| path.split('/').next())
            .map(str::to_lowercase),
    );
    let mut name = DEFAULT_SHARED_NAME.to_string();
    let mut suffix = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("{DEFAULT_SHARED_NAME} ({suffix})");
        suffix += 1;
    }
    let chosen = name.clone();
    db::interact(pool, move |conn| {
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            params![SHARED_NAME_KEY, chosen],
        )
    })
    .await?;
    Ok(name.into())
}

/// Creates the private folder of every account that lacks one.
pub async fn ensure_home_folders(pool: &Pool, root: &Path) -> Result<(), AppError> {
    for user in crate::db::user_repo::list(pool).await? {
        tokio::fs::create_dir_all(root.join(&user.home)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(home: &str) -> Scope {
        Scope::new(home, "Shared".into())
    }

    #[test]
    fn client_paths_map_into_the_users_folders() {
        let user = scope(".rustyfile_users/ab");
        for (virtual_path, physical) in [
            ("", ".rustyfile_users/ab"),
            ("/a//./b", ".rustyfile_users/ab/a/b"),
            ("Shared", ".rustyfile_shared"),
            ("sHaReD/x", ".rustyfile_shared/x"),
            ("docs/Shared", ".rustyfile_users/ab/docs/Shared"),
        ] {
            assert_eq!(
                user.physical(virtual_path).unwrap(),
                physical,
                "{virtual_path}"
            );
        }
        assert_eq!(scope("").physical("a/b").unwrap(), "a/b");
    }

    #[test]
    fn reserved_and_parent_segments_are_refused() {
        for scope in [scope(""), scope(".rustyfile_users/ab")] {
            for attempt in [
                ".rustyfile_users",
                ".rustyfile_users/cd/secret",
                ".RustyFile_Users/cd",
                "a/.rustyfile_shared",
                ".ru\u{17f}tyfile_users/cd",
                "Shared/.rustyfile_tmp_x",
                "../x",
                "Shared/..",
                "a\\b",
            ] {
                assert!(scope.physical(attempt).is_err(), "{attempt}");
            }
        }
    }

    #[test]
    fn stored_paths_outside_the_users_folders_have_no_spelling() {
        let user = scope(".rustyfile_users/ab");
        for hidden in [
            "",
            "a.txt",
            ".rustyfile_users",
            ".rustyfile_users/abc/x",
            ".rustyfile_users/cd/x",
            ".rustyfile_sharedx",
        ] {
            assert_eq!(user.virtual_path(hidden), None, "{hidden}");
        }
        assert_eq!(user.virtual_path(".rustyfile_users/ab").unwrap(), "");
        assert_eq!(user.virtual_path(".rustyfile_users/ab/x").unwrap(), "x");
        assert_eq!(
            user.virtual_path(".rustyfile_shared/x").unwrap(),
            "Shared/x"
        );

        let owner = scope("");
        assert_eq!(owner.virtual_path(".rustyfile_users/ab/x"), None);
        assert_eq!(owner.virtual_path("a/b").unwrap(), "a/b");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_users_folders_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".rustyfile_users/ab")).unwrap();
        std::fs::write(root.join("secret"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("secret"), root.join(".rustyfile_users/ab/link"))
            .unwrap();

        let user = scope(".rustyfile_users/ab");
        assert!(user.resolve(&root, "link").is_err());
        assert!(scope("").resolve(&root, "secret").is_ok());
    }
}
