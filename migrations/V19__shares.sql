-- Share links. `token_hash` is SHA-256 of the token; the token itself is never
-- stored. `path` is relative to the storage root. A link acts with the access
-- its creator has at the time it is used.
CREATE TABLE IF NOT EXISTS shares (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    token_hash     TEXT    NOT NULL UNIQUE,
    user_id        INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    path           TEXT    NOT NULL,
    is_dir         INTEGER NOT NULL,
    password_hash  TEXT,
    expires_at     INTEGER,
    max_downloads  INTEGER,
    download_count INTEGER NOT NULL DEFAULT 0,
    created_at     INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_shares_user ON shares(user_id);
CREATE INDEX IF NOT EXISTS idx_shares_path ON shares(path);
