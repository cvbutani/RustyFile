//! ffmpeg integration. Skipped when ffmpeg is not installed.

use rustydrive::services::transcoder::{HlsTranscoder, VideoTranscoder};

fn make_video(path: &std::path::Path) -> bool {
    std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=d=2:s=64x64",
        ])
        .args(["-c:v", "libx264", "-f", "mpegts"])
        .arg(path)
        .status()
        .is_ok_and(|s| s.success())
}

#[tokio::test]
async fn probes_real_media_and_refuses_playlists() {
    let outside = tempfile::tempdir().unwrap();
    let inside = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();

    let video = outside.path().join("private.ts");
    if !make_video(&video) {
        eprintln!("ffmpeg not available; skipping");
        return;
    }
    let transcoder = HlsTranscoder::new(cache.path().to_path_buf(), 1, 10);
    let root = inside.path().canonicalize().unwrap();

    let real = root.join("real.ts");
    std::fs::copy(&video, &real).unwrap();
    let playlist = transcoder.playlist(&real, "real").await.unwrap();
    assert!(playlist.contains("#EXTINF"));

    let reference = video.to_string_lossy().replace('\\', "/");
    let body =
        format!("#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:2.0,\n{reference}\n#EXT-X-ENDLIST\n");
    for name in ["trick.m3u8", "trick.mp4"] {
        let trick = root.join(name);
        std::fs::write(&trick, &body).unwrap();
        assert!(transcoder.playlist(&trick, name).await.is_err(), "{name}");
        assert!(transcoder.segment(&trick, name, 0).await.is_err(), "{name}");
    }
}
