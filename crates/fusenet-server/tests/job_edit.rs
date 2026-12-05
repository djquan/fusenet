//! What the store does for the edits of a job that the SABnzbd API makes: the change lands on
//! every stage the queue lists, changes nothing else of the row, and is on disk after a restart.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod jobs_kit;

use common::TempDir;
use fusenet_server::domain::Pp;
use jobs_kit::{Stage, open, reach, read};

const LISTED: [Stage; 7] = [
    Stage::Grabbing,
    Stage::Waiting,
    Stage::PausedWaiting,
    Stage::HeldServers,
    Stage::HeldDisk,
    Stage::HeldBusy,
    Stage::Active,
];

#[tokio::test]
async fn a_pp_change_lands_on_every_stage_the_queue_lists_changes_nothing_else_and_survives_a_restart()
 {
    let dir = TempDir::new("edit-pp");
    let store = open(&dir);
    let mut changed = Vec::new();
    for (n, stage) in (1..).zip(LISTED) {
        let id = reach(&store, n, stage).await;
        let before = read(&store, &id).await;
        assert_ne!(before.pp, Pp::Download, "{stage:?}");
        store.set_pp(&id, Pp::Download).await.unwrap();
        let mut expected = before;
        expected.pp = Pp::Download;
        assert_eq!(read(&store, &id).await, expected, "{stage:?}");
        changed.push((id, expected));
    }
    store.shutdown().await.unwrap();

    let store = open(&dir);
    for (id, expected) in changed {
        assert_eq!(read(&store, &id).await, expected);
    }
    store.shutdown().await.unwrap();
}
