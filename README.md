<p align="center">
  <img src="assets/banner.png" alt="RustyDrive" width="500" />
</p>

<p align="center">A fast, lightweight, self-hosted personal file drive built in Rust.</p>

<p align="center">
  <a href="https://github.com/cvbutani/RustyDrive/actions/workflows/ci.yml"><img src="https://github.com/cvbutani/RustyDrive/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT" /></a>
</p>

## Why RustyDrive?

RustyDrive is a personal file drive written in Rust that ships as a single binary. Idle, it used 11-23 MiB of memory and answered its first request in under half a second with up to 100,000 files ([how this was measured](#performance)).

### How It Compares

| | RustyDrive | [FileBrowser](https://github.com/filebrowser/filebrowser) | [Filestash](https://github.com/mickael-kerjean/filestash) | [Nextcloud](https://github.com/nextcloud/server) |
|---|---|---|---|---|
| **Language** | Rust | Go | Go | PHP |
| **License** | MIT | Apache-2.0 | AGPL-3.0 | AGPL-3.0 |
| **Project status** | Active | [Archived](https://github.com/filebrowser/filebrowser#readme) since September 2026, no further fixes | Active | Active |
| **How it runs** | Single binary | Single binary | Docker image | PHP, web server and database |
| **Storage** | Local filesystem | Local filesystem | Many backends (S3, SFTP, FTP, SMB, WebDAV and more) | Local and external storage |
| **Multiple users** | Yes | Yes | Yes, through authentication plugins | Yes |
| **Share links** | Yes | Yes | Yes | Yes |
| **Resumable uploads** | Yes (TUS) | Yes (TUS) | Yes (chunked) | Yes (chunked) |
| **WebDAV** | Yes, off by default | Not documented | Yes | Yes |
| **Mobile apps** | [Android and iOS](https://github.com/cvbutani/rustyfile-mobile), build from source | Not documented | Android sync client | Android and iOS |

Facts about the other projects come from their own repositories and documentation, checked on 2026-12-25.

**Where RustyDrive fits:** one small process serving a local folder, with users, sharing, resumable uploads and WebDAV built in. Video and OCR features additionally need `ffmpeg`, `tesseract` and `pdftoppm`.

**Where others win:** Filestash connects to many remote storage systems. Nextcloud is a full collaboration suite with calendars, contacts and communication. If you need those, RustyDrive isn't the right tool.

### Performance

Measured on 2026-12-25 with a `x86_64-unknown-linux-musl` release build (14.5 MiB) on WSL2, Intel Core i7-11800H. The server was idle, with no signed-in users, serving small text files.

| Files | First start | Later starts (median of 20) | Idle memory | Peak memory |
|---|---|---|---|---|
| 0 | 68 ms | 48 ms | 11 MiB | 27 MiB |
| 10,000 | 133 ms | 81 ms | 13-21 MiB | 27 MiB |
| 100,000 | 458 ms | 482 ms | 14-23 MiB | 39 MiB |

Idle memory is higher after the first indexing run than after a restart. Thumbnails, video transcoding and OCR use more and were not measured. Repeat the measurement on Linux with `scripts/measure.sh path/to/rustydrive`.

## Features

- **File browsing** -- navigate directories, view metadata, sort by name/size/date/type, cursor pagination for large directories
- **Resumable uploads** -- TUS 1.0.0 protocol with drag-and-drop, progress tracking, chunk checksums (`sha256`), and automatic cleanup of expired uploads
- **Search** -- SQLite FTS5 full-text search over file names and contents, including extracted text from PDF, DOCX, PPTX and XLSX, with filters (type, size, date range, path scope)
- **Video streaming** -- HLS streaming with on-the-fly transcoding (one quality), plus direct MP4/WebM via HTTP Range requests
- **Thumbnails** -- on-demand JPEG thumbnails at 64/128/256/300/512 px for images (PNG, JPEG, WebP) with disk caching
- **In-browser text editing** -- edit code and config files, saved atomically
- **Personal API tokens** -- long-lived, revocable bearer tokens for mobile and third-party clients (stored hashed)
- **Delta sync** -- a persisted change journal (`/api/changes?since=`) so a mobile client can catch up after being offline
- **Trash + restore** -- deletes are recoverable, with configurable retention
- **Version history** -- the previous content of every overwritten file is snapshotted, downloadable and restorable
- **Multiple users** -- a private folder for each user and one shared folder, optional quotas ([details](#users))
- **Activity log** -- who did what, when and through which client (`/api/activity`)
- **Tags and comments** -- colored tags to filter listings and search by, and comments on files and folders ([details](#tags-and-comments))
- **Share links** -- view and download links for a file or folder, with optional password, expiry and download limit ([details](#share-links))
- **Favorites + Recent** -- server-side starred paths and a recent-files feed
- **Two-factor authentication** -- TOTP with one-time recovery codes, plus password change
- **Conditional writes** -- `If-Match` / `If-None-Match` with ETags prevent silent overwrites from multiple devices
- **Archive tools** -- stream a selection as ZIP, extract ZIP/TAR.GZ/TGZ on the server
- **Bulk operations** -- copy, move, delete and restore many items in one request
- **WebDAV** -- mount the drive from Windows, macOS or rclone ([details](#webdav))
- **OpenAPI contract** -- machine-readable spec at `/api/openapi.json`, guarded by a snapshot test
- **Authentication** -- JWT (HS256) + Argon2id password hashing, HttpOnly cookie and Bearer token support
- **File watching** -- filesystem changes update the search index, invalidate directory caches, feed SSE events and the change journal
- **Video thumbnails** -- one frame per video, made on first view (needs `ffmpeg`)
- **OCR** -- optional text recognition of images and scanned PDFs for content search
- **Database backups** -- scheduled and on-demand snapshots with a `restore` command
- **Rate limiting** -- per-IP login throttling (10 attempts / 15 minutes) via token bucket
- **Caching** -- ETag conditional requests (304 Not Modified), LRU directory listing cache with TTL, immutable thumbnail cache
- **Security headers** -- CSP, X-Content-Type-Options, X-Frame-Options, restrictive CORS
- **Zero-config onboarding** -- first visit creates the first admin account, no config files needed
- **Installable PWA** -- the web UI can be installed with an offline shell

## Quick Start

No release or container image has been published for this repository yet, so build from source. Pushing a `v*.*.*` tag runs the release workflow, which builds Linux archives and a container image.

### Docker Compose

```bash
git clone https://github.com/cvbutani/RustyDrive.git
cd RustyDrive
mkdir files
docker compose up -d --build
# Visit http://localhost:3060 to create the first admin account
```

The files in `./files` are served, and the database is kept in the `rustyfile_data` volume. The container runs as UID 1000, so `./files` must be writable by that user (`sudo chown -R 1000:1000 files`).

### From Source

Needs Rust (the version in `rust-toolchain.toml` is installed by `rustup`), Node 22+ and pnpm (`corepack enable`).

```bash
git clone https://github.com/cvbutani/RustyDrive.git
cd RustyDrive
make build
./target/release/rustydrive --root ./my-files --port 8080
# Visit http://localhost:8080 to create the first admin account
```

Without `make`, for example on Windows:

```powershell
cd frontend
pnpm install
pnpm run build
cd ..
cargo build --release
.\target\release\rustydrive.exe --root .\my-files --port 8080
```

A binary built this way uses these programs from the host, each optional: `ffmpeg` for HLS streaming and video thumbnails, `tesseract` and `pdftoppm` for OCR. The Docker image includes them.

### First run

- **Create the admin within 5 minutes** of the first start (`--setup-timeout-minutes`). The deadline survives restarts.
- **Signing in over plain HTTP from another machine** needs `RUSTYDRIVE_SECURE_COOKIE=false`, because the auth cookie is `Secure` by default. With Compose, add it under `environment`. A TLS reverse proxy is the safer choice.

If the setup window has expired, stop the server, clear the stored deadline and start it again:

```bash
sqlite3 ./rustyfile-data/rustyfile.db "DELETE FROM settings WHERE key = 'setup_deadline';"
```

On a new Docker install, which has no accounts or history to lose, `docker compose down -v` followed by `docker compose up -d` does the same. `-v` deletes the database volume, so do not use it on an install that is in use.

## Mobile / API Clients

RustyDrive is designed to back mobile and third-party apps. The reference client, for Android and iOS, is [rustyfile-mobile](https://github.com/cvbutani/rustyfile-mobile) (Kotlin Multiplatform).

1. Open the web UI and go to **Settings → API Tokens**, create a token and copy it (it is shown once).
2. Send it on every request: `Authorization: Bearer rf_…`.
3. Generate the client from the OpenAPI document at `GET /api/openapi.json`.
4. Sync incrementally: keep the last change id and call `GET /api/changes?since=<cursor>`; when the response has `reset: true`, re-list the tree and continue from `next_cursor`.
5. Upload large files with TUS (`/api/tus`) for resumability; send `If-Match` with the ETag from file info when saving edits.

API tokens can browse and modify files, but cannot mint or manage tokens, change the password, or manage 2FA -- those require a web session (JWT).

## WebDAV

Set `RUSTYDRIVE_DAV_ENABLED=true` to mount the drive at `https://your-host/dav`.

- **Sign-in:** Basic auth. The user name is ignored; the password is an API token (**Settings → API Tokens**). Your account password does not work.
- **One token per device.** Tokens have no scopes: a WebDAV token can do everything an API token can. Revoke it to cut the device off.
- **HTTPS is required.** Plain HTTP is accepted only from the same machine (`localhost`), or with `RUSTYDRIVE_DAV_ALLOW_INSECURE=true`, which sends the token unencrypted.

**Windows**

```bat
net use Z: https://files.example.com/dav /user:me *
```

The `WebClient` service must be running. It limits files to about 50 MB by default; raise `FileSizeLimitInBytes` under `HKLM\SYSTEM\CurrentControlSet\Services\WebClient\Parameters` and restart the service. Windows sends Basic credentials only over HTTPS; do not change `BasicAuthLevel` to get around that.

**macOS:** in Finder, choose **Go → Connect to Server** and enter `https://files.example.com/dav`.

**rclone**

```bash
rclone config create drive webdav url=https://files.example.com/dav vendor=other user=me pass=rf_your_token --obscure
rclone sync ./photos drive:photos --size-only
```

Modification times are not preserved. Use `--size-only` (misses edits that keep the size) or `--update --use-server-modtime`.

**What to expect**

- Deleted items, and anything a move or copy replaces, go to the trash. An overwritten file is kept as a version. macOS `._*` and `.DS_Store` files are removed for good.
- Locks only bind other WebDAV clients, not the web UI or REST API, and are lost on restart.
- Editors that save by renaming the original to a backup carry its history and favorite over to the backup name.
- `max_file_bytes` limits uploads. `max_upload_bytes` does not apply.

Behind a reverse proxy, allow the WebDAV methods, raise the body limit, keep the original `Host` header including any port (on a port other than 443, use `$http_host` in nginx, not `$host`), set `X-Forwarded-Proto`, and list the proxy in `RUSTYDRIVE_TRUSTED_PROXIES`. The nginx example under [Deployment](#deployment) does the headers.

## Users

The first admin's private folder is the storage root, so files that were there before stay where they are. Every other user gets a private folder under `.rustyfile_users/`. Everyone shares one folder, stored in `.rustyfile_shared/`, that appears as `Shared` at the top of each user's files (`Shared (2)` if that name was already taken).

Admins create, disable and delete users and reset passwords under Settings, with a web session (`/api/users`); API tokens cannot. Only the first admin can change the first admin's account.

- No user can open another user's private folder, admins included. Admins are still trusted: they can reset another user's password and sign in as them, and the activity log shows them file names in private folders.
- A quota limits the files in the private folder. Trash, version history, unfinished uploads and the shared folder do not count against it.
- Version history made in a private folder stays there when the file is moved into `Shared`. A file moved out of `Shared` takes its history with it.
- Deleting a user keeps their folder on disk unless you choose to delete the files too.
- The server does not provide TLS. Put a reverse proxy in front of it before other people sign in over a network.
- Downgrading to a version without users is not supported: back up the database first.

## Share links

Create a link from the menu of a file or folder, and list or revoke links under Shared links. Anyone who can reach the server and has the link can view and download without an account.

- The link is shown once. Only a hash of its token is stored.
- A link stops working when its creator loses access to the item or is disabled or deleted. It follows renames made through the server and is revoked when the item is trashed or deleted.
- A link to a folder covers what is inside it, including files added later. Symlinks are not followed.
- With a download limit, every request costs one download and previews are off.
- Downloads through a link appear in the activity log under its creator, as `share_link`.
- A file deleted directly on disk revokes its links too, once the server notices. If it is deleted and replaced while the server is stopped, the link opens the new file.
- Behind a reverse proxy, set `--trusted-proxies` so that rate limits apply to each visitor, and keep `/s/` and `/api/public/shares/` out of its access log: the paths contain the token.

## Configuration

RustyDrive uses layered configuration (highest priority wins):

```
CLI flags  >  Environment variables (RUSTYDRIVE_*)  >  config.toml  >  Defaults
```

RustyDrive was called RustyFile. Each `RUSTYFILE_*` variable is still read when its `RUSTYDRIVE_*` name is not set. File and folder names on disk, such as `rustyfile.db`, the `rustyfile-data` default and the `rustyfile_data` Docker volume, keep the old name, so existing data needs no changes. When you upgrade, the binary is now `rustydrive`.

### Options

| Option | Env Var | Default | Description |
|--------|---------|---------|-------------|
| `--host` | `RUSTYDRIVE_HOST` | `0.0.0.0` | Listen address |
| `--port` | `RUSTYDRIVE_PORT` | `8080` | Listen port |
| `--root` | `RUSTYDRIVE_ROOT` | `./data` | Directory to serve |
| `--data-dir` | `RUSTYDRIVE_DATA_DIR` | `./rustyfile-data` | Database & state directory |
| `--cache-dir` | `RUSTYDRIVE_CACHE_DIR` | `<data-dir>/cache` | Cache directory (thumbnails, TUS temp files, HLS segments) |
| `--log-level` | `RUSTYDRIVE_LOG_LEVEL` | `info` | Log level (trace/debug/info/warn/error) |
| `--log-format` | `RUSTYDRIVE_LOG_FORMAT` | `pretty` | Log format (`json` or `pretty`) |
| `--jwt-expiry-hours` | `RUSTYDRIVE_JWT_EXPIRY_HOURS` | `2` | JWT token lifetime |
| `--min-password-length` | `RUSTYDRIVE_MIN_PASSWORD_LENGTH` | `10` | Minimum password length |
| `--max-password-length` | `RUSTYDRIVE_MAX_PASSWORD_LENGTH` | `128` | Maximum password length (Argon2 DoS protection) |
| `--max-upload-bytes` | `RUSTYDRIVE_MAX_UPLOAD_BYTES` | `52428800` | Max request body size (50 MB) |
| `--max-file-bytes` | `RUSTYDRIVE_MAX_FILE_BYTES` | `0` | Max size of a whole uploaded file (0 = unlimited) |
| `--max-listing-items` | `RUSTYDRIVE_MAX_LISTING_ITEMS` | `10000` | Max items in directory listing |
| `--setup-timeout-minutes` | `RUSTYDRIVE_SETUP_TIMEOUT_MINUTES` | `5` | Setup wizard timeout |
| `--tus-expiry-hours` | `RUSTYDRIVE_TUS_EXPIRY_HOURS` | `24` | Hours before incomplete uploads expire |
| `--cors-origins` | `RUSTYDRIVE_CORS_ORIGINS` | `same-origin` | Allowed CORS origins (comma-separated) |
| `--trusted-proxies` | `RUSTYDRIVE_TRUSTED_PROXIES` | `127.0.0.1` | Trusted proxy IPs whose appended rightmost X-Forwarded-For hop is trusted (comma-separated; `X-Real-IP` is ignored) |
| `--secure-cookie` | `RUSTYDRIVE_SECURE_COOKIE` | `true` | Set Secure flag on auth cookies (disable for HTTP dev) |
| `--blocked-upload-extensions` | `RUSTYDRIVE_BLOCKED_UPLOAD_EXTENSIONS` | *(empty)* | Blocked upload extensions (comma-separated, e.g. `.php,.sh,.exe`) |
| `--api-rate-limit` | `RUSTYDRIVE_API_RATE_LIMIT` | `60` | Max requests per IP per minute for expensive endpoints (search, thumbs, HLS) |
| `--api-token-expiry-days` | `RUSTYDRIVE_API_TOKEN_EXPIRY_DAYS` | `365` | Default lifetime for new API tokens (0 = never) |
| `--session-max-age-hours` | `RUSTYDRIVE_SESSION_MAX_AGE_HOURS` | `720` | Longest a web session can be kept alive by refreshing (0 = no limit) |
| `--changes-retention-days` | `RUSTYDRIVE_CHANGES_RETENTION_DAYS` | `30` | Days to keep the delta-sync change journal (0 = forever) |
| `--trash-retention-days` | `RUSTYDRIVE_TRASH_RETENTION_DAYS` | `30` | Days to keep trashed items (0 = forever) |
| `--activity-retention-days` | `RUSTYDRIVE_ACTIVITY_RETENTION_DAYS` | `90` | Days to keep the activity log (0 = forever) |
| `--max-versions-per-file` | `RUSTYDRIVE_MAX_VERSIONS_PER_FILE` | `10` | Maximum versions kept per file (0 = unlimited) |
| `--version-retention-days` | `RUSTYDRIVE_VERSION_RETENTION_DAYS` | `90` | Days to keep file versions (0 = forever) |
| `--dav-enabled` | `RUSTYDRIVE_DAV_ENABLED` | `false` | Serve the root over WebDAV at `/dav` |
| `--dav-allow-insecure` | `RUSTYDRIVE_DAV_ALLOW_INSECURE` | `false` | Accept WebDAV over plain HTTP from other machines |
| `--ocr-enabled` | `RUSTYDRIVE_OCR_ENABLED` | `false` | Read text in images and scanned PDFs for content search |
| `--ocr-languages` | `RUSTYDRIVE_OCR_LANGUAGES` | `eng` | Tesseract language codes, comma-separated |
| `--ocr-max-file-bytes` | `RUSTYDRIVE_OCR_MAX_FILE_BYTES` | `20971520` | Largest file OCR reads (20 MB) |
| `--ocr-max-pages` | `RUSTYDRIVE_OCR_MAX_PAGES` | `20` | Pages of a scanned PDF that are read |
| `--ocr-timeout-secs` | `RUSTYDRIVE_OCR_TIMEOUT_SECS` | `120` | Time limit per file |
| `--backup-interval-hours` | `RUSTYDRIVE_BACKUP_INTERVAL_HOURS` | `24` | Hours between database snapshots (0 = no schedule) |
| `--backup-keep` | `RUSTYDRIVE_BACKUP_KEEP` | `7` | Snapshots to keep (0 = all) |

See [`config.toml.example`](config.toml.example) for a full example.

## Tags and Comments

- The list of tags is shared: every user sees every tag name. Anyone may create a tag and put it on something they can access. Only its creator or an admin renames, recolors or deletes it.
- Whoever can access a file or folder reads and adds its comments. The author edits and deletes their own; an admin can delete any they can see.
- Both follow rename, move, trash and restore, including a move into `Shared`, where everyone can then read them. Copies start without them.
- They are keyed by path. A rename made directly on disk is followed when the server sees it as one. A file deleted directly on disk loses its tags and comments, unless the server is stopped at the time.

### OCR

OCR needs `tesseract` with the data for each configured language, and `pdftoppm` (poppler-utils) for scanned PDFs. The Docker image includes both with English data. Files are read in the background, one at a time.

### Database backups

Snapshots are written to `<data-dir>/backups`, readable only by the service user. They contain password hashes and 2FA secrets. They do not contain your files, trash or versions, and they sit on the same disk as the database: copy them elsewhere to survive a disk failure.

To restore, stop the server, then run `restore` with the same data directory settings:

```bash
rustydrive restore rustyfile-20260101T030000000Z.db
# Docker Compose
docker compose stop rustyfile
docker compose run --rm rustyfile restore rustyfile-20260101T030000000Z.db
docker compose start rustyfile
```

The replaced database is kept in the same directory as `pre-restore-*.db`. Web sessions are signed out and share links are removed. Passwords and API tokens return to their state at the time of the snapshot, so revoke again any token revoked since.

## API Reference

The authoritative contract is the OpenAPI document served at `GET /api/openapi.json` (authenticated). A snapshot is committed at `tests/fixtures/openapi.json`.

### Public Endpoints

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/health` | Health check |
| `GET` | `/api/setup/status` | Setup required? `{ setup_required: bool }` |
| `POST` | `/api/setup/admin` | Create the first admin account (first run only) |
| `POST` | `/api/auth/login` | Login with username/password (+ `otp` or `recovery_code` when 2FA is enabled) |
| `POST` | `/api/auth/logout` | Logout (clears HttpOnly cookie) |
| `POST` | `/api/auth/refresh` | Refresh JWT token |
| `GET` | `/api/public/shares/{token}` | What a share link points to |
| `POST` | `/api/public/shares/{token}/unlock` | Exchange a link's password for a one-hour grant |
| `GET` | `/api/public/shares/{token}/files` | Contents of a shared folder |
| `GET` | `/api/public/shares/{token}/download` | A shared file, or a folder as a ZIP |

### Protected Endpoints

Authenticate with `Authorization: Bearer <session-jwt-or-rf_token>` (or the web session cookie).

#### File Operations

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/fs` | List root directory (`limit` + `cursor` for pagination) |
| `GET` | `/api/fs/{path}` | List directory or get file info (includes `etag`) |
| `GET` | `/api/fs/{path}?content=true` | Get file info with text content |
| `PUT` | `/api/fs/{path}` | Save file content (honors `If-Match` / `If-None-Match`) |
| `POST` | `/api/fs/{path}` | Create directory (`{"type":"directory"}`) |
| `DELETE` | `/api/fs/{path}` | Move to trash (or `?permanent=true` to delete forever) |
| `PATCH` | `/api/fs/{path}` | Rename/move (`{"destination":"new/path"}`) |
| `GET` | `/api/fs/download/{path}` | Download file (Range requests, ETag) |
| `GET` | `/api/fs/download/{path}?inline=true` | View file inline in browser |
| `GET` | `/api/media/sign?path=...` | Short-lived signed URL for a media player (`ttl_secs` 60-21600, default 300) |
| `POST` | `/api/ops/copy` | Copy items (`{ paths, destination, conflict? }`; `conflict` is `fail`, `rename` or `replace`) |
| `POST` | `/api/ops/move` | Move items (same body as copy) |
| `POST` | `/api/ops/delete` | Delete items (`{ paths, permanent? }`) |

Listing pagination: `GET /api/fs?limit=100&cursor=<next_cursor>`; responses include `next_cursor` and `total`.

Conditional writes: send `If-Match: <etag>` to overwrite only the version you last saw (412 otherwise), or `If-None-Match: *` for create-only.

#### Auth, Tokens & Two-Factor

| Method | Path | Description |
|--------|------|-------------|
| `POST` | `/api/auth/password` | Change password (`{ current_password, new_password, revoke_tokens? }`, web session only) |
| `GET` | `/api/auth/2fa/status` | `{ enabled: bool }` |
| `POST` | `/api/auth/2fa/setup` | Start TOTP setup (`{ password }`; returns secret + `otpauth://` URI) |
| `POST` | `/api/auth/2fa/enable` | Confirm a code; returns recovery codes once and revokes API tokens |
| `POST` | `/api/auth/2fa/disable` | Disable (password + TOTP or recovery code) |
| `GET` | `/api/auth/me` | The signed-in user |
| `GET` | `/api/tokens` | List API tokens (prefix only) |
| `POST` | `/api/tokens` | Create a token (`{ name, password, expires_in_days? }`); plaintext returned once |
| `DELETE` | `/api/tokens/{id}` | Revoke a token |

#### Users and Activity

| Method | Path | Description |
|--------|------|-------------|
| `GET`, `POST` | `/api/users` | List or create users (admin, web session only) |
| `PATCH`, `DELETE` | `/api/users/{id}` | Change or delete a user (`?delete_files=true` removes the files too) |
| `GET` | `/api/activity` | Activity log (`before` and `limit` for paging) |

#### Search, Sync & Organization

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/fs/search?q=...` | Filename/content search |
| `GET` | `/api/changes?since=<cursor>` | Delta-sync journal page |
| `GET` | `/api/trash` | List trashed items |
| `DELETE` | `/api/trash` | Empty the trash |
| `POST` | `/api/trash/restore` | Restore several items (`{ ids, rename? }`) |
| `POST` | `/api/trash/{id}/restore` | Restore (`?rename=true` on conflict) |
| `DELETE` | `/api/trash/{id}` | Permanently delete a trashed item |
| `GET` | `/api/versions?path=...` | Version history of a path |
| `GET` | `/api/versions/{id}/download` | Download a version |
| `POST` | `/api/versions/{id}/restore` | Restore a version |
| `GET` | `/api/favorites` | List starred paths |
| `PUT` | `/api/favorites/{path}` | Star a path |
| `DELETE` | `/api/favorites/{path}` | Unstar a path |
| `GET` | `/api/recent` | Recently changed existing paths |
| `GET`, `POST` | `/api/tags` | List tags, or create one (`{ name, color }`) |
| `PATCH`, `DELETE` | `/api/tags/{id}` | Rename or recolor, or delete a tag |
| `GET` | `/api/tags/assignments` | Every tagged item you can access |
| `PUT`, `DELETE` | `/api/tags/{id}/files/{path}` | Tag or untag an item |
| `GET`, `POST` | `/api/comments/files/{path}` | Read or add comments (`{ body }`) |
| `PATCH`, `DELETE` | `/api/comments/{id}` | Edit or delete a comment |
| `GET` | `/api/shares` | List your share links |
| `POST` | `/api/shares` | Create a share link |
| `DELETE` | `/api/shares/{id}` | Revoke a share link |
| `GET` | `/api/system/stats` | Storage usage (root, trash, versions, thumbnails, DB) and disk space |
| `GET` | `/api/system/disk` | Total and free bytes of the disk holding the served root |
| `GET` | `/api/system/backups` | List database snapshots (admin) |
| `POST` | `/api/system/backups` | Take a database snapshot now (admin) |
| `GET` | `/api/openapi.json` | OpenAPI document |

Search supports these query parameters: `q` (query), `scope` (names/content/both), `type` (file/dir/image/video/audio/document), `min_size`, `max_size`, `after`, `before`, `path` (scope to directory), `tag` (tag id), `limit` (default 50), `offset`.

#### TUS Resumable Uploads

| Method | Path | Description |
|--------|------|-------------|
| `OPTIONS` | `/api/tus` | TUS capability discovery |
| `POST` | `/api/tus` | Create upload (`Upload-Length` + `Upload-Metadata` headers) |
| `HEAD` | `/api/tus/{id}` | Query upload offset |
| `PATCH` | `/api/tus/{id}` | Append chunk (`Content-Type: application/offset+octet-stream`, optional `Upload-Checksum: sha256 <base64>`) |
| `DELETE` | `/api/tus/{id}` | Cancel and delete upload |

Upload metadata is base64-encoded in the `Upload-Metadata` header with `filename` and `destination` keys. A checksum mismatch returns `460 Checksum Mismatch` and rolls the upload back to its previous offset.

#### Thumbnails

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/thumbs/{path}?size=64\|128\|256\|300\|512` | Image or video thumbnail (JPEG, cached) |

#### HLS Video Streaming

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/hls/playlist/{path}` | M3U8 playlist for a video |
| `GET` | `/api/hls/segment/{key}/{index}` | Individual `.ts` segment |

#### Archives

| Method | Path | Description |
|--------|------|-------------|
| `POST` | `/api/archive/download` | Stream selected paths as ZIP (`{"paths": [...]}`) |
| `GET` | `/api/archive/download?path=...` | Stream one path as ZIP |
| `POST` | `/api/archive/extract` | Extract a ZIP/TAR.GZ/TGZ on the server |

#### Events

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/events` | Server-Sent Events stream of filesystem changes |

### Video Streaming

The download endpoint supports HTTP Range requests for seeking:

```bash
# Seek to byte offset
curl -H "Authorization: Bearer $TOKEN" -H "Range: bytes=1000000-" \
  http://localhost:8080/api/fs/download/video.mp4
```

For HLS playback, the endpoints transcode video into segments on demand (requires `ffmpeg` on the host).

### Authentication Flow

```
Web UI:
1. POST /api/setup/admin   -- First run: create the first admin, get JWT
2. POST /api/auth/login    -- Subsequent: login, get JWT
3. Cookie or Authorization: Bearer <jwt>
4. POST /api/auth/refresh  -- Renew before expiry

Mobile / API clients:
1. Create a token in Settings (web UI)
2. Authorization: Bearer rf_<token>  (expires after 365 days by default)
3. Revoke with DELETE /api/tokens/{id} when the device is lost
```

### Error Format

All errors return `{ "error": "message" }`.

| Status | When |
|--------|------|
| 400 | Invalid input |
| 401 | Missing or invalid token |
| 403 | Insufficient permissions |
| 404 | Resource doesn't exist |
| 409 | Resource already exists |
| 410 | Setup timeout elapsed |
| 412 | Precondition failed (`If-Match` / `If-None-Match`) |
| 423 | Locked by a WebDAV client (WebDAV only) |
| 428 | First-run setup is required |
| 429 | Too many requests |
| 460 | TUS checksum mismatch |
| 500 | Server error |
| 501 | Not implemented |
| 507 | Storage quota exceeded |

## Architecture

```
src/
  main.rs                  -- config, logging, DB, background tasks, startup
  server.rs                -- HTTP serving loop with header read timeout
  lib.rs                   -- library root
  config.rs                -- layered config (Figment + Clap)
  error.rs                 -- AppError -> HTTP response mapping
  state.rs                 -- shared state (DB pool, config, secrets, limiters, caches)
  frontend.rs              -- SPA static file serving (rust-embed)
  api/
    mod.rs                 -- router assembly, middleware stack, CORS
    health.rs, setup.rs    -- health check, first-run onboarding
    auth.rs, tokens.rs     -- sign-in, password, TOTP 2FA, API tokens
    users.rs, activity.rs  -- user administration, activity feed
    files.rs, download.rs  -- file CRUD, downloads with Range + ETag
    ops.rs, archive.rs     -- bulk copy/move/delete, ZIP and extraction
    tus.rs                 -- TUS 1.0.0 resumable uploads
    search.rs, changes.rs  -- search, delta-sync feed
    trash.rs, versions.rs  -- trash and version history
    favorites.rs           -- favorites + recent
    tags.rs, comments.rs   -- tags and comments (access check in annotated.rs)
    shares.rs              -- managing share links
    public_shares.rs       -- what a share link opens, without sign-in
    hls.rs, thumbs.rs      -- video streaming, thumbnails
    media.rs               -- signed media URLs
    dav.rs, dav/           -- WebDAV, locks, XML parsing
    system.rs, backups.rs  -- storage statistics, database snapshots
    events.rs, openapi.rs  -- SSE events, OpenAPI document
    middleware/            -- authentication, CSRF, rate limiting
  db/                      -- SQLite pool, migrations, user, session, token, trash and version queries
  services/
    access.rs              -- decides which files a user may touch
    file_ops.rs, ops.rs    -- path resolution, listings, atomic and bulk writes
    search_index.rs        -- filename and content search
    extract.rs, ocr.rs     -- text from documents, images and scans
    change_log.rs          -- persisted change journal
    watcher.rs             -- debounced filesystem watcher
    activity.rs            -- activity log
    annotations.rs         -- tags and comments following their items
    shares.rs              -- stored share links
    backup.rs              -- database snapshots and restore
    trash.rs, versions.rs  -- trash moves, snapshots, retention
    thumbnail.rs           -- image and video thumbnails
    transcoder.rs          -- FFmpeg HLS transcoding
    media_sign.rs          -- URL signatures
    cache.rs, archive.rs   -- listing cache, ZIP/TAR helpers

frontend/                  -- React 19 + TypeScript + Vite + Tailwind CSS SPA
migrations/                -- SQL schema migrations
```

### Tech Stack

| Component | Choice | Why |
|-----------|--------|-----|
| Web framework | Axum 0.8 | Tower middleware, Tokio-native |
| Database | SQLite (rusqlite, bundled) | Zero-dependency, single-file, indexed search |
| Auth | JWT (HS256) + Argon2id | Stateless tokens, modern password hashing |
| Mobile auth | Personal API tokens | Long-lived, revocable, hashed at rest |
| 2FA | TOTP (`totp-rs`) | Standard authenticator apps |
| API contract | `utoipa` | Generated OpenAPI guarded by a snapshot test |
| Config | Figment + Clap | Layered: CLI > env > file > defaults |
| Logging | tracing | Structured, async-aware, JSON output |
| File I/O | tokio::fs + notify | Async non-blocking I/O with filesystem watching |
| Caching | Moka + blake3 | LRU with TTL for listings, content-hashed thumbnails |
| Rate limiting | Governor | Token-bucket per-IP throttling |
| Image processing | image | Thumbnail generation with concurrency control |
| Checksums | sha2 + blake3 | TUS chunk verification, content-addressed versions |
| Frontend | React 19, Vite, Tailwind CSS | Embedded SPA via rust-embed, HLS.js + tus-js-client |

### Security

- Path traversal prevention -- all paths canonicalized against root
- `Content-Security-Policy: script-src 'none'` on file downloads
- `X-Content-Type-Options: nosniff`, `X-Frame-Options`
- `Cache-Control: no-store` on API responses (except thumbnails/HLS which are `immutable`), `private` on downloads
- Atomic writes via temp file + rename (no corruption on crash)
- 5-minute first-run setup timeout persisted across restarts; once expired, no admin can be created without an operator reset
- Explicit CORS method/header allowlist
- Client IP extraction trusts only the rightmost X-Forwarded-For hop appended by a configured trusted proxy (all header lines are parsed; `X-Real-IP` is ignored)
- HttpOnly, SameSite=Strict auth cookies with optional Secure flag
- Per-IP rate limiting on login (10 attempts / 15 minutes; IPv6 per /64) and expensive API endpoints, plus a ceiling of 100 attempts per username that does not apply to clients that have signed in since the server started
- `data_dir` and `cache_dir` must be outside the served root; the server refuses to start otherwise
- Argon2 DoS protection via max password length (128)
- Constant-time password verification (dummy hash fallback on missing user)
- API tokens carry 256 bits of entropy, are stored only as blake3 hashes, and are revocable; they cannot mint tokens or change credentials
- TOTP two-factor authentication with one-time recovery codes hashed with Argon2
- Optimistic concurrency via ETag + `If-Match`, and sha256 TUS chunk checksums

## Development

**Prerequisites:** Rust 1.91.0 (pinned in `rust-toolchain.toml`), Node 22+ and pnpm for frontend work. Optional: `ffmpeg` for HLS video transcoding and video thumbnails; `tesseract` and `pdftoppm` for OCR.

```bash
make dev          # frontend dev server + Rust backend in parallel
make test         # integration tests
make build        # production build (frontend + optimized release binary)
make lint         # format + lint (cargo fmt/clippy + pnpm lint)
make docker       # Docker image (single arch)
make docker-multi # Docker image (amd64 + arm64)
make clean        # remove all build artifacts
```

OpenAPI snapshot: after an intentional API change, regenerate it with `cargo test openapi_write_snapshot -- --ignored`.

See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines on adding endpoints and writing tests.

## Deployment

### Reverse Proxy (nginx)

```nginx
server {
    listen 443 ssl;
    server_name files.example.com;

    ssl_certificate     /etc/ssl/certs/files.example.com.pem;
    ssl_certificate_key /etc/ssl/private/files.example.com.key;

    client_max_body_size 10G;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_request_buffering off;
    }
}
```

### Production Checklist

- [ ] Set a strong admin password on first run
- [ ] Put a TLS reverse proxy in front (the server does not provide TLS)
- [ ] Set `RUSTYDRIVE_ROOT` to the directory you want to serve
- [ ] Ensure `RUSTYDRIVE_DATA_DIR` is on persistent storage (DB, trash, versions)
- [ ] Set `RUSTYDRIVE_TRUSTED_PROXIES` to your reverse proxy IPs
- [ ] Leave `RUSTYDRIVE_CORS_ORIGINS` at `same-origin` unless a web app on another origin calls the API
- [ ] Set `log_level` to `warn` for reduced noise
- [ ] Set `log_format` to `json` for log aggregation
- [ ] Create API tokens for each mobile device and enable 2FA on the web account

## License

MIT. RustyDrive began as a fork of [zaakirio/RustyFile](https://github.com/zaakirio/RustyFile).
