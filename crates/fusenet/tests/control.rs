//! Pausing, cancelling, queueing, shutting down and failing: what a caller can do to a job
//! and what a broken server does to it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

use fusenet::fuzzing::{Hold, Point};
use fusenet::{
    Config, ConfigError, Credentials, Engine, FileKind, FileStage, FileStatus, JobControl,
    JobError, JobEvent, JobState, JobWarning, MissingReason, PostProcess, ServerConfig,
    ServerFailure, ServerId, SubmitError, Suspension, TlsMode, Tuning,
};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};
use support::*;

/// Bytes per second each connection of the slow server gets.
const SLOW: u64 = 600_000;

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(SLOW),
        ..Faults::default()
    }
}

fn big_source() -> ArticleSource {
    files_source(&[("a.bin", 3_000_000)], 100_000)
}

/// The server holds `big_source`'s last article, so its job cannot end until the test lifts
/// the hold with `set_faults`.
fn held_last() -> Faults {
    Faults {
        hold: [big_source().message_id(0, 30)].into(),
        ..Faults::default()
    }
}

/// A rig for `big_source` whose server holds its last article, under timings that never give
/// up on a held one.
async fn held_rig() -> Rig {
    Rig::start_tuned(big_source(), held_last(), false, 2, holding()).await
}

/// Whether every article the server was asked for has been answered and written, apart from
/// the ones it holds.
fn landed(
    server: &TestServer,
    progress: &tokio::sync::watch::Receiver<fusenet::Progress>,
    held: &[String],
) -> bool {
    let stats = server.stats();
    let holding: u64 = held.iter().map(|id| stats.body_count(id)).sum();
    stats.bodies_read - stats.bodies_finished == holding
        && u64::from(progress.borrow().segments_done) == stats.bodies_finished
}

#[tokio::test]
async fn cancel_stops_the_job_and_deletes_its_work_directory() {
    let rig = held_rig().await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let events = handle.events();
    let progress = handle.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;
    assert!(work.is_dir());
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    let events = drain(events).await;
    assert_eq!(
        states(&events),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Cancelled)
        ]
    );
    assert_eq!(progress.borrow().state, JobState::Cancelled);
    assert!(!work.exists());
    assert!(!rig.scratch.out().join("job").exists());
}

#[tokio::test]
async fn a_cancelled_job_leaves_the_engine_able_to_run_the_same_nzb_again() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
    rig.server.set_faults(Faults::default());
    let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    assert!(report.missing.is_empty());
}

#[tokio::test]
async fn pause_stops_new_articles_and_resume_finishes_the_download() {
    let rig = held_rig().await;
    let held = [rig.source.message_id(0, 30)];
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let events = handle.events();
    let progress = handle.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;
    handle.pause().await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    // Fetches under way finish; then nothing moves.
    until("the fetches under way to land", || {
        landed(&rig.server, &progress, &held)
    })
    .await;
    let last = (
        progress.borrow().bytes_done,
        rig.server.stats().total_bodies(),
    );
    assert!(last.0 < 3_000_000, "the last article is held");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        (
            progress.borrow().bytes_done,
            rig.server.stats().total_bodies()
        ),
        last
    );
    assert_eq!(progress.borrow().state, JobState::Paused);
    handle.pause().await;
    assert_eq!(
        progress.borrow().state,
        JobState::Paused,
        "pausing twice is harmless"
    );
    rig.server.set_faults(Faults::default());
    handle.resume().await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    let events = drain(events).await;
    assert_eq!(
        states(&events),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Paused),
            (JobState::Paused, JobState::Downloading),
            (JobState::Downloading, JobState::Completed)
        ]
    );
}

/// A paused job whose articles have landed has nothing to say, so whoever watches it sleeps:
/// all it tells in ten minutes is that its connections hung up.
#[tokio::test]
async fn a_paused_job_that_has_come_to_rest_says_nothing_more() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let mut progress = handle.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;
    handle.pause().await;
    until("the fetches under way to land", || {
        landed(&rig.server, &progress, &[])
    })
    .await;
    tokio::time::pause();
    progress.borrow_and_update();
    let mut said = 0;
    for _ in 0..600 {
        tokio::time::advance(Duration::from_secs(1)).await;
        if progress.has_changed().unwrap() {
            progress.borrow_and_update();
            said += 1;
        }
    }
    tokio::time::resume();
    assert!(said <= 4, "{said} reports from a job at rest");
    rig.server.set_faults(Faults::default());
    handle.resume().await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
}

/// The time a job rests is no time it fetched in: resumed ten minutes later, its speed is the one
/// it had, not that of a few megabytes in ten minutes.
#[tokio::test]
async fn a_job_resumed_after_a_long_rest_reads_the_speed_it_had() {
    let source = files_source(&[("a.bin", 9_000_000)], 100_000);
    let rig = Rig::start(source, slow(), false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("a speed", || progress.borrow().bytes_per_sec > 0).await;
    let before = progress.borrow().bytes_per_sec;
    handle.pause().await;
    until("the fetches under way to land", || {
        landed(&rig.server, &progress, &[])
    })
    .await;
    tokio::time::pause();
    for _ in 0..600 {
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    tokio::time::resume();
    handle.resume().await;
    let resumed = progress.borrow().bytes_per_sec;
    assert!(
        resumed > before / 2,
        "{resumed} B/s, and {before} before the rest"
    );
    handle.cancel().await;
}

#[tokio::test]
async fn a_paused_job_can_be_cancelled() {
    let rig = held_rig().await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let events = handle.events();
    let progress = handle.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;
    handle.pause().await;
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert_eq!(
        states(&drain(events).await),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Paused),
            (JobState::Paused, JobState::Cancelled)
        ]
    );
}

#[tokio::test]
async fn resuming_a_job_that_is_not_paused_changes_nothing() {
    let rig = Rig::plain(files_source(&[("a.bin", 300_000)], 100_000)).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    handle.resume().await;
    patiently(handle.wait()).await.unwrap();
}

#[tokio::test]
async fn controlling_a_finished_job_returns_instead_of_hanging() {
    let rig = Rig::plain(files_source(&[("a.bin", 100_000)], 100_000)).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("completion", || {
        progress.borrow().state == JobState::Completed
    })
    .await;
    patiently(async {
        handle.pause().await;
        handle.resume().await;
        handle.cancel().await;
    })
    .await;
    patiently(handle.wait()).await.unwrap();
    assert!(
        rig.output("a.bin").is_file(),
        "cancelling a finished job deletes nothing"
    );
}

fn assert_remote<T: Clone + std::fmt::Debug + Send + Sync + 'static>() {}

/// The server holds every article from the eleventh on, so the job has work left when it
/// resumes, and then holds the last, so it is still running when it is cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clone_of_the_controller_pauses_resumes_and_cancels_while_another_task_awaits_the_job() {
    assert_remote::<JobControl>();
    let source = big_source();
    let later: Vec<String> = (11..=30).map(|part| source.message_id(0, part)).collect();
    let faults = Faults {
        hold: later.iter().cloned().collect(),
        ..Faults::default()
    };
    let rig = Rig::start_tuned(source, faults, false, 2, holding()).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let events = handle.events();
    let progress = handle.progress();
    let control = handle.controller();
    let follower = tokio::spawn(handle.wait());
    until("the first bytes", || progress.borrow().bytes_done > 0).await;

    let remote = control.clone();
    tokio::spawn(async move { remote.pause().await })
        .await
        .unwrap();
    assert_eq!(progress.borrow().state, JobState::Paused);
    until("the fetches under way to land", || {
        landed(&rig.server, &progress, &later)
    })
    .await;
    let paused_at = progress.borrow().bytes_done;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        progress.borrow().bytes_done,
        paused_at,
        "a paused job fetches nothing"
    );
    assert!(!follower.is_finished(), "pausing does not end the job");

    rig.server.set_faults(held_last());
    let remote = control.clone();
    tokio::spawn(async move { remote.resume().await })
        .await
        .unwrap();
    until("downloading again", || {
        progress.borrow().state == JobState::Downloading && progress.borrow().bytes_done > paused_at
    })
    .await;

    let remote = control.clone();
    tokio::spawn(async move { remote.cancel().await })
        .await
        .unwrap();
    assert!(matches!(
        patiently(follower).await.unwrap(),
        Err(JobError::Cancelled)
    ));
    assert_eq!(
        states(&drain(events).await),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Paused),
            (JobState::Paused, JobState::Downloading),
            (JobState::Downloading, JobState::Cancelled)
        ]
    );
    assert!(!work.exists());
}

#[tokio::test]
async fn a_controller_that_outlives_its_job_returns_instead_of_hanging() {
    let rig = Rig::plain(files_source(&[("a.bin", 100_000)], 100_000)).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let control = handle.controller();
    patiently(handle.wait()).await.unwrap();
    patiently(async {
        control.pause().await;
        control.resume().await;
        control.clone().cancel().await;
    })
    .await;
    assert!(
        rig.output("a.bin").is_file(),
        "cancelling a finished job deletes nothing"
    );
}

/// A retry or a hold resubmits a job from the task that awaited it, so `wait` returning must
/// mean the id and the work directory are free. This one rarely fails without the engine's
/// order, because `submit` parses its NZB on the blocking pool before it claims the id; the
/// unit test in `src/engine.rs` fails without it every time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_is_submitted_again_the_moment_wait_returns_and_is_never_refused() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
    let submit = || {
        rig.engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
    };
    let mut handle = submit().await.unwrap();
    for cycle in 0..300 {
        let control = handle.controller();
        tokio::spawn(async move { control.cancel().await });
        let outcome = patiently(handle.wait()).await;
        assert!(
            matches!(outcome, Err(JobError::Cancelled)),
            "{cycle}: {outcome:?}"
        );
        handle = match submit().await {
            Ok(handle) => handle,
            Err(error) => panic!("submitting again after wait returned, cycle {cycle}: {error}"),
        };
    }
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
}

/// The same post under another job id: a comment changes the NZB's bytes and nothing else.
fn variant(nzb: &[u8], tag: &str) -> Vec<u8> {
    let mut changed = nzb.to_vec();
    changed.extend_from_slice(format!("\n<!-- {tag} -->\n").as_bytes());
    changed
}

#[tokio::test]
async fn jobs_queue_behind_each_other_and_a_queued_job_can_be_cancelled() {
    let rig = held_rig().await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = first.progress();
    until("the first job's bytes", || progress.borrow().bytes_done > 0).await;
    let second_options = fusenet::JobOptions {
        name: Some("second".into()),
        ..rig.options(PostProcess::DownloadOnly)
    };
    let second = rig
        .engine
        .submit(variant(&rig.nzb(), "second"), second_options)
        .await
        .unwrap();
    let second_progress = second.progress();
    let second_events = second.events();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(second_progress.borrow().state, JobState::Queued);
    assert_eq!(second_progress.borrow().bytes_done, 0);
    second.cancel().await;
    assert!(matches!(
        patiently(second.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert_eq!(
        states(&drain(second_events).await),
        [(JobState::Queued, JobState::Cancelled)]
    );
    assert!(!rig.scratch.out().join("second").exists());
    rig.server.set_faults(Faults::default());
    patiently(first.wait()).await.unwrap();
    assert!(rig.output("a.bin").is_file());
}

#[tokio::test]
async fn a_queued_job_runs_when_the_job_ahead_of_it_ends() {
    let rig = Rig::plain(files_source(&[("a.bin", 600_000)], 100_000)).await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let second_options = fusenet::JobOptions {
        name: Some("second".into()),
        ..rig.options(PostProcess::DownloadOnly)
    };
    let second = rig
        .engine
        .submit(variant(&rig.nzb(), "second"), second_options)
        .await
        .unwrap();
    let (a, b) = tokio::join!(patiently(first.wait()), patiently(second.wait()));
    a.unwrap();
    b.unwrap();
    assert!(rig.output("a.bin").is_file());
    assert!(rig.scratch.out().join("second/a.bin").is_file());
    assert_eq!(
        rig.server.stats().peak_connections,
        4,
        "never more than the one job's connections"
    );
}

#[tokio::test]
async fn the_same_nzb_cannot_run_twice_at_once_on_one_engine() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, SubmitError::AlreadyRunning { job } if *job == first.id()),
        "{error}"
    );
    first.cancel().await;
    let _ = patiently(first.wait()).await;
    // The id is free again once the job's task has ended.
    let again = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await;
    assert!(again.is_ok(), "{:?}", again.err());
    again.unwrap().cancel().await;
}

#[tokio::test]
async fn shutdown_stops_the_job_and_keeps_what_it_downloaded() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let events = handle.events();
    let progress = handle.progress();
    until("some bytes on disk", || {
        progress.borrow().bytes_done >= 200_000
    })
    .await;
    rig.engine.clone().shutdown().await;
    match patiently(handle.wait()).await {
        Err(JobError::Interrupted { work_dir }) => assert_eq!(work_dir, work),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        states(&drain(events).await),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Cancelled)
        ]
    );
    let kept = std::fs::read(work.join("partial/file-0")).unwrap();
    assert_eq!(kept.len(), 3_000_000);
    assert!(
        !work.join("files/a.bin").exists(),
        "a file that is not whole is not finished"
    );
    assert!(work.join("journal").is_file());
    let whole = rig.source.read(0, 0..3_000_000).unwrap();
    assert_eq!(
        kept[..100_000],
        whole[..100_000],
        "the first articles are in place"
    );
    assert!(work.join("job.nzb").is_file());
    assert!(!rig.scratch.out().join("job").exists());
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(matches!(error, SubmitError::EngineShutDown));
}

/// How a test stops a job once post-processing has begun.
#[derive(Clone, Copy, Debug)]
enum Stopper {
    Cancel,
    Shutdown,
}

/// Runs a post that needs repair, holds it as it starts to verify, and stops it there. The job
/// ends in a final state that it both reports and announces, straight from verifying.
async fn a_stop_during_post_processing_ends_the_job_cancelled(stopper: Stopper) {
    let rig = Rig::plain(fixture("dod2-repair", &[])).await;
    let nzb = without_segments_containing(&rig.nzb(), &rig.ids_of(0)[2]);
    let hold = Hold::new(rig.scratch.work(), Point::Verifying);
    let handle = rig
        .engine
        .submit(nzb, rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let progress = handle.progress();
    let events = handle.events();
    until("the job held as it verifies", || {
        hold.reached() && progress.borrow().state == JobState::Verifying
    })
    .await;
    match stopper {
        Stopper::Cancel => handle.cancel().await,
        Stopper::Shutdown => patiently(rig.engine.clone().shutdown()).await,
    }
    let result = patiently(handle.wait()).await;
    let seen = states(&drain(events).await);
    assert_eq!(
        seen.last(),
        Some(&(JobState::Verifying, JobState::Cancelled)),
        "{stopper:?}: {seen:?}"
    );
    match (stopper, result) {
        (Stopper::Cancel, Err(JobError::Cancelled)) => {
            assert!(!work.exists(), "a cancelled job keeps nothing");
        }
        (Stopper::Shutdown, Err(JobError::Interrupted { work_dir })) => {
            assert_eq!(work_dir, work);
            assert!(
                work.join("journal").is_file(),
                "an interrupted job keeps its work"
            );
        }
        (stopper, other) => panic!("{stopper:?}: {other:?}"),
    }
    assert!(!rig.scratch.out().join("job").exists());
    assert_eq!(progress.borrow().state, JobState::Cancelled, "{stopper:?}");
    drop(hold);
}

#[tokio::test]
async fn a_cancel_during_post_processing_ends_the_job_cancelled() {
    a_stop_during_post_processing_ends_the_job_cancelled(Stopper::Cancel).await;
}

/// A server that stops gives the engine a few seconds, and a step that cannot be cut short, such as
/// the copy of a film to another disk as it is published, takes longer. The job was not at fault, and its next run
/// goes on where it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_nobody_waits_for_any_more_does_not_fail_the_job() {
    let rig = Rig::plain(fixture("dod2-repair", &[])).await;
    let hold = Hold::new(rig.scratch.work(), Point::Verifying);
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    until("the job is verified", || hold.reached()).await;

    let mut stop = Box::pin(rig.engine.clone().shutdown());
    tokio::select! {
        biased;
        () = &mut stop => panic!("the job is held, so the engine has not stopped"),
        () = std::future::ready(()) => {}
    }
    drop(stop);

    let error = patiently(handle.wait())
        .await
        .expect_err("the engine stopped the job");
    assert!(matches!(error, JobError::Interrupted { .. }), "{error:?}");
}

#[tokio::test]
async fn a_shutdown_during_post_processing_ends_the_job_cancelled_and_keeps_its_work() {
    a_stop_during_post_processing_ends_the_job_cancelled(Stopper::Shutdown).await;
}

#[tokio::test]
async fn two_engines_in_one_process_download_at_the_same_time_without_touching_each_other() {
    let first = Rig::plain(files_source(&[("one.bin", 900_000)], 100_000)).await;
    let second = Rig::start(
        files_source(&[("two.bin", 800_000), ("three.bin", 50_000)], 100_000),
        Faults::default(),
        true,
        3,
    )
    .await;
    let (a, b) = tokio::join!(
        first.run(PostProcess::DownloadOnly),
        second.run(PostProcess::DownloadOnly)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!((a.files.len(), b.files.len()), (1, 2));
    assert_eq!(
        sha256_file(&first.output("one.bin")),
        first.source.expected_sha256(0).unwrap()
    );
    assert_eq!(
        sha256_file(&second.output("three.bin")),
        second.source.expected_sha256(1).unwrap()
    );
    assert!(!first.output("two.bin").exists());
    assert_ne!(first.scratch.root, second.scratch.root);
}

#[tokio::test]
async fn two_engines_may_run_the_same_nzb_at_once() {
    let rig = Rig::plain(files_source(&[("a.bin", 700_000)], 100_000)).await;
    let other_work = Scratch::new("other-engine");
    let other = Engine::new(engine_config(&rig.server, false, other_work.work(), 2)).unwrap();
    let options = |dir: &Scratch| fusenet::JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..fusenet::JobOptions::new(dir.out())
    };
    let a = rig
        .engine
        .submit(rig.nzb(), options(&rig.scratch))
        .await
        .unwrap();
    let b = other.submit(rig.nzb(), options(&other_work)).await.unwrap();
    let (a, b) = tokio::join!(patiently(a.wait()), patiently(b.wait()));
    a.unwrap();
    b.unwrap();
    for out in [rig.scratch.out(), other_work.out()] {
        assert_eq!(
            sha256_file(&out.join("job/a.bin")),
            rig.source.expected_sha256(0).unwrap()
        );
    }
}

/// Timings short enough that a test need not wait a minute for a backoff.
fn quick() -> Tuning {
    let mut tuning = Tuning::default();
    tuning.backoff_initial = Duration::from_millis(10);
    tuning.backoff_max = Duration::from_millis(80);
    tuning.penalty = Duration::from_millis(150);
    tuning
}

fn job_options(scratch: &Scratch) -> fusenet::JobOptions {
    fusenet::JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..fusenet::JobOptions::new(scratch.out())
    }
}

fn config_for(port: u16, credentials: Option<Credentials>, work: std::path::PathBuf) -> Config {
    let mut server = ServerConfig::new("127.0.0.1", port);
    server.tls = TlsMode::None;
    server.credentials = credentials;
    server.max_connections = 3;
    Config::new(vec![server], work)
}

#[tokio::test]
async fn a_wrong_password_fails_the_job_with_the_server_named_and_nothing_fetched() {
    let source = files_source(&[("a.bin", 300_000)], 100_000);
    let scratch = Scratch::new("auth");
    let server = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let engine = Engine::new(config_for(
        server.addr().port(),
        Some(Credentials::new(USER, "wrong")),
        scratch.work(),
    ))
    .unwrap();
    let handle = engine
        .submit(
            source.nzb("x").into_bytes(),
            fusenet::JobOptions {
                post_process: PostProcess::DownloadOnly,
                ..fusenet::JobOptions::new(scratch.out())
            },
        )
        .await
        .unwrap();
    let events = handle.events();
    let error = patiently(handle.wait()).await.unwrap_err();
    match &error {
        JobError::AllServersFailed { failures } => {
            assert_eq!(failures.len(), 1, "{failures:?}");
            assert_eq!(failures[0].0, ServerId::new(0));
            assert!(
                matches!(failures[0].1, ServerFailure::AuthFailed(_)),
                "{failures:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    let events = drain(events).await;
    assert!(events.iter().any(|e| matches!(
        e,
        JobEvent::ServerUnavailable { server, reason: ServerFailure::AuthFailed(_) } if *server == ServerId::new(0)
    )));
    assert_eq!(server.stats().total_bodies(), 0);
    assert_eq!(
        states(&events),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Failed)
        ]
    );
}

#[tokio::test]
async fn a_server_nobody_listens_on_fails_the_job_as_unreachable() {
    let source = files_source(&[("a.bin", 300_000)], 100_000);
    let scratch = Scratch::new("unreachable");
    let server = TestServer::start(ServerSetup::new(source.clone()))
        .await
        .unwrap();
    let port = server.addr().port();
    server.shutdown().await;
    let engine = Engine::new(config_for(port, None, scratch.work())).unwrap();
    let handle = engine
        .submit(
            source.nzb("x").into_bytes(),
            fusenet::JobOptions {
                post_process: PostProcess::DownloadOnly,
                ..fusenet::JobOptions::new(scratch.out())
            },
        )
        .await
        .unwrap();
    match patiently(handle.wait()).await.unwrap_err() {
        JobError::AllServersFailed { failures } => {
            assert!(
                matches!(failures[0].1, ServerFailure::Unreachable(_)),
                "{failures:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_server_with_fewer_connections_than_configured_still_serves_the_whole_job() {
    let source = files_source(&[("a.bin", 1_200_000)], 50_000);
    let scratch = Scratch::new("limit");
    let server = TestServer::start(ServerSetup {
        max_connections: Some(2),
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let mut config = config_for(server.addr().port(), None, scratch.work());
    config.servers[0].max_connections = 6;
    config.tuning.penalty = 2 * PATIENCE;
    let engine = Engine::new(config).unwrap();
    let handle = engine
        .submit(
            source.nzb("x").into_bytes(),
            fusenet::JobOptions {
                name: Some("job".into()),
                post_process: PostProcess::DownloadOnly,
                ..fusenet::JobOptions::new(scratch.out())
            },
        )
        .await
        .unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&scratch.out().join("job/a.bin")),
        source.expected_sha256(0).unwrap()
    );
    assert_eq!(server.stats().peak_connections, 2);
    let mut limits: Vec<u16> = warnings(&drain(events).await)
        .into_iter()
        .filter_map(|w| match w {
            JobWarning::ConnectionLimit {
                server,
                connections,
            } => {
                assert_eq!(server, ServerId::new(0));
                Some(connections)
            }
            JobWarning::ConnectionLost { .. } => panic!("a full server is not a failing one"),
            _ => None,
        })
        .collect();
    limits.sort_unstable();
    assert_eq!(
        limits,
        [2, 3, 4, 5],
        "six connections, one fewer for each refusal"
    );
}

#[tokio::test]
async fn a_connection_that_dies_is_reported_once_and_the_others_carry_on() {
    let source = files_source(&[("a.bin", 3_000_000)], 50_000);
    let rig = Rig::start(
        source,
        Faults {
            transient_400_every: Some(25),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    let (result, events) = rig.run_observed(PostProcess::DownloadOnly).await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    let lost = warnings(&events)
        .iter()
        .filter(|w| {
            matches!(
                w,
                JobWarning::ConnectionLost {
                    failure: ServerFailure::Unreachable(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        lost, 2,
        "60 articles, one 400 in 25 requests, requests repeated for the segment that was lost"
    );
    assert_eq!(rig.server.stats().connections_opened, 4);
}

#[tokio::test]
async fn an_article_that_kills_every_connection_that_asks_for_it_is_given_up_after_its_retries() {
    let source = files_source(&[("a.bin", 600_000)], 50_000);
    let poison = source.message_id(0, 5);
    let scratch = Scratch::new("poison");
    let server = TestServer::start(ServerSetup {
        faults: Faults {
            disconnect_mid_body: [poison.clone()].into(),
            ..Faults::default()
        },
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let mut config = config_for(server.addr().port(), None, scratch.work());
    config.tuning = quick();
    let engine = Engine::new(config).unwrap();
    let handle = engine
        .submit(source.nzb("x").into_bytes(), job_options(&scratch))
        .await
        .unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.missing.len(), 1);
    assert_eq!(
        (report.missing[0].segment.get(), report.missing[0].reason),
        (4, MissingReason::ServerFailed)
    );
    assert_eq!(
        server.stats().body_count(&poison),
        4,
        "the first try and three retries"
    );
    assert_eq!(report.servers[0].retries, 3);
    assert_eq!(report.servers[0].unavailable, None);
}

#[tokio::test]
async fn a_bad_nzb_is_refused_before_anything_is_created() {
    let rig = Rig::plain(files_source(&[("a.bin", 1_000)], 100_000)).await;
    for bytes in [
        &b""[..],
        b"not xml at all",
        b"<html></html>",
        b"<nzb></nzb>",
    ] {
        let error = rig
            .engine
            .submit(bytes.to_vec(), rig.options(PostProcess::DownloadOnly))
            .await
            .unwrap_err();
        assert!(
            matches!(error, SubmitError::InvalidNzb(_)),
            "{bytes:?}: {error}"
        );
    }
    assert!(!rig.scratch.work().exists());
    assert!(!rig.scratch.out().exists());
}

#[tokio::test]
async fn a_post_of_nothing_but_skipped_volumes_has_nothing_to_download() {
    let rig = Rig::plain(files_source(&[("p.vol000+01.par2", 1_000)], 100_000)).await;
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap_err();
    assert!(matches!(error, SubmitError::NothingToDownload), "{error}");
    assert!(!rig.scratch.work().exists());
    rig.engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
}

#[tokio::test]
async fn an_output_directory_with_something_in_it_is_refused_before_a_single_article_is_fetched() {
    let rig = Rig::plain(files_source(&[("a.bin", 200_000)], 100_000)).await;
    let target = rig.scratch.out().join("job");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("mine.txt"), b"keep me").unwrap();
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, SubmitError::OutputExists { path } if *path == target),
        "{error}"
    );
    assert_eq!(rig.server.stats().total_bodies(), 0);
    assert_eq!(rig.server.stats().connections_opened, 0);
    assert!(!rig.scratch.work().exists());
    assert_eq!(std::fs::read(target.join("mine.txt")).unwrap(), b"keep me");

    std::fs::remove_file(target.join("mine.txt")).unwrap();
    rig.run(PostProcess::DownloadOnly).await.unwrap();
    assert!(target.join("a.bin").is_file(), "an empty directory is fine");
}

#[tokio::test]
async fn an_output_path_that_is_a_file_is_refused_too() {
    let rig = Rig::plain(files_source(&[("a.bin", 200_000)], 100_000)).await;
    std::fs::create_dir_all(rig.scratch.out()).unwrap();
    let target = rig.scratch.out().join("job");
    std::fs::write(&target, b"a file").unwrap();
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(matches!(error, SubmitError::OutputExists { .. }), "{error}");
    assert_eq!(std::fs::read(&target).unwrap(), b"a file");
}

/// Someone who can write the output directory makes the job's folder a link to an empty
/// directory elsewhere before the job is added. The job's files must not land there.
#[tokio::test]
async fn an_output_path_that_links_to_an_empty_directory_is_refused_and_nothing_lands_there() {
    let rig = Rig::plain(files_source(&[("a.bin", 200_000)], 100_000)).await;
    let elsewhere = rig.scratch.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(rig.scratch.out()).unwrap();
    let target = rig.scratch.out().join("job");
    std::os::unix::fs::symlink(&elsewhere, &target).unwrap();
    let submitted = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await;
    if let Ok(handle) = submitted {
        let _ = patiently(handle.wait()).await;
        panic!(
            "the job was taken, and left {} files in the linked directory",
            std::fs::read_dir(&elsewhere).unwrap().count()
        );
    }
    assert!(
        matches!(submitted, Err(SubmitError::OutputExists { .. })),
        "{:?}",
        submitted.err()
    );
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[tokio::test]
async fn a_file_where_the_output_directory_should_be_is_an_io_error_naming_the_target() {
    let rig = Rig::plain(files_source(&[("a.bin", 200_000)], 100_000)).await;
    std::fs::create_dir_all(rig.scratch.out().parent().unwrap()).unwrap();
    std::fs::write(rig.scratch.out(), b"a file").unwrap();
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    let target = rig.scratch.out().join("job");
    assert!(
        matches!(&error, SubmitError::Io { path, source }
            if *path == target && source.kind() == std::io::ErrorKind::NotADirectory),
        "{error:?}"
    );
    assert_eq!(rig.server.stats().total_bodies(), 0);
    assert_eq!(std::fs::read(rig.scratch.out()).unwrap(), b"a file");
}

#[tokio::test]
async fn an_nzb_that_needed_repair_says_so() {
    let rig = Rig::plain(files_source(&[("a.bin", 150_000)], 100_000)).await;
    let mut nzb = String::from_utf8(rig.nzb()).unwrap();
    nzb = nzb.replacen(
        "</segments>",
        "<segment bytes=\"x\" number=\"9\">bad@id</segment></segments>",
        1,
    );
    let (result, events) = rig
        .run_nzb_observed(nzb.into_bytes(), PostProcess::DownloadOnly)
        .await;
    result.unwrap();
    assert!(warnings(&events).contains(&JobWarning::NzbRepaired { warnings: 1 }));
}

#[test]
fn the_engine_refuses_a_config_it_cannot_use_instead_of_ignoring_it() {
    let base = || ServerConfig::new("127.0.0.1", 119);
    let config = |servers: Vec<ServerConfig>| Config::new(servers, "w");
    let refused = |config| Engine::new(config).unwrap_err();
    assert_eq!(refused(config(vec![])), ConfigError::NoServers);
    assert_eq!(
        refused(config(vec![base(); 17])),
        ConfigError::TooManyServers { count: 17, max: 16 }
    );
    let mut deep = base();
    deep.pipeline_depth = 0;
    assert_eq!(
        refused(config(vec![deep])),
        ConfigError::PipelineDepth {
            server: ServerId::new(0),
            depth: 0
        }
    );
    let mut bad_name = ServerConfig::new("not a valid tls name", 563);
    bad_name.tls = TlsMode::Implicit;
    assert!(matches!(
        refused(config(vec![bad_name])) ,
        ConfigError::Tls { server, .. } if server == ServerId::new(0)
    ));
    let mut plain = base();
    plain.tls = TlsMode::None;
    assert!(Engine::new(config(vec![plain])).is_ok());
}

#[tokio::test]
async fn a_job_paused_while_queued_starts_paused_and_runs_when_resumed() {
    let rig = held_rig().await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let first_progress = first.progress();
    until("the first job's bytes", || {
        first_progress.borrow().bytes_done > 0
    })
    .await;
    let second = rig
        .engine
        .submit(
            variant(&rig.nzb(), "second"),
            fusenet::JobOptions {
                name: Some("second".into()),
                ..rig.options(PostProcess::DownloadOnly)
            },
        )
        .await
        .unwrap();
    let events = second.events();
    second.pause().await;
    rig.server.set_faults(Faults::default());
    patiently(first.wait()).await.unwrap();
    let progress = second.progress();
    until("the second job to start", || {
        progress.borrow().state == JobState::Paused
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        progress.borrow().bytes_done,
        0,
        "a paused job fetches nothing"
    );
    assert_eq!(
        rig.server.stats().total_bodies(),
        30,
        "only the first job's articles were requested"
    );
    second.resume().await;
    patiently(second.wait()).await.unwrap();
    assert_eq!(
        states(&drain(events).await),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Paused),
            (JobState::Paused, JobState::Downloading),
            (JobState::Downloading, JobState::Completed)
        ]
    );
    assert!(rig.scratch.out().join("second/a.bin").is_file());
}

#[tokio::test]
async fn a_submit_that_races_shutdown_either_is_refused_or_is_stopped_by_it() {
    for _ in 0..10 {
        let rig = held_rig().await;
        let submitted = rig
            .engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly));
        let (submitted, ()) = tokio::join!(submitted, rig.engine.clone().shutdown());
        match submitted {
            Err(SubmitError::EngineShutDown) => {}
            Ok(handle) => {
                // A job the shutdown missed would complete, or hang on the held article.
                let outcome = patiently(handle.wait()).await;
                assert!(
                    matches!(outcome, Err(JobError::Interrupted { .. })),
                    "{outcome:?}"
                );
            }
            Err(other) => panic!("{other}"),
        }
    }
}

#[tokio::test]
async fn dropping_the_last_engine_stops_its_jobs_and_keeps_their_work_directories() {
    let rig = held_rig().await;
    let Rig {
        server,
        engine,
        scratch,
        ..
    } = rig;
    let handle = engine
        .submit(
            big_source().nzb("news.test").into_bytes(),
            fusenet::JobOptions {
                name: Some("job".into()),
                post_process: PostProcess::DownloadOnly,
                ..fusenet::JobOptions::new(scratch.out())
            },
        )
        .await
        .unwrap();
    let progress = handle.progress();
    until("some bytes", || progress.borrow().bytes_done > 0).await;
    let work = scratch.work().join(handle.id().to_string());
    drop(engine);
    let outcome = patiently(handle.wait()).await;
    assert!(matches!(outcome, Err(JobError::Internal(_))), "{outcome:?}");
    assert!(work.join("job.nzb").is_file());
    drop(server);
}

#[tokio::test]
async fn an_engine_that_never_ran_a_job_still_refuses_submits_after_shutdown() {
    let rig = Rig::plain(files_source(&[("a.bin", 1_000)], 100_000)).await;
    rig.engine.clone().shutdown().await;
    let error = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap_err();
    assert!(matches!(error, SubmitError::EngineShutDown), "{error}");
    assert!(!rig.scratch.work().exists());
}

// Suspend: the server's per-job pause and preemption. A suspended job stops as a shutdown
// stops it, keeps its work directory, and frees the engine before `suspend` returns.

/// The NZB with only the `<file>` whose subject names `name`.
fn only_file(nzb: &[u8], name: &str) -> Vec<u8> {
    let quoted = format!("&quot;{name}&quot;");
    let mut out = String::new();
    let mut keep = true;
    for line in String::from_utf8(nzb.to_vec()).unwrap().lines() {
        if line.trim_start().starts_with("<file ") {
            keep = line.contains(&quoted);
        }
        if keep {
            out.push_str(line);
            out.push('\n');
        }
        if line.contains("</file>") {
            keep = true;
        }
    }
    out.into_bytes()
}

/// The outcome of a job whose task has ended, which `wait` then returns without waiting.
async fn ended(handle: fusenet::JobHandle) -> Result<fusenet::JobReport, JobError> {
    tokio::time::timeout(Duration::ZERO, handle.wait())
        .await
        .expect("the job's task had not ended")
}

/// How many more times than once each id was asked for, summed.
fn fetched_twice(server: &TestServer, ids: &[String]) -> u64 {
    let stats = server.stats();
    ids.iter()
        .map(|id| stats.body_count(id).saturating_sub(1))
        .sum()
}

/// The server holds a.bin's articles from the eighth on, and nothing gives up on them, so a
/// suspend that waited for the articles in flight would hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_while_downloading_frees_the_slot_at_once() {
    let source = files_source(&[("a.bin", 2_000_000), ("b.bin", 600_000)], 100_000);
    let held: Vec<String> = (8..=20).map(|part| source.message_id(0, part)).collect();
    let faults = Faults {
        hold: held.iter().cloned().collect(),
        ..Faults::default()
    };
    // Four connections with two requests in flight each: 8 articles are in flight.
    let farm = Farm::start_pipelined(source, vec![(faults, None)], 4, 2, holding()).await;
    let in_flight = 4 * 2;
    let a_nzb = only_file(&farm.nzb(), "a.bin");
    let b_nzb = only_file(&farm.nzb(), "b.bin");
    let b_options = fusenet::JobOptions {
        name: Some("b".into()),
        ..farm.options()
    };

    let handle = farm
        .engine
        .submit(a_nzb.clone(), farm.options())
        .await
        .unwrap();
    let work = farm.scratch.work().join(handle.id().to_string());
    let control = handle.controller();
    let progress = handle.progress();
    let events = handle.events();
    // A request pipelined behind a held one is read and not answered either.
    until("seven articles of a.bin in and eight waiting", || {
        let stats = farm.servers[0].stats();
        progress.borrow().segments_done == 7
            && stats.bodies_read - stats.bodies_finished == in_flight
    })
    .await;
    assert!(progress.borrow().first_pass);
    let answer = patiently(control.suspend()).await;
    let b = farm.engine.submit(b_nzb, b_options).await;
    assert_eq!(answer, Suspension::Suspended);
    match ended(handle).await {
        Err(error @ JobError::Suspended { .. }) => {
            assert_eq!(error.kind(), fusenet::FailureKind::Suspended);
            assert!(error.is_transient());
            let JobError::Suspended { work_dir } = error else {
                unreachable!()
            };
            assert_eq!(work_dir, work);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        work.join("journal").is_file(),
        "a suspended job keeps its work"
    );
    assert_eq!(
        states(&drain(events).await),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Cancelled)
        ]
    );

    // The slot is free: b.bin starts at once and runs to its end.
    let b = b.expect("the job after a suspended one is taken at once");
    patiently(b.wait()).await.unwrap();

    // a.bin resumes and fetches again only what was in flight: the held articles the server got
    // to, one per connection, as the ones pipelined behind them were never answered.
    let stats = farm.servers[0].stats();
    let held_asked = held.iter().filter(|id| stats.body_count(id) > 0).count() as u64;
    assert_eq!(held_asked, 4);
    farm.servers[0].set_faults(Faults::default());
    let handle = farm.engine.submit(a_nzb, farm.options()).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.resumed_segments, 7, "{report:?}");
    let twice = fetched_twice(&farm.servers[0], &farm.ids_of(0));
    assert_eq!(
        twice, held_asked,
        "only the articles in flight are fetched twice"
    );
    assert_eq!(
        sha256_file(&farm.output("a.bin")),
        farm.source.expected_sha256(0).unwrap()
    );
    assert_eq!(
        sha256_file(&farm.scratch.out().join("b/b.bin")),
        farm.source.expected_sha256(1).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn submit_right_after_suspend_or_wait_is_never_refused() {
    // The server holds every article, so no cycle finishes the job.
    let source = big_source();
    let faults = Faults {
        hold: (1..=30).map(|part| source.message_id(0, part)).collect(),
        ..Faults::default()
    };
    let rig = Rig::start_tuned(source, faults, false, 2, holding()).await;
    let submit = || {
        rig.engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
    };
    let mut handle = submit().await.unwrap();
    for cycle in 0..300 {
        let control = handle.controller();
        if cycle % 2 == 0 {
            // The dispatcher submits the next job when its suspend returns.
            let follower = tokio::spawn(handle.wait());
            let answer = patiently(control.suspend()).await;
            handle = match submit().await {
                Ok(handle) => handle,
                Err(error) => panic!("submitting after suspend returned, cycle {cycle}: {error}"),
            };
            assert_eq!(answer, Suspension::Suspended, "{cycle}");
            let outcome = follower.await.unwrap();
            assert!(
                matches!(outcome, Err(JobError::Suspended { .. })),
                "{cycle}: {outcome:?}"
            );
        } else {
            // A follower submits the job again when `wait` returns.
            let suspending = tokio::spawn(async move { control.suspend().await });
            let outcome = patiently(handle.wait()).await;
            handle = match submit().await {
                Ok(handle) => handle,
                Err(error) => panic!("submitting after wait returned, cycle {cycle}: {error}"),
            };
            assert!(
                matches!(outcome, Err(JobError::Suspended { .. })),
                "{cycle}: {outcome:?}"
            );
            assert_eq!(suspending.await.unwrap(), Suspension::Suspended, "{cycle}");
        }
    }
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
}

/// Every file under `dir` by its path below it, with its SHA-256.
fn listing(dir: &std::path::Path) -> std::collections::BTreeMap<String, [u8; 32]> {
    let mut found = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(at) = pending.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                found.insert(name, sha256_file(&path));
            }
        }
    }
    found
}

/// A small generator of numbers in `0..1`, the same on every run.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Each answer is forced once: a suspend while the server holds an article is Suspended, and
/// one after the job completed is Ended. Then suspends land wherever they fall, and each answer
/// must agree with the outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_answer_agrees_with_outcome_whenever_it_lands() {
    let rig = Rig::start_tuned(
        fixture("dod4-stored-multivolume", &[]),
        Faults::default(),
        false,
        4,
        holding(),
    )
    .await;
    let options = |run: usize| fusenet::JobOptions {
        output_dir: rig.scratch.root.join(format!("out-{run}")),
        ..rig.options(PostProcess::Unpack)
    };
    let started = std::time::Instant::now();
    let handle = rig.engine.submit(rig.nzb(), options(0)).await.unwrap();
    let id = handle.id();
    let control = handle.controller();
    patiently(handle.wait()).await.unwrap();
    let whole = started.elapsed();
    assert_eq!(
        patiently(control.suspend()).await,
        Suspension::Ended,
        "a suspend after the job completed"
    );
    let reference = listing(&rig.scratch.root.join("out-0/job"));
    rig.engine.acknowledge(id).await.unwrap();

    let last = rig.ids_of(0).pop().unwrap();
    rig.server.set_faults(Faults {
        hold: [last.clone()].into(),
        ..Faults::default()
    });
    let handle = rig.engine.submit(rig.nzb(), options(1)).await.unwrap();
    until("the held article asked for", || {
        rig.server.stats().body_count(&last) > 0
    })
    .await;
    let control = handle.controller();
    assert_eq!(patiently(control.suspend()).await, Suspension::Suspended);
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Suspended { .. })
    ));
    rig.server.set_faults(Faults::default());
    patiently(
        rig.engine
            .submit(rig.nzb(), options(1))
            .await
            .unwrap()
            .wait(),
    )
    .await
    .unwrap();
    assert_eq!(listing(&rig.scratch.root.join("out-1/job")), reference);
    rig.engine.acknowledge(id).await.unwrap();

    let mut dice = Dice(0x5EED);
    for run in 2..=40 {
        let handle = rig.engine.submit(rig.nzb(), options(run)).await.unwrap();
        let control = handle.controller();
        let follower = tokio::spawn(handle.wait());
        // timing: the sleep only picks where the suspend lands; no landing is required.
        tokio::time::sleep(whole.mul_f64(1.2 * dice.next())).await;
        let answer = patiently(control.suspend()).await;
        let outcome = follower.await.unwrap();
        match (answer, &outcome) {
            (Suspension::Suspended, Err(JobError::Suspended { .. })) => {
                let handle = rig.engine.submit(rig.nzb(), options(run)).await.unwrap();
                patiently(handle.wait()).await.unwrap();
            }
            (Suspension::Ended, Ok(_)) => {}
            other => panic!("run {run}: the answer and the outcome disagree: {other:?}"),
        }
        assert_eq!(
            listing(&rig.scratch.root.join(format!("out-{run}/job"))),
            reference,
            "run {run}"
        );
        rig.engine.acknowledge(id).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_of_a_queued_job() {
    let rig = held_rig().await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let first_progress = first.progress();
    until("the first job's bytes", || {
        first_progress.borrow().bytes_done > 0
    })
    .await;
    let second_options = fusenet::JobOptions {
        name: Some("second".into()),
        ..rig.options(PostProcess::DownloadOnly)
    };
    let second_nzb = variant(&rig.nzb(), "second");
    let second = rig
        .engine
        .submit(second_nzb.clone(), second_options.clone())
        .await
        .unwrap();
    let work = rig.scratch.work().join(second.id().to_string());
    let progress = second.progress();
    let events = second.events();
    assert_eq!(progress.borrow().state, JobState::Queued);
    assert!(progress.borrow().first_pass);
    assert_eq!(
        patiently(second.controller().suspend()).await,
        Suspension::Suspended
    );
    assert!(matches!(
        patiently(second.wait()).await,
        Err(JobError::Suspended { .. })
    ));
    assert_eq!(
        states(&drain(events).await),
        [(JobState::Queued, JobState::Cancelled)]
    );
    assert!(
        work.join("job.nzb").is_file(),
        "the queued job's work is kept"
    );
    assert_eq!(
        first_progress.borrow().state,
        JobState::Downloading,
        "the job ahead is not disturbed"
    );

    let second = rig.engine.submit(second_nzb, second_options).await.unwrap();
    assert_eq!(second.progress().borrow().state, JobState::Queued);
    rig.server.set_faults(Faults::default());
    patiently(first.wait()).await.unwrap();
    patiently(second.wait()).await.unwrap();
    assert_eq!(
        sha256_file(&rig.scratch.out().join("second/a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
}

/// The server holds the third article, so a fetch is under way while the job is paused, and
/// nothing gives up on it: a suspend that waited for it would hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_of_a_paused_job() {
    let third = big_source().message_id(0, 3);
    let faults = Faults {
        hold: [third.clone()].into(),
        ..Faults::default()
    };
    let rig = Rig::start_tuned(big_source(), faults, false, 2, holding()).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first bytes and the third article asked for", || {
        progress.borrow().bytes_done > 0 && rig.server.stats().body_count(&third) > 0
    })
    .await;
    handle.pause().await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    assert!(progress.borrow().first_pass);
    let events = handle.events();
    assert_eq!(
        patiently(handle.controller().suspend()).await,
        Suspension::Suspended
    );
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Suspended { .. })
    ));
    assert_eq!(
        states(&drain(events).await).last(),
        Some(&(JobState::Paused, JobState::Cancelled))
    );

    rig.server.set_faults(Faults::default());
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.resumed_segments > 0);
    assert_eq!(
        states(&drain(events).await),
        [
            (JobState::Queued, JobState::Downloading),
            (JobState::Downloading, JobState::Completed)
        ],
        "the job comes back unpaused"
    );
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
}

/// Where a suspend can land once the first download is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Verifying,
    RecoveryFetch,
    Repairing,
    Extracting,
}

impl Stage {
    /// The stage a job enters with `from -> to`, having been in post-processing before if
    /// `after_post` is set.
    fn entered(from: JobState, to: JobState, after_post: bool) -> Option<Self> {
        match (from, to) {
            (_, JobState::Verifying) => Some(Self::Verifying),
            (JobState::Verifying, JobState::Downloading) => Some(Self::RecoveryFetch),
            (_, JobState::Downloading) if after_post => Some(Self::RecoveryFetch),
            (_, JobState::Repairing) => Some(Self::Repairing),
            (_, JobState::Extracting) => Some(Self::Extracting),
            _ => None,
        }
    }
}

/// The stage a suspended job stopped in, from its state changes.
fn stopped_in(changes: &[(JobState, JobState)]) -> Option<Stage> {
    let (mut after_post, mut current) = (false, None);
    for &(from, to) in changes {
        if to == JobState::Cancelled {
            return current;
        }
        current = Stage::entered(from, to, after_post);
        after_post |= matches!(
            to,
            JobState::Verifying | JobState::Repairing | JobState::Extracting
        );
    }
    None
}

/// Each stage is held, by the server for the recovery volumes and by a [`Hold`] for the rest, so
/// the suspend lands in it every time. A held stage lets go only when the job stops, so a suspend
/// that waited for the stage to end would hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_in_verify_repair_extract_and_recovery_fetch_resumes_to_identical_output() {
    const SLICE: usize = 128 * 1024;
    let post = support::post::RarPar2Post::new(noise(41, 48 * SLICE), SLICE, 4);
    let source = post.source();
    let rar = (0..source.file_count())
        .find(|&file| source.file_name(file) == Some("post.rar"))
        .unwrap();
    let faults = Faults {
        missing: [5, 20, 40]
            .iter()
            .map(|&part| source.message_id(rar, part))
            .collect(),
        ..Faults::default()
    };
    let volumes: HashSet<String> = (0..source.file_count())
        .filter(|&file| source.file_name(file).unwrap().contains(".vol"))
        .flat_map(|file| (1..=source.part_count(file).unwrap()).map(move |part| (file, part)))
        .map(|(file, part)| source.message_id(file, part))
        .collect();
    let volume_asks = |server: &TestServer| {
        let stats = server.stats();
        volumes.iter().map(|id| stats.body_count(id)).sum::<u64>()
    };
    let rig = Rig::start_tuned(source, faults.clone(), false, 8, holding()).await;
    let options = |attempt: usize| fusenet::JobOptions {
        output_dir: rig.scratch.root.join(format!("out-{attempt}")),
        ..rig.options(PostProcess::Unpack)
    };
    let stages = [
        (Stage::Verifying, Some(Point::Verifying)),
        (Stage::RecoveryFetch, None),
        (Stage::Repairing, Some(Point::Repairing)),
        (Stage::Extracting, Some(Point::Extracting)),
    ];
    for (attempt, (stage, point)) in stages.into_iter().enumerate() {
        let hold = point.map(|point| Hold::new(rig.scratch.work(), point));
        if hold.is_none() {
            rig.server.set_faults(Faults {
                hold: volumes.clone(),
                ..faults.clone()
            });
        }
        let asked_before = volume_asks(&rig.server);
        let handle = rig
            .engine
            .submit(rig.nzb(), options(attempt))
            .await
            .unwrap();
        let control = handle.controller();
        let progress = handle.progress();
        let events = handle.events();
        let follower = tokio::spawn(handle.wait());
        match &hold {
            Some(hold) => until("the stage held", || hold.reached()).await,
            None => {
                until("the recovery volumes asked for", || {
                    volume_asks(&rig.server) > asked_before
                })
                .await;
            }
        }
        assert_eq!(
            patiently(control.suspend()).await,
            Suspension::Suspended,
            "{stage:?}"
        );
        let outcome = patiently(follower).await.unwrap();
        assert!(
            matches!(outcome, Err(JobError::Suspended { .. })),
            "{stage:?}: {outcome:?}"
        );
        let changes = states(&drain(events).await);
        assert_eq!(stopped_in(&changes), Some(stage), "{changes:?}");
        assert!(
            !progress.borrow().first_pass,
            "past the first download in {stage:?}"
        );
        drop(hold);
        rig.server.set_faults(faults.clone());

        let handle = rig
            .engine
            .submit(rig.nzb(), options(attempt))
            .await
            .unwrap();
        let report = patiently(handle.wait()).await.unwrap();
        rig.engine.acknowledge(report.id).await.unwrap();
        assert_eq!(
            sha256(
                &std::fs::read(
                    rig.scratch
                        .root
                        .join(format!("out-{attempt}/job/payload.bin"))
                )
                .unwrap()
            ),
            sha256(&post.payload),
            "{stage:?}"
        );
    }
}

/// The job is held after it placed its first file, and the suspend reaches it there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_during_publish_completes_the_job_and_answers_ended() {
    const FILES: usize = 20;
    let names: Vec<String> = (0..FILES).map(|n| format!("f{n:04}.bin")).collect();
    let specs: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 2_000)).collect();
    let rig = Rig::start(files_source(&specs, 100_000), Faults::default(), false, 8).await;
    let target = rig.scratch.out().join("job");
    let hold = Hold::new(rig.scratch.work(), Point::Publishing);
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first file placed", || hold.reached()).await;
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);

    let control = handle.controller();
    let mut answer = Box::pin(async move { control.suspend().await });
    tokio::select! {
        biased;
        early = &mut answer => panic!("the suspend was answered {early:?} while the job published"),
        () = std::future::ready(()) => {}
    }
    // The suspend is in the job's inbox, which the job reads in order, so once this is answered
    // the job has read the suspend too.
    assert!(handle.files().await.is_some(), "the job is publishing");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
    drop(hold);

    let answer = patiently(answer).await;
    let report = ended(handle).await.expect("a publish is finished");
    assert_eq!(answer, Suspension::Ended);
    assert!(!progress.borrow().first_pass);
    assert_eq!(report.files.len(), FILES);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), FILES);
}

/// The output is on another disk than the work directory, so each file is copied there. The job is held
/// after its first file, the caller stops waiting for the shutdown, and the copy of the second ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_nobody_waits_for_any_more_ends_a_copy_and_the_next_run_finishes_it() {
    use std::os::unix::fs::MetadataExt;
    let source = files_source(&[("a.bin", 300_000), ("b.bin", 300_000)], 100_000);
    let other = Scratch::on_tmpfs("copied-to");
    let rig = Rig::plain(source).await;
    let device = |path: &std::path::Path| std::fs::metadata(path).unwrap().dev();
    if device(&other.root) == device(&rig.scratch.root) {
        println!("SKIP: no second filesystem");
        return;
    }
    let options = fusenet::JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..fusenet::JobOptions::new(other.out())
    };
    let listed = || {
        let mut names: Vec<_> = std::fs::read_dir(other.out().join("job"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let hold = Hold::new(rig.scratch.work(), Point::Publishing);
    let handle = rig.engine.submit(rig.nzb(), options.clone()).await.unwrap();
    until("the first file placed", || hold.reached()).await;

    let stopping = tokio::time::timeout(Duration::ZERO, rig.engine.clone().shutdown());
    assert!(stopping.await.is_err(), "the shutdown waits for the copy");
    drop(hold);
    let outcome = patiently(handle.wait()).await;
    assert!(
        matches!(outcome, Err(JobError::Interrupted { .. })),
        "{outcome:?}"
    );
    assert_eq!(
        listed(),
        ["a.bin"],
        "no half copy, and the first file stays"
    );

    let fetched = rig.server.stats().total_bodies();
    let engine = Engine::new(engine_config(&rig.server, false, rig.scratch.work(), 4)).unwrap();
    let handle = engine.submit(rig.nzb(), options).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.files.len(), 2);
    assert_eq!(listed(), ["a.bin", "b.bin"]);
    for (seed, name) in [(1, "a.bin"), (2, "b.bin")] {
        let copied = std::fs::read(other.out().join("job").join(name)).unwrap();
        assert_eq!(sha256(&copied), sha256(&noise(seed, 300_000)), "{name}");
    }
    assert_eq!(
        rig.server.stats().total_bodies(),
        fetched,
        "nothing is fetched again"
    );
}

/// Each of the four endings is forced once by order: a suspend that has its answer before the
/// stop is sent ends the job suspended, and one sent after the stop was acknowledged finds it
/// ended. Then the two race with random leads, and each answer must agree with the outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_racing_cancel_and_shutdown() {
    let mut dice = Dice(0xACE);
    for round in 0..28 {
        let rig = held_rig().await;
        let handle = rig
            .engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
            .await
            .unwrap();
        let work = rig.scratch.work().join(handle.id().to_string());
        let progress = handle.progress();
        until("some bytes", || progress.borrow().bytes_done > 0).await;
        let control = handle.controller();
        let rival = handle.controller();
        let late = handle.controller();
        let engine = rig.engine.clone();
        let by_cancel = round % 2 == 0;
        let stop = async move {
            if by_cancel {
                rival.cancel().await;
            } else {
                engine.shutdown().await;
            }
        };
        let answer = match round {
            0 | 1 => {
                let answer = patiently(control.suspend()).await;
                patiently(stop).await;
                assert_eq!(answer, Suspension::Suspended, "round {round}");
                answer
            }
            2 | 3 => {
                patiently(stop).await;
                let answer = patiently(control.suspend()).await;
                assert_eq!(answer, Suspension::Ended, "round {round}");
                answer
            }
            _ => {
                let lead = Duration::from_micros((dice.next() * 400.0) as u64);
                let suspend_first = round % 4 < 2;
                let suspending = tokio::spawn(async move {
                    if !suspend_first {
                        tokio::time::sleep(lead).await;
                    }
                    control.suspend().await
                });
                let stopping = tokio::spawn(async move {
                    if suspend_first {
                        tokio::time::sleep(lead).await;
                    }
                    stop.await;
                });
                patiently(stopping).await.unwrap();
                patiently(suspending).await.unwrap()
            }
        };
        let outcome = patiently(handle.wait()).await;
        match (answer, &outcome, by_cancel) {
            (Suspension::Suspended, Err(JobError::Suspended { .. }), _) => {
                assert!(work.join("journal").is_file());
            }
            (Suspension::Ended, Err(JobError::Cancelled), true) => assert!(!work.exists()),
            (Suspension::Ended, Err(JobError::Interrupted { .. }), false) => {
                assert!(work.join("journal").is_file());
            }
            other => panic!("round {round}: {other:?}"),
        }
        assert_eq!(
            patiently(late.suspend()).await,
            answer,
            "a suspend after the job ended gets the same answer"
        );
    }
}

// What `files` lists: every file of the job in every phase, and nothing once it ended.

fn stage_of(files: &[FileStatus], name: &str) -> FileStage {
    files
        .iter()
        .find(|file| file.name == name)
        .unwrap_or_else(|| panic!("{name} is not in {files:?}"))
        .stage
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_lists_every_file_while_queued_and_downloading_and_none_once_the_job_ended() {
    let source = files_source(&[("a.bin", 1_000_000), ("b.bin", 450_000)], 100_000);
    let held = Faults {
        hold: [source.message_id(0, 4)].into(),
        ..Faults::default()
    };
    let rig = Rig::start(source, held, false, 1).await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let second = rig
        .engine
        .submit(
            variant(&rig.nzb(), "second"),
            fusenet::JobOptions {
                name: Some("second".into()),
                ..rig.options(PostProcess::DownloadOnly)
            },
        )
        .await
        .unwrap();

    let queued = second.files().await.expect("a queued job lists its files");
    let listed: Vec<_> = queued
        .iter()
        .map(|file| {
            (
                file.file,
                file.name.as_str(),
                file.kind,
                file.segments,
                file.stage,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                fusenet::FileIndex::new(0),
                "a.bin",
                FileKind::Payload,
                10,
                FileStage::Queued
            ),
            (
                fusenet::FileIndex::new(1),
                "b.bin",
                FileKind::Payload,
                5,
                FileStage::Queued
            ),
        ]
    );
    assert!(queued.iter().all(|file| file.bytes_done == 0
        && file.segments_done == 0
        && file.segments_missing == 0
        && file.bytes > 0));

    // One connection fetches a.bin's articles in order and the server holds the fourth, so
    // a.bin is under way and b.bin waits until the test lifts the hold.
    let progress = first.progress();
    until("three articles", || progress.borrow().segments_done >= 3).await;
    let running = first.files().await.unwrap();
    let a = &running[0];
    assert_eq!(a.stage, FileStage::Downloading);
    assert_eq!((a.segments_done, a.bytes_done), (3, 300_000), "{a:?}");
    assert_eq!(a.bytes, 1_000_000, "the size its first article declared");
    assert_eq!(running[1].stage, FileStage::Queued);

    rig.server.set_faults(Faults::default());
    let control = first.controller();
    patiently(first.wait()).await.unwrap();
    assert_eq!(control.files().await, None);
    patiently(second.wait()).await.unwrap();
}

/// Waits until the job enters `state`.
async fn entered(events: &mut fusenet::EventReceiver, state: JobState) {
    while let Some(event) = patiently(events.recv()).await {
        if matches!(event, JobEvent::StateChanged { to, .. } if to == state) {
            return;
        }
    }
    panic!("the job ended before it was {state}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_answers_while_the_job_verifies_and_repairs() {
    const SLICE: usize = 128 * 1024;
    let mut post = support::post::RarPar2Post::new(noise(43, 16 * SLICE), SLICE, 4);
    // Repair needs two blocks and takes the smaller volume for them, so this one stays skipped.
    let spare = support::post::Par2Set::new(SLICE, &[("post.rar", &post.files[0].1)]).volume(4..12);
    post.files.push(("post.vol04+08.par2".to_owned(), spare));
    let source = post.source();
    let position = |name| {
        (0..source.file_count())
            .find(|&file| source.file_name(file) == Some(name))
            .unwrap()
    };
    let (rar, volume) = (position("post.rar"), position("post.vol00+04.par2"));
    let missing: HashSet<String> = [3, 9]
        .iter()
        .map(|&part| source.message_id(rar, part))
        .collect();
    // The server holds the volume repair fetches, so the job stays short of repairing, and so
    // running, until the test lets it go.
    let held: HashSet<String> = (1..=source.part_count(volume).unwrap())
        .map(|part| source.message_id(volume, part))
        .collect();
    let held_asks = |server: &TestServer| {
        let stats = server.stats();
        held.iter().map(|id| stats.body_count(id)).sum::<u64>()
    };
    // From the first verify to the end, post.rar has lost two segments, the index is in, and
    // the spare volume is skipped. Returns the volume repair fetches.
    let check = |files: Vec<FileStatus>| {
        let rar = files.iter().find(|file| file.name == "post.rar").unwrap();
        assert_eq!(rar.stage, FileStage::Done);
        assert_eq!(rar.bytes, post.files[0].1.len() as u64);
        assert_eq!((rar.segments, rar.segments_missing), (17, 2), "{rar:?}");
        assert_eq!(rar.segments_done, 15);
        assert_eq!(rar.bytes_done, rar.bytes - 2 * SLICE as u64);
        assert_eq!(stage_of(&files, "post.par2"), FileStage::Done);
        assert_eq!(stage_of(&files, "post.vol04+08.par2"), FileStage::Skipped);
        files
            .into_iter()
            .find(|file| file.name == "post.vol00+04.par2")
            .unwrap()
    };
    let rig = Rig::start(
        source,
        Faults {
            missing: missing.clone(),
            hold: held.clone(),
            ..Faults::default()
        },
        false,
        4,
    )
    .await;
    // Once the volume is in, the job is held as it starts to repair, so the question asked then
    // finds it repairing.
    let repair = Hold::new(rig.scratch.work(), Point::Repairing);
    let output_dir = rig.scratch.root.join("out");
    let handle = rig
        .engine
        .submit(
            rig.nzb(),
            fusenet::JobOptions {
                output_dir: output_dir.clone(),
                ..rig.options(PostProcess::Unpack)
            },
        )
        .await
        .unwrap();
    let control = handle.controller();
    let progress = handle.progress();
    let mut events = handle.events();

    entered(&mut events, JobState::Verifying).await;
    // Verifying may have asked for the volume already, but none of it can have come.
    let fetched = check(control.files().await.expect("the job runs"));
    assert_eq!(
        (fetched.segments_done, fetched.bytes_done),
        (0, 0),
        "{fetched:?}"
    );

    until("the job to ask for the volume", || {
        held_asks(&rig.server) > 0
    })
    .await;
    assert_eq!(progress.borrow().state, JobState::Downloading);
    let fetched = check(control.files().await.expect("the job runs"));
    assert_eq!(fetched.stage, FileStage::Downloading, "{fetched:?}");
    assert_eq!((fetched.segments_done, fetched.bytes_done), (0, 0));

    rig.server.set_faults(Faults {
        missing,
        ..Faults::default()
    });
    entered(&mut events, JobState::Repairing).await;
    until("the job held as it repairs", || repair.reached()).await;
    let fetched = check(control.files().await.expect("the job runs"));
    assert_eq!(fetched.stage, FileStage::Done, "{fetched:?}");
    assert_eq!(fetched.segments_done, fetched.segments);
    assert_eq!(fetched.bytes_done, fetched.bytes);
    drop(repair);
    patiently(handle.wait()).await.unwrap();
    assert_eq!(
        sha256_file(&output_dir.join("job/payload.bin")),
        sha256(&post.payload)
    );
}

// The server list: a submitted job keeps the list it was submitted with, the next one takes
// the list set since, and a server can be tried before it is in any list.

fn plain_server(server: &TestServer) -> ServerConfig {
    let mut config = ServerConfig::new("127.0.0.1", server.addr().port());
    config.tls = TlsMode::None;
    config.credentials = Some(Credentials::new(USER, PASSWORD));
    config.max_connections = 2;
    config
}

fn ports(servers: &[ServerConfig]) -> Vec<u16> {
    servers.iter().map(|server| server.port).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_keeps_the_servers_it_was_submitted_with_and_the_next_job_uses_the_new_ones() {
    let source = big_source();
    let start = |faults: Faults| {
        TestServer::start(ServerSetup {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults,
            ..ServerSetup::new(source.clone())
        })
    };
    let (old, new) = (start(slow()).await.unwrap(), start(slow()).await.unwrap());
    let scratch = Scratch::new("servers");
    let engine = Engine::new(Config::new(vec![plain_server(&old)], scratch.work())).unwrap();
    let nzb = source.nzb("news.test").into_bytes();
    let first = engine
        .submit(nzb.clone(), job_options(&scratch))
        .await
        .unwrap();
    assert_eq!(ports(first.servers()), [old.addr().port()]);
    let progress = first.progress();
    until("the first job's bytes", || progress.borrow().bytes_done > 0).await;

    engine.set_servers(vec![plain_server(&new)]).unwrap();
    let checks = engine.check_servers().await;
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].outcome, Ok(()));
    assert_eq!(new.stats().total_bodies(), 0, "a check fetches nothing");
    assert_eq!(
        new.stats().connections_opened,
        1,
        "the check logged in to the new list"
    );
    assert_eq!(ports(first.servers()), [old.addr().port()]);

    let second = engine
        .submit(
            variant(&nzb, "second"),
            fusenet::JobOptions {
                name: Some("second".into()),
                ..job_options(&scratch)
            },
        )
        .await
        .unwrap();
    assert_eq!(ports(second.servers()), [new.addr().port()]);
    old.set_faults(Faults::default());
    new.set_faults(Faults::default());
    let report = patiently(first.wait()).await.unwrap();
    assert_eq!(report.servers.len(), 1);
    let asked_old = old.stats().total_bodies();
    assert_eq!(
        asked_old, 30,
        "the first job ran on the list it was submitted with"
    );
    patiently(second.wait()).await.unwrap();
    assert_eq!(old.stats().total_bodies(), asked_old);
    // The second job starts the moment the first ends, so the new server is counted once both
    // are over: the second job's 30 articles, and none of the first's.
    assert_eq!(
        new.stats().total_bodies(),
        30,
        "the second job ran on the new list, and nothing of the first came from it"
    );
    assert_eq!(
        sha256_file(&scratch.out().join("second/a.bin")),
        source.expected_sha256(0).unwrap()
    );
}

#[tokio::test]
async fn a_server_list_the_engine_cannot_use_is_refused_and_the_old_one_stays() {
    let source = files_source(&[("a.bin", 200_000)], 100_000);
    let server = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let scratch = Scratch::new("servers-refused");
    let engine = Engine::new(Config::new(vec![plain_server(&server)], scratch.work())).unwrap();
    assert_eq!(engine.set_servers(Vec::new()), Err(ConfigError::NoServers));
    let mut closed = plain_server(&server);
    closed.max_connections = 0;
    assert_eq!(
        engine.set_servers(vec![plain_server(&server), closed]),
        Err(ConfigError::NoConnections {
            server: ServerId::new(1)
        })
    );
    let mut nameless = plain_server(&server);
    nameless.host = String::new();
    assert_eq!(
        engine.set_servers(vec![nameless]),
        Err(ConfigError::NoHost {
            server: ServerId::new(0)
        })
    );
    let handle = engine
        .submit(source.nzb("x").into_bytes(), job_options(&scratch))
        .await
        .unwrap();
    assert_eq!(ports(handle.servers()), [server.addr().port()]);
    patiently(handle.wait()).await.unwrap();
}

#[tokio::test]
async fn check_server_logs_in_to_a_server_no_engine_uses() {
    let source = files_source(&[("a.bin", 1_000)], 100_000);
    let server = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let tuning = Tuning::default();

    let good = fusenet::check_server(&plain_server(&server), &tuning)
        .await
        .unwrap();
    assert_eq!(good.outcome, Ok(()));
    assert_eq!(server.stats().auth_successes, 1);
    assert_eq!(server.stats().total_bodies(), 0);

    let mut wrong = plain_server(&server);
    wrong.credentials = Some(Credentials::new(USER, "wrong"));
    let refused = fusenet::check_server(&wrong, &tuning).await.unwrap();
    assert!(
        matches!(refused.outcome, Err(ServerFailure::AuthFailed(_))),
        "{refused:?}"
    );

    let gone = TestServer::start(ServerSetup::new(source)).await.unwrap();
    let mut nobody = plain_server(&gone);
    gone.shutdown().await;
    nobody.credentials = None;
    let unreachable = fusenet::check_server(&nobody, &tuning).await.unwrap();
    assert!(
        matches!(unreachable.outcome, Err(ServerFailure::Unreachable(_))),
        "{unreachable:?}"
    );

    let mut nameless = plain_server(&server);
    nameless.host = " ".into();
    assert_eq!(
        fusenet::check_server(&nameless, &tuning).await.unwrap_err(),
        ConfigError::NoHost {
            server: ServerId::new(0)
        }
    );
}

/// With no login to send, a check asks whether the server has an article nobody posted, which one
/// that wants a login refuses as it refuses a job's requests.
#[tokio::test]
async fn a_check_with_no_login_finds_the_server_that_wants_one_and_passes_the_one_that_does_not() {
    let source = files_source(&[("a.bin", 1_000)], 100_000);
    let start = |credentials: Option<(String, String)>, faults: Faults| {
        TestServer::start(ServerSetup {
            credentials,
            faults,
            ..ServerSetup::new(source.clone())
        })
    };
    let without_login = |server: &TestServer| {
        let mut config = plain_server(server);
        config.credentials = None;
        config
    };
    let tuning = Tuning::default();

    let closed = start(Some((USER.into(), PASSWORD.into())), Faults::default())
        .await
        .unwrap();
    let refused = fusenet::check_server(&without_login(&closed), &tuning)
        .await
        .unwrap();
    assert!(
        matches!(&refused.outcome, Err(ServerFailure::AuthFailed(text)) if text.contains("480")),
        "{refused:?}"
    );
    assert_eq!(closed.stats().auth_attempts, 0, "no login was tried");
    assert_eq!(closed.stats().total_bodies(), 0);

    let open = start(None, Faults::default()).await.unwrap();
    // Some servers answer 412 to any request before a GROUP, though the request names an article.
    let by_group = start(
        None,
        Faults {
            require_group: Some("alt.test".into()),
            ..Faults::default()
        },
    )
    .await
    .unwrap();
    for server in [&open, &by_group] {
        let check = fusenet::check_server(&without_login(server), &tuning)
            .await
            .unwrap();
        assert_eq!(check.outcome, Ok(()));
        assert_eq!(server.stats().quits, 1, "it says goodbye");
        assert_eq!(server.stats().total_bodies(), 0, "nothing is downloaded");
    }

    let engine = Engine::new(Config::new(
        vec![without_login(&open), without_login(&closed)],
        Scratch::new("check-no-login").work(),
    ))
    .unwrap();
    let checks = engine.check_servers().await;
    assert_eq!(checks[0].outcome, Ok(()));
    assert!(
        matches!(checks[1].outcome, Err(ServerFailure::AuthFailed(_))),
        "{checks:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_bytes_counts_the_wire_bytes_each_server_sent_in_this_run() {
    // The primary lacks every third article of a.bin, which the backup serves, and holds b.bin's
    // last, so the first run is still downloading when it is suspended.
    let source = files_source(&[("a.bin", 2_000_000), ("b.bin", 300_000)], 100_000);
    let lacking: HashSet<String> = (1..=20)
        .step_by(3)
        .map(|part| source.message_id(0, part))
        .collect();
    let b_last = source.message_id(1, 3);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                missing: lacking.clone(),
                hold: [b_last].into(),
                ..slow()
            },
            Faults::default(),
        ],
        2,
        quick(),
    )
    .await;
    let sent = |server: usize| farm.servers[server].stats().body_bytes;

    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    assert_eq!(handle.servers().len(), 2);
    let progress = handle.progress();
    assert_eq!(*progress.borrow().server_bytes, [0, 0]);
    until("six articles", || progress.borrow().segments_done >= 6).await;
    assert_eq!(handle.suspend().await, Suspension::Suspended);
    let first = progress.borrow().server_bytes.clone();
    assert!(first[0] > 0, "{first:?}");
    for server in 0..2 {
        assert!(
            first[server] <= sent(server),
            "the first run counted {first:?}, more than server {server} sent"
        );
    }

    farm.servers[0].set_faults(Faults {
        missing: lacking,
        ..Faults::default()
    });
    // What the first run's connections were sent is counted before the second run starts: the
    // held article goes out to its closed connection, and its session ends.
    until("the first run's sessions to end", || {
        farm.servers
            .iter()
            .all(|server| server.open_sessions() == 0)
    })
    .await;
    let before = [sent(0), sent(1)];
    let asked_before = [
        farm.servers[0].stats().total_bodies(),
        farm.servers[1].stats().total_bodies(),
    ];
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    patiently(handle.wait()).await.unwrap();
    let second = progress.borrow().server_bytes.clone();
    assert_eq!(
        *second,
        [sent(0) - before[0], sent(1) - before[1]],
        "a run counts its own bytes"
    );
    assert!(second[1] > 0, "the backup served what the primary lacks");
    // Every article either server was asked for in this run was answered one way or the other,
    // and the primary's refusals are the articles it lacks.
    let articles = progress.borrow().server_articles.clone();
    assert_eq!(articles.len(), 2);
    for server in 0..2 {
        let asked = farm.servers[server].stats().total_bodies() - asked_before[server];
        assert_eq!(
            u64::from(articles[server].fetched + articles[server].missing),
            asked,
            "server {server}: {articles:?}"
        );
    }
    assert!(
        articles[0].missing > 0 && articles[0].fetched > 0,
        "{articles:?}"
    );
    assert_eq!(articles[1].missing, 0, "{articles:?}");
    assert_eq!(
        articles[1].fetched, articles[0].missing,
        "the backup served each article the primary did not have"
    );
    farm.assert_identical();
}
