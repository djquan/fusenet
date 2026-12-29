//! Downloads through the real engine, from a real test server, over TCP and TLS.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet::{
    CorruptReason, FileIndex, JobError, JobEvent, JobState, JobWarning, MissingReason, PostProcess,
    SegmentIndex,
};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

fn expected(rig: &Rig, file: usize) -> [u8; 32] {
    rig.source.expected_sha256(file).unwrap()
}

fn assert_all_files_identical(rig: &Rig) {
    for (file, name) in rig.source_names().into_iter().enumerate() {
        assert_eq!(
            sha256_file(&rig.output(&name)),
            expected(rig, file),
            "{name}"
        );
    }
}

fn post_with_par2() -> ArticleSource {
    files_source(
        &[
            ("movie.mkv", 450_000),
            ("movie.par2", 6_000),
            ("movie.vol000+02.par2", 120_000),
            ("movie.nfo", 900),
        ],
        100_000,
    )
}

#[tokio::test]
async fn a_clean_multi_file_post_is_byte_identical_over_tcp_and_tls() {
    for tls in [false, true] {
        let source = files_source(
            &[
                ("movie.part1.rar", 1_234_567),
                ("movie.part2.rar", 700_000),
                ("movie.nfo", 1_500),
                ("one-byte.bin", 1),
                ("exact-multiple.bin", 300_000),
            ],
            100_000,
        );
        let rig = Rig::start(source, Faults::default(), tls, 4).await;
        let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
        let report = result.unwrap();
        assert_eq!(report.files.len(), 5, "tls {tls}");
        assert!(report.missing.is_empty() && report.unlisted_segments == 0);
        assert_all_files_identical(&rig);
        assert_eq!(
            states(&events),
            [
                (JobState::Queued, JobState::Downloading),
                (JobState::Downloading, JobState::Completed)
            ]
        );
        assert!(warnings(&events).is_empty(), "{:?}", warnings(&events));
        let articles: u32 = (0..5)
            .map(|file| rig.source.part_count(file).unwrap())
            .sum();
        assert_eq!(report.servers[0].articles_fetched, articles);
        assert_eq!(report.servers[0].articles_missing, 0);
        let wire = report.servers[0].bytes_fetched;
        assert!((2_236_068..2_400_000).contains(&wire), "{wire}");
        assert_eq!(rig.server.stats().total_bodies(), u64::from(articles));
        assert!(!rig.scratch.work().join(report.id.to_string()).exists());
        assert_eq!(report.output_dir, rig.scratch.out().join("job"));
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn the_report_names_each_file_in_nzb_order_with_its_size_and_kind() {
    let rig = Rig::plain(post_with_par2()).await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let listed: Vec<_> = report
        .files
        .iter()
        .map(|file| {
            (
                file.file.unwrap().get(),
                file.path.file_name().unwrap().to_str().unwrap().to_owned(),
                file.size,
                file.kind,
            )
        })
        .collect();
    use fusenet::FileKind::{Par2Index, Par2Volume, Payload};
    assert_eq!(
        listed,
        [
            (0, "movie.mkv".to_owned(), 450_000, Payload),
            (1, "movie.par2".to_owned(), 6_000, Par2Index),
            (
                2,
                "movie.vol000+02.par2".to_owned(),
                120_000,
                Par2Volume { blocks: Some(2) }
            ),
            (3, "movie.nfo".to_owned(), 900, Payload),
        ]
    );
    assert!(report.files.iter().all(|file| file.path.is_file()));
}

/// dod2-repair: three payload files, the index `post.par2` (file 3) and volumes of 1, 2, 4 and
/// 8 blocks (files 4 to 7).
fn post_with_a_par2_set() -> ArticleSource {
    fixture("dod2-repair", &[])
}

#[tokio::test]
async fn recovery_volumes_are_skipped_unless_the_job_wants_everything() {
    let rig = Rig::plain(post_with_a_par2_set()).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert_eq!(report.files.len(), 3, "the payload; the PAR2 files are not");
    for file in 4..8 {
        for id in rig.ids_of(file) {
            assert_eq!(rig.server.stats().body_count(&id), 0, "{id}");
        }
    }
    let skipped: Vec<(FileIndex, Option<u32>, Option<&str>)> = report
        .skipped
        .iter()
        .map(|file| (file.file, file.recovery_blocks, file.name_guess.as_deref()))
        .collect();
    assert_eq!(
        skipped,
        [
            (FileIndex::new(4), Some(1), Some("post.vol00+1.par2")),
            (FileIndex::new(5), Some(2), Some("post.vol01+2.par2")),
            (FileIndex::new(6), Some(4), Some("post.vol03+4.par2")),
            (FileIndex::new(7), Some(8), Some("post.vol07+8.par2")),
        ]
    );
    assert!(warnings(&events).is_empty(), "{events:?}");
    for file in 0..3 {
        let name = &rig.source_names()[file];
        assert_eq!(
            sha256_file(&rig.output(name)),
            expected(&rig, file),
            "{name}"
        );
    }
    assert_eq!(report.removed, ["post.par2"]);
}

#[tokio::test]
async fn an_index_that_describes_no_set_has_a_volume_fetched_in_its_place_before_giving_up() {
    let rig = Rig::plain(post_with_par2()).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    for id in &rig.ids_of(2) {
        assert_eq!(rig.server.stats().body_count(id), 1, "{id}");
    }
    assert!(report.skipped.is_empty());
    assert_eq!(
        warnings(&events),
        [JobWarning::NoUsableRecoveryData],
        "the post's PAR2 files are noise, so nothing could be verified"
    );
    assert_eq!(report.files[0].file, Some(FileIndex::new(0)));
    assert_eq!(sha256_file(&rig.output("movie.mkv")), expected(&rig, 0));
    let mut removed = report.removed.clone();
    removed.sort();
    assert_eq!(removed, ["movie.par2", "movie.vol000+02.par2"]);
}

#[tokio::test]
async fn download_only_fetches_the_volumes_too_and_says_nothing_about_stages() {
    let rig = Rig::plain(post_with_par2()).await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert!(report.skipped.is_empty());
    assert_all_files_identical(&rig);
    assert!(warnings(&events).is_empty());
}

#[tokio::test]
async fn one_connection_fetches_the_par2_index_then_the_payload_in_order_and_volumes_last() {
    let rig = Rig::start(post_with_par2(), Faults::default(), false, 1).await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let ids = |file| rig.ids_of(file);
    let want: Vec<String> = [ids(1), ids(0), ids(3), ids(2)].concat();
    assert_eq!(rig.server.stats().body_order, want);
    assert_eq!(report.files.len(), 4);
}

#[tokio::test]
async fn without_download_only_the_volumes_are_not_even_asked_for() {
    let rig = Rig::start(post_with_a_par2_set(), Faults::default(), false, 1).await;
    rig.run(PostProcess::Repair).await.unwrap();
    let want: Vec<String> = [rig.ids_of(3), rig.ids_of(0), rig.ids_of(1), rig.ids_of(2)].concat();
    assert_eq!(rig.server.stats().body_order, want);
}

#[tokio::test]
async fn a_download_only_job_with_missing_articles_still_completes_and_says_what_is_missing() {
    let source = post_with_par2();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(0, 2), source.message_id(0, 4)].into(),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    let missing: Vec<_> = report
        .missing
        .iter()
        .map(|m| (m.file.get(), m.segment.get(), m.reason))
        .collect();
    assert_eq!(
        missing,
        [
            (0, 1, MissingReason::ArticleNotFound),
            (0, 3, MissingReason::ArticleNotFound)
        ]
    );
    assert_eq!(report.missing_segments(), 2);
    assert_eq!(report.servers[0].articles_missing, 2);
    let from_events: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            JobEvent::SegmentMissing {
                file,
                segment,
                reason,
            } => Some((file.get(), segment.get(), *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(from_events.len(), 2);
    assert!(from_events.iter().all(|e| missing.contains(e)));
    let file = std::fs::read(rig.output("movie.mkv")).unwrap();
    let whole = source.read(0, 0..450_000).unwrap();
    assert_eq!(file.len(), whole.len());
    assert_eq!(file[..100_000], whole[..100_000]);
    assert_eq!(file[100_000..200_000], vec![0; 100_000][..]);
    assert_eq!(file[200_000..300_000], whole[200_000..300_000]);
    assert_eq!(file[300_000..400_000], vec![0; 100_000][..]);
    assert_eq!(file[400_000..], whole[400_000..]);
}

#[tokio::test]
async fn missing_articles_without_par2_fail_with_the_exact_count_and_keep_the_partial_files() {
    let source = files_source(&[("a.bin", 450_000), ("b.bin", 200_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(0, 3), source.message_id(1, 1)].into(),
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
    let id = handle.id();
    let progress = handle.progress();
    assert!(progress.borrow().stopped_after.is_none());
    let error = patiently(handle.wait()).await.unwrap_err();
    let last = progress.borrow().clone();
    assert_eq!(last.state, JobState::Failed);
    assert!(last.stopped_after.is_some());
    assert_eq!((last.segments_missing, last.segments_total), (2, 7));
    let work_dir = rig.scratch.work().join(id.to_string());
    match error {
        JobError::Incomplete {
            missing_segments,
            total_segments,
            work_dir: kept,
        } => {
            assert_eq!((missing_segments, total_segments), (2, 7));
            assert_eq!(kept, work_dir);
        }
        other => panic!("{other:?}"),
    }
    assert!(!rig.scratch.out().join("job").exists());
    let kept = work_dir.join("files");
    assert_eq!(
        std::fs::metadata(kept.join("a.bin")).unwrap().len(),
        450_000
    );
    assert_eq!(
        std::fs::metadata(kept.join("b.bin")).unwrap().len(),
        200_000
    );
    let a = std::fs::read(kept.join("a.bin")).unwrap();
    assert_eq!(a[..200_000], source.read(0, 0..200_000).unwrap()[..]);
    assert_eq!(a[200_000..300_000], vec![0; 100_000][..]);
    assert!(work_dir.join("job.nzb").is_file());
}

#[tokio::test]
async fn download_only_never_fails_for_missing_articles_it_reports_them() {
    let source = files_source(&[("a.bin", 250_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(0, 2)].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert_eq!(report.missing_segments(), 1);
    assert!(rig.output("a.bin").is_file());
}

#[tokio::test]
async fn a_segment_number_the_nzb_leaves_out_counts_as_missing() {
    let source = files_source(&[("a.bin", 450_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let nzb = without_segments_containing(&rig.nzb(), &source.message_id(0, 3));
    let (result, _) = rig
        .run_nzb_observed(nzb.clone(), PostProcess::DownloadOnly)
        .await;
    let report = result.unwrap();
    assert_eq!((report.unlisted_segments, report.missing.len()), (1, 0));
    assert_eq!(report.missing_segments(), 1);
    assert_eq!(rig.server.stats().body_count(&source.message_id(0, 3)), 0);
    let _ = std::fs::remove_dir_all(rig.scratch.out());
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let (result, _) = rig.run_nzb_observed(nzb, PostProcess::Unpack).await;
    match result.unwrap_err() {
        JobError::Incomplete {
            missing_segments,
            total_segments,
            ..
        } => {
            assert_eq!((missing_segments, total_segments), (1, 5));
        }
        other => panic!("{other:?}"),
    }
}

/// The progress a handle shows from the moment `submit` returns already counts the numbers
/// the NZB leaves out as missing, as every later snapshot does. On this single-threaded
/// runtime the job's task has not run yet when `submit` returns.
#[tokio::test]
async fn a_job_counts_the_segment_numbers_its_nzb_leaves_out_before_it_starts() {
    let source = files_source(&[("a.bin", 450_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let nzb = without_segments_containing(&rig.nzb(), &source.message_id(0, 3));
    let handle = rig
        .engine
        .submit(nzb, rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let first = handle.progress().borrow().clone();
    assert_eq!(first.state, JobState::Queued);
    assert_eq!(
        (
            first.segments_total,
            first.segments_done,
            first.segments_missing
        ),
        (5, 0, 1)
    );
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.missing_segments(), 1);
}

#[tokio::test]
async fn corrupt_articles_are_missing_with_their_reason_and_the_job_goes_on() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let ids = (1..=5)
        .map(|part| source.message_id(0, part))
        .collect::<Vec<_>>();
    let rig = Rig::start(
        source.clone(),
        Faults {
            corrupt: [ids[0].clone()].into(),
            bad_crc: [ids[1].clone()].into(),
            truncate: [ids[3].clone()].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let reasons: Vec<_> = report
        .missing
        .iter()
        .map(|m| (m.segment.get(), m.reason))
        .collect();
    assert_eq!(
        reasons,
        [
            (0, MissingReason::Corrupt(CorruptReason::CrcMismatch)),
            (1, MissingReason::Corrupt(CorruptReason::CrcMismatch)),
            (3, MissingReason::Corrupt(CorruptReason::SizeMismatch)),
        ]
    );
    let file = std::fs::read(rig.output("a.bin")).unwrap();
    let whole = source.read(0, 0..500_000).unwrap();
    assert_eq!(file[200_000..300_000], whole[200_000..300_000]);
    assert_eq!(file[400_000..], whole[400_000..]);
    assert!(
        rig.server.stats().connections_opened > 2,
        "a corrupt article costs a reconnect"
    );
}

#[tokio::test]
async fn hostile_names_in_the_articles_never_leave_the_output_directory() {
    let hostile = [
        "../escape.bin",
        "/etc/absolute.bin",
        "sub/dir.bin",
        "back\\slash.bin",
        "..",
    ];
    let source = ArticleSource::Files {
        files: hostile
            .iter()
            .enumerate()
            .map(|(seed, name)| ((*name).to_owned(), noise(seed as u64 + 9, 150_000)))
            .collect(),
        part_size: 100_000,
    };
    let rig = Rig::plain(source.clone()).await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    let names: Vec<_> = report
        .files
        .iter()
        .map(|file| file.path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["file-0", "file-1", "file-2", "file-3", "file-4"]);
    for (file, name) in names.iter().enumerate() {
        assert_eq!(sha256_file(&rig.output(name)), expected(&rig, file));
    }
    let job_dir = rig.scratch.out().join("job");
    assert_eq!(std::fs::read_dir(&job_dir).unwrap().count(), 5);
    assert_eq!(std::fs::read_dir(rig.scratch.out()).unwrap().count(), 1);
    assert!(!rig.scratch.root.join("escape.bin").exists());
    let unsafe_names = warnings(&events)
        .into_iter()
        .filter(|w| matches!(w, JobWarning::UnsafeFileName { .. }))
        .count();
    assert_eq!(unsafe_names, 5);
}

#[tokio::test]
async fn a_name_with_a_nul_byte_gets_a_generated_name() {
    let clean = files_source(&[("x.bin", 150_000)], 100_000);
    let rig = Rig::start(
        clean.clone(),
        Faults {
            wrong_name: clean
                .message_id(0, 1)
                .split('@')
                .next()
                .map(|_| {
                    (1..=2)
                        .map(|part| (clean.message_id(0, part), "nul\0byte.bin".to_owned()))
                        .collect()
                })
                .unwrap(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert_eq!(report.files[0].path.file_name().unwrap(), "file-0");
    assert_eq!(sha256_file(&report.files[0].path), expected(&rig, 0));
}

#[tokio::test]
async fn files_that_share_a_name_get_numbered_names_and_none_overwrites_another() {
    let source = ArticleSource::Files {
        files: vec![
            ("Same.bin".into(), noise(1, 120_000)),
            ("same.BIN".into(), noise(2, 120_000)),
            ("Same.bin".into(), noise(3, 120_000)),
        ],
        part_size: 100_000,
    };
    let rig = Rig::plain(source).await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let names: Vec<_> = report
        .files
        .iter()
        .map(|file| file.path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    // Which file keeps the plain name depends on which one is finished first, which is a race
    // between connections. What does not depend on it: no two names are the same to a
    // case-insensitive filesystem, one file keeps its name and the others are numbered, and
    // every file holds its own bytes.
    let folded: std::collections::HashSet<String> =
        names.iter().map(|name| name.to_lowercase()).collect();
    assert_eq!(folded.len(), 3, "{names:?}");
    let numbered = folded
        .iter()
        .filter(|name| name.contains(".1.") || name.contains(".2."))
        .count();
    assert_eq!(numbered, 2, "{names:?}");
    for (file, file_report) in report.files.iter().enumerate() {
        assert_eq!(sha256_file(&file_report.path), expected(&rig, file));
    }
}

#[tokio::test]
async fn the_majority_decides_the_size_and_the_outvoted_segment_is_rejected() {
    for (lie, name) in [(150_000_u64 + 4096, "bigger"), (500_000, "much bigger")] {
        let source = files_source(&[("a.bin", 450_000)], 100_000);
        let first = source.message_id(0, 1);
        let rig = Rig::start(
            source.clone(),
            Faults {
                wrong_file_size: [(first.clone(), lie.max(450_001))].into(),
                ..Faults::default()
            },
            false,
            1,
        )
        .await;
        let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
        let report = result.unwrap();
        let size = std::fs::metadata(rig.output("a.bin")).unwrap().len();
        assert_eq!(
            size, 450_000,
            "{name}: the lie was the first article, the file is still sized by the majority"
        );
        assert_eq!(report.files[0].size, 450_000);
        let rejected: Vec<_> = report
            .missing
            .iter()
            .map(|m| (m.segment.get(), m.reason))
            .collect();
        assert_eq!(rejected, [(0, MissingReason::Outlier)], "{name}");
        assert!(warnings(&events).contains(&JobWarning::DisputedFileLayout {
            file: FileIndex::new(0),
            rejected_segments: 1
        }));
        assert!(events.contains(&JobEvent::SegmentMissing {
            file: FileIndex::new(0),
            segment: SegmentIndex::new(0),
            reason: MissingReason::Outlier
        }));
    }
}

#[tokio::test]
async fn a_lie_about_the_size_below_the_articles_own_range_is_a_corrupt_header() {
    let source = files_source(&[("a.bin", 450_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            wrong_file_size: [(source.message_id(0, 3), 10)].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let missing: Vec<_> = report
        .missing
        .iter()
        .map(|m| (m.segment.get(), m.reason))
        .collect();
    assert_eq!(
        missing,
        [(2, MissingReason::Corrupt(CorruptReason::BadHeader))]
    );
}

/// The length of the longest file under `dir`, links not followed.
fn longest_file(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                longest_file(&path)
            } else {
                meta.len()
            }
        })
        .max()
        .unwrap_or(0)
}

/// An article decodes to at most 16 MiB, so a file the NZB lists in one article cannot be 1 TiB
/// long, whatever its `=ybegin size=` says.
#[tokio::test]
async fn a_size_past_what_the_nzb_entry_can_hold_is_a_corrupt_article_and_grows_no_file() {
    let source = files_source(&[("a.nfo", 1_000), ("b.bin", 1_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            wrong_file_size: [(source.message_id(0, 1), 1 << 40)].into(),
            ..Faults::default()
        },
        false,
        1,
    )
    .await;
    let result = rig.run(PostProcess::DownloadOnly).await;
    let longest = longest_file(&rig.scratch.root);
    assert!(longest <= 16 << 20, "a file of {longest} bytes");
    let report = result.unwrap();
    let missing: Vec<_> = report
        .missing
        .iter()
        .map(|m| (m.file.get(), m.segment.get(), m.reason))
        .collect();
    assert_eq!(
        missing,
        [(0, 0, MissingReason::Corrupt(CorruptReason::TooLarge))]
    );
}

/// A name like the random ones posters give each article of a file.
fn random_name(part: u32) -> String {
    format!(
        "{:032x}",
        (part as u128).wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c834)
    )
}

/// Every article of the file says it is called `name(part)`.
fn named(source: &ArticleSource, parts: u32, name: impl Fn(u32) -> String) -> Faults {
    Faults {
        wrong_name: (1..=parts)
            .map(|part| (source.message_id(0, part), name(part)))
            .collect(),
        ..Faults::default()
    }
}

fn renames(events: &[JobEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            JobEvent::FileRenamed { from, to, .. } => Some((from.clone(), to.clone())),
            _ => None,
        })
        .collect()
}

/// Posters hide a file by giving each of its articles a random name of its own, as the two
/// posts that showed this did (`=ybegin ... name=<random>` in every article, the size and
/// `=ypart` ranges right). A name says nothing about where an article's bytes go, so none of
/// them is rejected. Articles that disagree on the name do not name the file: the NZB's subject
/// does, as SABnzbd's would, so a post with no PAR2 to rename it still gets its extension.
#[tokio::test]
async fn articles_that_each_carry_a_random_name_are_all_kept_and_the_nzb_names_the_file() {
    const PARTS: u32 = 40;
    let source = files_source(&[("posted.mp4", PARTS as usize * 10_000 - 1_234)], 10_000);
    let rig = Rig::start(source.clone(), named(&source, PARTS, random_name), false, 4).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    let events = drain(events).await;
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert!(
        !warnings(&events)
            .iter()
            .any(|w| matches!(w, JobWarning::DisputedFileLayout { .. })),
        "{:?}",
        warnings(&events)
    );
    assert_eq!(report.files[0].path.file_name().unwrap(), "posted.mp4");
    assert_eq!(renames(&events), [], "the file keeps the NZB's name");
    assert_eq!(sha256_file(&report.files[0].path), expected(&rig, 0));
    let last = progress.borrow().clone();
    assert_eq!(
        (
            last.segments_done,
            last.segments_missing,
            last.segments_total
        ),
        (PARTS, 0, PARTS),
        "progress counts every article"
    );
    assert_eq!(
        last.bytes_done, report.files[0].size,
        "and every byte, which the speed is measured on"
    );
}

/// The first article is one of the two that disagree, so neither it nor the majority names the
/// file.
#[tokio::test]
async fn articles_that_name_the_file_differently_are_kept_and_the_nzb_names_it() {
    let source = files_source(&[("true-name.bin", 450_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            wrong_name: [
                (source.message_id(0, 1), "liar.bin".to_owned()),
                (source.message_id(0, 3), "liar.bin".to_owned()),
            ]
            .into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert_eq!(report.files[0].path.file_name().unwrap(), "true-name.bin");
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(sha256_file(&report.files[0].path), expected(&rig, 0));
}

/// An obfuscated subject over articles that all name the file: the articles are right.
#[tokio::test]
async fn articles_that_agree_on_a_name_the_nzb_does_not_give_name_the_file() {
    const PARTS: u32 = 6;
    let source = files_source(&[("b082fa0beaa644d3", PARTS as usize * 50_000 - 7)], 50_000);
    let rig = Rig::start(
        source.clone(),
        named(&source, PARTS, |_| "Real.Name.2026.mkv".to_owned()),
        false,
        3,
    )
    .await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(
        report.files[0].path.file_name().unwrap(),
        "Real.Name.2026.mkv"
    );
    assert_eq!(
        renames(&events),
        [(
            "b082fa0beaa644d3".to_owned(),
            "Real.Name.2026.mkv".to_owned()
        )]
    );
    assert_eq!(sha256_file(&report.files[0].path), expected(&rig, 0));
}

/// The articles disagree and the NZB's name is no safe path component either: the file gets a
/// generated name, as one whose articles offer no safe name does.
#[tokio::test]
async fn articles_that_disagree_under_an_unsafe_nzb_name_get_a_generated_name() {
    const PARTS: u32 = 5;
    let source = files_source(&[("sub/dir.bin", PARTS as usize * 50_000)], 50_000);
    let rig = Rig::start(source.clone(), named(&source, PARTS, random_name), false, 2).await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(report.files[0].path.file_name().unwrap(), "file-0");
    assert!(
        warnings(&events)
            .iter()
            .any(|w| matches!(w, JobWarning::UnsafeFileName { .. })),
        "{:?}",
        warnings(&events)
    );
    assert_eq!(sha256_file(&report.files[0].path), expected(&rig, 0));
}

#[tokio::test]
async fn a_nzb_that_lists_articles_smaller_than_they_are_fetches_each_once() {
    let source = files_source(&[("a.bin", 2_400_000), ("b.bin", 1_000)], 100_000);
    let rig = Rig::start(source.clone(), Faults::default(), false, 4).await;
    let nzb = with_listed_size(&rig.nzb(), 100);
    let (result, _) = rig.run_nzb_observed(nzb, PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    assert_all_files_identical(&rig);
    assert_eq!(rig.server.stats().total_bodies(), 24 + 1);
    let buffers = report.buffers;
    assert!(buffers.allocated <= buffers.limit, "{buffers:?}");
}

/// The NZB with the `bytes` attribute of the segment `id` set to `bytes`, or removed for `None`.
fn with_bytes_of(nzb: &[u8], id: &str, bytes: Option<&str>) -> Vec<u8> {
    let attribute = bytes.map_or_else(String::new, |bytes| format!("bytes=\"{bytes}\" "));
    String::from_utf8(nzb.to_vec())
        .unwrap()
        .lines()
        .map(|line| match line.find("bytes=\"") {
            Some(start) if line.contains(&format!(">{id}<")) => {
                let end = start + line[start..].find("\" ").unwrap() + 2;
                format!("{}{attribute}{}", &line[..start], &line[end..])
            }
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

#[tokio::test]
async fn a_nzb_whose_sizes_are_broken_still_fetches_every_article() {
    let source = files_source(
        &[("a.bin", 600_000), ("b.bin", 250_000), ("c.bin", 1_000)],
        100_000,
    );
    let rig = Rig::plain(source.clone()).await;
    let broken = [
        (0, 1, None),
        (0, 2, Some("x")),
        (0, 3, Some("0")),
        (0, 4, Some("18446744073709551616")),
        (0, 5, Some("-5")),
        (1, 1, Some(" ")),
        (1, 2, None),
        (1, 3, Some("12x")),
    ];
    let nzb = broken.iter().fold(rig.nzb(), |nzb, &(file, part, bytes)| {
        with_bytes_of(&nzb, &source.message_id(file, part), bytes)
    });
    let (result, events) = rig.run_nzb_observed(nzb, PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(report.missing_segments(), 0);
    assert_all_files_identical(&rig);
    let stats = rig.server.stats();
    for (file, parts) in [(0, 6), (1, 3), (2, 1)] {
        for part in 1..=parts {
            let id = source.message_id(file, part);
            assert_eq!(stats.body_count(&id), 1, "{id}");
        }
    }
    assert_eq!(stats.total_bodies(), 10, "every article was asked for once");
    let warnings = warnings(&events);
    assert!(
        warnings.contains(&JobWarning::NzbRepaired { warnings: 8 }),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn an_nzb_that_lists_one_article_under_two_numbers_leaves_a_file_nobody_can_trust() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let duplicated = String::from_utf8(rig.nzb())
        .unwrap()
        .replace(&source.message_id(0, 4), &source.message_id(0, 3))
        .into_bytes();
    let (result, events) = rig
        .run_nzb_observed(duplicated.clone(), PostProcess::DownloadOnly)
        .await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "every article arrived");
    assert_eq!(report.unlisted_segments, 1);
    assert_eq!(report.missing_segments(), 1);
    assert!(
        warnings(&events).contains(&JobWarning::InconsistentFileLayout {
            file: FileIndex::new(0),
            overlapping: true,
            uncovered: true
        })
    );
    let _ = std::fs::remove_dir_all(rig.scratch.out());
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let (result, _) = rig.run_nzb_observed(duplicated, PostProcess::Unpack).await;
    match result.unwrap_err() {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(missing_segments, 1),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_nzb_that_leaves_out_the_last_segment_without_saying_so_leaves_a_hole_that_is_counted() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let no_total = String::from_utf8(rig.nzb())
        .unwrap()
        .replace(" yEnc (1/5)", " yEnc");
    let cut = without_segments_containing(no_total.as_bytes(), &source.message_id(0, 5));
    let (result, events) = rig.run_nzb_observed(cut, PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert_eq!((report.unlisted_segments, report.missing.len()), (1, 0));
    assert!(
        warnings(&events).contains(&JobWarning::InconsistentFileLayout {
            file: FileIndex::new(0),
            overlapping: false,
            uncovered: true
        })
    );
}

/// The source's NZB with every subject's `(1/N)` total raised by `extra`.
fn with_subject_totals_raised(rig: &Rig, extra: u32) -> Vec<u8> {
    let nzb = String::from_utf8(rig.nzb()).unwrap();
    let raised: Vec<String> = nzb
        .lines()
        .map(|line| {
            let Some((head, rest)) = line.split_once(" yEnc (1/") else {
                return line.to_owned();
            };
            let (total, tail) = rest.split_once(')').unwrap();
            let total: u32 = total.parse().unwrap();
            format!("{head} yEnc (1/{}){tail}", total + extra)
        })
        .collect();
    raised.join("\n").into_bytes()
}

#[tokio::test]
async fn segments_a_subject_total_promises_past_the_end_of_a_whole_file_are_not_missing() {
    let source = files_source(&[("a.bin", 450_000), ("b.bin", 250_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let overstated = with_subject_totals_raised(&rig, 4);
    let (result, events) = rig
        .run_nzb_observed(overstated.clone(), PostProcess::DownloadOnly)
        .await;
    let report = result.unwrap();
    assert_eq!((report.unlisted_segments, report.missing.len()), (0, 0));
    assert!(
        !warnings(&events)
            .iter()
            .any(|w| matches!(w, JobWarning::InconsistentFileLayout { .. })),
        "{events:?}"
    );
    assert_all_files_identical(&rig);
    let _ = std::fs::remove_dir_all(rig.scratch.out());
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let report = rig
        .run_nzb_observed(overstated, PostProcess::Unpack)
        .await
        .0
        .unwrap();
    assert_eq!(report.missing_segments(), 0);
    assert_all_files_identical(&rig);
}

#[tokio::test]
async fn an_incomplete_job_counts_only_the_segments_its_articles_did_not_disprove() {
    let source = files_source(&[("a.bin", 450_000), ("b.bin", 250_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(1, 2)].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let overstated = with_subject_totals_raised(&rig, 4);
    let (result, _) = rig.run_nzb_observed(overstated, PostProcess::Unpack).await;
    match result.unwrap_err() {
        JobError::Incomplete {
            missing_segments,
            total_segments,
            ..
        } => assert_eq!(
            (missing_segments, total_segments),
            (1, 5 + 3),
            "both files' last articles reach their ends, so no segment past them is missing"
        ),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_tail_the_subject_total_promises_and_the_nzb_leaves_out_is_still_missing() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let cut = without_segments_containing(&rig.nzb(), &source.message_id(0, 5));
    let (result, events) = rig
        .run_nzb_observed(cut.clone(), PostProcess::DownloadOnly)
        .await;
    let report = result.unwrap();
    assert_eq!((report.unlisted_segments, report.missing.len()), (1, 0));
    assert!(
        !warnings(&events)
            .iter()
            .any(|w| matches!(w, JobWarning::InconsistentFileLayout { .. })),
        "the subject's total accounts for the hole: {events:?}"
    );
    let _ = std::fs::remove_dir_all(rig.scratch.out());
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let (result, _) = rig.run_nzb_observed(cut, PostProcess::Unpack).await;
    match result.unwrap_err() {
        JobError::Incomplete {
            missing_segments,
            total_segments,
            ..
        } => assert_eq!((missing_segments, total_segments), (1, 5)),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_missing_article_is_one_explained_hole_and_not_an_inconsistent_file() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(0, 3)].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert_eq!((report.unlisted_segments, report.missing.len()), (0, 1));
    assert!(
        !warnings(&events)
            .iter()
            .any(|w| matches!(w, JobWarning::InconsistentFileLayout { .. }))
    );
}

#[tokio::test]
async fn an_article_beyond_the_largest_accepted_size_is_corrupt_and_the_rest_is_fine() {
    let source = ArticleSource::Files {
        files: vec![("huge.bin".into(), noise(5, 17 * 1024 * 1024 + 4_000))],
        part_size: 17 * 1024 * 1024,
    };
    let rig = Rig::plain(source).await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let missing: Vec<_> = report
        .missing
        .iter()
        .map(|m| (m.segment.get(), m.reason))
        .collect();
    assert_eq!(
        missing,
        [(0, MissingReason::Corrupt(CorruptReason::TooLarge))]
    );
    assert_eq!(
        rig.server.stats().body_count(&rig.source.message_id(0, 1)),
        1
    );
}

#[tokio::test]
async fn a_server_that_wants_a_group_first_gets_one_from_the_nzb() {
    let source = files_source(&[("a.bin", 250_000)], 100_000);
    let rig = Rig::start(
        source,
        Faults {
            require_group: Some(fusenet_testserver::GROUP.to_owned()),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert!(report.missing.is_empty());
    assert_all_files_identical(&rig);
    assert!(rig.server.stats().group_commands >= 1);
}

#[tokio::test]
async fn progress_ends_complete_and_never_goes_backwards() {
    let rig = Rig::plain(files_source(
        &[("a.bin", 900_000), ("b.bin", 100_000)],
        50_000,
    ))
    .await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let mut progress = handle.progress();
    let first = progress.borrow().clone();
    assert!(first.bytes_total >= 1_000_000 && first.bytes_done == 0);
    assert_eq!(first.segments_total, 20);
    let watcher = tokio::spawn(async move {
        let mut last = 0;
        let mut peak_connections = 0;
        while progress.changed().await.is_ok() {
            let now = progress.borrow().clone();
            assert!(now.bytes_done >= last);
            assert!(now.segments_done + now.segments_missing <= now.segments_total);
            last = now.bytes_done;
            peak_connections = peak_connections.max(now.connections_active);
        }
        peak_connections
    });
    let id = handle.id();
    let final_progress = handle.progress();
    patiently(handle.wait()).await.unwrap();
    let last = final_progress.borrow().clone();
    assert_eq!(last.state, JobState::Completed);
    assert!(last.stopped_after.is_none());
    assert_eq!((last.bytes_total, last.bytes_done), (1_000_000, 1_000_000));
    assert_eq!((last.segments_done, last.segments_missing), (20, 0));
    assert_eq!(last.stage_fraction, None);
    let peak = patiently(watcher).await.unwrap();
    assert!((1..=4).contains(&peak), "{peak}");
    assert_eq!(id, fusenet::JobId::from_nzb_bytes(&rig.nzb()));
}

#[tokio::test]
async fn buffers_are_reused_so_a_long_post_allocates_a_few() {
    let rig = Rig::plain(files_source(&[("a.bin", 6_000_000)], 200_000)).await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert_eq!(report.servers[0].articles_fetched, 30);
    let buffers = report.buffers;
    assert_eq!(buffers.limit, 4, "one for each of four connections");
    assert!(buffers.allocated <= buffers.limit, "{buffers:?}");
    assert_eq!(
        buffers.allocated_bytes,
        u64::from(buffers.allocated) * 256 * 1024
    );
}

#[tokio::test]
async fn the_memory_articles_pass_through_does_not_grow_with_their_size() {
    for part_size in [100_000, 2_000_000] {
        let rig = Rig::plain(files_source(&[("a.bin", 8_000_000)], part_size)).await;
        let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
        assert_all_files_identical(&rig);
        let buffers = report.buffers;
        assert!(
            buffers.allocated_bytes <= 4 * 256 * 1024,
            "{part_size} byte articles through four connections: {buffers:?}"
        );
    }
}

#[tokio::test]
async fn the_job_name_follows_the_documented_precedence_and_titles_cannot_escape() {
    let source = files_source(&[("a.bin", 1_000)], 100_000);
    let rig = Rig::plain(source).await;
    let titled = String::from_utf8(rig.nzb()).unwrap().replacen(
        "\n <file",
        "\n <head><meta type=\"title\">My/Show: ../x</meta></head>\n <file",
        1,
    );
    let options = |name: Option<&str>| fusenet::JobOptions {
        name: name.map(str::to_owned),
        source_name: Some("from-file{{pw}}.nzb".into()),
        post_process: PostProcess::DownloadOnly,
        ..fusenet::JobOptions::new(rig.scratch.out())
    };
    let handle = rig
        .engine
        .submit(titled.clone().into_bytes(), options(None))
        .await
        .unwrap();
    assert_eq!(handle.name(), "My_Show: .._x");
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.name, "My_Show: .._x");
    assert!(rig.scratch.out().join("My_Show: .._x/a.bin").is_file());
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let handle = rig
        .engine
        .submit(titled.into_bytes(), options(Some("explicit")))
        .await
        .unwrap();
    assert_eq!(handle.name(), "explicit");
    patiently(handle.wait()).await.unwrap();
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let plain = rig.nzb();
    let handle = rig.engine.submit(plain, options(None)).await.unwrap();
    assert_eq!(handle.name(), "from-file");
    patiently(handle.wait()).await.unwrap();
}

#[tokio::test]
async fn an_article_that_goes_on_far_past_its_part_is_cut_off_and_counted_corrupt() {
    let source = files_source(&[("a.bin", 150_000)], 50_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            pad_body: [(source.message_id(0, 2), 5_000_000)].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    let missing: Vec<_> = report
        .missing
        .iter()
        .map(|m| (m.segment.get(), m.reason))
        .collect();
    assert_eq!(
        missing,
        [(1, MissingReason::Corrupt(CorruptReason::TooLarge))]
    );
    assert!(
        report.servers[0].bytes_fetched < 500_000,
        "the endless article was read to its end: {} bytes",
        report.servers[0].bytes_fetched
    );
    let file = std::fs::read(rig.output("a.bin")).unwrap();
    let whole = source.read(0, 0..150_000).unwrap();
    assert_eq!(file[..50_000], whole[..50_000]);
    assert_eq!(file[100_000..], whole[100_000..]);
}
