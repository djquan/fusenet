use super::*;
use std::path::PathBuf;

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
    let report = probe(&tool, file, "matroska").await.unwrap();
    let differences = report.differences(
        "1080p WEB-DL".parse().unwrap(),
        "The.Office.S01E01.1080p.WEB-DL.HEVC.SDR.DTS.English-GROUP",
    );
    for label in ["1080p", "HEVC", "SDR", "DTS", "English"] {
        assert!(
            differences.iter().any(|d| d.contains(label)),
            "{label}: {differences:?}"
        );
    }
    let matching = report.differences(
        Default::default(),
        "The.Office.S01E01.WEB-DL.AVC.HDR.AAC.French-GROUP",
    );
    assert!(matching.is_empty(), "{matching:?}");
    let tracks = report.facts();
    for label in ["320 × 180", "h264", "HDR", "fra", "aac", "eng", "subrip"] {
        assert!(
            tracks.iter().any(|(_, value)| value.contains(label)),
            "{label}: {tracks:?}"
        );
    }
}
