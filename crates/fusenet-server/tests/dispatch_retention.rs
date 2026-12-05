//! `history_retention` against a real dispatcher, engine and store: finished jobs past it leave
//! history as a job ends, as the clock passes, and as the setting is edited, and what the engine
//! left for a failed one goes with it while the folder of a completed one stays.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;
use crate::jobs_kit;

use std::path::PathBuf;

use common::nzo;
use dispatch_kit::*;
use fusenet_config::HistoryRetention;
use fusenet_server::domain::{FailKind, Timestamp};
use fusenet_server::store::HistoryQuery;
use fusenet_testserver::Faults;
use jobs_kit::{add_waiting, completion, failure, post_input};

const DAY: i64 = 86_400;

async fn in_history(rig: &Rig) -> usize {
    rig.store
        .history(HistoryQuery {
            archived: true,
            ..HistoryQuery::default()
        })
        .await
        .unwrap()
        .total as usize
        + rig
            .store
            .history(HistoryQuery::default())
            .await
            .unwrap()
            .total as usize
}

/// A finished job made in the store, `days` days ago, for the dispatcher to find in history.
async fn finished_days_ago(rig: &Rig, n: u32, days: i64, ok: bool) {
    let id = add_waiting(&rig.store, n).await;
    rig.store.submit(&id, Timestamp::now()).await.unwrap();
    let finished = Timestamp::from_secs(Timestamp::now().secs() - days * DAY);
    if ok {
        rig.store.begin_moving(&id, post_input()).await.unwrap();
        let mut done = completion();
        done.finished = finished;
        rig.store.complete(&id, done).await.unwrap();
    } else {
        let mut failed = failure(FailKind::Damaged);
        failed.finished = finished;
        rig.store.fail(&id, failed).await.unwrap();
    }
}

/// A rig with no engine, so that the jobs made in the store are left alone.
async fn quiet(retention: HistoryRetention) -> Rig {
    Rig::with(Setup {
        engine: false,
        history_retention: retention,
        ..Setup::new(&[("a.bin", 10_000)])
    })
    .await
}

#[tokio::test]
async fn jobs_older_than_the_setting_leave_history_as_the_clock_passes() {
    let rig = quiet(HistoryRetention::Days(2)).await;
    finished_days_ago(&rig, 1, 10, true).await;
    finished_days_ago(&rig, 2, 3, false).await;
    finished_days_ago(&rig, 3, 1, true).await;
    rig.eventually("the two old jobs are gone", async || {
        in_history(&rig).await == 1
    })
    .await;
    assert!(rig.store.job(&nzo(3)).await.unwrap().is_some());
}

#[tokio::test]
async fn a_setting_that_is_edited_applies_without_a_restart() {
    let rig = quiet(HistoryRetention::All).await;
    for n in 1..=4 {
        finished_days_ago(&rig, n, i64::from(n) * 3, true).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    assert_eq!(in_history(&rig).await, 4, "all keeps every job");
    rig.set_history_retention(HistoryRetention::Number(3));
    rig.eventually("down to three", async || in_history(&rig).await == 3)
        .await;
    rig.set_history_retention(HistoryRetention::Days(7));
    rig.eventually("down to the two that are under a week old", async || {
        in_history(&rig).await == 2
    })
    .await;
    rig.set_history_retention(HistoryRetention::All);
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    assert_eq!(in_history(&rig).await, 2, "nothing comes back");
}

#[tokio::test]
async fn a_job_that_ends_pushes_the_oldest_out_and_its_folder_stays_on_the_disk() {
    let rig = Rig::with(Setup {
        history_retention: HistoryRetention::Number(2),
        ..Setup::new(&[("a.bin", 60_000), ("b.bin", 60_000), ("c.bin", 60_000)])
    })
    .await;
    let first = rig.add(1, 0).await;
    rig.completed(&first).await;
    let second = rig.add(2, 1).await;
    rig.completed(&second).await;
    assert_eq!(in_history(&rig).await, 2);
    let third = rig.add(3, 2).await;
    rig.completed(&third).await;
    rig.eventually("the first job has left history", async || {
        rig.store.job(&first).await.unwrap().is_none()
    })
    .await;
    assert_eq!(in_history(&rig).await, 2);
    for n in 1..=3 {
        assert!(
            rig.folder(n).is_dir(),
            "the folder of job {n} is the user's, whatever history says"
        );
    }
}

#[tokio::test]
async fn what_the_engine_left_for_a_failed_job_goes_with_its_row_and_nothing_else_does() {
    let probe = source(&[("a.bin", 100_000), ("b.bin", 60_000)], 50_000);
    let lost: std::collections::HashSet<String> =
        (1..=2).map(|part| probe.message_id(0, part)).collect();
    let rig = Rig::with(Setup {
        faults: Faults {
            missing: lost,
            ..Faults::default()
        },
        history_retention: HistoryRetention::Number(1),
        ..Setup::new(&[("a.bin", 100_000), ("b.bin", 60_000)])
    })
    .await;
    let failing = rig.add(1, 0).await;
    rig.failed(&failing).await;
    let work: PathBuf = rig.work_dir_of(&failing).await;
    assert!(
        work.is_dir(),
        "a failed job keeps its files until its row goes"
    );
    let fine = rig.add(2, 1).await;
    rig.completed(&fine).await;
    rig.eventually("the failed job has left history", async || {
        rig.store.job(&failing).await.unwrap().is_none()
    })
    .await;
    rig.eventually("and its work directory with it", async || !work.exists())
        .await;
    assert!(rig.folder(2).is_dir());
    rig.assert_delivered(2, 1);
}
