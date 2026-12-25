//! Exclusive write locks, held in memory, and the `If` header that submits
//! them. Locks bind WebDAV requests only and are lost on restart.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::http::StatusCode;

const MAX_LOCKS: usize = 1000;
/// So that one user cannot use up everyone's locks.
const MAX_LOCKS_PER_USER: usize = 250;
pub(super) const MAX_TIMEOUT_SECS: u64 = 3600;

#[derive(Debug, Clone)]
pub(super) struct Lock {
    pub token: String,
    /// Who holds it: nobody else can use or release it.
    pub user_id: i64,
    /// Root-relative; empty for the root.
    pub path: String,
    /// Depth infinity.
    pub deep: bool,
    /// Escaped XML for the `owner` element.
    pub owner: String,
    pub timeout: Duration,
    expires: Instant,
}

impl Lock {
    pub fn new(user_id: i64, path: String, deep: bool, owner: String, timeout: Duration) -> Self {
        Self {
            token: format!("opaquelocktoken:{}", uuid::Uuid::new_v4()),
            user_id,
            path,
            deep,
            owner,
            timeout,
            expires: Instant::now() + timeout,
        }
    }

    pub fn covers(&self, path: &str) -> bool {
        self.path == path || (self.deep && inherits(path, &self.path))
    }
}

/// Whether `path` lies strictly below `folder`.
fn is_below(path: &str, folder: &str) -> bool {
    if folder.is_empty() {
        return !path.is_empty();
    }
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether a deep lock on `folder` reaches `path`. It stops at reserved
/// folders: a lock on the first admin's root must not reach other users'
/// folders, or the shared one, which lie below it on disk.
fn inherits(path: &str, folder: &str) -> bool {
    if !is_below(path, folder) {
        return false;
    }
    let rest = &path[folder.len()..];
    !rest
        .split('/')
        .any(crate::services::access::is_reserved_name)
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// What a request is about to change.
pub(super) enum Change<'a> {
    /// The content or properties of one item.
    Item(&'a str),
    /// An item and everything below it goes away or is replaced.
    Tree(&'a str),
    /// A name appears in or disappears from the folder holding this item.
    Member(&'a str),
}

#[derive(Debug, Default)]
pub(super) struct Locks(Mutex<Vec<Lock>>);

impl Locks {
    fn live(&self) -> MutexGuard<'_, Vec<Lock>> {
        let mut locks = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        locks.retain(|lock| lock.expires > now);
        locks
    }

    /// The locks on `path`, its own and inherited ones.
    pub fn covering(&self, path: &str) -> Vec<Lock> {
        self.live()
            .iter()
            .filter(|lock| lock.covers(path))
            .cloned()
            .collect()
    }

    /// 423 unless every lock in the way of `changes` was submitted.
    pub fn check(&self, changes: &[Change<'_>], tokens: &[String]) -> Result<(), StatusCode> {
        let locks = self.live();
        let held = locks.iter().any(|lock| {
            let in_the_way = changes.iter().any(|change| match change {
                Change::Item(path) => lock.covers(path),
                Change::Tree(path) => lock.covers(path) || is_below(&lock.path, path),
                Change::Member(path) => !path.is_empty() && lock.covers(parent_of(path)),
            });
            in_the_way && !tokens.contains(&lock.token)
        });
        if held {
            Err(StatusCode::LOCKED)
        } else {
            Ok(())
        }
    }

    pub fn add(&self, lock: Lock) -> Result<(), StatusCode> {
        let mut locks = self.live();
        let conflict = locks
            .iter()
            .any(|other| other.covers(&lock.path) || lock.covers(&other.path));
        if conflict {
            return Err(StatusCode::LOCKED);
        }
        let held = locks.iter().filter(|l| l.user_id == lock.user_id).count();
        if locks.len() >= MAX_LOCKS || held >= MAX_LOCKS_PER_USER {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        locks.push(lock);
        Ok(())
    }

    /// Restarts the clock of a submitted lock covering `path`.
    pub fn refresh(&self, path: &str, tokens: &[String], timeout: Duration) -> Option<Lock> {
        let mut locks = self.live();
        let lock = locks
            .iter_mut()
            .find(|lock| lock.covers(path) && tokens.contains(&lock.token))?;
        lock.timeout = timeout;
        lock.expires = Instant::now() + timeout;
        Some(lock.clone())
    }

    /// The submitted tokens that are this user's own.
    pub fn owned(&self, mut tokens: Vec<String>, user_id: i64) -> Vec<String> {
        let locks = self.live();
        tokens.retain(|token| {
            locks
                .iter()
                .any(|lock| lock.user_id == user_id && &lock.token == token)
        });
        tokens
    }

    /// Releases the user's lock `token` if it covers `path`.
    pub fn release(&self, path: &str, token: &str, user_id: i64) -> bool {
        let mut locks = self.live();
        let before = locks.len();
        locks.retain(|lock| lock.token != token || lock.user_id != user_id || !lock.covers(path));
        locks.len() < before
    }

    /// Forgets the locks of a deleted or moved item.
    pub fn drop_tree(&self, path: &str) {
        self.live()
            .retain(|lock| lock.path != path && !is_below(&lock.path, path));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Test {
    Token(String),
    Etag(String),
}

/// One parenthesized list of an `If` header.
#[derive(Debug)]
pub(super) struct List {
    /// The URL it was tagged with; `None` means the request URL.
    pub resource: Option<String>,
    /// Each is a test and whether it is negated.
    pub tests: Vec<(bool, Test)>,
}

/// Parses an RFC 4918 `If` header. `None` if it is not one.
pub(super) fn parse_if(header: &str) -> Option<Vec<List>> {
    let mut lists = Vec::new();
    let mut resource = None;
    let mut rest = header.trim_start();
    while !rest.is_empty() {
        if let Some(tagged) = rest.strip_prefix('<') {
            let (url, after) = tagged.split_once('>')?;
            resource = Some(url.to_string());
            rest = after.trim_start();
            // A tag must be followed by a list.
            if !rest.starts_with('(') {
                return None;
            }
            continue;
        }
        rest = rest.strip_prefix('(')?.trim_start();
        let mut tests = Vec::new();
        while !rest.starts_with(')') {
            let negated = rest.starts_with("Not");
            if negated {
                rest = rest[3..].trim_start();
            }
            let test = if let Some(token) = rest.strip_prefix('<') {
                let (token, after) = token.split_once('>')?;
                rest = after;
                Test::Token(token.to_string())
            } else {
                let (etag, after) = rest.strip_prefix('[')?.split_once(']')?;
                rest = after;
                Test::Etag(etag.to_string())
            };
            tests.push((negated, test));
            rest = rest.trim_start();
        }
        if tests.is_empty() {
            return None;
        }
        lists.push(List {
            resource: resource.clone(),
            tests,
        });
        rest = rest[1..].trim_start();
    }
    (!lists.is_empty()).then_some(lists)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(path: &str, deep: bool) -> Lock {
        Lock::new(0, path.into(), deep, String::new(), Duration::from_secs(60))
    }

    #[test]
    fn depth_decides_what_a_lock_covers() {
        assert!(lock("a", true).covers("a/b"));
        assert!(!lock("a", false).covers("a/b"));
        assert!(!lock("a", true).covers("ab"));
        assert!(lock("", true).covers("a"));
    }

    #[test]
    fn a_folder_lock_guards_its_members() {
        let locks = Locks::default();
        locks.add(lock("d", false)).unwrap();
        assert!(locks.check(&[Change::Item("d/a")], &[]).is_ok());
        assert!(locks.check(&[Change::Member("d/a")], &[]).is_err());
        assert!(locks.check(&[Change::Tree("d")], &[]).is_err());
        assert!(locks.check(&[Change::Member("d/a/b")], &[]).is_ok());
    }

    #[test]
    fn if_headers_parse() {
        let lists = parse_if("<http://h/dav/a> (<t> [\"e\"]) (Not <DAV:no-lock>)").unwrap();
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[0].tests[1], (false, Test::Etag("\"e\"".into())));
        assert!(lists[1].tests[0].0);
        assert_eq!(lists[1].resource.as_deref(), Some("http://h/dav/a"));
        for bad in ["", "x", "()", "(<t>", "<a>", "([e)", "(Not)"] {
            assert!(parse_if(bad).is_none(), "{bad:?}");
        }
    }
}
