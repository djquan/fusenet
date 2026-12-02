//! What the engine does after the download, through the real engine and the real test server:
//! the stages a job goes through, what it publishes, how control behaves while the processor
//! runs, and the files the download got nothing of.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use fusenet::{JobError, JobEvent, JobState, PostProcess};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const PART: usize = 10_000;

fn fixture(case: &str, extra: &[(&str, Vec<u8>)]) -> ArticleSource {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(case);
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            !["expected.sha256", "password.txt", "mapping.txt"]
                .contains(&entry.file_name().to_string_lossy().as_ref())
        })
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort_by_key(|(name, _)| (name.ends_with(".par2"), name.clone()));
    files.extend(
        extra
            .iter()
            .map(|(name, data)| ((*name).to_owned(), data.clone())),
    );
    ArticleSource::Files {
        files,
        part_size: PART,
    }
}

fn ids(source: &ArticleSource, name: &str) -> Vec<String> {
    let file = (0..source.file_count())
        .find(|&file| source.file_name(file) == Some(name))
        .unwrap();
    (1..=source.part_count(file).unwrap())
        .map(|part| source.message_id(file, part))
        .collect()
}

#[tokio::test]
async fn a_job_that_unpacks_goes_through_each_stage_and_reports_what_each_did() {
    let rig = Rig::plain(fixture("dod4-stored-multivolume", &[])).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert_eq!(
        states(&events),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Verifying),
            (JobState::Verifying, JobState::Extracting),
            (JobState::Extracting, JobState::Completed),
        ]
    );
    assert_eq!(report.extracted_files, 3);
    assert_eq!(report.extracted_bytes, 224_000);
    assert_eq!(report.damaged_files, 0);
    assert!(report.repair.is_none());
    assert_eq!(report.files.len(), 3);
    assert!(report.files.iter().all(|file| file.file.is_none()));
    assert!(report.files.iter().all(|file| file.path.is_file()));
    assert_eq!(report.removed.len(), 5, "four volumes and the PAR2 index");
    assert_eq!(report.skipped.len(), 4, "no recovery volume was needed");
    assert!(report.timings.extract > Duration::ZERO);
    assert!(!rig.scratch.work().join(report.id.to_string()).exists());
}

#[tokio::test]
async fn a_stage_fraction_is_published_only_inside_a_stage_and_stays_between_zero_and_one() {
    let mut seen_inside = false;
    for _ in 0..20 {
        let rig = Rig::plain(fixture("dod4-stored-multivolume", &[])).await;
        let handle = rig
            .engine
            .submit(rig.nzb(), rig.options(PostProcess::Unpack))
            .await
            .unwrap();
        let progress = handle.progress();
        let watcher = std::thread::spawn(move || {
            let mut snapshots = Vec::new();
            loop {
                let now = progress.borrow().clone();
                let done = now.state.is_terminal();
                if snapshots
                    .last()
                    .map(|last: &fusenet::Progress| (last.state, last.stage_fraction))
                    != Some((now.state, now.stage_fraction))
                {
                    snapshots.push(now);
                }
                if done {
                    return snapshots;
                }
                std::hint::spin_loop();
            }
        });
        patiently(handle.wait()).await.unwrap();
        let snapshots = watcher.join().unwrap();
        for snapshot in &snapshots {
            match (snapshot.state, snapshot.stage_fraction) {
                (JobState::Verifying | JobState::Extracting | JobState::Repairing, Some(f)) => {
                    assert!((0.0..=1.0).contains(&f), "{f}");
                    seen_inside = true;
                }
                (_, Some(f)) => panic!("{f} outside a stage, in {:?}", snapshot.state),
                _ => {}
            }
        }
        if seen_inside {
            break;
        }
    }
    assert!(
        seen_inside,
        "no run showed a fraction while it verified or unpacked"
    );
}

#[tokio::test]
async fn pausing_while_the_processor_runs_is_answered_and_the_job_finishes() {
    let rig = Rig::plain(fixture("dod3-obfuscated-rar", &[])).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let mut progress = handle.progress();
    patiently(async {
        while !matches!(
            progress.borrow().state,
            JobState::Verifying | JobState::Extracting | JobState::Completed
        ) {
            progress.changed().await.unwrap();
        }
    })
    .await;
    patiently(handle.pause()).await;
    patiently(handle.resume()).await;
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.extracted_files, 3);
}

#[tokio::test]
async fn a_cancel_while_the_processor_runs_ends_cancelled_with_nothing_published_or_ends_whole() {
    for _ in 0..8 {
        let rig = Rig::plain(fixture("dod4-stored-multivolume", &[])).await;
        let handle = rig
            .engine
            .submit(rig.nzb(), rig.options(PostProcess::Unpack))
            .await
            .unwrap();
        let mut progress = handle.progress();
        patiently(async {
            while progress.borrow().state != JobState::Verifying
                && !progress.borrow().state.is_terminal()
            {
                progress.changed().await.unwrap();
            }
        })
        .await;
        handle.cancel().await;
        let id = handle.id();
        match patiently(handle.wait()).await {
            Err(JobError::Cancelled) => {
                assert!(!rig.scratch.out().join("job").exists());
                assert!(!rig.scratch.work().join(id.to_string()).exists());
            }
            Ok(report) => assert_eq!(report.files.len(), 3),
            Err(other) => panic!("{other}"),
        }
    }
}

#[tokio::test]
async fn a_file_that_no_par2_data_covers_and_the_download_got_nothing_of_fails_the_job() {
    let source = fixture("dod2-repair", &[("extra.nfo", noise(77, 15_000))]);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: ids(&source, "extra.nfo").into_iter().collect(),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let error = rig.run(PostProcess::Unpack).await.unwrap_err();
    let JobError::Incomplete {
        missing_segments,
        total_segments,
        ..
    } = error
    else {
        panic!("{error}");
    };
    assert_eq!(missing_segments, 2, "the .nfo's two articles");
    assert!(total_segments > 2);
    assert!(!rig.scratch.out().join("job").exists());
}

#[tokio::test]
async fn a_whole_file_that_repair_rebuilds_is_not_a_missing_file_even_when_names_say_nothing() {
    let source = fixture("dod3-obfuscated", &[]);
    let beta = {
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/e2e/dod3-obfuscated/mapping.txt"),
        )
        .unwrap();
        text.lines()
            .find_map(|line| line.strip_suffix(" beta.bin").map(str::to_owned))
            .unwrap()
    };
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: ids(&source, &beta).into_iter().collect(),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let report = rig.run(PostProcess::Unpack).await.unwrap();
    assert_eq!(report.repair.unwrap().slices_rebuilt, 9);
    assert!(rig.output("beta.bin").is_file());
    let expected = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/e2e/dod2-repair/beta.bin"),
    )
    .unwrap();
    assert_eq!(sha256_file(&rig.output("beta.bin")), sha256(&expected));
}

#[tokio::test]
async fn two_whole_files_gone_where_repair_rebuilds_one_leave_one_unaccounted_for() {
    let mut extra = noise(78, 12_000);
    extra[0] = b'x';
    let source = fixture("dod3-obfuscated", &[("0123456789abcdef01234567", extra)]);
    let beta = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/e2e/dod3-obfuscated/mapping.txt"),
    )
    .unwrap()
    .lines()
    .find_map(|line| line.strip_suffix(" beta.bin").map(str::to_owned))
    .unwrap();
    let mut missing: std::collections::HashSet<String> = ids(&source, &beta).into_iter().collect();
    missing.extend(ids(&source, "0123456789abcdef01234567"));
    let rig = Rig::start(
        source,
        Faults {
            missing,
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let error = rig.run(PostProcess::Unpack).await.unwrap_err();
    assert!(
        matches!(
            error,
            JobError::Incomplete {
                missing_segments: 2,
                ..
            }
        ),
        "{error}"
    );
}

#[tokio::test]
async fn the_download_time_is_the_time_spent_downloading_recovery_volumes_included() {
    let round_trip = Duration::from_millis(300);
    let source = fixture("dod2-repair", &[]);
    let lost = ids(&source, "alpha.bin")[2].clone();
    let rig = Rig::start(
        source,
        Faults {
            missing: [lost].into(),
            latency: Some(round_trip),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let mut events = handle.events();
    let watcher = tokio::spawn(async move {
        let mut changes = Vec::new();
        while let Some(event) = events.recv().await {
            if let JobEvent::StateChanged { to, .. } = event {
                changes.push((Instant::now(), to));
            }
        }
        changes
    });
    let report = patiently(handle.wait()).await.unwrap();
    let changes = watcher.await.unwrap();
    assert!(report.repair.unwrap().slices_rebuilt > 0);
    assert_eq!(
        changes
            .iter()
            .filter(|(_, to)| *to == JobState::Downloading)
            .count(),
        2,
        "the recovery volume was fetched after the download: {changes:?}"
    );
    let downloading: Duration = changes
        .windows(2)
        .filter(|pair| pair[0].1 == JobState::Downloading)
        .map(|pair| pair[1].0 - pair[0].0)
        .sum();
    let reported = report.timings.download;
    let gap = reported.max(downloading) - reported.min(downloading);
    assert!(
        gap < round_trip / 2,
        "the job spent {downloading:?} downloading and reported {reported:?}"
    );
}
