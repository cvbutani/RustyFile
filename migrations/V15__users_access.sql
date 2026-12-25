-- Multiple users. `home` is the user's private folder relative to the storage
-- root; the first admin keeps the root itself, so existing files stay theirs.
BEGIN;

ALTER TABLE users ADD COLUMN home TEXT;
ALTER TABLE users ADD COLUMN disabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN quota_bytes INTEGER;

UPDATE users SET home = ''
 WHERE id = (SELECT id FROM users WHERE role = 'admin' ORDER BY id LIMIT 1);
UPDATE users SET home = '.rustyfile_users/' || lower(hex(randomblob(16)))
 WHERE home IS NULL;

CREATE UNIQUE INDEX idx_users_home ON users(home);

-- Favorites become per user. What was starred belongs to the first admin.
CREATE TABLE favorites_by_user (
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    path       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, path)
);
INSERT INTO favorites_by_user (user_id, path, created_at)
    SELECT u.id, f.path, f.created_at FROM favorites f JOIN users u ON u.home = '';
DROP TABLE favorites;
ALTER TABLE favorites_by_user RENAME TO favorites;
CREATE INDEX idx_favorites_path ON favorites(path);

INSERT OR REPLACE INTO settings (key, value) VALUES ('schema_version', 15);

COMMIT;
