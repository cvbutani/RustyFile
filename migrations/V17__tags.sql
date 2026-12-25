-- Tags are one list shared by every user. Which items carry a tag is keyed by
-- stored path. `trash_id` is 0 for a live item; while the item is in the trash
-- it is the trash entry, so that a new item at the same path starts clean.
BEGIN;

CREATE TABLE IF NOT EXISTS tags (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
    color      TEXT NOT NULL,
    created_by INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tagged (
    tag_id   INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    path     TEXT NOT NULL,
    trash_id INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (tag_id, path, trash_id)
);
CREATE INDEX IF NOT EXISTS idx_tagged_path ON tagged(trash_id, path);

COMMIT;
