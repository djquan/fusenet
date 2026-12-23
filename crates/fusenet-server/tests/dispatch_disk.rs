//! The disk watchdog (HP17) against a real engine, store and NNTP server. The test cannot fill a
//! disk, so the setting is the lever: `download_free` above the room the disk has makes it look
//! short, and lowering it makes the room come back.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit;

use std::path::PathBuf;
use std::time::Duration;

use crate::common::TempDir;
use dispatch_kit::*;
use fusenet::fuzzing::{Hold as StageHold, Point};
use fusenet_server::domain::{Hold, LiveStage, PauseReason, Phase, QueueState};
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
    // The warning is a write of its own, after that of the pause.
    rig.eventually("a warning row", async || {
        warned_about_the_disk(&rig).await.is_some()
    })
    .await;
    let text = warned_about_the_disk(&rig).await.unwrap();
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
    // The articles in flight when it paused land first; after them it asks for nothing.
    rig.answered_all().await;
    let asked = rig.server.stats().bodies_read;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(rig.server.stats().bodies_read, asked, "paused");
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

/// Runs only with `FUSENET_TEST_FULL_SHARE` naming a folder on `scripts/share-fs` with `full=150000`,
/// which `kill -USR1 $SHARE_FS_PID` gives room again: a share that is below the least free space its
/// settings ask for takes no new file, and still tells of all it has free.
#[tokio::test]
async fn a_job_whose_output_takes_no_file_is_held_until_it_does_and_never_failed() {
    let Some(share) = std::env::var_os("FUSENET_TEST_FULL_SHARE") else {
        return;
    };
    let rig = Rig::start(&[("a.bin", 400_000)]).await;
    let output = PathBuf::from(share).join("films");
    let id = rig
        .add_with(1, 0, |job| job.target.output_dir.clone_from(&output))
        .await;
    rig.until(&id, "the job is held", is_held).await;
    let fetched = rig.bodies_of(0);
    // timing: fifteen looks at the disk, each of which would let the job go. On a slow machine there
    // are fewer, and the job is held all the same.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(is_held(&rig.row(&id).await), "{:?}", rig.row(&id).await);
    assert_eq!(rig.store.recent_warnings(50).await.unwrap().len(), 1);

    tell_the_share("-USR1");
    rig.completed(&id).await;
    assert_eq!(rig.bodies_of(0), fetched, "nothing is fetched again");
    let folder = rig.row(&id).await.nzb().unwrap().target.folder.clone();
    let made = std::fs::read(output.join(folder).join("a.bin")).unwrap();
    assert_eq!(made, rig.source.read(0, 0..400_000).unwrap());
}

/// Tells the filesystem of `scripts/share-fs` with a signal that it has room again, or none.
fn tell_the_share(signal: &str) {
    let served = std::env::var("SHARE_FS_PID").unwrap();
    let told = std::process::Command::new("kill")
        .args([signal, &served])
        .status();
    assert!(told.unwrap().success());
}

/// Runs only with `FUSENET_TEST_LINKED_SHARE` naming a folder on `scripts/share-fs`. The work folder and
/// the output are on it, so the job's file reaches the output as a hard link, and the disk is full once
/// the job is fetched. A job of terabytes would wait for terabytes that it does not need.
#[tokio::test]
async fn a_job_whose_output_is_made_of_links_does_not_wait_for_room_for_all_of_it() {
    let Some(share) = std::env::var_os("FUSENET_TEST_LINKED_SHARE") else {
        return;
    };
    let share = PathBuf::from(share);
    let setup = Setup::new(&[("a.bin", 3_000_000)]);
    let rig = Rig::open(
        TempDir::new("data"),
        Places::at(share.join("linked")),
        setup,
    )
    .await;
    let fetched = StageHold::new(&rig.work, Point::Verifying);
    let id = rig.add(1, 0).await;
    rig.eventually("the job is fetched", async || fetched.reached())
        .await;
    tell_the_share("-USR2");
    drop(fetched);
    rig.until(&id, "the job is held", is_held).await;
    let row = rig.row(&id).await;
    let Phase::Queued {
        state: QueueState::Held(Hold::Disk { needed, path, .. }),
        ..
    } = &row.phase
    else {
        panic!("{:?}", row.phase);
    };
    assert!(path.starts_with(&share), "{}", path.display());
    assert!(
        *needed <= 1 << 20,
        "it waits for {needed} bytes of its {}",
        row.bytes_total
    );
    tell_the_share("-USR1");
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
}

/// Runs only with `FUSENET_TEST_QUOTA_SHARE` naming a folder on `scripts/share-fs` with `quota full=1000000`: the
/// disk tells of room for the job, takes a new file, and refuses its bytes. The second time that happens
/// the job waits for more room than there was, and does not use up its last strike on the same disk.
#[tokio::test]
async fn a_job_whose_disk_is_full_though_it_tells_of_room_waits_for_more() {
    let Some(share) = std::env::var_os("FUSENET_TEST_QUOTA_SHARE") else {
        return;
    };
    let places = Places::at(PathBuf::from(share).join("quota"));
    let setup = Setup::new(&[("a.bin", 3_000_000)]);
    let rig = Rig::open(TempDir::new("data"), places, setup).await;
    let id = rig.add(1, 0).await;
    let row = rig
        .until(&id, "it has failed twice", |row| {
            row.is_finished() || (is_held(row) && row.strikes == 2)
        })
        .await;
    let Phase::Queued {
        state: QueueState::Held(Hold::Disk { needed, .. }),
        ..
    } = &row.phase
    else {
        panic!("{:?}", row.phase);
    };
    assert!(*needed > 1 << 30, "{needed}");
    tell_the_share("-USR1");
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
}
