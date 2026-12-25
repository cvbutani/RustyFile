# Stage 1: Build frontend
FROM node:22-alpine@sha256:83d923b3c7447fd998cbada9d918d67f64efc7375a104f4ce681f0e8cd496400 AS frontend
RUN npm install -g pnpm@12.29.0
WORKDIR /app/frontend
COPY frontend/pnpm-lock.yaml .
RUN pnpm fetch --frozen-lockfile
COPY frontend/package.json frontend/.npmrc ./
RUN CI=true pnpm install --offline --frozen-lockfile
COPY frontend/ .
RUN pnpm run build

# Stage 2: Build Rust binary
# Keep this version in step with rust-toolchain.toml.
FROM rust:1.91.0-alpine@sha256:a3e3d30122c08c0ed85dcd8867d956f066be23c32ed67a0453bc04ce478ad69b AS builder
RUN apk add --no-cache musl-dev
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --release --locked 2>/dev/null ; rm -rf src
COPY src/ src/
COPY migrations/ migrations/
COPY --from=frontend /app/frontend/dist frontend/dist
RUN cargo build --release --locked

# Stage 3: Runtime
FROM alpine:3.21@sha256:bc21487101ae47172509130ee1092cc273a831968d64b617776d1f69c81e42ab
# tesseract and poppler-utils are used only when OCR is enabled.
RUN apk add --no-cache ca-certificates ffmpeg tesseract-ocr tesseract-ocr-data-eng poppler-utils \
    && adduser -D -u 1000 rustyfile \
    && mkdir -p /data /config \
    && chown rustyfile:rustyfile /data /config
COPY --from=builder /app/target/release/rustydrive /usr/local/bin/rustydrive

USER rustyfile
# These defaults keep the old RUSTYFILE_ names on purpose: a RUSTYDRIVE_ default
# would override a RUSTYFILE_ variable that an existing deployment sets.
ENV RUSTYFILE_HOST=0.0.0.0
ENV RUSTYFILE_PORT=3060
ENV RUSTYFILE_ROOT=/data
ENV RUSTYFILE_DATA_DIR=/config

EXPOSE 3060
VOLUME ["/data", "/config"]

# 127.0.0.1, not localhost: the server listens on IPv4 and localhost may resolve to ::1.
HEALTHCHECK --interval=30s --timeout=3s CMD wget -q --spider "http://127.0.0.1:${RUSTYDRIVE_PORT:-$RUSTYFILE_PORT}/api/health" || exit 1

ENTRYPOINT ["rustydrive"]
