//! Big posts through the real binary: a synthetic post, and a post of 200,000 segments.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use crate::support;

use fusenet_testserver::ArticleSource;
use support::*;

fn peak_mib(followed: &Followed) -> f64 {
    followed
        .rss_kib
        .iter()
        .map(|(_, kib)| *kib)
        .max()
        .unwrap_or(0) as f64
        / 1024.0
}

#[tokio::test(flavor = "multi_thread")]
async fn a_synthetic_post_downloads_through_the_binary_and_matches_its_hash() {
    let source = ArticleSource::Synthetic {
        seed: 42,
        files: vec![
            ("one.bin".into(), 5_000_001),
            ("two.bin".into(), 3_333_333),
            ("three.bin".into(), 700),
        ],
        part_size: 716_800,
    };
    let rig = Rig::plain(source).await;
    let config = rig.config(&Setup {
        connections: 6,
        ..rig.setup()
    });
    let args = rig.download_args(&config, &["--download-only"]);
    let followed = tokio::task::spawn_blocking(move || follow(args, |_| Signal::Continue))
        .await
        .unwrap();
    assert_eq!(followed.code, Some(0));
    for (file, name) in ["one.bin", "two.bin", "three.bin"].into_iter().enumerate() {
        assert_eq!(sha256_file(&rig.output(name)), rig.expected(file), "{name}");
    }
    assert!(peak_mib(&followed) < 100.0, "{} MiB", peak_mib(&followed));
}

/// 200,000 segments of 100 bytes through the binary, followed to its end: the cost of a huge NZB
/// is its bookkeeping, not its bytes. Gives the run and the seconds from its start to the `job`
/// event, which comes once the NZB is parsed and planned.
async fn a_post_of_200000_segments() -> (Followed, f64) {
    const SEGMENTS: usize = 200_000;
    const PART: usize = 100;
    let source = ArticleSource::Files {
        files: vec![("many.bin".into(), noise(7, SEGMENTS * PART))],
        part_size: PART,
    };
    let rig = Rig::start(source, Default::default(), false).await;
    let nzb_bytes = std::fs::metadata(rig.scratch.nzb()).unwrap().len();
    let config = rig.config(&Setup {
        connections: 10,
        ..rig.setup()
    });
    let args = rig.download_args(&config, &["--download-only"]);
    let followed = tokio::task::spawn_blocking(move || follow(args, |_| Signal::Continue))
        .await
        .unwrap();
    assert_eq!(followed.code, Some(0));
    assert_eq!(sha256_file(&rig.output("many.bin")), rig.expected(0));
    let at = |wanted: &str, bytes: bool| {
        followed
            .events
            .iter()
            .find(|(_, event)| {
                event.event() == wanted && (!bytes || event.get("bytes_done").uint() > 0)
            })
            .map(|(time, _)| time.as_secs_f64())
            .unwrap()
    };
    let submitted = at("job", false);
    let first_bytes = at("progress", true);
    let finished = followed.events.last().unwrap().0.as_secs_f64();
    println!(
        "200k segments, {} MiB of NZB: submitted after {submitted:.2} s, first progress with bytes after {first_bytes:.2} s (250 ms ticks), done after {finished:.2} s, peak RSS {:.1} MiB, {} sockets",
        nzb_bytes / (1024 * 1024),
        peak_mib(&followed),
        rig.server.stats().connections_opened,
    );
    (followed, submitted)
}

fn profile() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_of_200000_segments_stays_small() {
    let (followed, _) = a_post_of_200000_segments().await;
    let ceiling = if cfg!(debug_assertions) { 200.0 } else { 100.0 };
    let peak = peak_mib(&followed);
    assert!(peak < ceiling, "{} build: {peak:.1} MiB", profile());
    let report = followed.events.last().unwrap().1.clone();
    assert_eq!(report.get("missing").arr().len(), 0);
    assert!(
        report.get("buffers_allocated").uint() <= 30,
        "buffers were allocated per segment"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "perf: a 200,000-segment NZB is parsed and planned in under 8 s (debug) or 2 s (release); run with cargo test -p fusenet-cli --test cli scale::a_post_of_200000_segments_starts_fast -- --ignored"]
async fn a_post_of_200000_segments_starts_fast() {
    let (_, submitted) = a_post_of_200000_segments().await;
    let limit = if cfg!(debug_assertions) { 8.0 } else { 2.0 };
    // timing: a promise about speed, so this test is ignored by default and run on a quiet machine.
    assert!(
        submitted < limit,
        "{} build: the NZB took {submitted:.2} s to parse and plan",
        profile()
    );
}
