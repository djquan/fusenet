use super::*;

#[tokio::test]
async fn the_bounded_pipe_reads_video_audio_and_embedded_subtitles() {
    let tool = std::env::var_os("FUSENET_TEST_FFPROBE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PROBE.into());
    if !tool.is_file() || !Path::new(LIMITER).is_file() {
        eprintln!("SKIP: the real media probe requires ffprobe and prlimit");
        return;
    }
    let file = File::open(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/web/media-info/sample.mkv"
    ))
    .unwrap();
    let tracks = probe(&tool, file, "matroska").await.unwrap();
    for label in ["320 × 180", "h264", "HDR", "fra", "aac", "eng", "subrip"] {
        assert!(
            tracks.iter().any(|(_, value)| value.contains(label)),
            "{label}: {tracks:?}"
        );
    }
}
