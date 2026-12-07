//! What each server sent, counted into `server_day` by the follower of each job (E-F18 of the
//! plan), against a real engine, store and NNTP server: the bytes and the articles of a run, added
//! as the run goes and when it ends, and every run of a job that is suspended and resumed counted
//! on its own, never as the largest of them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit;

use dispatch_kit::*;
use fusenet_server::domain::LiveStage;
use fusenet_server::domain::stats::DayCount;
use fusenet_testserver::Faults;

async fn rows(rig: &Rig) -> Vec<DayCount> {
    rig.store.server_days().await.unwrap()
}

/// What `server_day` holds for the one server, over every day: bytes, articles asked for,
/// articles that arrived.
async fn counted(rig: &Rig) -> (u64, u64, u64) {
    rows(rig).await.iter().fold((0, 0, 0), |sum, row| {
        assert_eq!(row.server, SERVER);
        (sum.0 + row.bytes, sum.1 + row.tried, sum.2 + row.ok)
    })
}

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(30_000),
        ..Faults::default()
    }
}

#[tokio::test]
async fn a_job_that_completes_counts_the_bytes_and_articles_the_server_sent_it_under_the_servers_name()
 {
    let rig = Rig::start(&[("a.bin", 250_000)]).await;
    let id = rig.add(1, 0).await;
    rig.completed(&id).await;
    let stats = rig.server.stats();
    let (bytes, tried, ok) = counted(&rig).await;
    assert!(
        bytes > 250_000,
        "{bytes}: the articles as they went over the wire"
    );
    assert_eq!(bytes, stats.body_bytes);
    assert_eq!(tried, stats.total_bodies());
    assert_eq!(ok, tried, "every article was there");
    let today =
        fusenet_server::domain::stats::Calendar::of(fusenet_server::domain::Timestamp::now()).today;
    assert!(
        rows(&rig).await.iter().all(|row| row.day <= today),
        "counted under a UTC day: {:?}",
        rows(&rig).await
    );
}

#[tokio::test]
async fn a_job_that_fails_still_counts_what_the_servers_sent_for_it() {
    let probe = source(&[("a.bin", 200_000)], 50_000);
    let rig = Rig::with(Setup {
        faults: Faults {
            missing: all_ids(&probe).into_iter().collect(),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 200_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    rig.failed(&id).await;
    let (bytes, tried, ok) = counted(&rig).await;
    assert_eq!(bytes, rig.server.stats().body_bytes);
    assert_eq!(tried, rig.server.stats().total_bodies());
    assert!(tried > 0, "the articles were asked for");
    assert_eq!(ok, 0, "and none arrived");
}

#[tokio::test]
async fn a_job_that_is_suspended_and_resumed_counts_each_run_and_the_sums_are_the_servers() {
    let rig = Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        ..Setup::new(&[("a.bin", 400_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    rig.eventually("the job has fetched something", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&id)
            .is_some_and(|job| job.bytes_done > 60_000)
    })
    .await;
    // The queue's pause holds the job in place and its articles in flight land, so that nothing is
    // on the wire when the job's own pause ends the run: the server's count is then the engine's.
    rig.dispatcher.pause_all(None).await.unwrap();
    rig.eventually("the job is paused in place", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&id)
            .is_some_and(|job| job.stage == LiveStage::PausedInPlace)
    })
    .await;
    rig.answered_all().await;
    rig.eventually(
        "the engine to have counted every byte the server sent",
        async || counted(&rig).await.0 == rig.server.stats().body_bytes,
    )
    .await;
    rig.dispatcher.pause_job(&id).await.unwrap();
    rig.eventually("the first run is over", async || {
        rig.row(&id).await.paused && rig.dispatcher.board().view().job(&id).is_none()
    })
    .await;
    let first = counted(&rig).await.0;
    assert!(first > 0);
    assert_eq!(
        first,
        rig.server.stats().body_bytes,
        "everything the server sent the first run is counted"
    );
    rig.dispatcher.resume_all().await.unwrap();
    rig.dispatcher.resume_job(&id).await.unwrap();
    rig.completed(&id).await;
    let (bytes, tried, _) = counted(&rig).await;
    assert!(
        bytes > first,
        "the second run added its own: {first} then {bytes}"
    );
    assert_eq!(
        bytes,
        rig.server.stats().body_bytes,
        "the sum of the runs is what the server sent, not the larger of them"
    );
    assert_eq!(
        tried,
        rig.server.stats().total_bodies(),
        "every article was asked for, answered, and counted once"
    );
}

#[tokio::test]
async fn bytes_are_in_the_store_while_a_job_is_still_downloading() {
    let rig = Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        ..Setup::new(&[("a.bin", 600_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    rig.eventually("a flush while the job runs", async || {
        counted(&rig).await.0 > 0
    })
    .await;
    assert!(
        !matches!(
            rig.row(&id).await.phase,
            fusenet_server::domain::Phase::Finished(_)
        ),
        "the job is still running"
    );
    rig.completed(&id).await;
    assert_eq!(counted(&rig).await.0, rig.server.stats().body_bytes);
}

#[tokio::test]
async fn two_jobs_one_after_the_other_add_up_and_a_restart_keeps_what_was_counted() {
    let rig = Rig::start(&[("a.bin", 120_000), ("b.bin", 120_000)]).await;
    let first = rig.add(1, 0).await;
    rig.completed(&first).await;
    let after_one = counted(&rig).await.0;
    assert_eq!(after_one, rig.server.stats().body_bytes);
    let (data, places, setup) = rig.stop().await;
    let rig = Rig::reopen((data, places, setup)).await;
    assert_eq!(counted(&rig).await.0, after_one);
    let second = rig.add(2, 1).await;
    rig.completed(&second).await;
    assert!(counted(&rig).await.0 > after_one);
}
