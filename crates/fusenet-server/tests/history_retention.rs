//! `history_retention` in the store, on a real database: the writer deletes the finished jobs that
//! `days:N` or `number:N` lets go of, archived ones too, oldest first, and touches nothing that is
//! not finished.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use common::{TempDir, nzo};
use fusenet_config::HistoryRetention;
use fusenet_server::domain::{FailKind, NzoId, Timestamp};
use fusenet_server::store::{HistoryQuery, Removal, Store};
use jobs_kit::{Stage, add_waiting, at, completion, failure, open, post_input, reach};

const DAY: i64 = 86_400;

/// Finishes job `n` at `finished`, as completed or failed.
async fn finish(store: &Store, n: u32, finished: Timestamp, ok: bool) -> NzoId {
    let id = add_waiting(store, n).await;
    store.submit(&id, at(1)).await.unwrap();
    if ok {
        store.begin_moving(&id, post_input()).await.unwrap();
        let mut done = completion();
        done.finished = finished;
        store.complete(&id, done).await.unwrap();
    } else {
        let mut failed = failure(FailKind::Damaged);
        failed.finished = finished;
        store.fail(&id, failed).await.unwrap();
    }
    id
}

async fn remaining(store: &Store) -> Vec<NzoId> {
    let mut ids: Vec<NzoId> = store
        .history(HistoryQuery {
            archived: true,
            limit: 0,
            ..HistoryQuery::default()
        })
        .await
        .unwrap()
        .jobs
        .into_iter()
        .map(|row| row.nzo_id)
        .collect();
    ids.extend(
        store
            .history(HistoryQuery {
                limit: 0,
                ..HistoryQuery::default()
            })
            .await
            .unwrap()
            .jobs
            .into_iter()
            .map(|row| row.nzo_id),
    );
    ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    ids
}

fn when(secs: i64) -> Timestamp {
    Timestamp::from_secs(secs)
}

#[tokio::test]
async fn all_lets_go_of_nothing() {
    let dir = TempDir::new("retention-all");
    let store = open(&dir);
    finish(&store, 1, when(10), true).await;
    finish(&store, 2, when(20), false).await;
    let gone = store
        .retain_history(HistoryRetention::All, when(100 * DAY))
        .await
        .unwrap();
    assert!(gone.is_empty());
    assert_eq!(remaining(&store).await, [nzo(1), nzo(2)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn days_lets_go_of_the_jobs_that_finished_more_than_that_long_before_now_to_the_second() {
    let dir = TempDir::new("retention-days");
    let store = open(&dir);
    let now = 1_800_000_000 + 100 * DAY;
    let cutoff = now - 2 * DAY;
    finish(&store, 1, when(cutoff - 1), true).await;
    finish(&store, 2, when(cutoff), false).await;
    finish(&store, 3, when(cutoff + 1), true).await;
    finish(&store, 4, when(now - 5), true).await;
    finish(&store, 5, when(5), false).await;
    let gone = store
        .retain_history(HistoryRetention::Days(2), when(now))
        .await
        .unwrap();
    let gone: Vec<NzoId> = gone.iter().map(|one| one.row.nzo_id.clone()).collect();
    assert_eq!(
        gone,
        [nzo(5), nzo(1)],
        "the two that finished before the cutoff, oldest first; the one at it stays"
    );
    assert_eq!(remaining(&store).await, [nzo(2), nzo(3), nzo(4)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn number_keeps_the_ones_that_finished_last_and_ties_go_to_the_one_added_last() {
    let dir = TempDir::new("retention-number");
    let store = open(&dir);
    finish(&store, 1, when(100), true).await;
    finish(&store, 2, when(300), true).await;
    finish(&store, 3, when(200), false).await;
    finish(&store, 4, when(300), true).await;
    finish(&store, 5, when(50), true).await;
    let gone = store
        .retain_history(HistoryRetention::Number(3), when(1_000))
        .await
        .unwrap();
    let gone: Vec<NzoId> = gone.iter().map(|one| one.row.nzo_id.clone()).collect();
    assert_eq!(gone, [nzo(5), nzo(1)]);
    assert_eq!(remaining(&store).await, [nzo(2), nzo(3), nzo(4)]);
    let again = store
        .retain_history(HistoryRetention::Number(3), when(1_000))
        .await
        .unwrap();
    assert!(again.is_empty(), "a second look finds nothing more");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn more_jobs_allowed_than_there_are_lets_go_of_nothing() {
    let dir = TempDir::new("retention-roomy");
    let store = open(&dir);
    finish(&store, 1, when(10), true).await;
    finish(&store, 2, when(20), true).await;
    assert!(
        store
            .retain_history(HistoryRetention::Number(2), when(1_000))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .retain_history(HistoryRetention::Number(50), when(1_000))
            .await
            .unwrap()
            .is_empty()
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_archived_job_counts_and_goes_like_any_other() {
    let dir = TempDir::new("retention-archived");
    let store = open(&dir);
    let old = finish(&store, 1, when(10), true).await;
    finish(&store, 2, when(20), true).await;
    let new = finish(&store, 3, when(30), true).await;
    store
        .delete_history(&[old, new.clone()], Removal::Archive)
        .await
        .unwrap();
    let gone = store
        .retain_history(HistoryRetention::Number(2), when(1_000))
        .await
        .unwrap();
    assert_eq!(gone.len(), 1);
    assert_eq!(
        gone[0].row.nzo_id,
        nzo(1),
        "the oldest, though it was archived"
    );
    assert!(gone[0].row.archived);
    assert_eq!(remaining(&store).await, [nzo(2), nzo(3)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_that_is_not_finished_is_never_let_go_of_and_history_changes_only_when_a_row_goes() {
    let dir = TempDir::new("retention-queue");
    let store = open(&dir);
    for (n, stage) in [
        (10, Stage::Grabbing),
        (11, Stage::Waiting),
        (12, Stage::HeldDisk),
        (13, Stage::Active),
        (14, Stage::Moving),
    ] {
        reach(&store, n, stage).await;
    }
    finish(&store, 1, when(10), true).await;
    let before = store.history_counter().await.unwrap();
    let kept = store
        .retain_history(HistoryRetention::Number(5), when(1_000))
        .await
        .unwrap();
    assert!(kept.is_empty());
    assert_eq!(
        store.history_counter().await.unwrap(),
        before,
        "nothing changed"
    );
    let gone = store
        .retain_history(HistoryRetention::Days(1), when(1_800_000_000 + 10 * DAY))
        .await
        .unwrap();
    assert_eq!(gone.len(), 1, "only the finished one");
    assert!(store.history_counter().await.unwrap() > before);
    for n in 10..=14 {
        assert!(store.job(&nzo(n)).await.unwrap().is_some(), "{n}");
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn what_a_deleted_failed_job_leaves_is_named_for_the_caller_with_what_else_shares_it() {
    let dir = TempDir::new("retention-removed");
    let store = open(&dir);
    finish(&store, 1, when(10), false).await;
    finish(&store, 2, when(20), true).await;
    let gone = store
        .retain_history(HistoryRetention::Number(1), when(1_000))
        .await
        .unwrap();
    assert_eq!(gone.len(), 1);
    assert!(gone[0].row.nzb().is_some(), "its NZB and target are known");
    assert!(!gone[0].content_shared && !gone[0].target_shared);
    assert!(store.job(&nzo(1)).await.unwrap().is_none());
    store.shutdown().await.unwrap();
}
