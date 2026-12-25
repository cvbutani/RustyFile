-- Flat comments on a file or folder, keyed like `tagged`. `user_id` is 0 once
-- the author's account is gone; the name stays.
CREATE TABLE IF NOT EXISTS comments (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    path       TEXT NOT NULL,
    trash_id   INTEGER NOT NULL DEFAULT 0,
    user_id    INTEGER NOT NULL,
    username   TEXT NOT NULL,
    body       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_comments_path ON comments(trash_id, path);
