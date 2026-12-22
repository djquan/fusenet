//! HP1's "From M4" column against a real engine, a real store and a real NNTP server: the user's
//! pause of the active job suspends it and frees the slot, a higher priority takes the slot after
//! the timing rule, a `Force` job runs under the global pause, and nothing past a job's first
//! download pass is ever suspended. The pure rule is `dispatch_rule.rs`; the same rows through the
//! running binary are `fusenet-cli/tests/serve_suspend.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use dispatch_kit::*;
use fusenet_server::dispatch::{Files, Timing};
use fusenet_server::domain::dispatch::Preemption;
use fusenet_server::domain::{LiveStage, NzoId, Outcome, Phase, Priority, Timestamp};
use fusenet_testserver::{ArticleSource, Faults};

/// The articles a connection has in flight: the rig's server has 4 connections of depth 1. A job
/// that is suspended and resumed fetches again at most these.
const IN_FLIGHT: u64 = 4;

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(20_000),
        ..Faults::default()
    }
}

/// A rig whose server is slow enough to stop a job in the middle of its download: 20 kB/s on each
/// of four connections, so a 600 kB file of thirty articles takes about 7 s.
async fn slow_rig(files: &[(&'static str, usize)]) -> Rig {
    slow_rig_with(Timing::quick(), files).await
}

async fn slow_rig_with(timing: Timing, files: &[(&'static str, usize)]) -> Rig {
    Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        timing,
        ..Setup::new(files)
    })
    .await
}

fn stage_of(rig: &Rig, id: &NzoId) -> Option<LiveStage> {
    rig.dispatcher.board().view().job(id).map(|job| job.stage)
}

fn done_of(rig: &Rig, id: &NzoId) -> u64 {
    rig.dispatcher
        .board()
        .view()
        .job(id)
        .map_or(0, |job| job.bytes_done)
}

/// The speed the engine has measured for `id`'s job, which the takeover rule reads.
fn speed_of(rig: &Rig, id: &NzoId) -> u64 {
    rig.dispatcher
        .board()
        .view()
        .job(id)
        .map_or(0, |job| job.bytes_per_sec)
}

/// The order the server was asked for the files in, each file once for each run of its articles.
fn file_order(rig: &Rig) -> Vec<usize> {
    let mut order: Vec<usize> = rig
        .server
        .stats()
        .body_order
        .iter()
        .map(|id| id.split('.').next().unwrap().parse().unwrap())
        .collect();
    order.dedup();
    order
}

async fn nothing_was_written_against_the_job(rig: &Rig) {
    let history = rig.store.history(Default::default()).await.unwrap();
    let failed: Vec<_> = history
        .jobs
        .iter()
        .filter(|row| !matches!(row.phase, Phase::Finished(Outcome::Completed { .. })))
        .collect();
    assert!(failed.is_empty(), "a suspend is no failure: {failed:?}");
    assert!(
        rig.store.recent_warnings(10).await.unwrap().is_empty(),
        "and no warning"
    );
}

// ---------------------------------------------------------------------------------------------
// The user pauses the active job

#[tokio::test]
async fn pausing_the_active_job_in_its_first_pass_suspends_it_the_next_job_runs_and_a_resume_goes_on()
 {
    let rig = slow_rig(&[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let big = rig.add(1, 0).await;
    let small = rig.add(2, 1).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let seen = done_of(&rig, &big);

    rig.dispatcher.pause_job(&big).await.unwrap();
    let row = rig.row(&big).await;
    assert!(
        is_waiting(&row) && row.paused,
        "the answer says it is committed: {row:?}"
    );
    assert!(
        row.bytes_done >= seen && row.bytes_done > 0 && row.bytes_done < row.bytes_total,
        "the bytes the engine had written are kept: {} of {}, {seen} seen",
        row.bytes_done,
        row.bytes_total
    );
    assert_eq!(row.strikes, 0);
    assert_eq!(stage_of(&rig, &big), None, "the engine has no job for it");
    assert!(
        rig.work_dir_of(&big).await.is_dir(),
        "its work is kept for the resume"
    );

    rig.completed(&small).await;
    rig.assert_delivered(2, 1);
    let asked = rig.bodies_of(0);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(rig.bodies_of(0), asked, "a suspended job fetches nothing");
    let row = rig.row(&big).await;
    assert!(is_waiting(&row) && row.paused, "{row:?}");
    nothing_was_written_against_the_job(&rig).await;

    rig.dispatcher.resume_job(&big).await.unwrap();
    rig.completed(&big).await;
    rig.assert_delivered(1, 0);
    let articles = 30;
    assert!(
        rig.bodies_of(0) <= articles + IN_FLIGHT,
        "{} asked for {articles} articles, so at most {IN_FLIGHT} were fetched again",
        rig.bodies_of(0)
    );
    assert_eq!(
        file_order(&rig),
        [0, 1, 0],
        "the big job, then the small one in its place, then the rest of the big one"
    );
    assert!(rig.work_dirs().is_empty());
    nothing_was_written_against_the_job(&rig).await;
}

#[tokio::test]
async fn a_suspended_job_survives_a_graceful_restart_waiting_and_paused_and_goes_on_when_resumed() {
    let rig = slow_rig(&[("big.bin", 600_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the job downloads", async || done_of(&rig, &big) > 0)
        .await;
    rig.dispatcher.pause_job(&big).await.unwrap();
    let before = rig.row(&big).await;
    assert!(is_waiting(&before) && before.paused);
    let kept = before.bytes_done;
    assert!(kept > 0);

    let rig = Rig::reopen(rig.stop().await).await;
    let after = rig.row(&big).await;
    assert_eq!(after, before, "a restart changes nothing about it");
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        rig.server.stats().total_bodies(),
        0,
        "nothing is fetched for a job its user paused"
    );
    rig.dispatcher.resume_job(&big).await.unwrap();
    rig.completed(&big).await;
    rig.assert_delivered(1, 0);
    let left = 30 - kept / 20_000;
    assert!(
        rig.bodies_of(0) <= left + IN_FLIGHT,
        "{} for the {left} articles it still needed",
        rig.bodies_of(0)
    );
}

#[tokio::test]
async fn a_suspended_job_is_deleted_with_its_work_dir_by_del_files_and_kept_as_an_orphan_without() {
    let rig = slow_rig(&[("one.bin", 600_000), ("two.bin", 600_000)]).await;
    let one = rig.add(1, 0).await;
    let two = rig.add(2, 1).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &one) > 0)
        .await;
    rig.dispatcher.pause_job(&one).await.unwrap();
    rig.eventually("the second job takes the slot", async || {
        done_of(&rig, &two) > 0
    })
    .await;
    rig.dispatcher.pause_job(&two).await.unwrap();
    let (work_one, work_two) = (rig.work_dir_of(&one).await, rig.work_dir_of(&two).await);
    assert!(work_one.is_dir() && work_two.is_dir());

    let removed = rig
        .dispatcher
        .delete_queued(vec![one.clone()], Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.store.job(&one).await.unwrap().is_none());
    assert!(!work_one.exists(), "del_files removes what the job kept");
    let removed = rig
        .dispatcher
        .delete_queued(vec![two.clone()], Files::Keep)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(work_two.is_dir(), "without it the files stay");
    assert_eq!(rig.dispatcher.orphans().await.unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------------
// A higher priority takes the slot

#[tokio::test]
async fn a_higher_priority_takes_the_slot_from_the_job_that_downloads_and_the_first_goes_on_after_it()
 {
    let rig = slow_rig(&[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let small = rig
        .add_with(2, 1, |job| job.priority = Priority::High)
        .await;

    let row = rig.until(&big, "waiting again", is_waiting).await;
    assert!(
        !row.paused && row.bytes_done > 0,
        "it is queued, not paused, with what it fetched: {row:?}"
    );
    rig.completed(&small).await;
    rig.completed(&big).await;
    rig.assert_delivered(1, 0);
    rig.assert_delivered(2, 1);
    assert_eq!(file_order(&rig), [0, 1, 0]);
    assert!(
        rig.bodies_of(0) <= 30 + IN_FLIGHT,
        "{} for 30 articles",
        rig.bodies_of(0)
    );
    nothing_was_written_against_the_job(&rig).await;
}

#[tokio::test]
async fn a_job_has_the_slot_for_the_time_the_rule_names_before_a_higher_priority_takes_it() {
    let timing = Timing {
        preemption: Preemption {
            after: Duration::from_secs(2),
            unless_left: Duration::ZERO,
            recheck: Duration::from_millis(100),
        },
        ..Timing::quick()
    };
    let rig = slow_rig_with(timing, &[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let added = std::time::Instant::now();
    let big = rig.add(1, 0).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let small = rig
        .add_with(2, 1, |job| job.priority = Priority::High)
        .await;
    rig.until(&big, "stopped for the high job", is_waiting)
        .await;
    // timing: the run starts after `added` and has the slot for 2 s; load only makes it later.
    assert!(
        added.elapsed() >= Duration::from_secs(2),
        "stopped {:?} after it was added, before its time was up",
        added.elapsed()
    );
    rig.completed(&small).await;
    rig.completed(&big).await;
    assert_eq!(
        file_order(&rig),
        [0, 1, 0],
        "taken once the time was up, with no other event to wake the dispatcher"
    );
}

#[tokio::test]
async fn a_job_with_little_left_to_fetch_keeps_the_slot_against_a_higher_priority() {
    let timing = Timing {
        preemption: Preemption {
            after: Duration::ZERO,
            unless_left: Duration::from_secs(3_600),
            recheck: Duration::from_millis(100),
        },
        ..Timing::quick()
    };
    let rig = slow_rig_with(timing, &[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let big = rig.add(1, 0).await;
    // The rule reads the time left from the job's speed, which the engine measures once the job
    // has fetched for two seconds; with no speed it takes the slot.
    rig.eventually("the first job has a speed", async || {
        speed_of(&rig, &big) > 0
    })
    .await;
    let small = rig
        .add_with(2, 1, |job| job.priority = Priority::High)
        .await;
    rig.completed(&big).await;
    rig.completed(&small).await;
    assert_eq!(file_order(&rig), [0, 1], "the job was left to finish");
    assert_eq!(rig.bodies_of(0), 30, "and no article was fetched twice");
}

#[tokio::test]
async fn an_equal_priority_added_behind_the_active_job_waits_for_it() {
    let rig = slow_rig(&[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let small = rig.add(2, 1).await;
    rig.completed(&big).await;
    rig.completed(&small).await;
    assert_eq!(file_order(&rig), [0, 1]);
    assert_eq!(rig.bodies_of(0), 30);
}

// ---------------------------------------------------------------------------------------------
// A Force job and the global pause

#[tokio::test]
async fn a_force_job_added_under_the_global_pause_takes_the_slot_and_the_rest_waits_for_the_resume()
{
    let rig = slow_rig(&[
        ("big.bin", 600_000),
        ("mid.bin", 40_000),
        ("force.bin", 40_000),
    ])
    .await;
    let big = rig.add(1, 0).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &big) > 0)
        .await;
    rig.dispatcher.pause_all(None).await.unwrap();
    rig.eventually("it is paused in place", async || {
        stage_of(&rig, &big) == Some(LiveStage::PausedInPlace)
    })
    .await;
    let mid = rig.add(2, 1).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        rig.bodies_of(1),
        0,
        "a job that is not Force waits for the resume"
    );
    assert!(is_active(&rig.row(&big).await));

    let force = rig
        .add_with(3, 2, |job| job.priority = Priority::Force)
        .await;
    rig.completed(&force).await;
    rig.assert_delivered(3, 2);
    assert!(
        rig.store.pause_state().await.unwrap().is_paused(),
        "it ran under the pause"
    );
    let row = rig.row(&big).await;
    assert!(
        is_waiting(&row) && !row.paused && row.bytes_done > 0,
        "the Force job suspended it: {row:?}"
    );
    assert!(is_waiting(&rig.row(&mid).await));
    let (frozen, other) = (rig.bodies_of(0), rig.bodies_of(1));
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(
        (rig.bodies_of(0), rig.bodies_of(1)),
        (frozen, other),
        "after the Force job the pause holds the rest"
    );

    rig.dispatcher.resume_all().await.unwrap();
    rig.completed(&big).await;
    rig.completed(&mid).await;
    rig.assert_delivered(1, 0);
    rig.assert_delivered(2, 1);
    assert_eq!(file_order(&rig), [0, 2, 0, 1]);
    assert!(rig.bodies_of(0) <= 30 + IN_FLIGHT);
    nothing_was_written_against_the_job(&rig).await;
}

/// Two releases of one post have the same NZB, so the engine's job for the first is the second's
/// too. Set to `Force` while the first is paused part way, the second takes the slot, goes on from
/// what the first fetched, and leaves the first to the resume.
#[tokio::test]
async fn a_release_with_the_nzb_of_the_paused_job_starts_when_it_is_forced() {
    let rig = Rig::with(Setup {
        tuning: patient(),
        part_size: 20_000,
        ..Setup::new(&[("big.bin", 600_000)])
    })
    .await;
    let held: HashSet<String> = (11..=30).map(|n| rig.source.message_id(0, n)).collect();
    rig.server.set_faults(Faults {
        hold: held.clone(),
        ..Faults::default()
    });
    let first = rig.add(1, 0).await;
    rig.eventually("ten articles are written", async || {
        done_of(&rig, &first) == 200_000
    })
    .await;
    let hour = Timestamp::from_secs(Timestamp::now().secs() + 3_600);
    rig.dispatcher.pause_all(Some(hour)).await.unwrap();
    let forced = rig.add(2, 0).await;
    assert!(is_active(&rig.row(&first).await) && is_waiting(&rig.row(&forced).await));

    rig.store
        .set_priority(&forced, Priority::Force)
        .await
        .unwrap();
    rig.dispatcher.wake();
    rig.until(&forced, "started", is_active).await;
    let row = rig.row(&first).await;
    assert!(
        is_waiting(&row) && !row.paused && row.bytes_done == 200_000,
        "the Force job suspended it: {row:?}"
    );
    rig.server.set_faults(Faults::default());
    rig.completed(&forced).await;
    rig.assert_delivered(2, 0);
    for part in 1..=10 {
        assert_eq!(
            rig.server
                .stats()
                .body_count(&rig.source.message_id(0, part)),
            1,
            "part {part} was fetched by the first job and kept for the second"
        );
    }
    assert!(is_waiting(&rig.row(&first).await), "the pause holds it");

    rig.dispatcher.resume_all().await.unwrap();
    rig.completed(&first).await;
    rig.assert_delivered(1, 0);
    nothing_was_written_against_the_job(&rig).await;
}

#[tokio::test]
async fn a_force_job_that_has_the_slot_when_the_queue_pauses_keeps_downloading_and_finishes() {
    let rig = slow_rig(&[("big.bin", 600_000)]).await;
    let force = rig
        .add_with(1, 0, |job| job.priority = Priority::Force)
        .await;
    rig.eventually("the job downloads", async || done_of(&rig, &force) > 0)
        .await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let before = rig.server.stats().bodies_read;
    rig.eventually(
        "articles asked for under the pause, past those in flight",
        async || rig.server.stats().bodies_read > before + IN_FLIGHT,
    )
    .await;
    assert_ne!(
        stage_of(&rig, &force),
        Some(LiveStage::PausedInPlace),
        "a Force job is not paused in place"
    );
    rig.completed(&force).await;
    assert!(rig.store.pause_state().await.unwrap().is_paused());
}

// ---------------------------------------------------------------------------------------------
// Nothing past the first pass is suspended

/// The fixture `dod2-repair` (three files and a PAR2 set), with six of the 15 articles of
/// `alpha.bin` missing, so that its repair fetches recovery volumes after its first pass, and a
/// file the post does not hold, which another job can be. The server holds every article of the
/// recovery volumes, so the job stays in its recovery fetch until the test calls
/// [`end_recovery_fetch`] (the engine waits 30 s for a reply, not the 400 ms of its quick tuning).
fn repair_rig_setup(timing: Timing) -> Setup {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/e2e/dod2-repair");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "expected.sha256")
        .collect();
    names.sort();
    let mut files: Vec<(String, Vec<u8>)> = names
        .iter()
        .map(|name| (name.clone(), std::fs::read(dir.join(name)).unwrap()))
        .collect();
    files.push(("extra.bin".into(), noise(9, 40_000)));
    let source = ArticleSource::Files {
        files,
        part_size: 10_000,
    };
    // The recovery volumes are held for as long as a test needs: with the quick tuning's 4 s stall
    // limit, a job starved of bytes for that long failed out of its recovery fetch.
    let tuning = patient();
    Setup {
        faults: Faults {
            hold: recovery_articles(&source),
            ..repair_faults(&source)
        },
        tuning,
        timing,
        source: Some(source),
        ..Setup::new(&[])
    }
}

/// Six of the 15 articles of `alpha.bin` are missing.
fn repair_faults(source: &ArticleSource) -> Faults {
    Faults {
        missing: [2, 4, 6, 8, 10, 12]
            .map(|part| source.message_id(0, part))
            .into(),
        ..Faults::default()
    }
}

/// Every article of the post's recovery volumes.
fn recovery_articles(source: &ArticleSource) -> HashSet<String> {
    (0..source.file_count())
        .filter(|&file| source.file_name(file).unwrap().contains(".vol"))
        .flat_map(|file| {
            (1..=source.part_count(file).unwrap()).map(move |part| source.message_id(file, part))
        })
        .collect()
}

/// Lifts the server's hold on the recovery volumes, so the job's recovery fetch can end.
fn end_recovery_fetch(rig: &Rig) {
    rig.server.set_faults(repair_faults(&rig.source));
}

/// The NZB of the post alone: every file of the source but the extra one.
fn post_nzb(source: &ArticleSource) -> Vec<u8> {
    let text = source.nzb("news.test");
    let start = text.find(" <file ").unwrap();
    let end = text.rfind("</nzb>").unwrap();
    let blocks: Vec<&str> = text[start..end].split_inclusive(" </file>\n").collect();
    let kept = blocks.len() - 1;
    format!(
        "{}{}{}",
        &text[..start],
        blocks[..kept].concat(),
        &text[end..]
    )
    .into_bytes()
}

/// The order the server was asked in, as whether each request was for the extra file.
fn extra_order(rig: &Rig) -> Vec<bool> {
    let extra = rig.source.file_count() - 1;
    let mut order: Vec<bool> = rig
        .server
        .stats()
        .body_order
        .iter()
        .map(|id| id.starts_with(&format!("{extra}.")))
        .collect();
    order.dedup();
    order
}

fn assert_repaired(rig: &Rig, n: u32) {
    for file in 0..3 {
        let name = rig.source.file_name(file).unwrap();
        let bytes = std::fs::read(rig.folder(n).join(name)).unwrap();
        assert_eq!(
            sha256(&bytes),
            rig.source.expected_sha256(file).unwrap(),
            "{name}"
        );
    }
}

async fn in_recovery_fetch(rig: &Rig, id: &NzoId) {
    rig.eventually("the job fetches recovery volumes", async || {
        stage_of(rig, id) == Some(LiveStage::Fetching)
    })
    .await;
}

#[tokio::test]
async fn a_pause_of_a_job_past_its_first_pass_is_only_committed_and_the_job_finishes_by_itself() {
    let rig = Rig::with(repair_rig_setup(Timing::quick())).await;
    let id = rig.add_nzb(1, post_nzb(&rig.source), |_| {}).await;
    in_recovery_fetch(&rig, &id).await;

    rig.dispatcher.pause_job(&id).await.unwrap();
    let row = rig.row(&id).await;
    assert!(
        is_active(&row) && row.paused,
        "paused, and still the active job: {row:?}"
    );
    end_recovery_fetch(&rig);
    rig.completed(&id).await;
    assert_repaired(&rig, 1);
    assert_eq!(
        (1..=15)
            .map(|part| rig
                .server
                .stats()
                .body_count(&rig.source.message_id(0, part)))
            .max(),
        Some(1),
        "none was asked for twice: the job was never stopped"
    );
    nothing_was_written_against_the_job(&rig).await;
}

#[tokio::test]
async fn a_higher_priority_does_not_take_the_slot_from_a_job_past_its_first_pass() {
    let rig = Rig::with(repair_rig_setup(Timing::quick())).await;
    let id = rig.add_nzb(1, post_nzb(&rig.source), |_| {}).await;
    in_recovery_fetch(&rig, &id).await;
    let extra = rig.source.file_count() - 1;
    let high = rig
        .add_nzb(2, nzb_of(&rig.source, extra), |job| {
            job.priority = Priority::High;
        })
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        is_active(&rig.row(&id).await),
        "it is in a recovery fetch, which a suspend would throw away"
    );
    end_recovery_fetch(&rig);
    rig.completed(&id).await;
    rig.completed(&high).await;
    assert_repaired(&rig, 1);
    assert_eq!(
        extra_order(&rig),
        [false, true],
        "the repair finished before the high job began"
    );
}

/// The global pause pauses the active jobs in place, but a recovery fetch is post-processing,
/// which no pause holds: it goes on, and a `Force` job added under the pause is submitted beside
/// it and waits for the slot it borrows, without suspending it.
#[tokio::test]
async fn under_the_global_pause_a_recovery_fetch_goes_on_and_a_force_job_waits_for_it() {
    let rig = Rig::with(repair_rig_setup(Timing::quick())).await;
    let id = rig.add_nzb(1, post_nzb(&rig.source), |_| {}).await;
    in_recovery_fetch(&rig, &id).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let extra = rig.source.file_count() - 1;
    let force = rig
        .add_nzb(2, nzb_of(&rig.source, extra), |job| {
            job.priority = Priority::Force;
        })
        .await;
    rig.eventually("the Force job is with the engine", async || {
        rig.dispatcher.board().view().job(&force).is_some()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        stage_of(&rig, &id),
        Some(LiveStage::Fetching),
        "the pause does not hold the recovery fetch"
    );
    assert!(
        is_active(&rig.row(&id).await),
        "it keeps the slot in its recovery fetch"
    );
    assert_eq!(
        rig.server
            .stats()
            .body_order
            .iter()
            .filter(|id| id.starts_with(&format!("{extra}.")))
            .count(),
        0,
        "the Force job waits behind it"
    );
    end_recovery_fetch(&rig);
    rig.completed(&id).await;
    rig.completed(&force).await;
    assert_repaired(&rig, 1);
    assert_eq!(extra_order(&rig), [false, true]);
}
