//! HP20 and HP17 end to end: a job that the world stops is held, not failed, and goes on under its
//! own id when the cause clears. A server that refuses the login, one that logs in and then drops
//! every body, a job whose own articles fail while the servers answer, a disk too short for a job,
//! and a work directory another owner has.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod dispatch_kit;

use std::io::Write;
use std::time::Duration;

use dispatch_kit::*;
use fusenet::{Credentials, JobOptions, PostProcess, ServerConfig, TlsMode};
use fusenet_server::dispatch::{Files, Timing};
use fusenet_server::domain::{FailKind, Hold, Outcome, Phase, QueueState};
use fusenet_testserver::{Faults, ServerConfig as ServerSetup, TestServer};

const FILES: [(&str, usize); 3] = [("a.bin", 200_000), ("b.bin", 200_000), ("c.bin", 200_000)];

fn hold_of(row: &fusenet_server::domain::JobRow) -> Option<&Hold> {
    match &row.phase {
        Phase::Queued {
            state: QueueState::Held(hold),
            ..
        } => Some(hold),
        _ => None,
    }
}

async fn warned(rig: &Rig, kind: &str) -> bool {
    rig.store
        .recent_warnings(50)
        .await
        .unwrap()
        .iter()
        .any(|warning| warning.kind == kind)
}

/// Three jobs queued behind a fault that stops the servers: all stay in the queue under their ids
/// and nothing reaches history, and when the fault clears all three complete.
async fn the_queue_survives(faults: Faults) {
    let rig = Rig::with(Setup {
        faults,
        tuning: hurried(),
        ..Setup::new(&FILES)
    })
    .await;
    let ids = [
        rig.add(1, 0).await,
        rig.add(2, 1).await,
        rig.add(3, 2).await,
    ];
    let held = rig.until(&ids[0], "held", is_held).await;
    assert!(
        matches!(hold_of(&held), Some(Hold::Servers { .. })),
        "{held:?}"
    );
    assert_eq!(held.strikes, 1);
    assert!(is_waiting(&rig.row(&ids[1]).await) && is_waiting(&rig.row(&ids[2]).await));
    let attempts = rig.server.stats().connections_opened;
    tokio::time::sleep(Duration::from_millis(3_500)).await;
    assert!(
        rig.server.stats().connections_opened > attempts,
        "the held queue probes the servers again"
    );
    for id in &ids {
        let row = rig.row(id).await;
        assert!(
            !row.is_finished(),
            "a held queue writes no failed row: {row:?}"
        );
    }
    assert_eq!(
        rig.store.history(Default::default()).await.unwrap().total,
        0
    );
    assert!(
        is_waiting(&rig.row(&ids[1]).await),
        "nothing behind a held job is submitted"
    );
    assert!(
        warned(&rig, "servers").await,
        "System says the servers are down"
    );
    rig.server.set_faults(Faults::default());
    for (position, id) in ids.iter().enumerate() {
        rig.completed(id).await;
        rig.assert_delivered(u32::try_from(position).unwrap() + 1, position);
    }
}

#[tokio::test]
async fn refused_logins_hold_every_queued_job_and_the_probe_releases_them_when_the_fault_clears() {
    the_queue_survives(Faults {
        auth_fail: true,
        ..Faults::default()
    })
    .await;
}

#[tokio::test]
async fn a_server_that_logs_in_and_drops_every_body_holds_every_queued_job_until_it_delivers() {
    let probe = source(&FILES, 50_000);
    the_queue_survives(Faults {
        disconnect_mid_body: all_ids(&probe).into_iter().collect(),
        ..Faults::default()
    })
    .await;
}

#[tokio::test]
async fn a_server_that_goes_silent_holds_the_queue_and_the_jobs_complete_when_it_answers() {
    the_queue_survives(Faults {
        close_new_sessions: true,
        ..Faults::default()
    })
    .await;
}

#[tokio::test]
async fn a_job_whose_own_articles_fail_while_the_servers_answer_is_run_again_twice_and_then_failed()
{
    let probe = source(&[("a.bin", 250_000)], 50_000);
    let ids = all_ids(&probe);
    let delivered = ids[0].clone();
    let rig = Rig::with(Setup {
        faults: Faults {
            disconnect_mid_body: ids[1..].iter().cloned().collect(),
            ..Faults::default()
        },
        tuning: hurried(),
        ..Setup::new(&[("a.bin", 250_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    let mut phases = Vec::new();
    let row = loop {
        let row = rig.row(&id).await;
        if phases.last() != Some(&row.kind()) {
            phases.push(row.kind());
        }
        if row.is_finished() {
            break row;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    use fusenet_server::domain::PhaseKind;
    assert!(
        !phases.contains(&PhaseKind::Held),
        "the servers answered the probe, so the job was never held: {phases:?}"
    );
    let Phase::Finished(Outcome::Failed {
        kind,
        message,
        report,
        ..
    }) = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!(*kind, FailKind::Incomplete, "{message}");
    assert!(message.contains("missing"), "{message}");
    let log = &report
        .as_ref()
        .expect("history shows how a failed job went")
        .stage_log;
    assert_eq!(log[0].name, "Source");
    assert_eq!(log[0].actions, ["Job.1.nzb"]);
    assert_eq!(log[1].name, "Download");
    assert_eq!(
        log[1].actions,
        std::slice::from_ref(message),
        "the reason, as SABnzbd logs it"
    );
    assert_eq!(row.strikes, 3);
    assert!(
        rig.server.stats().body_count(&delivered) >= 3,
        "the job ran three times and the probe asked as well"
    );
    assert_eq!(rig.row(&id).await.nzo_id, id, "the same id throughout");
}

#[tokio::test]
async fn a_held_job_is_removed_with_its_work_dir_by_a_delete_with_files_and_the_rest_wait_on() {
    let probe = source(&FILES, 50_000);
    let rig = Rig::with(Setup {
        faults: Faults {
            disconnect_mid_body: all_ids(&probe).into_iter().collect(),
            ..Faults::default()
        },
        tuning: hurried(),
        ..Setup::new(&FILES)
    })
    .await;
    let first = rig.add(1, 0).await;
    let second = rig.add(2, 1).await;
    rig.until(&first, "held", is_held).await;
    let work = rig.work_dir_of(&first).await;
    assert!(work.is_dir(), "a held job keeps its work directory");
    let removed = rig
        .dispatcher
        .delete_queued(vec![first.clone()], Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.store.job(&first).await.unwrap().is_none());
    assert!(
        !work.exists(),
        "del_files discards the work directory of a held job"
    );
    rig.server.set_faults(Faults::default());
    rig.completed(&second).await;
    rig.assert_delivered(2, 1);
}

#[tokio::test]
async fn a_job_the_disk_cannot_hold_is_held_while_a_job_that_fits_runs_and_goes_on_when_room_returns()
 {
    let rig = Rig::with(Setup::new(&[("small.bin", 40_000)])).await;
    std::fs::create_dir_all(&rig.work).unwrap();
    let free = fs4::available_space(&rig.work).unwrap();
    let claim = free - (128 << 20);
    let filler = rig.places.path().join("filler.bin");
    {
        let mut file = std::fs::File::create(&filler).unwrap();
        let block = vec![1u8; 1 << 20];
        for _ in 0..512 {
            file.write_all(&block).unwrap();
        }
        file.sync_all().unwrap();
    }
    let big = rig.add_nzb(1, listing(claim, "disk.test"), |_| {}).await;
    let small = rig.add(2, 0).await;
    let held = rig.until(&big, "held", is_held).await;
    let Some(Hold::Disk { needed, path, .. }) = hold_of(&held) else {
        panic!("{held:?}");
    };
    assert!(
        *needed >= claim,
        "the hold names what the engine said it needs"
    );
    assert!(path.starts_with(rig.places.path()), "{path:?}");
    assert!(
        !rig.server
            .stats()
            .bodies
            .keys()
            .any(|id| id.ends_with("@disk.test")),
        "a refused job fetches nothing"
    );
    assert_eq!(held.strikes, 1);
    rig.completed(&small).await;
    rig.assert_delivered(2, 0);
    assert!(
        is_held(&rig.row(&big).await),
        "it stays held while the disk is short"
    );
    assert!(warned(&rig, "disk").await);
    std::fs::remove_file(&filler).unwrap();
    rig.eventually("the job is submitted again", async || {
        rig.server
            .stats()
            .bodies
            .keys()
            .any(|id| id.ends_with("@disk.test"))
    })
    .await;
    let row = rig.row(&big).await;
    assert!(!is_held(&row), "{row:?}");
    assert!(row.first_submit.is_some());
    assert_eq!(row.nzo_id, big, "under the same id");
}

#[tokio::test]
async fn a_disk_held_job_is_released_only_when_its_disk_has_what_it_needs_and_download_free_on_top()
{
    let rig = Rig::with(Setup::new(&[("small.bin", 40_000)])).await;
    std::fs::create_dir_all(&rig.work).unwrap();
    let free = fs4::available_space(&rig.work).unwrap();
    let claim = free - (128 << 20);
    let filler = rig.places.path().join("filler.bin");
    {
        let mut file = std::fs::File::create(&filler).unwrap();
        let block = vec![1u8; 1 << 20];
        for _ in 0..512 {
            file.write_all(&block).unwrap();
        }
        file.sync_all().unwrap();
    }
    let big = rig.add_nzb(1, listing(claim, "disk.test"), |_| {}).await;
    rig.until(&big, "held", is_held).await;
    std::fs::remove_file(&filler).unwrap();

    // The room is back, 128 MiB over what the job needs, but the setting asks for 512 MiB more.
    rig.set_download_free(Some(512 << 20));
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(
        is_held(&rig.row(&big).await),
        "the room the job needs and the room download_free keeps are not both there"
    );
    assert!(
        !rig.server
            .stats()
            .bodies
            .keys()
            .any(|id| id.ends_with("@disk.test"))
    );

    rig.set_download_free(Some(16 << 20));
    rig.eventually("the job is submitted again", async || {
        rig.server
            .stats()
            .bodies
            .keys()
            .any(|id| id.ends_with("@disk.test"))
    })
    .await;
    assert!(!is_held(&rig.row(&big).await));
}

/// An NZB that lists `bytes` in articles no larger than an NZB may list, which no server has.
fn listing(bytes: u64, domain: &str) -> Vec<u8> {
    let largest = fusenet::nzb::MAX_SEGMENT_BYTES;
    let mut nzb = String::from(
        "<?xml version=\"1.0\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n\
         <file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">\n\
         <groups><group>alt.binaries.test</group></groups>\n<segments>\n",
    );
    let (mut left, mut number) = (bytes, 1);
    while left > 0 {
        let size = left.min(largest);
        nzb.push_str(&format!(
            "<segment bytes=\"{size}\" number=\"{number}\">{number}@{domain}</segment>\n"
        ));
        left -= size;
        number += 1;
    }
    nzb.push_str("</segments>\n</file>\n</nzb>\n");
    nzb.into_bytes()
}

#[tokio::test]
async fn a_job_whose_work_directory_another_owner_has_is_held_as_busy_and_tried_again_without_a_strike()
 {
    let rig = Rig::start(&[("a.bin", 120_000)]).await;
    let nzb = nzb_of(&rig.source, 0);
    let other = rig
        .engine
        .submit(
            nzb.clone(),
            JobOptions {
                name: Some("direct".into()),
                post_process: PostProcess::Unpack,
                ..JobOptions::new(rig.places.path().join("direct"))
            },
        )
        .await
        .unwrap();
    other.pause().await;
    let id = rig.add_nzb(1, nzb, |_| {}).await;
    let held = rig
        .until(&id, "held as busy", |row| {
            matches!(hold_of(row), Some(Hold::Busy { .. }))
        })
        .await;
    assert_eq!(held.strikes, 0, "another owner is no strike");
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert!(
        is_held(&rig.row(&id).await),
        "it is tried again and held again while the owner has it"
    );
    other.cancel().await;
    assert!(other.wait().await.is_err());
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert_eq!(rig.row(&id).await.strikes, 0);
}

#[tokio::test]
async fn a_queue_held_for_the_servers_is_probed_at_once_with_the_new_list_when_the_servers_change()
{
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
    let id = rig.add(1, 0).await;
    let held = rig.until(&id, "held", is_held).await;
    let Some(Hold::Servers { since, next_probe }) = hold_of(&held) else {
        panic!("{held:?}");
    };
    assert!(
        next_probe.secs() - since.secs() >= 3_599,
        "the next probe is an hour away: {held:?}"
    );

    let better = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerSetup::new(rig.source.clone())
    })
    .await
    .unwrap();
    let mut config = ServerConfig::new("127.0.0.1", better.addr().port());
    config.credentials = Some(Credentials::new(USER, PASSWORD));
    config.tls = TlsMode::None;
    config.max_connections = 4;
    rig.engine.set_servers(vec![config]).unwrap();
    rig.slot.servers_changed();

    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert!(
        better.stats().total_bodies() > 0,
        "the job came from the server the list names now"
    );
    assert_eq!(rig.server.stats().total_bodies(), 0);
}
