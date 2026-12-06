//! Pausing, cancelling, queueing, shutting down and failing: what a caller can do to a job
//! and what a broken server does to it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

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

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn big_source() -> ArticleSource {
    files_source(&[("a.bin", 3_000_000)], 100_000)
}

#[tokio::test]
async fn cancel_stops_the_job_and_deletes_its_work_directory() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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
    let mut last = (0, 0);
    let mut calm = 0;
    while calm < 10 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let now = (
            progress.borrow().bytes_done,
            rig.server.stats().total_bodies(),
        );
        calm = if now == last { calm + 1 } else { 0 };
        last = now;
    }
    assert!(last.0 < 3_000_000, "paused too late to prove anything");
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

#[tokio::test]
async fn a_paused_job_can_be_cancelled() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clone_of_the_controller_pauses_resumes_and_cancels_while_another_task_awaits_the_job() {
    assert_remote::<JobControl>();
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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
    tokio::time::sleep(Duration::from_millis(300)).await;
    let paused_at = progress.borrow().bytes_done;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        progress.borrow().bytes_done,
        paused_at,
        "a paused job fetches nothing"
    );
    assert!(!follower.is_finished(), "pausing does not end the job");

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
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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

fn post_processing(state: JobState) -> bool {
    matches!(
        state,
        JobState::Verifying | JobState::Repairing | JobState::Extracting
    )
}

/// Runs a post that needs repair and stops it as soon as the job says it is verifying,
/// repairing or extracting. Whatever the stop catches, the job ends in a final state that it
/// both reports and announces. Returns whether the stop caught the job in post-processing:
/// it can also come too late, or while the job fetches recovery volumes verifying asked for.
async fn stop_during_post_processing(stopper: Stopper) -> bool {
    let rig = Rig::plain(fixture("dod2-repair", &[])).await;
    let nzb = without_segments_containing(&rig.nzb(), &rig.ids_of(0)[2]);
    let handle = rig
        .engine
        .submit(nzb, rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let progress = handle.progress();
    let mut events = handle.events();
    let mut seen = Vec::new();
    loop {
        let event = patiently(events.recv())
            .await
            .expect("the job ended before post-processing");
        let post = matches!(event, JobEvent::StateChanged { to, .. } if post_processing(to));
        seen.push(event);
        if post {
            break;
        }
    }
    match stopper {
        Stopper::Cancel => handle.cancel().await,
        Stopper::Shutdown => rig.engine.clone().shutdown().await,
    }
    let result = patiently(handle.wait()).await;
    seen.extend(drain(events).await);
    let last = states(&seen).last().copied().unwrap();
    let landed = match (stopper, result) {
        (_, Ok(_)) => {
            assert_eq!(last.1, JobState::Completed);
            false
        }
        (Stopper::Cancel, Err(JobError::Cancelled)) => {
            assert!(!work.exists(), "a cancelled job keeps nothing");
            true
        }
        (Stopper::Shutdown, Err(JobError::Interrupted { work_dir })) => {
            assert_eq!(work_dir, work);
            assert!(
                work.join("journal").is_file(),
                "an interrupted job keeps its work"
            );
            true
        }
        (stopper, Err(error)) => panic!("{stopper:?}: {error}"),
    };
    if landed {
        assert_eq!(
            last.1,
            JobState::Cancelled,
            "{stopper:?}: {:?}",
            states(&seen)
        );
        assert!(!rig.scratch.out().join("job").exists());
    }
    assert_eq!(progress.borrow().state, last.1, "{stopper:?}");
    landed && post_processing(last.0)
}

/// Post-processing a small post is quick, so a stop can miss it; a few tries catch it.
async fn a_stop_during_post_processing_ends_the_job_cancelled(stopper: Stopper) {
    let mut caught = 0;
    for _ in 0..8 {
        if stop_during_post_processing(stopper).await {
            caught += 1;
        }
    }
    assert!(caught > 0, "{stopper:?} never caught post-processing");
}

#[tokio::test]
async fn a_cancel_during_post_processing_ends_the_job_cancelled() {
    a_stop_during_post_processing_ends_the_job_cancelled(Stopper::Cancel).await;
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
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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
        let rig = Rig::start(big_source(), slow(), false, 2).await;
        let submitted = rig
            .engine
            .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly));
        let (submitted, ()) = tokio::join!(submitted, rig.engine.clone().shutdown());
        match submitted {
            Err(SubmitError::EngineShutDown) => {}
            Ok(handle) => {
                let outcome = tokio::time::timeout(Duration::from_secs(2), handle.wait())
                    .await
                    .expect("the job outlived the shutdown that was supposed to stop it");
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
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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
    let outcome = tokio::time::timeout(Duration::from_secs(5), handle.wait())
        .await
        .expect("the job kept running after its engine was dropped");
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

/// Times a suspend.
async fn timed_suspend(control: &JobControl) -> (Suspension, Duration) {
    let started = std::time::Instant::now();
    let answer = patiently(control.suspend()).await;
    (answer, started.elapsed())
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_while_downloading_frees_the_slot_at_once() {
    let source = files_source(&[("a.bin", 2_000_000), ("b.bin", 600_000)], 100_000);
    // Four connections with two requests in flight each: at most 8 articles are in flight.
    let farm = Farm::start_pipelined(source, vec![(slow(), None)], 4, 2, Tuning::default()).await;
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
    until("seven articles of a.bin", || {
        progress.borrow().segments_done >= 7
    })
    .await;
    assert!(progress.borrow().first_pass);
    let (answer, took) = timed_suspend(&control).await;
    let b = farm.engine.submit(b_nzb, b_options).await;
    assert_eq!(answer, Suspension::Suspended);
    assert!(took < Duration::from_millis(50), "suspend took {took:?}");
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
    let kept = progress.borrow().segments_done;

    // The slot is free: b.bin starts at once and runs to its end.
    let b = b.expect("the job after a suspended one is taken at once");
    let b_progress = b.progress();
    until("b.bin to download", || {
        b_progress.borrow().state == JobState::Downloading
    })
    .await;
    patiently(b.wait()).await.unwrap();

    // a.bin resumes and fetches again only what was in flight.
    let handle = farm.engine.submit(a_nzb, farm.options()).await.unwrap();
    assert_eq!(handle.progress().borrow().state, JobState::Queued);
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.resumed_segments >= kept, "{report:?}");
    let twice = fetched_twice(&farm.servers[0], &farm.ids_of(0));
    assert!(twice <= in_flight, "{twice} articles fetched twice");
    eprintln!("suspend took {took:?}, {twice} articles fetched twice of {in_flight} in flight");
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
    // An article takes two seconds, so no cycle finishes the job.
    let faults = Faults {
        slow_bytes_per_sec: Some(50_000),
        ..Faults::default()
    };
    let rig = Rig::start(big_source(), faults, false, 2).await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_answer_agrees_with_outcome_whenever_it_lands() {
    let rig = Rig::plain(fixture("dod4-stored-multivolume", &[])).await;
    let options = |run: usize| fusenet::JobOptions {
        output_dir: rig.scratch.root.join(format!("out-{run}")),
        ..rig.options(PostProcess::Unpack)
    };
    let started = std::time::Instant::now();
    let handle = rig.engine.submit(rig.nzb(), options(0)).await.unwrap();
    let id = handle.id();
    patiently(handle.wait()).await.unwrap();
    let whole = started.elapsed();
    let reference = listing(&rig.scratch.root.join("out-0/job"));
    rig.engine.acknowledge(id).await.unwrap();

    let mut dice = Dice(0x5EED);
    let (mut suspended, mut ended) = (0, 0);
    for run in 1..=60 {
        let handle = rig.engine.submit(rig.nzb(), options(run)).await.unwrap();
        let control = handle.controller();
        let follower = tokio::spawn(handle.wait());
        tokio::time::sleep(whole.mul_f64(1.2 * dice.next())).await;
        let answer = patiently(control.suspend()).await;
        let outcome = follower.await.unwrap();
        match (answer, &outcome) {
            (Suspension::Suspended, Err(JobError::Suspended { .. })) => {
                suspended += 1;
                let handle = rig.engine.submit(rig.nzb(), options(run)).await.unwrap();
                patiently(handle.wait()).await.unwrap();
            }
            (Suspension::Ended, Ok(_)) => ended += 1,
            other => panic!("run {run}: the answer and the outcome disagree: {other:?}"),
        }
        assert_eq!(
            listing(&rig.scratch.root.join(format!("out-{run}/job"))),
            reference,
            "run {run}"
        );
        rig.engine.acknowledge(id).await.unwrap();
    }
    assert!(
        suspended > 0 && ended > 0,
        "{suspended} suspended, {ended} ended"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_of_a_queued_job() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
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
    let (answer, took) = timed_suspend(&second.controller()).await;
    assert_eq!(answer, Suspension::Suspended);
    assert!(took < Duration::from_millis(50), "suspend took {took:?}");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_of_a_paused_job() {
    let rig = Rig::start(big_source(), slow(), false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::DownloadOnly))
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first bytes", || progress.borrow().bytes_done > 0).await;
    handle.pause().await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    assert!(progress.borrow().first_pass);
    let events = handle.events();
    let (answer, took) = timed_suspend(&handle.controller()).await;
    assert_eq!(answer, Suspension::Suspended);
    assert!(took < Duration::from_millis(50), "suspend took {took:?}");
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
    let rig = Rig::start(source, faults, false, 8).await;
    let options = |attempt: usize| fusenet::JobOptions {
        output_dir: rig.scratch.root.join(format!("out-{attempt}")),
        ..rig.options(PostProcess::Unpack)
    };
    let mut caught = std::collections::BTreeMap::new();
    let wanted = [
        Stage::Verifying,
        Stage::RecoveryFetch,
        Stage::Repairing,
        Stage::Extracting,
    ];
    for attempt in 0..8 {
        if wanted.iter().all(|stage| caught.contains_key(stage)) {
            break;
        }
        // Runs the job until it completes, suspending it the first time each run enters a stage
        // not caught yet. A resumed run verifies every byte again, so its verify is long.
        let mut runs = 0;
        loop {
            runs += 1;
            assert!(runs < 10, "the job never completed");
            let handle = rig
                .engine
                .submit(rig.nzb(), options(attempt))
                .await
                .unwrap();
            let id = handle.id();
            let control = handle.controller();
            let progress = handle.progress();
            let mut events = handle.events();
            let follower = tokio::spawn(handle.wait());
            let (mut after_post, mut current, mut stopped) = (false, None, None);
            let mut asked = None;
            while let Some(event) = patiently(events.recv()).await {
                let JobEvent::StateChanged { from, to } = event else {
                    continue;
                };
                if to == JobState::Cancelled {
                    stopped = current;
                    continue;
                }
                current = Stage::entered(from, to, after_post);
                after_post |= matches!(
                    to,
                    JobState::Verifying | JobState::Repairing | JobState::Extracting
                );
                if asked.is_none()
                    && let Some(stage) = current
                    && !caught.contains_key(&stage)
                {
                    asked = Some(timed_suspend(&control).await);
                }
            }
            let outcome = follower.await.unwrap();
            let Some((answer, took)) = asked else {
                outcome.unwrap();
                rig.engine.acknowledge(id).await.unwrap();
                break;
            };
            assert_eq!(
                answer == Suspension::Suspended,
                matches!(outcome, Err(JobError::Suspended { .. })),
                "the answer agrees with the outcome: {outcome:?}"
            );
            if answer == Suspension::Ended {
                outcome.unwrap();
                rig.engine.acknowledge(id).await.unwrap();
                break;
            }
            let stopped = stopped.expect("a suspended job stopped in a stage");
            assert!(
                took < Duration::from_millis(250),
                "suspend in {stopped:?} took {took:?}"
            );
            assert!(
                !progress.borrow().first_pass,
                "past the first download in {stopped:?}"
            );
            caught.entry(stopped).or_insert(took);
        }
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
            "attempt {attempt}"
        );
    }
    for stage in wanted {
        assert!(
            caught.contains_key(&stage),
            "{stage:?} never caught: {caught:?}"
        );
    }
    eprintln!("suspend latency by stage: {caught:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_during_publish_completes_the_job_and_answers_ended() {
    // Many small files make the move into the output directory take a while.
    const FILES: usize = 1_500;
    let names: Vec<String> = (0..FILES).map(|n| format!("f{n:04}.bin")).collect();
    let specs: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 2_000)).collect();
    let rig = Rig::start(files_source(&specs, 100_000), Faults::default(), false, 8).await;
    let mut caught = false;
    for attempt in 0..5 {
        let options = fusenet::JobOptions {
            output_dir: rig.scratch.root.join(format!("out-{attempt}")),
            ..rig.options(PostProcess::DownloadOnly)
        };
        let target = options.output_dir.join("job");
        let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
        let id = handle.id();
        let progress = handle.progress();
        let mut placed = None;
        while progress.borrow().state != JobState::Completed {
            if let Ok(entries) = std::fs::read_dir(&target) {
                placed = Some(entries.count());
                break;
            }
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
        let answer = patiently(handle.suspend()).await;
        let report = ended(handle).await.expect("a publish is finished");
        assert_eq!(answer, Suspension::Ended);
        assert!(!progress.borrow().first_pass);
        assert_eq!(report.files.len(), FILES);
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), FILES);
        caught |= placed.is_some_and(|placed| placed < FILES);
        rig.engine.acknowledge(id).await.unwrap();
        if caught {
            break;
        }
    }
    assert!(caught, "no suspend reached the job while it published");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_racing_cancel_and_shutdown() {
    let mut dice = Dice(0xACE);
    let mut seen = std::collections::BTreeSet::new();
    for round in 0..24 {
        let rig = Rig::start(big_source(), slow(), false, 2).await;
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
        let lead = Duration::from_micros((dice.next() * 400.0) as u64);
        let suspend_first = round % 2 == 0;
        let by_cancel = round % 4 < 2;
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
            if by_cancel {
                rival.cancel().await;
            } else {
                engine.shutdown().await;
            }
        });
        let outcome = patiently(handle.wait()).await;
        let answer = patiently(suspending).await.unwrap();
        patiently(stopping).await.unwrap();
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
        seen.insert((by_cancel, answer == Suspension::Suspended));
        assert_eq!(
            patiently(late.suspend()).await,
            answer,
            "a suspend after the job ended gets the same answer"
        );
    }
    assert_eq!(seen.len(), 4, "each of the four endings happened: {seen:?}");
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
    let rig = Rig::start(source, Faults::default(), false, 4).await;
    // Nothing holds the job once the volume is in, so it can end before the question asked when
    // it starts repairing arrives. Then it runs again.
    for attempt in 0.. {
        assert!(
            attempt < 5,
            "every run ended before it was asked while repairing"
        );
        rig.server.set_faults(Faults {
            missing: missing.clone(),
            hold: held.clone(),
            ..Faults::default()
        });
        let asked_before = held_asks(&rig.server);
        let output_dir = rig.scratch.root.join(format!("out-{attempt}"));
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
            held_asks(&rig.server) > asked_before
        })
        .await;
        assert_eq!(progress.borrow().state, JobState::Downloading);
        let fetched = check(control.files().await.expect("the job runs"));
        assert_eq!(fetched.stage, FileStage::Downloading, "{fetched:?}");
        assert_eq!((fetched.segments_done, fetched.bytes_done), (0, 0));

        rig.server.set_faults(Faults {
            missing: missing.clone(),
            ..Faults::default()
        });
        entered(&mut events, JobState::Repairing).await;
        let repairing = control.files().await;
        let report = patiently(handle.wait()).await.unwrap();
        assert_eq!(
            sha256_file(&output_dir.join("job/payload.bin")),
            sha256(&post.payload)
        );
        rig.engine.acknowledge(report.id).await.unwrap();
        if let Some(files) = repairing {
            let fetched = check(files);
            assert_eq!(fetched.stage, FileStage::Done, "{fetched:?}");
            assert_eq!(fetched.segments_done, fetched.segments);
            assert_eq!(fetched.bytes_done, fetched.bytes);
            break;
        }
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_bytes_counts_the_wire_bytes_each_server_sent_in_this_run() {
    // The primary lacks every third article of a.bin, which the backup serves.
    let source = files_source(&[("a.bin", 2_000_000), ("b.bin", 300_000)], 100_000);
    let lacking: HashSet<String> = (1..=20)
        .step_by(3)
        .map(|part| source.message_id(0, part))
        .collect();
    let farm = Farm::start(
        source,
        vec![
            Faults {
                missing: lacking.clone(),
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

    let before = [sent(0), sent(1)];
    let asked_before = [
        farm.servers[0].stats().total_bodies(),
        farm.servers[1].stats().total_bodies(),
    ];
    farm.servers[0].set_faults(Faults {
        missing: lacking,
        ..Faults::default()
    });
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    assert_eq!(
        *progress.borrow().server_bytes,
        [0, 0],
        "a run counts its own bytes"
    );
    patiently(handle.wait()).await.unwrap();
    let second = progress.borrow().server_bytes.clone();
    assert_eq!(*second, [sent(0) - before[0], sent(1) - before[1]]);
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
