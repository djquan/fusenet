//! Pausing, cancelling, queueing, shutting down and failing: what a caller can do to a job
//! and what a broken server does to it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use fusenet::{
    Config, ConfigError, Credentials, Engine, JobControl, JobError, JobEvent, JobState, JobWarning,
    MissingReason, PostProcess, ServerConfig, ServerFailure, ServerId, SubmitError, TlsMode,
    Tuning,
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
