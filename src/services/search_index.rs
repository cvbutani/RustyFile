use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use deadpool_sqlite::Pool;
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::services::access::Scope;
use crate::services::file_ops::FileEntry;

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum FileType {
    File,
    Dir,
    Image,
    Video,
    Audio,
    Document,
}

const DEFAULT_SEARCH_LIMIT: u32 = 50;

/// Content larger than this is not indexed for full-text search (the file
/// itself is still name-indexed).
pub const MAX_CONTENT_INDEX_BYTES: u64 = 1024 * 1024; // 1 MiB

/// A NUL byte within the first chunk marks the file as binary (not indexed).
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// Markers wrapped around matched terms in FTS5 snippets. Private-use
/// codepoints so the frontend can split on them and highlight safely
/// without HTML injection.
pub const SNIPPET_START: char = '\u{e000}';
pub const SNIPPET_END: char = '\u{e001}';

/// Number of tokens FTS5 includes in a snippet.
const SNIPPET_TOKENS: u32 = 12;

/// Extensions of text-like files whose content is full-text indexed.
const CONTENT_INDEX_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "rst",
    "json",
    "yaml",
    "yml",
    "toml",
    "xml",
    "html",
    "htm",
    "css",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "rs",
    "py",
    "go",
    "java",
    "c",
    "cc",
    "cpp",
    "h",
    "hpp",
    "sh",
    "bash",
    "zsh",
    "csv",
    "tsv",
    "log",
    "ini",
    "cfg",
    "conf",
    "sql",
    "env",
    "rb",
    "php",
    "swift",
    "kt",
    "lua",
    "vue",
    "svelte",
    "properties",
    "bat",
    "ps1",
];

fn default_limit() -> u32 {
    DEFAULT_SEARCH_LIMIT
}

/// Escape SQLite LIKE metacharacters. Use with `ESCAPE '\'`.
fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Name prefixes of in-progress writes and extraction staging directories.
const RESERVED_PREFIXES: &[&str] = &[".rustyfile_tmp_", ".rustyfile_extract_"];

/// Whether any component of `path` is one of the app's temporary names. Such
/// paths are never indexed.
pub(crate) fn is_reserved(path: &Path) -> bool {
    path.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        RESERVED_PREFIXES.iter().any(|p| name.starts_with(p))
    })
}

/// Bounds of the half-open range holding every path below `prefix` ('0' is the
/// character after '/'). Unlike `LIKE`, range comparison is case-sensitive.
fn child_range(prefix: &str) -> (String, String) {
    (format!("{prefix}/"), format!("{prefix}0"))
}

/// Insert or replace one `file_index` row per entry. Content is not touched.
fn insert_rows(conn: &rusqlite::Connection, entries: &[IndexEntry]) -> rusqlite::Result<()> {
    // Prepare once and reuse across all rows; re-parsing the INSERT per entry
    // dominates the insert cost otherwise.
    let mut stmt = conn.prepare(
        "INSERT OR REPLACE INTO file_index \
         (path, name, is_dir, size, modified, mime_type, extension, indexed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    )?;
    for entry in entries {
        stmt.execute(params![
            entry.rel_path,
            entry.name,
            entry.is_dir as i32,
            entry.size as i64,
            entry.modified,
            entry.mime_type,
            entry.extension,
        ])?;
    }
    Ok(())
}

/// Whether `path` is `prefix` or lies below it. An empty prefix is the root.
fn is_under(path: &str, prefix: &str) -> bool {
    prefix.is_empty()
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Delete the rows of `table` that `doomed` selects, looking only at `scope`
/// and below when one is given. Deletes by rowid: `files_fts.path` is not
/// indexed, so matching on it would rescan the table for every statement.
fn delete_where(
    conn: &rusqlite::Connection,
    table: &str,
    scope: Option<&str>,
    doomed: impl Fn(&str) -> bool,
) -> rusqlite::Result<()> {
    let mut sql = format!("SELECT rowid, path FROM {table}");
    let mut bounds = Vec::new();
    if let Some(prefix) = scope {
        sql.push_str(" WHERE path = ?1 OR (path >= ?2 AND path < ?3)");
        let (low, high) = child_range(prefix);
        bounds = vec![prefix.to_string(), low, high];
    }
    let rows = conn
        .prepare(&sql)?
        .query_map(rusqlite::params_from_iter(bounds), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut delete = conn.prepare(&format!("DELETE FROM {table} WHERE rowid = ?1"))?;
    for (rowid, path) in rows {
        if doomed(&path) {
            delete.execute([rowid])?;
        }
    }
    Ok(())
}

/// Delete `prefix` and everything below it from both indexes.
fn delete_tree(conn: &rusqlite::Connection, prefix: &str) -> rusqlite::Result<()> {
    let (low, high) = child_range(prefix);
    for table in ["file_index", "files_fts"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE path = ?1 OR (path >= ?2 AND path < ?3)"),
            params![prefix, low, high],
        )?;
    }
    Ok(())
}

/// What a root-relative path currently refers to on disk.
enum Located {
    /// Missing, or only reachable through a symlink.
    Gone,
    /// Present, under its on-disk spelling (which differs from the requested
    /// one after a case-only rename on a case-insensitive filesystem).
    Present { rel_path: String, is_dir: bool },
}

/// Errors other than `NotFound` (permissions, sharing violations, I/O) say
/// nothing about whether the path still exists, so they are returned as such.
fn locate(root: &Path, rel_path: &str) -> std::io::Result<Located> {
    use std::io::ErrorKind::NotFound;

    let mut abs = root.to_path_buf();
    let mut is_dir = true;
    for component in Path::new(rel_path).components() {
        let std::path::Component::Normal(part) = component else {
            return Ok(Located::Gone);
        };
        // A parent that became a file has no children.
        if !is_dir {
            return Ok(Located::Gone);
        }
        abs.push(part);
        match std::fs::symlink_metadata(&abs) {
            Ok(m) if m.is_symlink() => return Ok(Located::Gone),
            Ok(m) => is_dir = m.is_dir(),
            Err(e) if e.kind() == NotFound => return Ok(Located::Gone),
            Err(e) => return Err(e),
        }
    }
    let canonical = match abs.canonicalize() {
        Ok(c) => c,
        Err(e) if e.kind() == NotFound => return Ok(Located::Gone),
        Err(e) => return Err(e),
    };
    let Ok(rel) = canonical.strip_prefix(root) else {
        return Ok(Located::Gone);
    };
    Ok(Located::Present {
        rel_path: crate::services::file_ops::relative_path_string(rel),
        is_dir,
    })
}

/// Describe one filesystem entry, without its content.
fn index_entry(rel_path: String, abs_path: &Path, metadata: &std::fs::Metadata) -> IndexEntry {
    let is_dir = metadata.is_dir();

    let modified: DateTime<Utc> = metadata
        .modified()
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        .into();

    let name = abs_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let extension = if is_dir {
        None
    } else {
        abs_path
            .extension()
            .map(|e| e.to_string_lossy().into_owned().to_ascii_lowercase())
    };

    let mime_type = if is_dir {
        None
    } else {
        mime_guess::from_path(abs_path)
            .first()
            .map(|m| m.to_string())
    };

    IndexEntry {
        rel_path,
        name,
        is_dir,
        size: if is_dir { 0 } else { metadata.len() },
        modified: modified.to_rfc3339(),
        mime_type,
        extension,
        content: None,
    }
}

/// Build an FTS5 MATCH expression treating user input as literal terms with
/// AND semantics. Each whitespace-separated term becomes a quoted phrase
/// (embedded double quotes doubled), so raw input — `OR`, `*`, unbalanced
/// quotes, parentheses — can never produce an FTS5 syntax error.
///
/// Returns `None` when the input contains no terms (whitespace-only).
fn fts5_match_expr(q: &str) -> Option<String> {
    let terms: Vec<String> = q
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// What the query is matched against: file names (default), file contents,
/// or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchScope {
    #[default]
    Names,
    Content,
    Both,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    pub q: String,
    #[serde(default)]
    pub scope: SearchScope,
    #[serde(rename = "type")]
    pub file_type: Option<FileType>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub after: Option<String>,
    pub before: Option<String>,
    pub path: Option<String>,
    /// Only items carrying this tag id.
    pub tag: Option<i64>,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u32,
}

/// A single search result: the indexed file entry plus, for content
/// matches, an FTS5 snippet with matched terms wrapped in
/// [`SNIPPET_START`]/[`SNIPPET_END`] markers.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SearchHit {
    #[serde(flatten)]
    pub entry: FileEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SearchResults {
    pub results: Vec<SearchHit>,
    pub total: usize,
    pub query: String,
}

#[async_trait::async_trait]
pub trait SearchIndex: Send + Sync {
    /// Matches among the files `access` may see, with paths as that user
    /// spells them.
    async fn search(&self, query: SearchQuery, access: &Scope) -> anyhow::Result<SearchResults>;
    async fn full_reindex(&self) -> anyhow::Result<()>;
    async fn upsert(&self, rel_path: &str) -> anyhow::Result<()>;
    async fn remove(&self, rel_path: &str) -> anyhow::Result<()>;
    async fn remove_prefix(&self, prefix: &str) -> anyhow::Result<()>;
    async fn rename_prefix(&self, old_prefix: &str, new_prefix: &str) -> anyhow::Result<()>;
}

#[derive(Clone)]
pub struct SearchIndexer {
    db: Pool,
    canonical_root: Arc<PathBuf>,
}

struct IndexEntry {
    rel_path: String,
    name: String,
    is_dir: bool,
    size: u64,
    modified: String,
    mime_type: Option<String>,
    extension: Option<String>,
    /// Text content for full-text indexing, when the file is an eligible
    /// text-like type within the size cap. `None` otherwise.
    content: Option<String>,
}

/// Read a file's text content for full-text indexing, or `None` when the
/// file is not eligible: extension not text-like, larger than
/// [`MAX_CONTENT_INDEX_BYTES`], binary (NUL byte in the first chunk), or
/// unreadable. Never fails — ineligible files just skip content indexing.
fn read_indexable_content(abs_path: &Path, size: u64, extension: Option<&str>) -> Option<String> {
    let ext = extension?;

    // PDFs and Office documents are binary containers; go through the
    // extraction pipeline instead of the text sniff below.
    if crate::services::extract::is_extractable(ext) {
        return crate::services::extract::extract_text(abs_path, ext);
    }

    if !CONTENT_INDEX_EXTENSIONS.contains(&ext) {
        return None;
    }
    if size > MAX_CONTENT_INDEX_BYTES {
        tracing::debug!(
            "Content index: skipping oversized file {} ({size} bytes)",
            abs_path.display()
        );
        return None;
    }

    let bytes = match std::fs::read(abs_path) {
        Ok(b) => b,
        Err(e) => {
            tracing::debug!(
                "Content index: skipping unreadable file {}: {e}",
                abs_path.display()
            );
            return None;
        }
    };

    // Binary sniff: a NUL byte in the first chunk means this is not text.
    let sniff_len = bytes.len().min(BINARY_SNIFF_BYTES);
    if bytes[..sniff_len].contains(&0) {
        tracing::debug!("Content index: skipping binary file {}", abs_path.display());
        return None;
    }

    Some(String::from_utf8_lossy(&bytes).into_owned())
}

impl SearchIndexer {
    pub fn new(db: Pool, canonical_root: Arc<PathBuf>) -> Self {
        Self { db, canonical_root }
    }

    /// Bring the index in line with what is on disk at `rel_path`.
    ///
    /// `recurse` is for paths that may have arrived as a whole tree (created,
    /// moved in or renamed): everything below a directory is re-read. A path
    /// that is gone always takes everything below it with it.
    ///
    /// Returns `true` when everything below `rel_path` was brought up to date
    /// too, so the caller need not visit its descendants.
    pub(crate) async fn sync_path(&self, rel_path: &str, recurse: bool) -> anyhow::Result<bool> {
        // An empty path is the root itself; that is `full_reindex`'s job.
        if rel_path.is_empty() || is_reserved(Path::new(rel_path)) {
            return Ok(false);
        }
        let root = self.canonical_root.clone();
        let requested = rel_path.to_string();
        let located = tokio::task::spawn_blocking(move || locate(&root, &requested)).await??;

        let Located::Present {
            rel_path: actual,
            is_dir,
        } = located
        else {
            self.remove_prefix(rel_path).await?;
            return Ok(true);
        };

        // Respelled: drop the old rows and index under the on-disk name.
        let respelled = actual != rel_path;
        if respelled {
            self.remove_prefix(rel_path).await?;
        }
        if !recurse && !respelled {
            self.upsert(&actual).await?;
            return Ok(false);
        }
        if is_dir {
            self.index_tree(actual).await?;
        } else {
            // It may have replaced a directory of the same name.
            if self.has_children(&actual).await? {
                self.remove_prefix(&actual).await?;
            }
            self.upsert(&actual).await?;
        }
        Ok(!respelled)
    }

    async fn has_children(&self, rel_path: &str) -> anyhow::Result<bool> {
        let (low, high) = child_range(rel_path);
        let found = crate::db::interact(&self.db, move |conn| {
            conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM file_index WHERE path >= ?1 AND path < ?2)",
                params![low, high],
                |row| row.get(0),
            )
        })
        .await?;
        Ok(found)
    }

    /// Replace the index of the directory `rel_path` and everything below it.
    async fn index_tree(&self, rel_path: String) -> anyhow::Result<()> {
        self.reindex(Some(rel_path)).await?;
        Ok(())
    }

    /// Walks `scope` (the whole root when `None`) and writes what it finds in
    /// batches, then drops the rows that are gone. A full walk skips unchanged
    /// files; a subtree walk re-reads all of them, since a tree that moved in
    /// can carry old sizes and times. Returns the number of entries written.
    async fn reindex(&self, scope: Option<String>) -> anyhow::Result<usize> {
        // What the index already holds, so unchanged files are not re-read.
        // FTS rows without an index row are dropped first.
        let known: HashMap<String, (i64, String)> = if scope.is_some() {
            HashMap::new()
        } else {
            crate::db::interact(&self.db, |conn| {
                conn.execute(
                    "DELETE FROM files_fts WHERE path NOT IN (SELECT path FROM file_index)",
                    [],
                )?;
                let mut stmt = conn.prepare("SELECT path, size, modified FROM file_index")?;
                let rows = stmt
                    .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
                    .collect::<rusqlite::Result<HashMap<_, _>>>()?;
                Ok(rows)
            })
            .await?
        };

        // The walk hands over small batches, so memory stays bounded and each
        // write transaction is short.
        let root = self.canonical_root.clone();
        let prefix = scope.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<IndexEntry>>(1);
        let walker =
            tokio::task::spawn_blocking(move || walk_tree(&root, prefix.as_deref(), &known, &tx));

        let mut changed = 0usize;
        while let Some(batch) = rx.recv().await {
            changed += batch.len();
            self.write_batch(batch).await?;
        }
        let (seen, unread) = walker.await??;

        let root = self.canonical_root.clone();
        crate::db::interact(&self.db, move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for table in ["file_index", "files_fts"] {
                delete_where(&tx, table, scope.as_deref(), |path| {
                    // Rows under a path the walk could not read are kept, and
                    // the disk check spares files created after it passed. A
                    // row spelled differently from the file is stale too.
                    !seen.contains(path)
                        && !unread.iter().any(|u| is_under(path, u))
                        && (is_reserved(Path::new(path))
                            || match locate(&root, path) {
                                Ok(Located::Present { rel_path, .. }) => rel_path != path,
                                Ok(Located::Gone) => true,
                                Err(_) => false,
                            })
                })?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;

        Ok(changed)
    }
}

const BATCH_SIZE: usize = 200;
/// A batch is also flushed once it holds this much extracted text.
const BATCH_CONTENT_BYTES: usize = 8 * 1024 * 1024;

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

impl SearchIndexer {
    /// Upserts one batch of new or changed entries in a single transaction.
    async fn write_batch(&self, batch: Vec<IndexEntry>) -> anyhow::Result<()> {
        crate::db::interact(&self.db, move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Every batch path, new ones included: the watcher may have
            // indexed one while the walk was running.
            let paths: Vec<&str> = batch.iter().map(|e| e.rel_path.as_str()).collect();
            tx.execute(
                &format!(
                    "DELETE FROM files_fts WHERE path IN ({})",
                    placeholders(paths.len())
                ),
                rusqlite::params_from_iter(paths),
            )?;
            insert_rows(&tx, &batch)?;
            for entry in &batch {
                if let Some(ref content) = entry.content {
                    tx.execute(
                        "INSERT INTO files_fts (path, content) VALUES (?1, ?2)",
                        params![entry.rel_path, content],
                    )?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl SearchIndex for SearchIndexer {
    async fn full_reindex(&self) -> anyhow::Result<()> {
        let changed = self.reindex(None).await?;
        tracing::info!("Search index: full reindex complete ({changed} entries updated)");
        Ok(())
    }

    async fn upsert(&self, rel_path: &str) -> anyhow::Result<()> {
        // Reject absolute paths and any parent/root/prefix component, then
        // resolve through the root jail so symlinks and non-existent tails stay
        // inside canonical_root.
        use std::path::Component;
        if rel_path.as_bytes().contains(&0)
            || rel_path.contains('\\')
            || Path::new(rel_path).is_absolute()
            || Path::new(rel_path).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            tracing::warn!(path = %rel_path, "Search indexer rejected path outside root");
            return Ok(());
        }
        let Ok(abs_path) = crate::services::file_ops::safe_resolve(&self.canonical_root, rel_path)
        else {
            tracing::warn!(path = %rel_path, "Search indexer skipped path escaping root");
            return Ok(());
        };
        let rel_path = crate::services::file_ops::relative_path_string(
            abs_path
                .strip_prefix(&*self.canonical_root)
                .unwrap_or(&abs_path),
        );
        if is_reserved(Path::new(&rel_path)) {
            return Ok(());
        }

        let entry = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<IndexEntry>> {
            // symlink_metadata never follows links — symlinks are not indexed
            // (matching walk_tree), so out-of-root targets stay out of the index.
            let Ok(metadata) = std::fs::symlink_metadata(&abs_path) else {
                return Ok(None); // file was deleted
            };
            if metadata.is_symlink() {
                return Ok(None);
            }

            let mut entry = index_entry(rel_path, &abs_path, &metadata);
            if !entry.is_dir {
                entry.content =
                    read_indexable_content(&abs_path, entry.size, entry.extension.as_deref());
            }
            Ok(Some(entry))
        })
        .await??;

        let Some(entry) = entry else {
            return Ok(());
        };

        crate::db::interact(&self.db, move |conn| {
            let tx = conn.transaction()?;
            insert_rows(&tx, std::slice::from_ref(&entry))?;
            // FTS5 has no primary key, so replace is delete + insert.
            tx.execute(
                "DELETE FROM files_fts WHERE path = ?1",
                params![entry.rel_path],
            )?;
            if let Some(ref content) = entry.content {
                tx.execute(
                    "INSERT INTO files_fts (path, content) VALUES (?1, ?2)",
                    params![entry.rel_path, content],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;

        Ok(())
    }

    async fn remove(&self, rel_path: &str) -> anyhow::Result<()> {
        let rel_path = rel_path.to_string();

        crate::db::interact(&self.db, move |conn| {
            conn.execute("DELETE FROM file_index WHERE path = ?1", params![rel_path])?;
            conn.execute("DELETE FROM files_fts WHERE path = ?1", params![rel_path])?;
            Ok(())
        })
        .await?;

        Ok(())
    }

    async fn remove_prefix(&self, rel_prefix: &str) -> anyhow::Result<()> {
        let prefix = rel_prefix.to_string();

        crate::db::interact(&self.db, move |conn| {
            let tx = conn.transaction()?;
            delete_tree(&tx, &prefix)?;
            tx.commit()?;
            Ok(())
        })
        .await?;

        Ok(())
    }

    async fn rename_prefix(&self, old: &str, new: &str) -> anyhow::Result<()> {
        let old = old.to_string();
        let new = new.to_string();

        crate::db::interact(&self.db, move |conn| {
            let new_name = Path::new(&new)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();

            let (low, high) = child_range(&old);
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

            // An overwriting rename replaces the destination. Only clear it
            // while there is a source to move there: the watcher may already
            // have indexed the result.
            let has_source: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM file_index \
                 WHERE path = ?1 OR (path >= ?2 AND path < ?3))",
                params![old, low, high],
                |row| row.get(0),
            )?;
            if has_source && old != new {
                for table in ["file_index", "files_fts"] {
                    delete_where(&tx, table, Some(&new), |p| !is_under(p, &old))?;
                }
            }

            tx.execute(
                "UPDATE file_index SET path = ?1, name = ?2 WHERE path = ?3",
                params![new, new_name, old],
            )?;

            // SQLite's substr counts characters, not bytes.
            let old_prefix_len = old.chars().count() as i64;

            tx.execute(
                "UPDATE file_index \
                 SET path = ?1 || substr(path, ?2 + 1) \
                 WHERE path >= ?3 AND path < ?4",
                params![&new, old_prefix_len, low, high],
            )?;

            // Mirror the rename in the content index (path is UNINDEXED,
            // so these updates do not touch the FTS terms).
            tx.execute(
                "UPDATE files_fts SET path = ?1 WHERE path = ?2",
                params![new, old],
            )?;
            tx.execute(
                "UPDATE files_fts \
                 SET path = ?1 || substr(path, ?2 + 1) \
                 WHERE path >= ?3 AND path < ?4",
                params![&new, old_prefix_len, low, high],
            )?;

            tx.commit()?;
            Ok(())
        })
        .await?;

        Ok(())
    }

    async fn search(&self, query: SearchQuery, access: &Scope) -> anyhow::Result<SearchResults> {
        let access = access.clone();
        let path_prefix = match &query.path {
            Some(path) => Some(access.physical(path)?).filter(|p| !p.is_empty()),
            None => None,
        };
        let limit = query.limit.min(200);
        let offset = query.offset;
        let q_text = query.q.clone();

        let escaped_q = escape_like(&query.q);
        let fts_expr = fts5_match_expr(&query.q);

        // A whitespace-only query has no terms to match: content scope
        // matches nothing, and `both` degrades to a name search.
        let scope = match (query.scope, &fts_expr) {
            (SearchScope::Content, None) => {
                return Ok(SearchResults {
                    results: Vec::new(),
                    total: 0,
                    query: q_text,
                });
            }
            (SearchScope::Both, None) => SearchScope::Names,
            (s, _) => s,
        };

        let results = crate::db::interact(&self.db, move |conn| {
            let mut conditions: Vec<String> = Vec::new();
            let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

            // ?1: query text for the name LIKE filter and prefix-match
            // ordering. Always bound; unused (but harmless) in content scope.
            param_values.push(Box::new(escaped_q.clone()));

            let mut next_param = 2u32;

            // Content matches come from a subquery against FTS5, joined on
            // path: INNER JOIN for content scope (FTS is the match), LEFT
            // JOIN for both (name OR content). The count variant skips the
            // snippet computation.
            let (select_join, count_join, snippet_col) = if scope == SearchScope::Names {
                (String::new(), String::new(), "NULL".to_string())
            } else {
                let fts_idx = next_param;
                param_values.push(Box::new(fts_expr.clone().unwrap_or_default()));
                next_param += 1;
                let join_kind = if scope == SearchScope::Content {
                    "JOIN"
                } else {
                    "LEFT JOIN"
                };
                (
                    format!(
                        "{join_kind} (SELECT path, snippet(files_fts, 1, \
                         '{SNIPPET_START}', '{SNIPPET_END}', '…', {SNIPPET_TOKENS}) AS snip, \
                         rank FROM files_fts WHERE files_fts MATCH ?{fts_idx}) s \
                         ON s.path = fi.path"
                    ),
                    format!(
                        "{join_kind} (SELECT path FROM files_fts \
                         WHERE files_fts MATCH ?{fts_idx}) s ON s.path = fi.path"
                    ),
                    "s.snip".to_string(),
                )
            };

            match scope {
                SearchScope::Names => conditions
                    .push("fi.name LIKE ('%' || ?1 || '%') ESCAPE '\\' COLLATE NOCASE".to_string()),
                // The inner join against the MATCH subquery is the filter.
                SearchScope::Content => {}
                SearchScope::Both => conditions.push(
                    "(fi.name LIKE ('%' || ?1 || '%') ESCAPE '\\' COLLATE NOCASE \
                     OR s.path IS NOT NULL)"
                        .to_string(),
                ),
            }

            if let Some(ref ft) = query.file_type {
                match ft {
                    FileType::Image => {
                        conditions.push("mime_type LIKE 'image/%'".to_string());
                    }
                    FileType::Video => {
                        conditions.push("mime_type LIKE 'video/%'".to_string());
                    }
                    FileType::Audio => {
                        conditions.push("mime_type LIKE 'audio/%'".to_string());
                    }
                    FileType::Document => {
                        conditions.push(
                            "extension IN (\
                             'pdf','doc','docx','xls','xlsx','ppt','pptx',\
                             'txt','md','csv','json','xml','yaml','yml','toml')"
                                .to_string(),
                        );
                    }
                    FileType::File => {
                        conditions.push("is_dir = 0".to_string());
                    }
                    FileType::Dir => {
                        conditions.push("is_dir = 1".to_string());
                    }
                }
            }

            if let Some(tag) = query.tag {
                conditions.push(format!(
                    "fi.path IN (SELECT path FROM tagged \
                     WHERE trash_id = 0 AND tag_id = ?{next_param})"
                ));
                param_values.push(Box::new(tag));
                next_param += 1;
            }

            if let Some(min) = query.min_size {
                conditions.push(format!("size >= ?{next_param}"));
                param_values.push(Box::new(min as i64));
                next_param += 1;
            }

            if let Some(max) = query.max_size {
                conditions.push(format!("size <= ?{next_param}"));
                param_values.push(Box::new(max as i64));
                next_param += 1;
            }

            if let Some(ref after) = query.after {
                conditions.push(format!("modified >= ?{next_param}"));
                param_values.push(Box::new(after.clone()));
                next_param += 1;
            }

            if let Some(ref before) = query.before {
                conditions.push(format!("modified <= ?{next_param}"));
                param_values.push(Box::new(before.clone()));
                next_param += 1;
            }

            // Only what this user may see, counted and paged as such.
            let (condition, values) = access.sql_condition("fi.path");
            let mut numbered = String::new();
            for (index, part) in condition.split('?').enumerate() {
                if index > 0 {
                    numbered.push('?');
                    numbered.push_str(&next_param.to_string());
                    next_param += 1;
                }
                numbered.push_str(part);
            }
            conditions.push(numbered);
            for value in values {
                param_values.push(Box::new(value));
            }

            if let Some(ref path_scope) = path_prefix {
                conditions.push(format!("fi.path LIKE ?{next_param} ESCAPE '\\'"));
                param_values.push(Box::new(format!("{}/%", escape_like(path_scope))));
                next_param += 1;
            }

            let where_clause = if conditions.is_empty() {
                "1=1".to_string()
            } else {
                conditions.join(" AND ")
            };

            let count_sql =
                format!("SELECT COUNT(*) FROM file_index fi {count_join} WHERE {where_clause}");

            let params_refs: Vec<&dyn rusqlite::types::ToSql> =
                param_values.iter().map(|p| p.as_ref()).collect();

            let total: usize = conn.query_row(
                &count_sql,
                rusqlite::params_from_iter(params_refs.iter().copied()),
                |row| row.get::<_, i64>(0),
            )? as usize;

            let limit_param_idx = next_param;
            let offset_param_idx = next_param + 1;

            // Content scope orders by FTS5 relevance; name/both keep the
            // exact-then-prefix-then-substring name ordering (content-only
            // hits in `both` fall into the last bucket).
            let order_clause = if scope == SearchScope::Content {
                "s.rank, fi.name COLLATE NOCASE".to_string()
            } else {
                "CASE \
                   WHEN fi.name = ?1 COLLATE NOCASE THEN 0 \
                   WHEN fi.name LIKE ?1 || '%' COLLATE NOCASE THEN 1 \
                   ELSE 2 \
                 END, \
                 fi.name COLLATE NOCASE"
                    .to_string()
            };

            let select_sql = format!(
                "SELECT fi.path, fi.name, fi.is_dir, fi.size, fi.modified, \
                        fi.mime_type, fi.extension, {snippet_col} \
                 FROM file_index fi {select_join} \
                 WHERE {where_clause} \
                 ORDER BY {order_clause} \
                 LIMIT ?{limit_param_idx} OFFSET ?{offset_param_idx}"
            );

            param_values.push(Box::new(limit as i64));
            param_values.push(Box::new(offset as i64));

            let params_refs2: Vec<&dyn rusqlite::types::ToSql> =
                param_values.iter().map(|p| p.as_ref()).collect();

            let mut stmt = conn.prepare(&select_sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(params_refs2.iter().copied()),
                |row| {
                    let path: String = row.get(0)?;
                    let name: String = row.get(1)?;
                    let is_dir: bool = row.get::<_, i32>(2)? != 0;
                    let size: u64 = row.get::<_, i64>(3)? as u64;
                    let modified_str: String = row.get(4)?;
                    let mime_type: Option<String> = row.get(5)?;
                    let extension: Option<String> = row.get(6)?;
                    let snippet: Option<String> = row.get(7)?;

                    let modified: DateTime<Utc> =
                        modified_str.parse::<DateTime<Utc>>().unwrap_or_default();

                    Ok(SearchHit {
                        entry: FileEntry {
                            name,
                            path,
                            is_dir,
                            size,
                            modified,
                            mime_type,
                            extension,
                        },
                        snippet,
                    })
                },
            )?;

            let mut results: Vec<SearchHit> = rows.collect::<Result<Vec<_>, _>>()?;
            // Stored paths become the user's own spelling; the query above has
            // already left out what they may not see.
            results.retain_mut(|hit| access.present(&mut hit.entry));

            Ok(SearchResults {
                results,
                total,
                query: q_text,
            })
        })
        .await?;

        Ok(results)
    }
}

/// Defensive cap on recursion depth; symlinks are skipped, so this only
/// guards against pathologically deep directory trees.
const MAX_WALK_DEPTH: usize = 64;

/// Walks `scope` (the whole root when `None`), sending new and changed entries
/// in batches. Returns every path seen, and those whose contents could not be
/// read (empty for the root).
fn walk_tree(
    root: &Path,
    scope: Option<&str>,
    known: &HashMap<String, (i64, String)>,
    sink: &tokio::sync::mpsc::Sender<Vec<IndexEntry>>,
) -> anyhow::Result<(HashSet<String>, Vec<String>)> {
    let mut walk = Walk {
        root,
        known,
        sink,
        seen: HashSet::new(),
        unread: Vec::new(),
        batch: Vec::new(),
        batch_bytes: 0,
    };
    match scope {
        Some(prefix) => {
            let dir = root.join(prefix);
            let metadata = std::fs::symlink_metadata(&dir)?;
            walk.add(prefix.to_string(), &dir, &metadata)?;
            walk.dir(&dir, Path::new(prefix).components().count())?;
        }
        None => walk.dir(root, 0)?,
    }
    walk.flush()?;
    Ok((walk.seen, walk.unread))
}

struct Walk<'a> {
    root: &'a Path,
    known: &'a HashMap<String, (i64, String)>,
    sink: &'a tokio::sync::mpsc::Sender<Vec<IndexEntry>>,
    seen: HashSet<String>,
    unread: Vec<String>,
    batch: Vec<IndexEntry>,
    batch_bytes: usize,
}

impl Walk<'_> {
    fn flush(&mut self) -> anyhow::Result<()> {
        if !self.batch.is_empty() {
            self.batch_bytes = 0;
            self.sink
                .blocking_send(std::mem::take(&mut self.batch))
                .map_err(|_| anyhow::anyhow!("index writer stopped"))?;
        }
        Ok(())
    }

    fn mark_unread(&mut self, path: &Path) {
        self.unread
            .push(crate::services::file_ops::relative_path_string(
                path.strip_prefix(self.root).unwrap_or(path),
            ));
    }

    /// Queues one entry unless the index already holds it unchanged.
    fn add(
        &mut self,
        rel_path: String,
        path: &Path,
        metadata: &std::fs::Metadata,
    ) -> anyhow::Result<()> {
        self.seen.insert(rel_path.clone());
        let mut entry = index_entry(rel_path, path, metadata);
        let unchanged = self
            .known
            .get(&entry.rel_path)
            .is_some_and(|(size, modified)| {
                *size == entry.size as i64 && *modified == entry.modified
            });
        if unchanged {
            return Ok(());
        }
        if !entry.is_dir {
            entry.content = read_indexable_content(path, entry.size, entry.extension.as_deref());
        }
        self.batch_bytes += entry.content.as_ref().map_or(0, String::len);
        self.batch.push(entry);
        if self.batch.len() >= BATCH_SIZE || self.batch_bytes >= BATCH_CONTENT_BYTES {
            self.flush()?;
        }
        Ok(())
    }

    fn dir(&mut self, dir: &Path, depth: usize) -> anyhow::Result<()> {
        if depth >= MAX_WALK_DEPTH {
            tracing::warn!(
                "Skipping {}: max walk depth ({MAX_WALK_DEPTH}) reached",
                dir.display()
            );
            self.mark_unread(dir);
            return Ok(());
        }

        let read_dir = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) => {
                tracing::warn!("Skipping unreadable directory {}: {e}", dir.display());
                self.mark_unread(dir);
                return Ok(());
            }
        };

        for entry in read_dir {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("Skipping directory entry: {e}");
                    self.mark_unread(dir);
                    continue;
                }
            };

            if is_reserved(Path::new(&entry.file_name())) {
                continue;
            }
            let path = entry.path();

            // file_type() never follows symlinks; skip them entirely so symlink
            // cycles cannot recurse forever and out-of-root targets are never
            // indexed.
            match entry.file_type() {
                Ok(ft) if ft.is_symlink() => continue,
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("Skipping {}: {e}", path.display());
                    self.mark_unread(&path);
                    continue;
                }
            }

            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!("Skipping {}: {e}", path.display());
                    self.mark_unread(&path);
                    continue;
                }
            };

            let rel_path = crate::services::file_ops::relative_path_string(
                path.strip_prefix(self.root).unwrap_or(&path),
            );
            let is_dir = metadata.is_dir();
            self.add(rel_path, &path, &metadata)?;

            if is_dir {
                self.dir(&path, depth + 1)?;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guard: the bundled SQLite build must include the FTS5 extension that
    /// migration V5 and content search depend on.
    #[test]
    fn bundled_sqlite_has_fts5() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE files_fts \
             USING fts5(path UNINDEXED, content, tokenize='unicode61');",
        )
        .expect("bundled SQLite lacks FTS5");

        conn.execute(
            "INSERT INTO files_fts (path, content) VALUES ('a.md', 'hello world')",
            [],
        )
        .unwrap();

        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files_fts WHERE files_fts MATCH '\"hello\"'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    /// A lookup that fails for a reason other than "not found" must not be
    /// read as a deletion.
    #[test]
    fn locate_reports_only_missing_paths_as_gone() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("file"), b"x").unwrap();

        assert!(matches!(locate(&root, "missing"), Ok(Located::Gone)));
        assert!(matches!(locate(&root, "file/child"), Ok(Located::Gone)));
        // Longer than any filesystem allows.
        assert!(locate(&root, &"a".repeat(300)).is_err());
    }

    #[test]
    fn fts5_match_expr_quotes_terms() {
        assert_eq!(fts5_match_expr("hello"), Some("\"hello\"".to_string()));
        assert_eq!(
            fts5_match_expr("hello world"),
            Some("\"hello\" \"world\"".to_string())
        );
    }

    #[test]
    fn fts5_match_expr_neutralizes_syntax() {
        // Operators and globs become literal phrases.
        assert_eq!(
            fts5_match_expr("\"foo\" OR bar*"),
            Some("\"\"\"foo\"\"\" \"OR\" \"bar*\"".to_string())
        );
        // Unbalanced quotes are doubled, never left dangling.
        assert_eq!(
            fts5_match_expr("\"unbalanced"),
            Some("\"\"\"unbalanced\"".to_string())
        );
    }

    #[test]
    fn fts5_match_expr_empty_for_whitespace() {
        assert_eq!(fts5_match_expr(""), None);
        assert_eq!(fts5_match_expr("   \t"), None);
    }

    /// Every sanitized expression must parse as valid FTS5, no matter how
    /// hostile the raw input.
    #[test]
    fn fts5_match_expr_never_errors() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE VIRTUAL TABLE f USING fts5(content);")
            .unwrap();

        for raw in [
            "\"foo\" OR bar*",
            "\"unbalanced",
            "(paren AND",
            "NEAR(a b)",
            "col:value",
            "a-b c+d",
            "***",
            "\"\"\"",
        ] {
            let expr = fts5_match_expr(raw).unwrap();
            let result: Result<i64, _> =
                conn.query_row("SELECT COUNT(*) FROM f WHERE f MATCH ?1", [&expr], |row| {
                    row.get(0)
                });
            assert!(
                result.is_ok(),
                "raw query {raw:?} (expr {expr:?}) errored: {result:?}"
            );
        }
    }
}
