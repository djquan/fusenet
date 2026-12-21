//! What the engine does after the download, through the real engine and the real test server:
//! the stages a job goes through, what it publishes, how control behaves while the processor
//! runs, and the files the download got nothing of.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use fusenet::fuzzing::{Hold, Point};
use fusenet::{FileStage, JobError, JobState, PostProcess};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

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
async fn a_named_file_the_download_got_nothing_of_is_rebuilt_by_repair_and_the_job_completes() {
    let source = fixture("dod2-repair", &[]);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: ids(&source, "beta.bin").into_iter().collect(),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let report = rig.run(PostProcess::Unpack).await.unwrap();
    assert_eq!(report.repair.unwrap().slices_rebuilt, 9);
    for name in ["alpha.bin", "beta.bin", "gamma.txt"] {
        assert_eq!(sha256_file(&rig.output(name)), dod2_sha256(name), "{name}");
    }
}

/// The extra file's name says it is payload. A name that says nothing could be a PAR2 file of
/// the set, which an obfuscated post loses no differently.
#[tokio::test]
async fn of_two_files_gone_repair_rebuilds_one_and_the_one_named_payload_is_missing() {
    let mut extra = noise(78, 12_000);
    extra[0] = b'x';
    let source = fixture(
        "dod3-obfuscated",
        &[("0123456789abcdef01234567.nfo", extra)],
    );
    let beta = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/e2e/dod3-obfuscated/mapping.txt"),
    )
    .unwrap()
    .lines()
    .find_map(|line| line.strip_suffix(" beta.bin").map(str::to_owned))
    .unwrap();
    let mut missing: std::collections::HashSet<String> = ids(&source, &beta).into_iter().collect();
    missing.extend(ids(&source, "0123456789abcdef01234567.nfo"));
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

/// The job is held as it starts to verify, and then the server holds the recovery volume, each
/// for a stretch the test measures. The download time must include the stretch the volume was
/// held, and leave out the one the job was verifying.
#[tokio::test]
async fn the_download_time_is_the_time_spent_downloading_recovery_volumes_included() {
    const STRETCH: Duration = Duration::from_secs(1);
    let source = fixture("dod2-repair", &[]);
    let lost = ids(&source, "alpha.bin")[2].clone();
    let volumes: HashSet<String> = (0..source.file_count())
        .map(|file| source.file_name(file).unwrap().to_owned())
        .filter(|name| name.contains(".vol"))
        .flat_map(|name| ids(&source, &name))
        .collect();
    let rig = Rig::start(
        source,
        Faults {
            missing: [lost.clone()].into(),
            hold: volumes.clone(),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let verifying = Hold::new(rig.scratch.work(), Point::Verifying);
    let started = Instant::now();
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let events = handle.events();

    until("the job held as it verifies", || verifying.reached()).await;
    let held = Instant::now();
    tokio::time::sleep(STRETCH).await;
    let not_downloading = held.elapsed();
    drop(verifying);

    until("a recovery volume asked for", || {
        let stats = rig.server.stats();
        volumes.iter().any(|id| stats.body_count(id) > 0)
    })
    .await;
    let asked = Instant::now();
    tokio::time::sleep(STRETCH).await;
    let fetching = asked.elapsed();
    rig.server.set_faults(Faults {
        missing: [lost].into(),
        ..Faults::default()
    });
    let report = patiently(handle.wait()).await.unwrap();
    let whole = started.elapsed();

    assert!(report.repair.unwrap().slices_rebuilt > 0);
    let changes = states(&drain(events).await);
    assert_eq!(
        changes
            .iter()
            .filter(|(_, to)| *to == JobState::Downloading)
            .count(),
        2,
        "the recovery volume was fetched after the download: {changes:?}"
    );
    let reported = report.timings.download;
    // timing: `fetching` is measured while the volume is held, inside the job's second download,
    // so a slow machine only makes that download longer than it.
    assert!(
        reported >= fetching,
        "the job reported {reported:?} downloading, less than the {fetching:?} it waited for the volume"
    );
    let verified = report.timings.verify;
    // timing: `not_downloading` is measured while the job is held verifying, so a slow machine
    // only makes the verify longer than it.
    assert!(
        verified >= not_downloading,
        "the job reported {verified:?} verifying, less than the {not_downloading:?} it was held there"
    );
    // timing: `whole` is measured around the job and `not_downloading` inside it while the job
    // verifies, so a slow machine only widens the gap between them.
    assert!(
        reported + not_downloading <= whole,
        "the job reported {reported:?} downloading of {whole:?}, {not_downloading:?} of which it verified"
    );
}

/// dod2-repair as posted, except that the articles of `name` carry bytes that differ from what
/// the PAR2 set describes at `flips`. Their yEnc checksums hold, so only PAR2 can tell.
fn dod2_with_wrong_bytes(name: &str, flips: &[usize]) -> ArticleSource {
    let ArticleSource::Files {
        mut files,
        part_size,
    } = fixture("dod2-repair", &[])
    else {
        unreachable!("a fixture is files");
    };
    let (_, data) = files.iter_mut().find(|(file, _)| file == name).unwrap();
    for &at in flips {
        data[at] ^= 0x5a;
    }
    ArticleSource::Files { files, part_size }
}

fn dod2_sha256(name: &str) -> [u8; 32] {
    sha256_file(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/e2e/dod2-repair")
            .join(name),
    )
}

/// Runs `case`, dod2-repair as posted or obfuscated, with the server holding the first article
/// of the file fetched after alpha.bin, so the job is still downloading when alpha.bin is
/// finished as `posted_as`, and puts a copy of it with one byte flipped in its place then, behind
/// the engine's back, before it lifts the hold. The server is slow, so the pool hashes most
/// slices while they arrive. Finished means the job lists the file as done: by then the writer
/// has moved it into place and taken its length and modification time. With `keep_time` the
/// copy keeps that modification time.
///
/// The copy is renamed over the file rather than the file changed: when the job lists the file
/// as done the pool may still be reading its last slices back through the writer's handle, and
/// a byte flipped in that file could land in its hashes. The handle keeps the bytes the download
/// wrote, so only a read of the path sees the flip.
async fn alpha_changed_after_its_download(
    case: &str,
    posted_as: &str,
    keep_time: bool,
) -> (Rig, fusenet::JobReport) {
    let source = fixture(case, &[]);
    let alpha_file = (0..source.file_count())
        .find(|&file| source.file_name(file) == Some(posted_as))
        .unwrap();
    let held = Faults {
        hold: [source.message_id(alpha_file + 1, 1)].into(),
        slow_bytes_per_sec: Some(200_000),
        ..Faults::default()
    };
    let rig = Rig::start(source, held, false, 1).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Repair))
        .await
        .unwrap();
    let alpha = rig
        .scratch
        .work()
        .join(handle.id().to_string())
        .join("files")
        .join(posted_as);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !handle
        .files()
        .await
        .unwrap()
        .iter()
        .any(|file| file.name == posted_as && file.stage == FileStage::Done)
    {
        assert!(Instant::now() < deadline, "{posted_as} never finished");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let modified = std::fs::metadata(&alpha).unwrap().modified().unwrap();
    let mut bytes = std::fs::read(&alpha).unwrap();
    bytes[77_777] ^= 0x5a;
    let copy = rig.scratch.work().join(format!("{posted_as}.changed"));
    std::fs::write(&copy, bytes).unwrap();
    let time = if keep_time {
        modified
    } else {
        modified + Duration::from_secs(1)
    };
    std::fs::File::options()
        .write(true)
        .open(&copy)
        .unwrap()
        .set_modified(time)
        .unwrap();
    std::fs::rename(&copy, &alpha).unwrap();
    rig.server.set_faults(Faults::default());
    let report = patiently(handle.wait()).await.unwrap();
    (rig, report)
}

#[tokio::test]
async fn a_file_the_download_hashed_is_not_read_again_to_verify_it() {
    let (rig, report) = alpha_changed_after_its_download("dod2-repair", "alpha.bin", true).await;
    a_byte_changed_after_the_download_went_unread(&rig, &report);
}

#[tokio::test]
async fn a_file_of_an_obfuscated_post_is_hashed_as_it_is_written_too() {
    let (rig, report) =
        alpha_changed_after_its_download("dod3-obfuscated", "6592ebb87b64f0ee91706b40", true).await;
    a_byte_changed_after_the_download_went_unread(&rig, &report);
}

fn a_byte_changed_after_the_download_went_unread(rig: &Rig, report: &fusenet::JobReport) {
    assert_eq!(report.damaged_files, 0);
    assert!(report.repair.is_none());
    let mut published = std::fs::read(rig.output("alpha.bin")).unwrap();
    assert_ne!(
        sha256(&published),
        dod2_sha256("alpha.bin"),
        "verification took the hashes made while the file was written and never read the byte \
         that changed after"
    );
    published[77_777] ^= 0x5a;
    assert_eq!(sha256(&published), dod2_sha256("alpha.bin"));
}

#[tokio::test]
async fn a_file_that_changed_after_its_download_is_read_and_repaired() {
    let (rig, report) = alpha_changed_after_its_download("dod2-repair", "alpha.bin", false).await;
    assert_eq!(report.damaged_files, 1);
    assert_eq!(report.repair.unwrap().slices_rebuilt, 1);
    assert_eq!(
        sha256_file(&rig.output("alpha.bin")),
        dod2_sha256("alpha.bin")
    );
}

#[tokio::test]
async fn bytes_that_differ_from_the_par2_set_are_found_by_the_hashes_made_while_writing() {
    let source = dod2_with_wrong_bytes("alpha.bin", &[0, 77_777, 149_999]);
    let rig = Rig::plain(source.clone()).await;
    let report = rig.run(PostProcess::Repair).await.unwrap();
    assert_eq!(report.damaged_files, 1);
    assert_eq!(report.repair.unwrap().slices_rebuilt, 3);
    assert_eq!(
        sha256_file(&rig.output("alpha.bin")),
        dod2_sha256("alpha.bin")
    );

    let rig = Rig::plain(source).await;
    let error = rig.run(PostProcess::Verify).await.unwrap_err();
    assert!(
        matches!(
            error,
            JobError::Damaged {
                files: 1,
                blocks_needed: 3,
                ..
            }
        ),
        "{error}"
    );
}

#[tokio::test]
async fn a_download_cut_short_and_run_again_verifies_as_one_run_would() {
    let source = dod2_with_wrong_bytes("alpha.bin", &[0, 149_999]);
    let rig = Rig::start(
        source,
        Faults {
            slow_bytes_per_sec: Some(100_000),
            ..Faults::default()
        },
        false,
        1,
    )
    .await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Repair))
        .await
        .unwrap();
    let progress = handle.progress();
    let deadline = Instant::now() + Duration::from_secs(30);
    while progress.borrow().bytes_done < 60_000 {
        assert!(Instant::now() < deadline, "the download never got going");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    rig.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));

    rig.server.set_faults(Faults::default());
    let engine =
        fusenet::Engine::new(engine_config(&rig.server, false, rig.scratch.work(), 2)).unwrap();
    let handle = engine
        .submit(rig.nzb(), rig.options(PostProcess::Repair))
        .await
        .unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.resumed_segments > 0);
    assert_eq!(report.damaged_files, 1);
    assert_eq!(report.repair.unwrap().slices_rebuilt, 2);
    for name in ["alpha.bin", "beta.bin", "gamma.txt"] {
        assert_eq!(sha256_file(&rig.output(name)), dod2_sha256(name), "{name}");
    }
}

/// A post shaped like the one that lost its articles: one payload under an obfuscated name, each
/// of its articles under a random name of its own, and a PAR2 set with no index, only volumes
/// named after the release, the smallest of which holds no recovery block. Every article is
/// kept, PAR2 names the file, and it is published whole.
#[tokio::test]
async fn an_obfuscated_post_whose_articles_each_have_a_random_name_and_no_par2_index_is_published_whole()
 {
    let payload = noise(5, 255_000);
    let set = support::post::Par2Set::new(4_000, &[("tq05LozKLab.mp4", &payload)]);
    let source = ArticleSource::Files {
        files: vec![
            ("release.vol-01.par2".to_owned(), set.volume(0..0)),
            ("tq05LozKLab.mp4".to_owned(), payload.clone()),
            ("release.vol-02.par2".to_owned(), set.volume(0..2)),
            ("release.vol-03.par2".to_owned(), set.volume(2..6)),
        ],
        part_size: 10_000,
    };
    let random = |part: u32| {
        format!(
            "{:056x}",
            (part as u128).wrapping_mul(0x2545_f491_4f6c_dd1d_9e37_79b9_7f4a_7c15)
        )
    };
    let faults = Faults {
        wrong_name: ids(&source, "tq05LozKLab.mp4")
            .into_iter()
            .enumerate()
            .map(|(at, id)| (id, random(at as u32 + 1)))
            .collect(),
        ..Faults::default()
    };
    let rig = Rig::start(source, faults, false, 4).await;
    let (result, _) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(report.damaged_files, 0);
    assert!(report.repair.is_none());
    let names: Vec<_> = report
        .files
        .iter()
        .map(|file| file.path.file_name().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["tq05LozKLab.mp4"]);
    assert_eq!(
        sha256_file(&rig.output("tq05LozKLab.mp4")),
        sha256(&payload)
    );
    let published: Vec<_> = std::fs::read_dir(rig.scratch.out().join("job"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(published, ["tq05LozKLab.mp4"]);
}

/// The format numbers at most 32,768 input slices, and repair has constants for no more. A set
/// of more, which no common creator makes, is no usable recovery data: a post whose files came
/// whole completes on its articles alone, and one that lost an article still fails.
#[tokio::test]
async fn a_par2_set_of_more_slices_than_the_format_numbers_does_not_fail_a_post_whose_files_are_whole()
 {
    let payload = noise(7, (32_768 + 1) * 4);
    let set = support::post::Par2Set::new(4, &[("payload.bin", &payload)]);
    let source = ArticleSource::Files {
        files: vec![
            ("payload.bin".to_owned(), payload.clone()),
            ("post.par2".to_owned(), set.index()),
        ],
        part_size: 10_000,
    };
    let rig = Rig::plain(source.clone()).await;
    let report = rig.run(PostProcess::Unpack).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert!(report.repair.is_none());
    assert_eq!(sha256_file(&rig.output("payload.bin")), sha256(&payload));

    let rig = Rig::plain(source.clone()).await;
    let lost = &ids(&source, "payload.bin")[3];
    let nzb = without_segments_containing(&rig.nzb(), lost);
    let (result, _) = rig.run_nzb_observed(nzb, PostProcess::Unpack).await;
    let error = result.expect_err("a lost article no usable set can rebuild");
    assert!(matches!(error, JobError::Incomplete { .. }), "{error:?}");
}

/// Every recovery volume repeats the Main and File Description packets that fix the slice count,
/// so none can make a set of more slices than the format numbers usable. The post is judged on
/// its articles without one being fetched.
#[tokio::test]
async fn a_par2_set_of_more_slices_than_the_format_numbers_fetches_no_recovery_volume() {
    let payload = noise(7, (32_768 + 1) * 4);
    let set = support::post::Par2Set::new(4, &[("payload.bin", &payload)]);
    let source = ArticleSource::Files {
        files: vec![
            ("payload.bin".to_owned(), payload.clone()),
            ("post.par2".to_owned(), set.index()),
            ("post.vol00+01.par2".to_owned(), set.index()),
            ("post.vol01+02.par2".to_owned(), set.index()),
        ],
        part_size: 10_000,
    };
    let volumes: Vec<String> = ["post.vol00+01.par2", "post.vol01+02.par2"]
        .iter()
        .flat_map(|name| ids(&source, name))
        .collect();
    let rig = Rig::plain(source).await;
    let report = rig.run(PostProcess::Unpack).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert!(report.repair.is_none());
    assert_eq!(sha256_file(&rig.output("payload.bin")), sha256(&payload));
    let stats = rig.server.stats();
    let fetched = volumes.iter().filter(|id| stats.body_count(id) > 0).count();
    assert_eq!(fetched, 0, "of {} recovery articles", volumes.len());
}

/// A post can offer recovery blocks that add nothing to each other, one to a volume. The two lost
/// slices have constants 2^1 and 2^772, so blocks whose exponents differ by 255 are multiples of
/// each other: only the last volume, with exponent 1, completes the first. Each round of
/// fetching solves for the choice of blocks again, which takes seconds for thousands of slices,
/// so the rounds must not grow with the volumes.
#[tokio::test]
async fn volumes_whose_blocks_add_nothing_are_not_fetched_one_at_a_time() {
    const SLICE: usize = 512;
    const DEPENDENT: u32 = 40;
    let second = (1..772u32)
        .filter(|l| [3, 5, 17, 257].iter().all(|p| l % p != 0))
        .count();
    let data = noise(1, (second + 1) * SLICE);
    let set = post::Par2Set::new(SLICE, &[("a.bin", &data)]);
    let mut files = vec![
        ("a.bin".to_owned(), data.clone()),
        ("a.par2".to_owned(), set.index()),
    ];
    let exponents = (0..DEPENDENT).map(|k| 255 * k).chain([1]);
    files.extend(exponents.enumerate().map(|(at, exponent)| {
        (
            format!("a.vol{at:03}+01.par2"),
            set.volume(exponent..exponent + 1),
        )
    }));
    let source = ArticleSource::Files {
        files,
        part_size: SLICE,
    };
    let lost = [1, second as u32 + 1].map(|part| source.message_id(0, part));
    let faults = Faults {
        missing: lost.into(),
        ..Faults::default()
    };
    let rig = Rig::start(source, faults, false, 4).await;
    let (result, events) = rig.run_observed(PostProcess::Repair).await;
    assert_eq!(result.unwrap().repair.unwrap().slices_rebuilt, 2);
    assert_eq!(sha256_file(&rig.output("a.bin")), sha256(&data));
    let rounds = states(&events)
        .iter()
        .filter(|(from, to)| (*from, *to) == (JobState::Verifying, JobState::Downloading))
        .count();
    assert!(
        rounds <= 8,
        "{rounds} rounds of fetching for {DEPENDENT} volumes that add nothing"
    );
}
