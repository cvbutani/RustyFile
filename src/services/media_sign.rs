use std::fmt::Write;

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Default lifetime of a signed media URL.
pub const SIGNED_URL_TTL_SECS: u64 = 300;
/// Shortest lifetime a caller may request.
pub const MIN_SIGNED_URL_TTL_SECS: u64 = 60;
/// Longest lifetime a caller may request (covers a feature-length HLS stream).
pub const MAX_SIGNED_URL_TTL_SECS: u64 = 6 * 60 * 60;

/// Clamps a caller-requested lifetime into the allowed range, defaulting to
/// [SIGNED_URL_TTL_SECS].
pub fn clamp_ttl(ttl_secs: Option<u64>) -> u64 {
    ttl_secs
        .unwrap_or(SIGNED_URL_TTL_SECS)
        .clamp(MIN_SIGNED_URL_TTL_SECS, MAX_SIGNED_URL_TTL_SECS)
}

type HmacSha256 = Hmac<Sha256>;

/// Normalizes a root-relative storage path to the API form: forward slashes
/// with no leading slash. Signing and verification both use this form.
pub fn normalize_media_path(path: &str) -> &str {
    path.trim_start_matches('/')
}

pub fn now_unix() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

fn canonical_string(path: &str, exp: u64) -> String {
    format!("{path}:{exp}")
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    if bytes.len() != 64 {
        return None;
    }

    let mut output = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        output.push((high << 4) | low);
    }
    Some(output)
}

/// Signs `path` for `ttl_secs` starting at `now`, returning
/// `(expires_at, signature_hex)`.
pub fn sign_media_path(secret: &[u8], path: &str, now: u64, ttl_secs: u64) -> (u64, String) {
    let path = normalize_media_path(path);
    let exp = now.saturating_add(ttl_secs);

    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(canonical_string(path, exp).as_bytes());
    let bytes = mac.finalize().into_bytes();

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }

    (exp, hex)
}

/// Verifies a signed path at time `now`. Rejects expired, malformed, or
/// path-mismatched signatures with a constant-time comparison.
pub fn verify_media_signature(
    secret: &[u8],
    path: &str,
    exp: u64,
    sig_hex: &str,
    now: u64,
) -> bool {
    if exp <= now {
        return false;
    }

    let Some(sig_bytes) = decode_hex(sig_hex) else {
        return false;
    };

    let path = normalize_media_path(path);
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(canonical_string(path, exp).as_bytes());

    mac.verify_slice(&sig_bytes).is_ok()
}

/// Signs `path` as `user_id` sees it. The signature carries the id, so a
/// signed request is confined to that user's folders.
pub fn sign_for_user(
    secret: &[u8],
    user_id: i64,
    path: &str,
    now: u64,
    ttl_secs: u64,
) -> (u64, String) {
    let scoped = format!("{user_id}:{}", normalize_media_path(path));
    let (exp, mac) = sign_media_path(secret, &scoped, now, ttl_secs);
    (exp, format!("{user_id}.{mac}"))
}

/// The user a signature made by [`sign_for_user`] belongs to, if it is valid.
pub fn verify_for_user(secret: &[u8], path: &str, exp: u64, sig: &str, now: u64) -> Option<i64> {
    let (user_id, mac) = sig.split_once('.')?;
    let user_id: i64 = user_id.parse().ok()?;
    let scoped = format!("{user_id}:{}", normalize_media_path(path));
    verify_media_signature(secret, &scoped, exp, mac, now).then_some(user_id)
}

/// Percent-encodes a root-relative path for use in a URL path, preserving `/`
/// separators and RFC 3986 unreserved characters.
pub fn encode_media_path(path: &str) -> String {
    let path = normalize_media_path(path);
    let mut encoded = String::with_capacity(path.len());
    for &byte in path.as_bytes() {
        if byte == b'/' || byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
        {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub fn build_signed_download_url(path: &str, exp: u64, sig: &str) -> String {
    format!(
        "/api/fs/download/{}?exp={exp}&sig={sig}",
        encode_media_path(path)
    )
}

/// Rewrites segment URLs in an HLS playlist to carry the signed source path,
/// expiry and signature. Header/comment lines and line endings are preserved.
pub fn rewrite_playlist_segments(playlist: &str, source_path: &str, exp: u64, sig: &str) -> String {
    let query = format!(
        "path={}&exp={exp}&sig={sig}",
        encode_media_path(source_path)
    );
    let mut rewritten = String::with_capacity(playlist.len() + 128);

    for raw_line in playlist.split_inclusive('\n') {
        let (without_newline, newline) = match raw_line.strip_suffix('\n') {
            Some(rest) => (rest, "\n"),
            None => (raw_line, ""),
        };
        let (line, carriage_return) = match without_newline.strip_suffix('\r') {
            Some(rest) => (rest, "\r"),
            None => (without_newline, ""),
        };

        if !line.is_empty() && !line.starts_with('#') {
            let separator = if line.contains('?') { '&' } else { '?' };
            rewritten.push_str(line);
            rewritten.push(separator);
            rewritten.push_str(&query);
        } else {
            rewritten.push_str(line);
        }
        rewritten.push_str(carriage_return);
        rewritten.push_str(newline);
    }

    rewritten
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"test-secret-key";

    #[test]
    fn ttl_is_clamped_to_the_allowed_range() {
        assert_eq!(clamp_ttl(None), SIGNED_URL_TTL_SECS);
        assert_eq!(clamp_ttl(Some(1)), MIN_SIGNED_URL_TTL_SECS);
        assert_eq!(
            clamp_ttl(Some(MAX_SIGNED_URL_TTL_SECS + 1)),
            MAX_SIGNED_URL_TTL_SECS
        );
        assert_eq!(clamp_ttl(Some(3600)), 3600);
    }

    #[test]
    fn signature_round_trip_and_expiry() {
        let now = 1_000;
        let (exp, sig) = sign_media_path(SECRET, "videos/clip.mp4", now, SIGNED_URL_TTL_SECS);
        assert_eq!(exp, now + SIGNED_URL_TTL_SECS);

        assert!(verify_media_signature(
            SECRET,
            "videos/clip.mp4",
            exp,
            &sig,
            now
        ));
        assert!(verify_media_signature(
            SECRET,
            "videos/clip.mp4",
            exp,
            &sig,
            exp - 1
        ));
        assert!(!verify_media_signature(
            SECRET,
            "videos/clip.mp4",
            exp,
            &sig,
            exp
        ));
        assert!(!verify_media_signature(
            SECRET,
            "videos/clip.mp4",
            exp,
            &sig,
            exp + 100
        ));
    }

    #[test]
    fn signature_is_bound_to_path_and_secret() {
        let now = 1_000;
        let (exp, sig) = sign_media_path(SECRET, "a/one.txt", now, SIGNED_URL_TTL_SECS);

        assert!(!verify_media_signature(SECRET, "a/two.txt", exp, &sig, now));
        assert!(!verify_media_signature(
            b"other-secret",
            "a/one.txt",
            exp,
            &sig,
            now
        ));
        assert!(!verify_media_signature(
            SECRET,
            "a/one.txt",
            exp + 1,
            &sig,
            now
        ));
    }

    #[test]
    fn tampered_and_malformed_signatures_are_rejected() {
        let now = 1_000;
        let (exp, sig) = sign_media_path(SECRET, "file.bin", now, SIGNED_URL_TTL_SECS);

        let mut tampered = sig.clone();
        let replacement = if tampered.ends_with('0') { '1' } else { '0' };
        tampered.pop();
        tampered.push(replacement);
        assert!(!verify_media_signature(
            SECRET, "file.bin", exp, &tampered, now
        ));

        assert!(!verify_media_signature(SECRET, "file.bin", exp, "zz", now));
        assert!(!verify_media_signature(SECRET, "file.bin", exp, "", now));
    }

    #[test]
    fn paths_are_normalized_and_percent_encoded() {
        let now = 1_000;
        let (exp, sig) = sign_media_path(SECRET, "/a dir/file+1.txt", now, SIGNED_URL_TTL_SECS);
        assert!(verify_media_signature(
            SECRET,
            "a dir/file+1.txt",
            exp,
            &sig,
            now
        ));

        assert_eq!(
            encode_media_path("a dir/file+1.txt"),
            "a%20dir/file%2B1.txt"
        );
        assert_eq!(
            build_signed_download_url("a dir/file.txt", exp, &sig),
            format!("/api/fs/download/a%20dir/file.txt?exp={exp}&sig={sig}")
        );
    }

    #[test]
    fn playlist_segment_urls_carry_signature_params() {
        let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:10.000,\n/api/hls/segment/abc/0.ts\n#EXTINF:5.000,\n/api/hls/segment/abc/1.ts\n#EXT-X-ENDLIST\n";
        let rewritten = rewrite_playlist_segments(playlist, "dir/my video.mp4", 1234, "deadbeef");

        let expected = "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:10.000,\n/api/hls/segment/abc/0.ts?path=dir/my%20video.mp4&exp=1234&sig=deadbeef\n#EXTINF:5.000,\n/api/hls/segment/abc/1.ts?path=dir/my%20video.mp4&exp=1234&sig=deadbeef\n#EXT-X-ENDLIST\n";
        assert_eq!(rewritten, expected);
    }

    #[test]
    fn playlist_rewrite_preserves_final_line_without_newline() {
        let playlist = "/api/hls/segment/abc/0.ts";
        let rewritten = rewrite_playlist_segments(playlist, "video.mp4", 9, "ff");
        assert_eq!(
            rewritten,
            "/api/hls/segment/abc/0.ts?path=video.mp4&exp=9&sig=ff"
        );
    }
}
