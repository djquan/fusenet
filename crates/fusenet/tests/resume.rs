//! A job that stopped, by shutdown, by failing, or by dying, is continued by submitting the
//! same NZB again: what was written is not fetched again, and what cannot be trusted is.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fusenet::{Engine, JobError, JobEvent, SubmitError};
use fusenet_testserver::{ArticleSource, Faults, Stats};
use support::*;

const SLOW: u64 = 500_000;

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(SLOW),
        ..Faults::default()
    }
}

fn big() -> ArticleSource {
    files_source(&[("a.bin", 3_000_000)], 50_000)
}

fn second_engine(rig: &Rig) -> Engine {
    Engine::new(engine_config(&rig.server, false, rig.scratch.work(), 2)).unwrap()
}

fn resumed(events: &[JobEvent]) -> Option<(u32, u64)> {
    events.iter().find_map(|event| match event {
        JobEvent::Resumed { segments, bytes } => Some((*segments, *bytes)),
        _ => None,
    })
}

/// How many times each id was asked for since `before`.
fn fetched_since(rig: &Rig, before: &Stats) -> HashSet<String> {
    let now = rig.server.stats();
    now.bodies
        .iter()
        .filter(|(id, count)| **count > before.body_count(id))
        .map(|(id, _)| id.clone())
        .collect()
}

fn work_dir_of(rig: &Rig, id: fusenet::JobId) -> PathBuf {
    rig.scratch.work().join(id.to_string())
}

/// Starts the source's job on `rig`'s engine, waits for `bytes` to be written, and shuts the
/// engine down.
async fn interrupted_after(rig: &Rig, bytes: u64) -> fusenet::JobId {
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let id = handle.id();
    let progress = handle.progress();
    until("some bytes", || progress.borrow().bytes_done >= bytes).await;
    rig.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    id
}

/// The progress a handle shows from the moment `submit` returns already counts what the
/// earlier run wrote, as every later snapshot does. On this single-threaded runtime the job's
/// task has not run yet when `submit` returns.
#[tokio::test]
async fn a_resumed_job_counts_what_the_earlier_run_wrote_before_it_starts() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    interrupted_after(&rig, 1_000_000).await;
    rig.server.set_faults(Faults::default());
    let engine = second_engine(&rig);
    let handle = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let first = handle.progress().borrow().clone();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.resumed_segments >= 20, "{report:?}");
    assert_eq!(first.state, fusenet::JobState::Queued);
    assert_eq!(
        (first.segments_total, first.segments_done, first.bytes_done),
        (
            60,
            report.resumed_segments,
            u64::from(report.resumed_segments) * 50_000
        )
    );
}

#[tokio::test]
async fn a_shut_down_job_resumes_in_a_new_engine_without_fetching_what_it_wrote() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    let id = interrupted_after(&rig, 1_000_000).await;
    let work = work_dir_of(&rig, id);
    assert!(work.join("partial/file-0").is_file());
    let after_first = rig.server.stats();
    let first_run: HashSet<String> = after_first.bodies.keys().cloned().collect();
    rig.server.set_faults(Faults::default());

    let engine = second_engine(&rig);
    let handle = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    let events = drain(events).await;
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    let (segments, bytes) = resumed(&events).expect("a resumed event");
    assert_eq!(report.resumed_segments, segments);
    assert!(segments >= 20, "{segments} segments were already written");
    assert_eq!(bytes, u64::from(segments) * 50_000);

    let second_run = fetched_since(&rig, &after_first);
    assert_eq!(
        second_run.len() as u32 + segments,
        60,
        "every segment is restored or fetched, and none is both"
    );
    let again: Vec<_> = first_run.intersection(&second_run).collect();
    assert!(
        again.len() <= 2,
        "{} segments were fetched in both runs; only the two in flight may be",
        again.len()
    );
    assert!(
        !work.exists(),
        "a finished job takes its work directory away"
    );
}

/// The server answers the first four articles and holds the next four, and neither a held
/// article nor a polite goodbye ends before [`PATIENCE`]: a shutdown that waited for the articles
/// in flight would hang.
#[tokio::test]
async fn a_shutdown_does_not_wait_for_the_articles_in_flight_and_the_rerun_asks_for_only_those() {
    let source = files_source(&[("a.bin", 1_200_000)], 100_000);
    let held: HashSet<String> = (5..=8).map(|part| source.message_id(0, part)).collect();
    let faults = Faults {
        hold: held.clone(),
        ..Faults::default()
    };
    let rig = Rig::start_tuned(source, faults, false, 4, holding()).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first four articles in and the next four held", || {
        let stats = rig.server.stats();
        progress.borrow().segments_done == 4 && held.iter().all(|id| stats.body_count(id) == 1)
    })
    .await;

    patiently(rig.engine.clone().shutdown()).await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    let after_first = rig.server.stats();
    let first_run: HashSet<String> = after_first.bodies.keys().cloned().collect();
    rig.server.set_faults(Faults::default());

    let engine = second_engine(&rig);
    let handle = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(report.resumed_segments, 4, "the four that were answered");
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    let second_run = fetched_since(&rig, &after_first);
    assert_eq!(second_run.len() as u32 + report.resumed_segments, 12);
    let again: HashSet<String> = first_run.intersection(&second_run).cloned().collect();
    assert_eq!(
        again, held,
        "only the four in flight are fetched in both runs"
    );
}

#[tokio::test]
async fn a_job_that_ended_for_want_of_articles_resumes_and_asks_only_for_those() {
    let source = files_source(&[("a.bin", 1_000_000), ("b.bin", 400_000)], 100_000);
    let probe = Rig::plain(source.clone()).await;
    let (first_lost, second_lost) = (probe.ids_of(0)[3].clone(), probe.ids_of(1)[1].clone());
    drop(probe);
    let rig = Rig::start(
        source,
        Faults {
            missing: [first_lost.clone(), second_lost.clone()].into(),
            ..Faults::default()
        },
        false,
        3,
    )
    .await;
    let (result, _) = rig.run_observed(fusenet::PostProcess::Unpack).await;
    let work = match result.unwrap_err() {
        JobError::Incomplete {
            missing_segments,
            work_dir,
            ..
        } => {
            assert_eq!(missing_segments, 2);
            work_dir
        }
        other => panic!("{other:?}"),
    };
    assert!(work.join("files/a.bin").is_file() && work.join("files/b.bin").is_file());
    let before = rig.server.stats();
    rig.server.set_faults(Faults::default());

    let (result, events) = rig.run_observed(fusenet::PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(report.resumed_segments, 12);
    assert_eq!(resumed(&events), Some((12, 1_200_000)));
    for (file, name) in [(0, "a.bin"), (1, "b.bin")] {
        assert_eq!(
            sha256_file(&rig.output(name)),
            rig.source.expected_sha256(file).unwrap(),
            "{name}"
        );
    }
    let again = fetched_since(&rig, &before);
    assert_eq!(again, HashSet::from([first_lost, second_lost]));
    assert!(!work.exists());
}

#[tokio::test]
async fn articles_still_missing_on_the_second_run_are_still_reported_and_the_rest_is_kept() {
    let source = files_source(&[("a.bin", 600_000)], 100_000);
    let probe = Rig::plain(source.clone()).await;
    let lost = probe.ids_of(0)[2].clone();
    drop(probe);
    let rig = Rig::start(
        source,
        Faults {
            missing: [lost.clone()].into(),
            ..Faults::default()
        },
        false,
        3,
    )
    .await;
    for run in 0..2 {
        let (result, _) = rig.run_observed(fusenet::PostProcess::Unpack).await;
        match result.unwrap_err() {
            JobError::Incomplete {
                missing_segments, ..
            } => assert_eq!(missing_segments, 1, "run {run}"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(
        rig.server.stats().body_count(&lost),
        2,
        "asked once per run"
    );
    for id in rig.ids_of(0).iter().filter(|id| **id != lost) {
        assert_eq!(
            rig.server.stats().body_count(id),
            1,
            "{id} is fetched once in all"
        );
    }
}

/// The whole job, interrupted after it was downloaded and moved to `files/`, with the journal
/// as the run left it.
async fn finished_but_incomplete(rig: &Rig) -> PathBuf {
    match rig
        .run_observed(fusenet::PostProcess::Unpack)
        .await
        .0
        .unwrap_err()
    {
        JobError::Incomplete { work_dir, .. } => work_dir,
        other => panic!("{other:?}"),
    }
}

/// Where each record of a journal starts, and its tag.
fn records(journal: &[u8]) -> Vec<(usize, u8)> {
    let mut at = 0;
    let mut found = Vec::new();
    while at + 8 < journal.len() {
        let length = u32::from_le_bytes(journal[at..at + 4].try_into().unwrap()) as usize;
        found.push((at, journal[at + 8]));
        at += 8 + length;
    }
    found
}

/// How many `Facts` records of the journal are about `file`: each names the file and its size
/// as the run had them when it recorded a segment.
fn facts_records(journal: &[u8], file: u32) -> usize {
    const FACTS: u8 = 1;
    records(journal)
        .into_iter()
        .filter(|&(at, tag)| tag == FACTS && journal[at + 9..at + 13] == file.to_le_bytes())
        .count()
}

/// Each article of the file under a random name of its own, as obfuscated posts have them, with
/// the first three held while the rest come in, and two of those let go one at a time, from the
/// back. The name the file is to get changes at most once, from the first article's to the
/// NZB's when a second one disagrees, so the journal names the file at most twice however many
/// articles it records and in whatever order they come. The run is cut off with the first
/// article still held; the rerun fetches only that one and publishes the file under the NZB's
/// name.
#[tokio::test]
async fn a_post_whose_articles_each_carry_a_random_name_journals_two_names_at_most_and_resumes() {
    const PARTS: u32 = 12;
    let source = files_source(&[("posted.mp4", PARTS as usize * 50_000 - 99)], 50_000);
    let random = |part: u32| {
        format!(
            "{:032x}",
            (part as u128).wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c834)
        )
    };
    let wrong_name: HashMap<String, String> = (1..=PARTS)
        .map(|part| (source.message_id(0, part), random(part)))
        .collect();
    let holding_parts = |parts: &[u32]| Faults {
        wrong_name: wrong_name.clone(),
        hold: parts
            .iter()
            .map(|&part| source.message_id(0, part))
            .collect(),
        ..Faults::default()
    };
    let rig = Rig::start_tuned(
        source.clone(),
        holding_parts(&[1, 2, 3]),
        false,
        6,
        holding(),
    )
    .await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let id = handle.id();
    let progress = handle.progress();
    until("all but the first three in, and those three held", || {
        let stats = rig.server.stats();
        progress.borrow().segments_done == PARTS - 3
            && (1..=3).all(|part| stats.body_count(&source.message_id(0, part)) == 1)
    })
    .await;
    for (still_held, done) in [(&[1, 2][..], PARTS - 2), (&[1][..], PARTS - 1)] {
        rig.server.set_faults(holding_parts(still_held));
        until("the article let go is in", || {
            progress.borrow().segments_done == done
        })
        .await;
    }
    patiently(rig.engine.clone().shutdown()).await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    let journal = std::fs::read(work_dir_of(&rig, id).join("journal")).unwrap();
    let named = facts_records(&journal, 0);
    assert!(
        (1..=2).contains(&named),
        "{named} records name the file in a journal of {} records",
        records(&journal).len()
    );

    let after_first = rig.server.stats();
    rig.server.set_faults(Faults {
        wrong_name,
        ..Faults::default()
    });
    let engine = second_engine(&rig);
    let handle = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(report.resumed_segments, PARTS - 1);
    assert_eq!(
        fetched_since(&rig, &after_first),
        HashSet::from([source.message_id(0, 1)]),
        "only the article that was held"
    );
    assert_eq!(report.files[0].path.file_name().unwrap(), "posted.mp4");
    assert_eq!(
        sha256_file(&rig.output("posted.mp4")),
        rig.source.expected_sha256(0).unwrap()
    );
}

fn post_with_a_hole() -> (ArticleSource, String) {
    let source = files_source(&[("a.bin", 400_000), ("b.bin", 300_000)], 100_000);
    let lost = source.message_id(1, 2);
    (source, lost)
}

/// The numbers a test needs to see that nothing but the lost file and the hole were fetched.
async fn rerun_after(rig: &Rig, lost: &str, tamper: impl FnOnce(&Path)) -> (u64, HashSet<String>) {
    let work = finished_but_incomplete(rig).await;
    rig.server.set_faults(Faults::default());
    tamper(&work);
    let before = rig.server.stats();
    let (result, _) = rig.run_observed(fusenet::PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    for (file, name) in [(0, "a.bin"), (1, "b.bin")] {
        assert_eq!(
            sha256_file(&rig.output(name)),
            rig.source.expected_sha256(file).unwrap(),
            "{name}"
        );
    }
    let fetched = fetched_since(rig, &before);
    assert!(fetched.contains(lost));
    (u64::from(report.resumed_segments), fetched)
}

async fn rig_with_a_hole() -> (Rig, String) {
    let (source, lost) = post_with_a_hole();
    let rig = Rig::start(
        source,
        Faults {
            missing: [lost.clone()].into(),
            ..Faults::default()
        },
        false,
        3,
    )
    .await;
    (rig, lost)
}

/// A process records a move before it makes it, but the journal is not synced, so a power loss
/// can keep the move and lose the record.
#[tokio::test]
async fn a_file_whose_move_the_journal_lost_is_fetched_again() {
    let (rig, lost) = rig_with_a_hole().await;
    let (resumed, fetched) = rerun_after(&rig, &lost, |work| {
        let path = work.join("journal");
        let journal = std::fs::read(&path).unwrap();
        let (last_move, _) = records(&journal)
            .into_iter()
            .rev()
            .find(|(_, tag)| *tag == 3)
            .expect("a record of a file that moved");
        std::fs::write(&path, &journal[..last_move]).unwrap();
    })
    .await;
    assert!(
        resumed < 6,
        "{resumed}: the file that moved is not believed"
    );
    assert!(
        fetched.len() > 1,
        "the file whose move was lost is fetched again"
    );
}

#[tokio::test]
async fn a_process_that_died_between_linking_and_unlinking_a_moved_file_leaves_no_duplicate() {
    let (rig, lost) = rig_with_a_hole().await;
    let (resumed, fetched) = rerun_after(&rig, &lost, |work| {
        std::fs::hard_link(work.join("files/a.bin"), work.join("partial/file-0")).unwrap();
    })
    .await;
    assert_eq!(resumed, 6);
    assert_eq!(fetched, HashSet::from([lost]));
    let output = std::fs::read_dir(rig.scratch.out().join("job"))
        .unwrap()
        .count();
    assert_eq!(output, 2, "one file per name, no copies");
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// What a process killed the moment a file left `partial/` leaves: its work directory, and
/// the files that were in `files/`.
struct Killed {
    work: PathBuf,
    moved: Vec<usize>,
}

/// A process killed the moment a finished file has left `partial/`, before the job does
/// anything else, fetches none of that file again. The job runs on this test's thread, so it
/// stands still from the rename it announces just before each move until the test awaits
/// again; meanwhile the writer moves the file, and the test copies the work directory as a kill
/// would leave it. The journal is written only when it must be, so it holds no more than it is
/// owed. The job may carry on past a move before the test holds it, so it is caught at each of
/// eight files.
#[tokio::test]
async fn a_process_killed_just_after_a_file_moved_fetches_none_of_it_again() {
    let names: Vec<String> = (0..8).map(|file| format!("f{file}.bin")).collect();
    let sizes: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 200_000)).collect();
    let rig = Rig::start(files_source(&sizes, 100_000), Faults::default(), false, 1).await;
    let mut config = engine_config(&rig.server, false, rig.scratch.work(), 1);
    config.tuning.journal_flush_interval = Duration::from_secs(3600);
    config.tuning.journal_flush_records = 100_000;
    let engine = Engine::new(config).unwrap();
    let mut nzb = String::from_utf8(rig.nzb()).unwrap();
    for name in &names {
        nzb = nzb.replace(
            &format!("&quot;{name}&quot;"),
            &format!("&quot;posted-{name}&quot;"),
        );
    }
    let options = rig.options(fusenet::PostProcess::DownloadOnly);
    let handle = engine
        .submit(nzb.clone().into_bytes(), options.clone())
        .await
        .unwrap();
    let work = work_dir_of(&rig, handle.id());
    let mut events = handle.events();
    let mut kills = Vec::new();
    while let Some(event) = patiently(events.recv()).await {
        let JobEvent::FileRenamed { file, to, .. } = event else {
            continue;
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while work.join(format!("partial/file-{file}")).exists()
            || !work.join("files").join(&to).exists()
        {
            assert!(std::time::Instant::now() < deadline, "{to} never moved");
            std::thread::sleep(Duration::from_millis(1));
        }
        // Other writers may still be moving files while the copy runs, so only a file that had
        // left partial/ before the copy began is sure to be in it as a kill would leave it.
        let moved = (0..names.len())
            .filter(|index| {
                !work.join(format!("partial/file-{index}")).exists()
                    && work.join("files").join(&names[*index]).exists()
            })
            .collect();
        let copy = rig.scratch.root.join(format!("killed-{file}"));
        copy_dir(&work, &copy);
        kills.push(Killed { work: copy, moved });
    }
    patiently(handle.wait()).await.unwrap();
    assert_eq!(kills.len(), names.len());

    for killed in kills {
        std::fs::remove_dir_all(rig.scratch.out().join("job")).unwrap();
        std::fs::rename(&killed.work, &work).unwrap();
        let before = rig.server.stats();
        let handle = engine
            .submit(nzb.clone().into_bytes(), options.clone())
            .await
            .unwrap();
        patiently(handle.wait()).await.unwrap();
        for (file, name) in names.iter().enumerate() {
            assert_eq!(
                sha256_file(&rig.output(name)),
                rig.source.expected_sha256(file).unwrap(),
                "{name}"
            );
        }
        let fetched = fetched_since(&rig, &before);
        for file in killed.moved {
            let again: Vec<_> = rig
                .ids_of(file)
                .into_iter()
                .filter(|id| fetched.contains(id))
                .collect();
            assert!(
                again.is_empty(),
                "{} was in files/ when the process died, and the rerun fetched {again:?}",
                names[file]
            );
        }
    }
}

#[tokio::test]
async fn a_journal_cut_in_the_middle_of_a_record_resumes_from_the_records_before_it() {
    let (rig, lost) = rig_with_a_hole().await;
    let (resumed, fetched) = rerun_after(&rig, &lost, |work| {
        let path = work.join("journal");
        let journal = std::fs::read(&path).unwrap();
        let (last, _) = *records(&journal).last().unwrap();
        std::fs::write(&path, &journal[..last + 5]).unwrap();
    })
    .await;
    assert!(resumed <= 6);
    assert!(fetched.contains(&lost));
}

#[tokio::test]
async fn a_flipped_byte_in_the_last_record_discards_that_record_and_nothing_else() {
    let (rig, lost) = rig_with_a_hole().await;
    let (resumed, _) = rerun_after(&rig, &lost, |work| {
        let path = work.join("journal");
        let mut journal = std::fs::read(&path).unwrap();
        let last = journal.len() - 1;
        journal[last] ^= 0x40;
        std::fs::write(&path, journal).unwrap();
    })
    .await;
    assert!(resumed >= 1, "the records before it are believed");
}

#[tokio::test]
async fn a_lost_journal_starts_the_job_over_and_still_ends_with_the_right_bytes() {
    let (rig, lost) = rig_with_a_hole().await;
    let (resumed, fetched) = rerun_after(&rig, &lost, |work| {
        std::fs::remove_file(work.join("journal")).unwrap();
    })
    .await;
    assert_eq!(resumed, 0);
    assert_eq!(fetched.len(), 7, "every article is asked for again");
}

#[tokio::test]
async fn a_file_that_vanished_from_the_work_directory_is_fetched_again() {
    let (rig, lost) = rig_with_a_hole().await;
    let (resumed, fetched) = rerun_after(&rig, &lost, |work| {
        std::fs::remove_file(work.join("files/a.bin")).unwrap();
    })
    .await;
    assert_eq!(resumed, 2, "only b.bin's articles are still there");
    assert_eq!(fetched.len(), 5, "a.bin's four and the hole");
}

#[tokio::test]
async fn a_work_directory_holding_another_nzb_is_refused_and_left_alone() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    let id = interrupted_after(&rig, 300_000).await;
    let work = work_dir_of(&rig, id);
    std::fs::write(work.join("job.nzb"), b"something else").unwrap();
    let before = std::fs::read(work.join("partial/file-0")).unwrap();
    let engine = second_engine(&rig);
    let error = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, SubmitError::WorkDirMismatch { path, .. } if *path == work),
        "{error}"
    );
    assert_eq!(std::fs::read(work.join("partial/file-0")).unwrap(), before);
    assert_eq!(
        std::fs::read(work.join("job.nzb")).unwrap(),
        b"something else"
    );
}

#[tokio::test]
async fn a_journal_that_belongs_to_another_job_is_refused_and_left_alone() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    let id = interrupted_after(&rig, 300_000).await;
    let work = work_dir_of(&rig, id);
    let mut journal = std::fs::read(work.join("journal")).unwrap();
    journal[8 + 3] ^= 0xff;
    let header_length = u32::from_le_bytes(journal[..4].try_into().unwrap()) as usize;
    let payload_crc = fix_crc(&journal[8..8 + header_length]);
    journal[4..8].copy_from_slice(&payload_crc.to_le_bytes());
    std::fs::write(work.join("journal"), &journal).unwrap();
    let engine = second_engine(&rig);
    let error = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, SubmitError::WorkDirMismatch { path, .. } if *path == work),
        "{error}"
    );
    assert_eq!(std::fs::read(work.join("journal")).unwrap(), journal);
}

/// The CRC-32 of `payload`, so a test can alter a record and keep it whole.
fn fix_crc(payload: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in payload {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

#[tokio::test]
async fn a_job_that_is_running_cannot_be_started_again_from_another_engine() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let work = work_dir_of(&rig, handle.id());
    let other = second_engine(&rig);
    let error = other
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, SubmitError::WorkDirInUse { path } if *path == work),
        "{error}"
    );
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
    assert!(!work.exists());
}

#[tokio::test]
async fn cancelling_a_resumed_job_deletes_the_work_directory_it_took_over() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    let id = interrupted_after(&rig, 500_000).await;
    let work = work_dir_of(&rig, id);
    assert!(work.is_dir());
    let engine = second_engine(&rig);
    let handle = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("the resumed bytes", || {
        progress.borrow().bytes_done >= 500_000
    })
    .await;
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert!(!work.exists());
}

#[tokio::test]
async fn pausing_writes_the_journal_so_a_kill_while_paused_loses_nothing() {
    let rig = Rig::start(big(), slow(), false, 2).await;
    let mut config = engine_config(&rig.server, false, rig.scratch.work(), 2);
    config.tuning.journal_flush_interval = Duration::from_secs(3600);
    config.tuning.journal_flush_records = 100_000;
    let engine = Engine::new(config).unwrap();
    let handle = engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    let work = work_dir_of(&rig, handle.id());
    let progress = handle.progress();
    until("some bytes", || progress.borrow().bytes_done >= 400_000).await;
    let done_records = || {
        let journal = std::fs::read(work.join("journal")).unwrap();
        records(&journal)
            .iter()
            .filter(|(_, tag)| *tag == 2)
            .count()
    };
    assert_eq!(
        done_records(),
        0,
        "nothing is written before it is asked for"
    );
    handle.pause().await;
    let written = progress.borrow().segments_done as usize;
    assert!(written >= 8);
    until("the journal to hold what was written", || {
        done_records() >= written
    })
    .await;
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
}

/// A directory in the job's work directory that the job cannot delete, so the removal at the
/// end of a publish stops after the results are in place, as a kill in that moment would.
/// Returns where it ends up once the job condemns its directory.
#[cfg(unix)]
fn undeletable(rig: &Rig) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let root = work_dir_of(rig, fusenet::JobId::from_nzb_bytes(&rig.nzb()));
    let stuck = root.join("stuck");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(stuck.join("pinned"), b"x").unwrap();
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o555)).unwrap();
    root.with_extension("removing").join("stuck")
}

#[cfg(unix)]
fn deletable(stuck: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(stuck, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_job_whose_run_died_while_deleting_its_work_directory_completes_on_the_next_run() {
    let rig = Rig::plain(files_source(
        &[("a.bin", 250_000), ("b.bin", 1_000)],
        100_000,
    ))
    .await;
    let stuck = undeletable(&rig);
    let first = rig.run(fusenet::PostProcess::Repair).await.unwrap();
    assert!(!first.finished_earlier);
    assert!(
        stuck.parent().unwrap().join("published").is_file(),
        "the record outlives what could not be deleted"
    );
    deletable(&stuck);
    let before = rig.server.stats();

    let (second, events) = rig.run_observed(fusenet::PostProcess::Repair).await;
    let second = second.unwrap();
    assert!(second.finished_earlier);
    assert_eq!(second.files, first.files);
    assert_eq!(second.output_dir, first.output_dir);
    assert_eq!(
        events,
        [JobEvent::StateChanged {
            from: fusenet::JobState::Queued,
            to: fusenet::JobState::Completed
        }]
    );
    assert!(fetched_since(&rig, &before).is_empty());
    assert!(
        stuck.parent().unwrap().join("published").is_file(),
        "finding the job finished does not consume its record"
    );
    rig.engine
        .acknowledge(fusenet::JobId::from_nzb_bytes(&rig.nzb()))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_dir(rig.scratch.work()).unwrap().count(),
        0,
        "what the dead run left is gone once the caller acknowledges the job"
    );
    for (file, name) in [(0, "a.bin"), (1, "b.bin")] {
        assert_eq!(
            sha256_file(&rig.output(name)),
            rig.source.expected_sha256(file).unwrap()
        );
    }
}

fn condemned_dir_of(rig: &Rig, id: fusenet::JobId) -> PathBuf {
    work_dir_of(rig, id).with_extension("removing")
}

fn finished_event() -> [JobEvent; 1] {
    [JobEvent::StateChanged {
        from: fusenet::JobState::Queued,
        to: fusenet::JobState::Completed,
    }]
}

/// A caller that crashes between `wait` and committing the result must find the job finished
/// when it submits again, however many times it does, and in any process. Only its
/// acknowledgement ends that.
#[tokio::test]
async fn a_finished_job_is_found_finished_by_every_submit_until_the_caller_acknowledges_it() {
    let rig = Rig::plain(files_source(
        &[("a.bin", 250_000), ("b.bin", 1_000)],
        100_000,
    ))
    .await;
    let id = fusenet::JobId::from_nzb_bytes(&rig.nzb());
    let first = rig.run(fusenet::PostProcess::Repair).await.unwrap();
    assert!(!first.finished_earlier);
    assert!(!work_dir_of(&rig, id).exists());
    let record = condemned_dir_of(&rig, id).join("published");
    assert!(
        record.is_file(),
        "the job leaves its record when it completes"
    );
    let before = rig.server.stats();

    let (second, events) = rig.run_observed(fusenet::PostProcess::Repair).await;
    let second = second.unwrap();
    assert!(second.finished_earlier);
    assert_eq!(second.files, first.files);
    assert_eq!(second.output_dir, first.output_dir);
    assert_eq!(events, finished_event());
    assert!(record.is_file(), "a submit does not consume the record");

    let fresh_process = second_engine(&rig);
    let handle = fresh_process
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::Repair))
        .await
        .unwrap();
    let third = patiently(handle.wait()).await.unwrap();
    assert!(
        third.finished_earlier,
        "the record is on disk, not in memory"
    );
    assert_eq!(third.files, first.files);
    assert!(fetched_since(&rig, &before).is_empty());

    fresh_process.acknowledge(id).await.unwrap();
    assert_eq!(std::fs::read_dir(rig.scratch.work()).unwrap().count(), 0);
    rig.engine.acknowledge(id).await.unwrap();
    rig.engine
        .acknowledge(fusenet::JobId::from_nzb_bytes(b"a job that never ran"))
        .await
        .unwrap();
    let refused = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::Repair))
        .await;
    assert!(
        matches!(refused, Err(SubmitError::OutputExists { .. })),
        "{refused:?}"
    );
    for (file, name) in [(0, "a.bin"), (1, "b.bin")] {
        assert_eq!(
            sha256_file(&rig.output(name)),
            rig.source.expected_sha256(file).unwrap()
        );
    }
}

/// A job has one record. The run that leaves a new one in place of an old one is a run for
/// another output directory, and a record that stayed behind would make its own rerun find
/// nothing.
#[tokio::test]
async fn a_job_run_again_for_another_output_directory_leaves_a_record_of_its_own() {
    let rig = Rig::plain(files_source(
        &[("a.bin", 250_000), ("b.bin", 1_000)],
        100_000,
    ))
    .await;
    let id = fusenet::JobId::from_nzb_bytes(&rig.nzb());
    let elsewhere = || fusenet::JobOptions {
        name: Some("elsewhere".into()),
        ..rig.options(fusenet::PostProcess::Repair)
    };
    let first = rig.run(fusenet::PostProcess::Repair).await.unwrap();
    assert!(!first.finished_earlier);
    let before = rig.server.stats();

    let second = rig
        .engine
        .submit(rig.nzb(), elsewhere())
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert!(
        !second.finished_earlier,
        "the record names another output directory"
    );
    assert_eq!(second.output_dir, rig.scratch.out().join("elsewhere"));
    assert!(!fetched_since(&rig, &before).is_empty());
    assert!(!work_dir_of(&rig, id).exists());

    let third = rig
        .engine
        .submit(rig.nzb(), elsewhere())
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert!(third.finished_earlier, "the second run's record is there");
    assert_eq!(third.files, second.files);
    rig.engine.acknowledge(id).await.unwrap();
    assert_eq!(std::fs::read_dir(rig.scratch.work()).unwrap().count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn an_output_that_changed_after_the_job_finished_is_not_taken_for_its_own() {
    let rig = Rig::plain(files_source(
        &[("a.bin", 250_000), ("b.bin", 1_000)],
        100_000,
    ))
    .await;
    let stuck = undeletable(&rig);
    rig.run(fusenet::PostProcess::Repair).await.unwrap();
    deletable(&stuck);
    std::fs::write(rig.output("b.bin"), b"edited by the user").unwrap();
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::Repair))
        .await;
    assert!(
        matches!(handle, Err(SubmitError::OutputExists { .. })),
        "{handle:?}"
    );
    assert_eq!(
        std::fs::read(rig.output("b.bin")).unwrap(),
        b"edited by the user"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_download_that_was_missing_segments_is_never_taken_for_a_finished_job() {
    let source = files_source(&[("a.bin", 250_000)], 100_000);
    let lost = source.message_id(0, 2);
    let rig = Rig::start(
        source,
        Faults {
            missing: [lost].into(),
            ..Faults::default()
        },
        false,
        2,
    )
    .await;
    let stuck = undeletable(&rig);
    let first = rig.run(fusenet::PostProcess::DownloadOnly).await.unwrap();
    assert_eq!(first.missing.len(), 1);
    assert!(!stuck.parent().unwrap().join("published").exists());
    deletable(&stuck);
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await;
    assert!(
        matches!(handle, Err(SubmitError::OutputExists { .. })),
        "{handle:?}"
    );
}
