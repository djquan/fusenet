//! Pausing, cancelling and shutting down while servers are failing, backing off or sitting in
//! the penalty box, and while files are being moved into the output directory. Every stop
//! has a time bound.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use fusenet::{JobError, JobState, PostProcess, Tuning};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

/// Every request fails, and the first backoff is long enough to stop in the middle of it.
fn failing() -> Faults {
    Faults {
        transient_400_every: Some(1),
        ..Faults::default()
    }
}

fn patient(backoff: Duration, penalty: Duration) -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.backoff_initial = backoff;
    tuning.backoff_max = backoff * 4;
    tuning.penalty = penalty;
    tuning.stall_limit = Duration::from_secs(600);
    tuning
}

fn post() -> ArticleSource {
    files_source(&[("a.bin", 1_000_000)], 10_000)
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

const BOUND: Duration = Duration::from_secs(2);

#[tokio::test]
async fn cancel_in_the_middle_of_a_backoff_returns_at_once_and_removes_the_work_directory() {
    let farm = Farm::start(
        post(),
        vec![failing()],
        1,
        patient(Duration::from_secs(30), Duration::from_secs(30)),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let work = farm.scratch.work().join(handle.id().to_string());
    until("the first failure", || {
        farm.servers[0].stats().total_bodies() >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        farm.servers[0].stats().connections_opened,
        1,
        "it is backing off"
    );
    let started = Instant::now();
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert!(started.elapsed() < BOUND, "{:?}", started.elapsed());
    assert!(!work.exists());
    assert!(!farm.scratch.out().join("job").exists());
}

#[tokio::test]
async fn cancel_in_the_middle_of_a_penalty_returns_at_once() {
    let farm = Farm::start(
        post(),
        vec![failing()],
        1,
        patient(Duration::from_millis(10), Duration::from_secs(30)),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let work = farm.scratch.work().join(handle.id().to_string());
    until("the penalty", || {
        farm.servers[0].stats().connections_opened >= 5
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        farm.servers[0].stats().connections_opened,
        5,
        "the server is left alone"
    );
    let started = Instant::now();
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert!(started.elapsed() < BOUND, "{:?}", started.elapsed());
    assert!(!work.exists());
}

#[tokio::test]
async fn pausing_during_a_backoff_makes_no_connection_until_the_job_resumes() {
    let farm = Farm::start(
        post(),
        vec![failing()],
        1,
        patient(Duration::from_millis(300), Duration::from_secs(30)),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first failure", || {
        farm.servers[0].stats().total_bodies() >= 1
    })
    .await;
    handle.pause().await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    let held = farm.servers[0].stats().connections_opened;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        farm.servers[0].stats().connections_opened,
        held,
        "the backoff ended while the job was paused and nothing connected"
    );
    assert_eq!(progress.borrow().state, JobState::Paused);
    farm.servers[0].set_faults(Faults::default());
    handle.resume().await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.len() <= 1, "{:?}", report.missing);
    assert!(farm.servers[0].stats().connections_opened > held);
}

#[tokio::test]
async fn pausing_during_a_penalty_holds_through_its_end_and_resuming_carries_on() {
    let farm = Farm::start(
        post(),
        vec![failing()],
        1,
        patient(Duration::from_millis(5), Duration::from_millis(600)),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    until("the penalty", || {
        farm.servers[0].stats().connections_opened >= 5
    })
    .await;
    handle.pause().await;
    let held = farm.servers[0].stats().connections_opened;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(farm.servers[0].stats().connections_opened, held);
    farm.servers[0].set_faults(Faults::default());
    handle.resume().await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.len() <= 1, "{:?}", report.missing);
}

#[tokio::test]
async fn a_pause_lets_the_fetches_under_way_finish_even_when_they_then_fail() {
    let source = files_source(&[("a.bin", 600_000)], 50_000);
    let farm = Farm::start(
        source,
        vec![Faults {
            slow_bytes_per_sec: Some(200_000),
            ..Faults::default()
        }],
        2,
        patient(Duration::from_millis(5), Duration::from_millis(100)),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    until("both connections asking", || {
        farm.servers[0].stats().total_bodies() >= 2
    })
    .await;
    handle.pause().await;
    farm.servers[0].set_faults(Faults {
        disconnect_mid_body: farm.every_id().into_iter().collect(),
        ..Faults::default()
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let asked = farm.servers[0].stats().total_bodies();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        farm.servers[0].stats().total_bodies(),
        asked,
        "nothing new is asked while paused"
    );
    farm.servers[0].set_faults(Faults::default());
    handle.resume().await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    farm.assert_identical();
}

#[tokio::test]
async fn a_shutdown_closes_every_connection_at_once_even_while_articles_are_on_their_way() {
    let source = files_source(&[("a.bin", 3_000_000)], 50_000);
    let farm = Farm::start(
        source,
        vec![Faults {
            slow_bytes_per_sec: Some(20_000),
            ..Faults::default()
        }],
        4,
        Tuning::quick(),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    until("every connection asking", || {
        farm.servers[0].stats().total_bodies() >= 4
    })
    .await;
    let started = Instant::now();
    farm.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(farm.servers[0].stats().connections_opened, 4);
}

#[tokio::test]
async fn a_job_that_completes_says_goodbye_on_every_connection() {
    let source = files_source(&[("a.bin", 1_000_000)], 50_000);
    let farm = Farm::start(source, vec![Faults::default()], 4, Tuning::quick()).await;
    let (result, _) = farm.run().await;
    result.unwrap();
    until("a QUIT for every connection", || {
        let stats = farm.servers[0].stats();
        stats.connections_opened > 0 && stats.quits == stats.connections_opened
    })
    .await;
}

#[tokio::test]
async fn a_shutdown_does_not_wait_for_a_server_that_has_stopped_answering() {
    let source = files_source(&[("a.bin", 300_000)], 50_000);
    let ids: Vec<String> = (1..=source.part_count(0).unwrap())
        .map(|part| source.message_id(0, part))
        .collect();
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(30);
    tuning.article_deadline_floor = Duration::from_secs(60);
    let farm = Farm::start(
        source,
        vec![Faults {
            stall: ids.into_iter().collect(),
            ..Faults::default()
        }],
        2,
        tuning,
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    until("both connections stuck", || {
        farm.servers[0].stats().total_bodies() >= 2
    })
    .await;
    let started = Instant::now();
    farm.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_cancel_as_the_download_ends_leaves_a_whole_output_or_none_and_never_a_work_directory() {
    let files: Vec<(String, usize)> = (0..400).map(|n| (format!("f{n:03}.bin"), 100)).collect();
    let borrowed: Vec<(&str, usize)> = files.iter().map(|(n, l)| (n.as_str(), *l)).collect();
    for round in 0..5 {
        let farm = Farm::start(
            files_source(&borrowed, 1000),
            vec![Faults::default()],
            4,
            Tuning::quick(),
        )
        .await;
        let options = fusenet::JobOptions {
            post_process: PostProcess::DownloadOnly,
            ..farm.options()
        };
        let handle = farm.engine.submit(farm.nzb(), options).await.unwrap();
        let work = farm.scratch.work().join(handle.id().to_string());
        let progress = handle.progress();
        until("the last segment", || {
            let snapshot = progress.borrow();
            snapshot.segments_done == snapshot.segments_total && snapshot.segments_total > 0
        })
        .await;
        let started = Instant::now();
        handle.cancel().await;
        let result = patiently(handle.wait()).await;
        assert!(
            started.elapsed() < BOUND,
            "round {round}: {:?}",
            started.elapsed()
        );
        assert!(!work.exists(), "round {round}");
        let out = farm.scratch.out().join("job");
        match result {
            Err(JobError::Cancelled) => assert!(!out.exists(), "round {round}: half an output"),
            Ok(report) => {
                assert_eq!(report.files.len(), 400, "round {round}");
                assert_eq!(std::fs::read_dir(&out).unwrap().count(), 400);
            }
            Err(other) => panic!("round {round}: {other:?}"),
        }
    }
}
