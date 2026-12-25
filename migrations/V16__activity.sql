-- Who did what. Paths are relative to the storage root. `user_id` has no
-- foreign key: the log outlives the account.
CREATE TABLE IF NOT EXISTS activity (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    ts        INTEGER NOT NULL,
    user_id   INTEGER NOT NULL,
    username  TEXT NOT NULL,
    action    TEXT NOT NULL,
    path      TEXT,
    dest_path TEXT,
    client    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_activity_ts ON activity(ts);
CREATE INDEX IF NOT EXISTS idx_activity_user ON activity(user_id);
