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
- **Multiple users** -- a private folder for each user and one shared folder, optional quotas ([details](https://github.com/cvbutani/RustyDrive/wiki/Users))
- **Activity log** -- who did what, when and through which client (`/api/activity`)
- **Tags and comments** -- colored tags to filter listings and search by, and comments on files and folders ([details](https://github.com/cvbutani/RustyDrive/wiki/Tags-and-Comments))
- **Share links** -- view and download links for a file or folder, with optional password, expiry and download limit ([details](https://github.com/cvbutani/RustyDrive/wiki/Share-Links))
- **Favorites + Recent** -- server-side starred paths and a recent-files feed
- **Two-factor authentication** -- TOTP with one-time recovery codes, plus password change
- **Conditional writes** -- `If-Match` / `If-None-Match` with ETags prevent silent overwrites from multiple devices
- **Archive tools** -- stream a selection as ZIP, extract ZIP/TAR.GZ/TGZ on the server
- **Bulk operations** -- copy, move, delete and restore many items in one request
- **WebDAV** -- mount the drive from Windows, macOS or rclone ([details](https://github.com/cvbutani/RustyDrive/wiki/WebDAV))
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

Each [release](https://github.com/cvbutani/RustyDrive/releases) has Linux archives for amd64 and arm64, and a container image.

### Docker image

```bash
mkdir files
sudo chown -R 1000:1000 files
docker run -d --name rustydrive --restart unless-stopped -p 3060:3060 \
  -v "$PWD/files:/data" -v rustyfile_data:/config ghcr.io/cvbutani/rustydrive:1
# Visit http://localhost:3060 to create the first admin account
```

### Docker Compose

Builds the image from source.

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

## Documentation

The [wiki](https://github.com/cvbutani/RustyDrive/wiki) covers:

- [Configuration](https://github.com/cvbutani/RustyDrive/wiki/Configuration): every option, flag and environment variable
- [Deployment](https://github.com/cvbutani/RustyDrive/wiki/Deployment): reverse proxy and production checklist
- [Users](https://github.com/cvbutani/RustyDrive/wiki/Users), [Share links](https://github.com/cvbutani/RustyDrive/wiki/Share-Links), [Tags and comments](https://github.com/cvbutani/RustyDrive/wiki/Tags-and-Comments)
- [WebDAV](https://github.com/cvbutani/RustyDrive/wiki/WebDAV), [OCR](https://github.com/cvbutani/RustyDrive/wiki/OCR), [Database backups](https://github.com/cvbutani/RustyDrive/wiki/Backups)
- [Mobile and API clients](https://github.com/cvbutani/RustyDrive/wiki/API-Clients) and [API reference](https://github.com/cvbutani/RustyDrive/wiki/API-Reference)
- [Architecture](https://github.com/cvbutani/RustyDrive/wiki/Architecture) and [Security](https://github.com/cvbutani/RustyDrive/wiki/Security)

Settings are read in this order: CLI flags, `RUSTYDRIVE_*` environment variables, `config.toml`, defaults.

The server does not provide TLS. Put a reverse proxy in front of it before other people sign in over a network.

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

## License

MIT. RustyDrive began as a fork of [zaakirio/RustyFile](https://github.com/zaakirio/RustyFile).
