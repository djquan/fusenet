//! Memory stays flat while the real binary downloads a post of 50 GB. Run on demand:
//!
//! ```text
//! cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture memory::
//! ```
//!
//! The post is 100 files of 500 MB served by the test server's synthetic source, so nothing
//! stores 50 GB. The binary downloads `FUSENET_MEMTEST_BYTES` of it (40 GB by default), 50
//! connections wide, while the test samples its resident set every 60 ms; then Ctrl-C ends
//! the job, which keeps the partial files, and the test deletes them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use crate::support;

use std::collections::HashSet;

use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const PART: usize = 716_800;
const FILES: usize = 100;
const FILE_SIZE: u64 = 500_000_000;
const CONNECTIONS: u16 = 50;
const BACKUP_CONNECTIONS: u16 = 10;

/// Least-squares slope of `(seconds, MiB)` points, in MiB per second.
fn slope(points: &[(f64, f64)]) -> f64 {
    let n = points.len() as f64;
    let (sx, sy) = points
        .iter()
        .fold((0.0, 0.0), |(x, y), p| (x + p.0, y + p.1));
    let (sxx, sxy) = points
        .iter()
        .fold((0.0, 0.0), |(xx, xy), p| (xx + p.0 * p.0, xy + p.0 * p.1));
    (n * sxy - sx * sy) / (n * sxx - sx * sx)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads gigabytes; run on demand"]
async fn fifty_connections_download_a_50_gb_post_in_flat_memory() {
    let target: u64 = std::env::var("FUSENET_MEMTEST_BYTES")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(40_000_000_000);
    let source = ArticleSource::Synthetic {
        seed: 2026,
        files: (0..FILES)
            .map(|file| (format!("part{file:03}.rar"), FILE_SIZE))
            .collect(),
        part_size: PART,
    };
    assert_eq!(source.part_count(0), Some(698));
    // The primary lacks every sixtieth article of every file, so the backup is in use from the
    // first file on and its connections count toward the memory too.
    let lacking: HashSet<String> = (0..FILES)
        .flat_map(|file| (1..=698u32).step_by(60).map(move |part| (file, part)))
        .map(|(file, part)| source.message_id(file, part))
        .collect();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: lacking.clone(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let backup = another_server(&source, Faults::default()).await;
    let config = rig.config(&Setup {
        connections: CONNECTIONS,
        extra: server_table(backup.addr().port(), 1, BACKUP_CONNECTIONS),
        ..rig.setup()
    });
    let args = rig.download_args(&config, &["--download-only"]);
    let followed = tokio::task::spawn_blocking(move || {
        follow(args, move |event| {
            if event.event() == "progress" && event.get("bytes_done").uint() >= target {
                Signal::Interrupt
            } else {
                Signal::Continue
            }
        })
    })
    .await
    .unwrap();
    assert_eq!(followed.code, Some(130), "the job should end by Ctrl-C");

    let progress: Vec<_> = followed
        .events
        .iter()
        .filter(|(_, event)| event.event() == "progress")
        .collect();
    let (end_time, last) = progress.last().unwrap();
    let bytes = last.get("bytes_done").uint();
    assert!(bytes >= target, "only {bytes} bytes before the job ended");
    let first_bytes = progress
        .iter()
        .find(|(_, event)| event.get("bytes_done").uint() > 0)
        .map_or(0.0, |(time, _)| time.as_secs_f64());
    let seconds = end_time.as_secs_f64() - first_bytes;
    let peak_connections = progress
        .iter()
        .map(|(_, event)| event.get("connections").uint())
        .max()
        .unwrap();

    let samples: Vec<(f64, f64)> = followed
        .rss_kib
        .iter()
        .map(|(time, kib)| (time.as_secs_f64(), *kib as f64 / 1024.0))
        .collect();
    assert!(
        samples.len() >= 20,
        "{} samples is too few; raise FUSENET_MEMTEST_BYTES",
        samples.len()
    );
    let max = samples.iter().map(|(_, mib)| *mib).fold(0.0, f64::max);
    let steady = &samples[samples.len() / 2..];
    let growth = slope(steady);
    let mean =
        |points: &[(f64, f64)]| points.iter().map(|p| p.1).sum::<f64>() / points.len() as f64;
    let (early, late) = steady.split_at(steady.len() / 2);
    let backup_stats = backup.stats();
    println!(
        "memtest: {:.2} GB in {seconds:.1} s = {:.0} MB/s, {peak_connections} connections open at most, {} sockets opened on the primary, {} on the backup (peak {}), {} articles from the backup",
        bytes as f64 / 1e9,
        bytes as f64 / 1e6 / seconds,
        rig.server.stats().connections_opened,
        backup_stats.connections_opened,
        backup_stats.peak_connections,
        backup_stats.total_bodies(),
    );
    println!(
        "memtest: RSS over {} samples: max {max:.1} MiB, mean {:.1} -> {:.1} MiB (first and second half of the second half of the run), slope {growth:+.3} MiB/s",
        samples.len(),
        mean(early),
        mean(late),
    );
    println!(
        "memtest: RSS in MiB, every {}th sample: {:?}",
        (samples.len() / 20).max(1),
        samples
            .iter()
            .step_by((samples.len() / 20).max(1))
            .map(|p| p.1.round() as u64)
            .collect::<Vec<_>>()
    );
    // The number only means something if the bytes really reached the files: the first files
    // of the post are complete by now, so they must hash as the source says, and the disk must
    // hold about as many bytes as the job says it wrote.
    let job = std::fs::read_dir(rig.scratch.work())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let files = job.join("files");
    for file in 0..2 {
        let written = files.join(format!("part{file:03}.rar"));
        assert_eq!(std::fs::metadata(&written).unwrap().len(), FILE_SIZE);
        assert_eq!(
            sha256_file(&written),
            rig.expected(file),
            "part{file:03}.rar"
        );
    }
    let on_disk: u64 = std::fs::read_dir(&files)
        .unwrap()
        .map(|entry| {
            std::os::unix::fs::MetadataExt::blocks(&entry.unwrap().metadata().unwrap()) * 512
        })
        .sum();
    println!(
        "memtest: {:.2} GB allocated on disk for {:.2} GB reported",
        on_disk as f64 / 1e9,
        bytes as f64 / 1e9
    );
    assert!(
        on_disk as f64 > bytes as f64 * 0.9,
        "{on_disk} bytes on disk"
    );
    assert!(max < 200.0, "peak RSS {max:.1} MiB is over 200 MiB");
    assert!(growth.abs() < 1.0, "RSS grows {growth:+.3} MiB/s");
    assert!(
        mean(late) - mean(early) < 10.0,
        "RSS drifted up between halves of the run"
    );
    assert!(peak_connections >= u64::from(CONNECTIONS));
    assert!(peak_connections <= u64::from(CONNECTIONS + BACKUP_CONNECTIONS));
    assert!(backup_stats.peak_connections >= 1);
    assert!(backup_stats.total_bodies() > 0, "the backup served nothing");
    assert!(
        backup_stats.bodies.keys().all(|id| lacking.contains(id)),
        "the backup was asked for an article the primary has"
    );
}
