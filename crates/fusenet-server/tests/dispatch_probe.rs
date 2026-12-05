//! `unblock_server` against a real dispatcher, store, engine and news server: the queue that is
//! held because no server logs in is asked of the servers at once and not when the next probe is
//! due, and a queue that is not held is left as it is. The probes and holds themselves are
//! `dispatch_holds.rs`'s.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod dispatch_kit;

use std::time::Duration;

use dispatch_kit::*;
use fusenet_server::dispatch::Timing;
use fusenet_server::domain::{Hold, Phase, QueueState};
use fusenet_testserver::Faults;

const FILES: [(&str, usize); 2] = [("a.bin", 100_000), ("b.bin", 100_000)];

/// A rig whose server refuses every login and whose next probe is an hour away, so that only an
/// ask can bring it earlier.
async fn held_rig() -> (Rig, [fusenet_server::domain::NzoId; 2]) {
    let rig = Rig::with(Setup {
        faults: Faults {
            auth_fail: true,
            ..Faults::default()
        },
        tuning: hurried(),
        timing: Timing {
            probes: vec![Duration::from_secs(3_600)],
            ..Timing::quick()
        },
        ..Setup::new(&FILES)
    })
    .await;
    let ids = [rig.add(1, 0).await, rig.add(2, 1).await];
    let held = rig.until(&ids[0], "held", is_held).await;
    assert!(
        matches!(
            &held.phase,
            Phase::Queued {
                state: QueueState::Held(Hold::Servers { .. }),
                ..
            }
        ),
        "{held:?}"
    );
    (rig, ids)
}

#[tokio::test]
async fn a_held_queue_is_asked_of_the_servers_at_once_and_goes_on_when_they_answer() {
    let (rig, ids) = held_rig().await;
    rig.server.set_faults(Faults::default());
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(
        is_held(&rig.row(&ids[0]).await),
        "the next probe is an hour away, so the queue waits for it"
    );
    let opened = rig.server.stats().connections_opened;

    assert!(
        rig.dispatcher.unblock_servers().await.unwrap(),
        "there was a queue held for the servers"
    );

    for (n, id) in ids.iter().enumerate() {
        rig.completed(id).await;
        rig.assert_delivered(n as u32 + 1, n);
    }
    assert!(rig.server.stats().connections_opened > opened);
}

#[tokio::test]
async fn an_ask_while_the_servers_are_still_down_asks_them_and_holds_the_queue_again() {
    let (rig, ids) = held_rig().await;
    let opened = rig.server.stats().connections_opened;

    assert!(rig.dispatcher.unblock_servers().await.unwrap());
    rig.eventually("the servers are asked again", async || {
        rig.server.stats().connections_opened > opened
    })
    .await;

    let row = rig.until(&ids[0], "held again", is_held).await;
    assert!(
        matches!(
            &row.phase,
            Phase::Queued {
                state: QueueState::Held(Hold::Servers { .. }),
                ..
            }
        ),
        "{row:?}"
    );
    assert!(!row.is_finished(), "a silent server fails no job");
    assert!(
        is_waiting(&rig.row(&ids[1]).await),
        "the job behind it still waits"
    );
    rig.server.set_faults(Faults::default());
    assert!(rig.dispatcher.unblock_servers().await.unwrap());
    rig.completed(&ids[0]).await;
}

#[tokio::test]
async fn with_nothing_held_for_the_servers_an_ask_says_so_and_changes_nothing() {
    let rig = Rig::start(&FILES).await;
    assert!(
        !rig.dispatcher.unblock_servers().await.unwrap(),
        "an empty queue"
    );
    let id = rig.add(1, 0).await;
    rig.completed(&id).await;
    assert!(
        !rig.dispatcher.unblock_servers().await.unwrap(),
        "only history"
    );
    let opened = rig.server.stats().connections_opened;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.server.stats().connections_opened,
        opened,
        "an ask with nothing held connects to nothing"
    );
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn a_job_held_for_another_cause_is_not_released_by_an_ask() {
    let rig = Rig::start(&FILES).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let id = rig.add(1, 0).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!rig.dispatcher.unblock_servers().await.unwrap());
    assert!(
        is_waiting(&rig.row(&id).await),
        "the pause of the user is not the servers'"
    );
    rig.dispatcher.resume_all().await.unwrap();
    rig.completed(&id).await;
}
