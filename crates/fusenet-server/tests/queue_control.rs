//! The queue's order and what the user can do to it: priority, position, and the reads the
//! dispatcher and restart reconciliation make by stage.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use common::{TempDir, nzo};
use fusenet_server::domain::{FailKind, NzoId, PhaseKind, Priority};
use fusenet_server::store::{Place, Store, StoreError};
use jobs_kit::{Stage, add_grabbing, add_waiting, failure, open, reach, read};
use rusqlite::Connection;

async fn order(store: &Store) -> Vec<NzoId> {
    store
        .queue(0, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|job| job.nzo_id)
        .collect()
}

async fn five(dir: &TempDir) -> Store {
    let store = open(dir);
    for n in 1..=5 {
        add_waiting(&store, n).await;
    }
    store
}

#[tokio::test]
async fn a_job_that_changes_to_high_goes_after_the_high_jobs_there_already_and_before_the_normal_ones()
 {
    let dir = TempDir::new("queue-high");
    let store = five(&dir).await;
    assert_eq!(
        store.set_priority(&nzo(4), Priority::High).await.unwrap(),
        0
    );
    assert_eq!(
        store.set_priority(&nzo(2), Priority::High).await.unwrap(),
        1
    );
    assert_eq!(
        order(&store).await,
        [nzo(4), nzo(2), nzo(1), nzo(3), nzo(5)],
        "high first, in the order they became high"
    );
    assert_eq!(read(&store, &nzo(4)).await.priority, Priority::High);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_force_job_goes_before_every_job_and_the_newest_force_before_the_older() {
    let dir = TempDir::new("queue-force");
    let store = five(&dir).await;
    store.set_priority(&nzo(3), Priority::Force).await.unwrap();
    assert_eq!(
        store.set_priority(&nzo(5), Priority::Force).await.unwrap(),
        0,
        "it is the first of the queue"
    );
    store.set_priority(&nzo(2), Priority::High).await.unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(5), nzo(3), nzo(2), nzo(1), nzo(4)]
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_low_job_goes_to_the_bottom_and_a_job_back_to_normal_goes_after_the_normal_ones() {
    let dir = TempDir::new("queue-low");
    let store = five(&dir).await;
    assert_eq!(store.set_priority(&nzo(1), Priority::Low).await.unwrap(), 4);
    assert_eq!(
        order(&store).await,
        [nzo(2), nzo(3), nzo(4), nzo(5), nzo(1)]
    );
    assert_eq!(
        store.set_priority(&nzo(1), Priority::Normal).await.unwrap(),
        4
    );
    assert_eq!(
        order(&store).await,
        [nzo(2), nzo(3), nzo(4), nzo(5), nzo(1)]
    );
    store.set_priority(&nzo(3), Priority::Low).await.unwrap();
    store.set_priority(&nzo(3), Priority::Normal).await.unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(2), nzo(4), nzo(5), nzo(1), nzo(3)],
        "back in the class, last"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn giving_a_job_the_priority_it_has_changes_nothing_and_says_where_it_is() {
    let dir = TempDir::new("queue-same-priority");
    let store = five(&dir).await;
    let before = order(&store).await;
    assert_eq!(
        store.set_priority(&nzo(3), Priority::Normal).await.unwrap(),
        2
    );
    assert_eq!(order(&store).await, before);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_moves_to_the_front_or_back_of_its_priority_and_not_past_a_higher_one() {
    let dir = TempDir::new("queue-move");
    let store = five(&dir).await;
    store.set_priority(&nzo(2), Priority::High).await.unwrap();
    store.move_job(&nzo(5), Place::First).await.unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(2), nzo(5), nzo(1), nzo(3), nzo(4)],
        "first of the normal jobs, behind the high one"
    );
    store.move_job(&nzo(1), Place::Last).await.unwrap();
    store.move_job(&nzo(1), Place::Last).await.unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(2), nzo(5), nzo(3), nzo(4), nzo(1)]
    );
    store.move_job(&nzo(1), Place::First).await.unwrap();
    store.move_job(&nzo(4), Place::First).await.unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(2), nzo(4), nzo(1), nzo(5), nzo(3)]
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn priority_and_position_changes_are_refused_for_a_job_in_history_or_not_there() {
    let dir = TempDir::new("queue-refused");
    let store = open(&dir);
    let done = reach(&store, 1, Stage::Completed).await;
    let before = read(&store, &done).await;
    for result in [
        store.set_priority(&done, Priority::Force).await.map(drop),
        store.move_job(&done, Place::First).await,
    ] {
        assert!(
            matches!(
                result,
                Err(StoreError::JobMoved {
                    found: PhaseKind::Finished,
                    ..
                })
            ),
            "{result:?}"
        );
    }
    assert_eq!(read(&store, &done).await, before);
    let error = store
        .set_priority(&nzo(9), Priority::Low)
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::NoSuchJob(_)));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_finished_job_does_not_count_when_a_job_is_put_last() {
    let dir = TempDir::new("queue-last-skips-history");
    let store = open(&dir);
    reach(&store, 1, Stage::Completed).await;
    add_waiting(&store, 2).await;
    add_waiting(&store, 3).await;
    store.move_job(&nzo(2), Place::Last).await.unwrap();
    let positions: Vec<i64> = store
        .queue(0, 10)
        .await
        .unwrap()
        .iter()
        .map(|job| job.position)
        .collect();
    assert_eq!(positions.len(), 2);
    assert!(positions[0] < positions[1]);
    assert_eq!(order(&store).await, [nzo(3), nzo(2)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn jobs_that_share_a_position_run_in_the_order_they_were_added() {
    let dir = TempDir::new("queue-ties");
    let store = five(&dir).await;
    Connection::open(dir.path().join("fusenet.db"))
        .unwrap()
        .execute("UPDATE job SET position = 7", [])
        .unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(1), nzo(2), nzo(3), nzo(4), nzo(5)]
    );
    assert_eq!(store.queue(2, 2).await.unwrap()[0].nzo_id, nzo(3));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_read_by_stage_gives_those_stages_in_dispatch_order() {
    let dir = TempDir::new("queue-by-stage");
    let store = open(&dir);
    let stages = [
        Stage::Grabbing,
        Stage::Waiting,
        Stage::HeldDisk,
        Stage::Active,
        Stage::Completed,
        Stage::Waiting,
        Stage::Failed,
        Stage::HeldServers,
    ];
    for (n, stage) in (1..).zip(stages) {
        reach(&store, n, stage).await;
    }
    let ids = |phases: &'static [PhaseKind]| {
        let store = store.clone();
        async move {
            store
                .jobs_in(phases)
                .await
                .unwrap()
                .into_iter()
                .map(|job| job.nzo_id)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(ids(&[PhaseKind::Grabbing]).await, [nzo(1)]);
    assert_eq!(ids(&[PhaseKind::Active]).await, [nzo(4)]);
    assert_eq!(
        ids(&[PhaseKind::Waiting, PhaseKind::Held]).await,
        [nzo(2), nzo(3), nzo(6), nzo(8)],
        "dispatch order, not stage order"
    );
    assert_eq!(ids(&[PhaseKind::Finished]).await.len(), 2);
    assert_eq!(ids(&[]).await, []);
    assert_eq!(
        store.queue(0, 100).await.unwrap().len(),
        6,
        "the queue is every stage but finished"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_grabbing_job_is_in_the_queue_and_a_failed_fetch_leaves_it_until_it_is_retried() {
    let dir = TempDir::new("queue-grabbing");
    let store = open(&dir);
    add_grabbing(&store, 1).await;
    add_waiting(&store, 2).await;
    assert_eq!(order(&store).await, [nzo(1), nzo(2)]);
    store
        .fail(&nzo(1), failure(FailKind::FetchFailed))
        .await
        .unwrap();
    assert_eq!(order(&store).await, [nzo(2)]);
    store
        .retry(&nzo(1), nzo(3), jobs_kit::at(5), None)
        .await
        .unwrap();
    assert_eq!(order(&store).await, [nzo(2), nzo(3)]);
    store.shutdown().await.unwrap();
}
