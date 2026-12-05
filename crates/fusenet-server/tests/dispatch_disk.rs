//! The disk watchdog (HP17) against a real engine, store and NNTP server. The test cannot fill a
//! disk, so the setting is the lever: `download_free` above the room the disk has makes it look
//! short, and lowering it makes the room come back.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod dispatch_kit;

use std::time::Duration;

use dispatch_kit::*;
use fusenet_server::domain::{LiveStage, PauseReason, Phase};
use fusenet_testserver::Faults;

const GIB: u64 = 1 << 30;

async fn disk_paused(rig: &Rig) -> bool {
    rig.store
        .pause_state()
        .await
        .unwrap()
        .has(PauseReason::Disk)
}

async fn warned_about_the_disk(rig: &Rig) -> Option<String> {
    rig.store
        .recent_warnings(50)
        .await
        .unwrap()
        .into_iter()
        .find(|warning| warning.kind == "disk")
        .map(|warning| warning.text)
}

#[tokio::test]
async fn a_disk_with_less_room_than_download_free_holds_a_new_job_back_with_a_warning_until_room_returns()
 {
    let rig = Rig::start(&[("a.bin", 100_000)]).await;
    let _steady = rig.steady_disk().await;
    rig.set_download_free(Some(rig.free_bytes() + 10 * GIB));
    rig.eventually("the watchdog pauses downloading", async || {
        disk_paused(&rig).await
    })
    .await;
    let id = rig.add(1, 0).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(is_waiting(&rig.row(&id).await), "{:?}", rig.row(&id).await);
    assert_eq!(
        rig.server.stats().connections_opened,
        0,
        "nothing was fetched"
    );
    let state = rig.store.pause_state().await.unwrap();
    assert!(
        !state.has(PauseReason::User),
        "a disk pause is not the user's, which queue.paused shows"
    );
    let text = warned_about_the_disk(&rig).await.expect("a warning row");
    assert!(
        text.contains("download_free") && text.contains("paused"),
        "{text}"
    );

    rig.set_download_free(Some(rig.free_bytes() / 2));
    rig.eventually("the pause is lifted", async || !disk_paused(&rig).await)
        .await;
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert_eq!(
        rig.store
            .recent_warnings(50)
            .await
            .unwrap()
            .iter()
            .filter(|warning| warning.kind == "disk")
            .count(),
        1,
        "one warning for one pause, not one for each look at the disk"
    );
}

#[tokio::test]
async fn the_pause_is_lifted_only_when_the_room_is_a_tenth_over_the_setting() {
    let rig = Rig::start(&[("a.bin", 100_000)]).await;
    let _steady = rig.steady_disk().await;
    let free = rig.free_bytes();
    rig.set_download_free(Some(free + GIB));
    rig.eventually("paused", async || disk_paused(&rig).await)
        .await;
    let id = rig.add(1, 0).await;

    // The room is above the setting but not a tenth above it: the queue stays paused through
    // several looks at the disk.
    rig.set_download_free(Some(free / 100 * 95));
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(disk_paused(&rig).await, "still paused");
    assert!(is_waiting(&rig.row(&id).await), "{:?}", rig.row(&id).await);

    rig.set_download_free(Some(free / 100 * 80));
    rig.eventually("lifted", async || !disk_paused(&rig).await)
        .await;
    rig.completed(&id).await;
}

#[tokio::test]
async fn a_job_that_downloads_is_paused_in_place_when_the_disk_runs_short_and_goes_on_when_it_does_not()
 {
    let rig = Rig::with(Setup {
        faults: Faults {
            slow_bytes_per_sec: Some(30_000),
            ..Faults::default()
        },
        part_size: 20_000,
        ..Setup::new(&[("a.bin", 600_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    rig.eventually("the job has fetched something", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&id)
            .is_some_and(|job| job.bytes_done > 0)
    })
    .await;
    rig.set_download_free(Some(rig.free_bytes() + 10 * GIB));
    rig.eventually("the job is paused in place", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&id)
            .is_some_and(|job| job.stage == LiveStage::PausedInPlace)
    })
    .await;
    // The articles in flight when it paused land first.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let kept = rig.dispatcher.board().view().job(&id).unwrap().bytes_done;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        rig.dispatcher.board().view().job(&id).unwrap().bytes_done,
        kept,
        "paused"
    );
    assert!(
        matches!(rig.row(&id).await.phase, Phase::Queued { .. }),
        "it keeps the engine's slot and its row"
    );

    rig.set_download_free(None);
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn a_setting_that_is_removed_lifts_the_pause_it_made() {
    let rig = Rig::start(&[("a.bin", 100_000)]).await;
    rig.set_download_free(Some(rig.free_bytes() + 10 * GIB));
    rig.eventually("paused", async || disk_paused(&rig).await)
        .await;
    let id = rig.add(1, 0).await;
    rig.set_download_free(None);
    rig.eventually("lifted", async || !disk_paused(&rig).await)
        .await;
    rig.completed(&id).await;
}

#[tokio::test]
async fn a_force_job_runs_under_the_disk_pause_as_it_does_under_the_users() {
    use fusenet_server::domain::Priority;
    let rig = Rig::start(&[("a.bin", 100_000), ("b.bin", 100_000)]).await;
    rig.set_download_free(Some(rig.free_bytes() + 10 * GIB));
    rig.eventually("paused", async || disk_paused(&rig).await)
        .await;
    let waiting = rig.add(1, 0).await;
    let forced = rig
        .add_with(2, 1, |job| job.priority = Priority::Force)
        .await;
    rig.completed(&forced).await;
    rig.assert_delivered(2, 1);
    assert!(is_waiting(&rig.row(&waiting).await), "the rest wait");
}
