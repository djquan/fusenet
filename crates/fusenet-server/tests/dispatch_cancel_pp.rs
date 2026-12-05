//! `cancel_pp` against a real dispatcher, store and engine: which jobs a cancel of
//! post-processing can stop and which it says it cannot. A job is in post-processing while the
//! engine verifies, repairs or unpacks it, and while the server does its step with the files; the
//! first is stopped (the unit test in `dispatch/tests.rs` does it to a real job, because no stage
//! of a job in these rigs lasts long enough to be caught), and the second is not. Anything else is
//! no job in post-processing, and is left exactly as it was.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;
use crate::jobs_kit;

use dispatch_kit::*;
use fusenet_server::dispatch::{PostCancel, Timing};
use fusenet_server::domain::NzoId;
use fusenet_testserver::Faults;
use jobs_kit::{Stage, reach};

use common::nzo;

/// A server slow enough that a job is in the middle of its download for seconds.
async fn slow_rig() -> Rig {
    Rig::with(Setup {
        faults: Faults {
            slow_bytes_per_sec: Some(20_000),
            ..Faults::default()
        },
        part_size: 20_000,
        timing: Timing::quick(),
        ..Setup::new(&[("a.bin", 400_000)])
    })
    .await
}

/// A rig with no engine, so that the rows made in the store stay as they are made.
async fn quiet() -> Rig {
    Rig::with(Setup {
        engine: false,
        ..Setup::new(&[("a.bin", 10_000)])
    })
    .await
}

async fn cancel(rig: &Rig, ids: &[NzoId]) -> Vec<(NzoId, PostCancel)> {
    rig.dispatcher.cancel_post(ids.to_vec()).await.unwrap()
}

#[tokio::test]
async fn a_job_that_is_downloading_is_not_in_post_processing_and_goes_on() {
    let rig = slow_rig().await;
    let id = rig.add(1, 0).await;
    rig.eventually("it downloads", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&id)
            .is_some_and(|job| job.bytes_done > 0)
    })
    .await;
    let stranger = nzo(999);

    let said = cancel(&rig, &[id.clone(), stranger.clone()]).await;

    assert_eq!(
        said,
        [
            (id.clone(), PostCancel::NotPostProcessing),
            (stranger, PostCancel::NotPostProcessing)
        ]
    );
    assert!(is_active(&rig.row(&id).await), "{:?}", rig.row(&id).await);
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn a_job_in_the_server_step_is_said_to_be_there_and_is_left_as_it_is() {
    let rig = quiet().await;
    let moving = reach(&rig.store, 1, Stage::Moving).await;
    let before = rig.row(&moving).await;

    let said = cancel(&rig, std::slice::from_ref(&moving)).await;

    assert_eq!(said, [(moving.clone(), PostCancel::InServerStep)]);
    assert_eq!(rig.row(&moving).await, before);
}

#[tokio::test]
async fn a_job_in_any_other_stage_is_no_job_in_post_processing_and_is_left_as_it_is() {
    let rig = quiet().await;
    let mut rows = Vec::new();
    for (n, stage) in [
        Stage::Grabbing,
        Stage::Waiting,
        Stage::PausedWaiting,
        Stage::HeldServers,
        Stage::HeldDisk,
        Stage::HeldBusy,
        Stage::Active,
        Stage::Completed,
        Stage::Failed,
        Stage::FailedFetch,
        Stage::Archived,
    ]
    .into_iter()
    .enumerate()
    {
        let id = reach(&rig.store, n as u32 + 1, stage).await;
        rows.push(rig.row(&id).await);
    }
    let ids: Vec<NzoId> = rows.iter().map(|row| row.nzo_id.clone()).collect();

    let said = cancel(&rig, &ids).await;

    assert_eq!(
        said,
        ids.iter()
            .map(|id| (id.clone(), PostCancel::NotPostProcessing))
            .collect::<Vec<_>>(),
        "an active row the engine does not run here is not in post-processing either"
    );
    for before in rows {
        assert_eq!(rig.row(&before.nzo_id).await, before, "{}", before.nzo_id);
    }
}

#[tokio::test]
async fn an_empty_list_cancels_nothing_and_each_id_is_answered_in_order() {
    let rig = quiet().await;
    assert_eq!(cancel(&rig, &[]).await, []);
    let moving = reach(&rig.store, 1, Stage::Moving).await;
    let waiting = reach(&rig.store, 2, Stage::Waiting).await;
    let said = cancel(&rig, &[waiting.clone(), moving.clone(), waiting.clone()]).await;
    assert_eq!(
        said,
        [
            (waiting.clone(), PostCancel::NotPostProcessing),
            (moving, PostCancel::InServerStep),
            (waiting, PostCancel::NotPostProcessing),
        ]
    );
}
