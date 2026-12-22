//! HP20 and HP17 end to end: a job that the world stops is held, not failed, and goes on under its
//! own id when the cause clears. A server that refuses the login, one that logs in and then drops
//! every body, a job whose own articles fail while the servers answer, a disk too short for a job,
//! and a work directory another owner has.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit;

use std::time::Duration;

use dispatch_kit::*;
use fusenet::{Config, Credentials, Engine, JobOptions, PostProcess, ServerConfig, TlsMode};
use fusenet_server::dispatch::{Files, Timing};
use fusenet_server::domain::{FailKind, Hold, Outcome, Phase, Priority, QueueState};
use fusenet_server::server_status::{NewsServer, Probe};
use fusenet_testserver::{
    ArticleSource, DiskFiller, Faults, ServerConfig as ServerSetup, TestServer,
};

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

/// Three jobs queued behind a fault that stops the servers: all stay in the queue under their ids,
/// nothing reaches history, and the servers are probed, unless the fault is a refused login, which
/// the status keeps and no probe tries again. A first job whose download ends with its
/// articles lost, and whose post-processing then fails for the servers, has left its download
/// first: the dispatcher may have given the second job to the engine meanwhile (M13), and that
/// one is held in turn, and on a slow machine the third too, when the second left its download before
/// the first was held.
async fn held_queue(faults: Faults) -> (Rig, [fusenet_server::domain::NzoId; 3]) {
    let refused = faults.auth_fail;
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
    if refused {
        assert!(
            rig.status.usable().is_empty(),
            "the job's refused login is kept"
        );
    } else {
        let attempts = rig.server.stats().connections_opened;
        rig.eventually("the held queue probes the servers again", async || {
            rig.server.stats().connections_opened > attempts
        })
        .await;
    }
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
    // The others wait, or the engine had them before the first was held: then they fail for the
    // servers in turn and are held too, which may not have happened yet.
    for id in &ids[1..] {
        rig.until(id, "waiting, or held as the first is", |row| {
            is_waiting(row) || is_held(row)
        })
        .await;
    }
    // The warning is written after the job is held.
    rig.eventually("System says the servers are down", async || {
        warned(&rig, "servers").await
    })
    .await;
    (rig, ids)
}

async fn all_complete(rig: &Rig, ids: &[fusenet_server::domain::NzoId]) {
    for (position, id) in ids.iter().enumerate() {
        rig.completed(id).await;
        rig.assert_delivered(u32::try_from(position).unwrap() + 1, position);
    }
}

/// [`held_queue`], and when the fault clears all three complete.
async fn the_queue_survives(faults: Faults) {
    let (rig, ids) = held_queue(faults).await;
    rig.server.set_faults(Faults::default());
    all_complete(&rig, &ids).await;
}

#[tokio::test]
async fn refused_logins_hold_every_queued_job_and_an_ask_of_the_servers_releases_them_once_the_login_works()
 {
    // The probe does not try a refused login again, as some providers lock an account after
    // repeated bad logins: the operator's ask does.
    let (rig, ids) = held_queue(Faults {
        auth_fail: true,
        ..Faults::default()
    })
    .await;
    rig.server.set_faults(Faults::default());
    assert!(rig.dispatcher.unblock_servers().await.unwrap());
    all_complete(&rig, &ids).await;
}

/// What System lists of a server is the name the settings give it and what went wrong in the
/// words of the pages, never the engine's number for it.
#[tokio::test]
async fn a_warning_of_a_server_calls_it_by_its_name() {
    let probe = source(&FILES, 50_000);
    let drops = Faults {
        disconnect_mid_body: all_ids(&probe).into_iter().collect(),
        ..Faults::default()
    };
    let refuses = Faults {
        auth_fail: true,
        ..Faults::default()
    };
    for (faults, text) in [
        (
            drops,
            "news failed every request. fusenet tries again in 1 minute.",
        ),
        (refuses, "news cannot log in. Wrong user name or password."),
    ] {
        let (rig, _) = held_queue(faults).await;
        let warnings = rig.store.recent_warnings(50).await.unwrap();
        let of_servers: std::collections::BTreeSet<&str> = warnings
            .iter()
            .filter(|warning| warning.kind == "server")
            .map(|warning| warning.text.as_str())
            .collect();
        assert_eq!(of_servers, [text].into());
    }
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
    let filler = {
        let dir = rig.places.path().to_owned();
        tokio::task::spawn_blocking(move || DiskFiller::fill(&scratch_root(), &dir))
            .await
            .unwrap()
            .unwrap()
    };
    let claim = filler.claim();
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
    filler.release().unwrap();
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

/// A variable-length integer of RAR 5.
fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value > 0x7f {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

/// A RAR 5 archive of one packed file that declares `size` bytes and is ten long.
fn declaring(size: u64) -> Vec<u8> {
    let block = |kind: u64, fields: &[Vec<u8>], data: &[u8]| {
        let mut body = vint(kind);
        if data.is_empty() {
            body.extend(vint(0));
        } else {
            body.extend([vint(2), vint(data.len() as u64)].concat());
        }
        body.extend(fields.concat());
        let sized = [vint(body.len() as u64), body].concat();
        let crc = !sized.iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        });
        [&crc.to_le_bytes()[..], &sized, data].concat()
    };
    let name = b"film.mkv";
    let file = [
        vint(0),
        vint(size),
        vint(0o644),
        vint(3 << 7),
        vint(1),
        vint(name.len() as u64),
        name.to_vec(),
    ];
    [
        b"Rar!\x1a\x07\x01\x00".to_vec(),
        block(1, &[vint(0)], b""),
        block(2, &file, b"ten bytes."),
        block(5, &[vint(0)], b""),
    ]
    .concat()
}

/// The size of an NZB does not say what its archive unpacks to, so the job is downloaded before
/// the engine sees that the disk cannot hold it.
#[tokio::test]
async fn a_job_that_unpacks_to_more_than_the_disk_has_waits_for_that_much_room() {
    let places = Places::new();
    let filler = {
        let dir = places.path().to_owned();
        tokio::task::spawn_blocking(move || DiskFiller::fill(&scratch_root(), &dir))
            .await
            .unwrap()
            .unwrap()
    };
    let unpacked = filler.claim();
    let setup = Setup {
        source: Some(fusenet_testserver::ArticleSource::Files {
            files: vec![("8f3a01.rar".into(), declaring(unpacked))],
            part_size: 50_000,
        }),
        ..Setup::new(&[])
    };
    let rig = Rig::open(crate::common::TempDir::new("data"), places, setup).await;
    let job = rig.add(1, 0).await;
    let row = rig
        .until(&job, "stopped", |row| {
            is_held(row) || matches!(row.phase, Phase::Finished(_))
        })
        .await;
    let Some(Hold::Disk { needed, path, .. }) = hold_of(&row) else {
        panic!("{row:?}");
    };
    assert_eq!(
        *needed, unpacked,
        "it waits for room for what it unpacks to"
    );
    assert!(path.starts_with(&rig.work), "{path:?}");
    assert_eq!(row.strikes, 1);

    filler.release().unwrap();
    let Phase::Finished(Outcome::Failed { kind, .. }) = rig.failed(&job).await.phase else {
        unreachable!()
    };
    assert_ne!(
        kind,
        FailKind::DiskFull,
        "with the room back it was unpacked, and the ten bytes are no film"
    );
}

#[tokio::test]
async fn a_disk_held_job_is_released_only_when_its_disk_has_what_it_needs_and_download_free_on_top()
{
    let rig = Rig::with(Setup::new(&[("small.bin", 40_000)])).await;
    std::fs::create_dir_all(&rig.work).unwrap();
    let filler = {
        let dir = rig.places.path().to_owned();
        tokio::task::spawn_blocking(move || DiskFiller::fill(&scratch_root(), &dir))
            .await
            .unwrap()
            .unwrap()
    };
    let big = rig
        .add_nzb(1, listing(filler.claim(), "disk.test"), |_| {})
        .await;
    rig.until(&big, "held", is_held).await;
    filler.release().unwrap();

    // The room is back, at most the filler's size over what the job needs, but the setting asks
    // for more than that on top.
    rig.set_download_free(Some(filler.filled() + (1 << 20)));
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

    rig.set_download_free(None);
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

/// A job that waits for its work directory is tried again whatever downloads meanwhile, and takes
/// the slot from a job of a lower priority as any job that waits would.
#[tokio::test]
async fn a_busy_job_is_tried_again_while_another_downloads() {
    let rig = Rig::with(Setup {
        faults: Faults {
            hold: [all_ids(&source(&[("a.bin", 120_000), ("b.bin", 200_000)], 50_000))[4].clone()]
                .into(),
            ..Faults::default()
        },
        tuning: patient(),
        ..Setup::new(&[("a.bin", 120_000), ("b.bin", 200_000)])
    })
    .await;
    let nzb = nzb_of(&rig.source, 0);
    let elsewhere = Engine::new(Config::new(vec![engine_server(&rig.server)], &rig.work)).unwrap();
    let other = elsewhere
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
    let busy = rig
        .add_nzb(1, nzb, |job| job.priority = Priority::High)
        .await;
    rig.until(&busy, "held as busy", |row| {
        matches!(hold_of(row), Some(Hold::Busy { .. }))
    })
    .await;
    let low = rig.add(2, 1).await;
    rig.until(&low, "downloading", is_active).await;
    other.cancel().await;
    assert!(other.wait().await.is_err());
    rig.completed(&busy).await;
    assert!(
        !rig.row(&low).await.is_finished(),
        "its last article is held"
    );
    rig.server.set_faults(Faults::default());
    rig.completed(&low).await;
    rig.assert_delivered(1, 0);
    rig.assert_delivered(2, 1);
}

/// A job of a higher priority whose work directory another process keeps cannot run, however often
/// it is tried. The job that downloads meanwhile is not stopped for each of those tries: every stop
/// closes its connections and throws away what is on its way.
#[tokio::test]
async fn a_busy_job_that_stays_busy_does_not_stop_the_job_that_downloads_at_every_try() {
    let held = all_ids(&source(&[("a.bin", 120_000), ("b.bin", 200_000)], 50_000))[4].clone();
    let rig = Rig::with(Setup {
        faults: Faults {
            hold: [held.clone()].into(),
            ..Faults::default()
        },
        tuning: patient(),
        ..Setup::new(&[("a.bin", 120_000), ("b.bin", 200_000)])
    })
    .await;
    let nzb = nzb_of(&rig.source, 0);
    let elsewhere = Engine::new(Config::new(vec![engine_server(&rig.server)], &rig.work)).unwrap();
    let other = elsewhere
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
    let busy = rig
        .add_nzb(1, nzb, |job| job.priority = Priority::High)
        .await;
    rig.until(&busy, "held as busy", |row| {
        matches!(hold_of(row), Some(Hold::Busy { .. }))
    })
    .await;
    let low = rig.add(2, 1).await;
    let asked = || rig.server.stats().bodies.get(&held).copied().unwrap_or(0);
    rig.eventually("its last article is asked for", async || asked() > 0)
        .await;
    // It is tried once a second.
    for _ in 0..35 {
        assert_eq!(asked(), 1, "the job that downloads was begun again");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    other.cancel().await;
    assert!(other.wait().await.is_err());
    rig.server.set_faults(Faults::default());
    rig.completed(&busy).await;
    rig.completed(&low).await;
}

/// A RAR5 archive whose first file, a compressed one, says it unpacks to a pebibyte.
fn archive_no_disk_holds() -> Vec<u8> {
    fn number(bytes: &[u8], at: &mut usize) -> u64 {
        let mut value = 0;
        for shift in (0..).step_by(7) {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 127) << shift;
            if byte < 128 {
                break;
            }
        }
        value
    }
    fn written(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        while value > 127 {
            out.push(value as u8 | 128);
            value >>= 7;
        }
        out.push(value as u8);
        out
    }
    let crc32 = |bytes: &[u8]| {
        !bytes.iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
            })
        })
    };
    let archive = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar/rar5-compressed/archive.rar"),
    )
    .unwrap();
    let (mut out, mut at, mut is_first) = (archive[..8].to_vec(), 8, true);
    while at < archive.len() {
        at += 4;
        let size = number(&archive, &mut at) as usize;
        let mut header = archive[at..at + size].to_vec();
        at += size;
        let mut field = 0;
        let kind = number(&header, &mut field);
        let flags = number(&header, &mut field);
        if flags & 1 != 0 {
            number(&header, &mut field);
        }
        let data = if flags & 2 != 0 {
            number(&header, &mut field) as usize
        } else {
            0
        };
        if kind == 2 && std::mem::take(&mut is_first) {
            number(&header, &mut field);
            let from = field;
            number(&header, &mut field);
            header.splice(from..field, written(1 << 50));
        }
        let framed = [written(header.len() as u64), header].concat();
        out.extend(crc32(&framed).to_le_bytes());
        out.extend(framed);
        out.extend(&archive[at..at + data]);
        at += data;
    }
    out
}

/// A job whose files do not fit unpacked is held for the disk. While another job downloads it is
/// not tried again at once until its strikes are used up: that job's end may be what makes room.
#[tokio::test]
async fn an_unpack_with_no_room_does_not_use_up_its_strikes_while_another_job_downloads() {
    let source = ArticleSource::Files {
        files: vec![
            ("big.rar".into(), archive_no_disk_holds()),
            ("b.bin".into(), noise(2, 200_000)),
        ],
        part_size: 50_000,
    };
    let held = source.message_id(1, 4);
    let rig = Rig::with(Setup {
        faults: Faults {
            hold: [held.clone()].into(),
            ..Faults::default()
        },
        tuning: patient(),
        source: Some(source),
        ..Setup::new(&[])
    })
    .await;
    let other = rig.add(2, 1).await;
    rig.eventually("the other job's last article is asked for", async || {
        rig.server.stats().bodies.contains_key(&held)
    })
    .await;
    let big = rig
        .add_with(1, 0, |job| job.priority = Priority::High)
        .await;
    let row = rig
        .until(&big, "held", |row| is_held(row) || row.is_finished())
        .await;
    assert!(is_held(&row), "{:?}", row.phase);
    rig.until(&other, "downloading again", is_active).await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let row = rig.row(&big).await;
    assert!(!row.is_finished(), "{:?}", row.phase);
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
    rig.save_servers(config);

    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
    assert!(
        better.stats().total_bodies() > 0,
        "the job came from the server the list names now"
    );
    assert_eq!(rig.server.stats().total_bodies(), 0);
}

/// How many jobs [`a_job_that_ends_on_refused_logins_leaves_every_refusal_kept_every_time`] runs:
/// a follower that read the job's end before its last event would lose the last refusal in about
/// half of them, so all of them pass by chance once in 2^16.
const ROUNDS: usize = 16;

#[tokio::test]
async fn a_job_that_ends_on_refused_logins_leaves_every_refusal_kept_every_time() {
    // Both servers refuse the login. The first refusal costs the follower a warning row, and
    // while it writes it the second refusal comes, and with it the job's end, since no server is
    // left: the two reach the follower together. No probe of the held queue is due within the
    // test, so a refusal is kept only if the follower read it from the job.
    let refusing = Faults {
        auth_fail: true,
        ..Faults::default()
    };
    for round in 0..ROUNDS {
        let rig = Rig::with(Setup {
            faults: refusing.clone(),
            tuning: hurried(),
            timing: Timing {
                probes: vec![Duration::from_secs(3_600)],
                ..Timing::quick()
            },
            ..Setup::new(&FILES[..1])
        })
        .await;
        let other = TestServer::start(ServerSetup {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults: refusing.clone(),
            ..ServerSetup::new(rig.source.clone())
        })
        .await
        .unwrap();
        rig.add_server("other", &other);
        let id = rig.add(1, 0).await;
        rig.until(&id, "held", is_held).await;
        assert!(
            rig.status.usable().is_empty(),
            "job {round} ended on two refused logins and the status does not keep both: {:?} {:?}",
            rig.status.get(SERVER),
            rig.status.get("other")
        );
        rig.stop().await;
        other.shutdown().await;
    }
}

#[tokio::test]
async fn a_refusal_the_judging_probe_meets_under_a_login_saved_over_meanwhile_is_dropped_and_the_queue_is_probed_at_once()
 {
    // A job ends for its servers, and the probe that judges its end asks `news`, whose provider
    // has just begun refusing the login, and `drops`, which holds the answer. The login of `news`
    // is saved over while the probe is out. When the probe comes back with nothing, the job is
    // held, but its refusal of the old login says nothing of `news` now: the held queue is asked
    // at once, the new `news` answers, and the job completes. The hold's own probe is an hour
    // away, and the tuning outlasts every hold, so no clock decides anything here.
    let rig = Rig::with(Setup {
        part_size: 60_000,
        tuning: patient(),
        timing: Timing {
            probes: vec![Duration::from_secs(3_600)],
            ..Timing::quick()
        },
        ..Setup::new(&[("a.bin", 120_000)])
    })
    .await;
    let (asked, other) = (rig.source.message_id(0, 1), rig.source.message_id(0, 2));
    let lacking = Faults {
        missing: [asked.clone(), other.clone()].into(),
        ..Faults::default()
    };
    rig.server.set_faults(lacking.clone());
    let drops = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            hold: [other.clone()].into(),
            ..Faults::default()
        },
        ..ServerSetup::new(rig.source.clone())
    })
    .await
    .unwrap();
    rig.add_server("drops", &drops);

    // `drops` delivers the article the probe asks for and holds the other, so the job cannot end
    // yet. Then it drops the other and holds the probe's: the job ends for its servers, and the
    // probe that judges its end waits on the hold.
    let id = rig.add(1, 0).await;
    rig.eventually(
        "the job fetched one article and waits on the other",
        async || {
            let stats = drops.stats();
            stats.body_count(&asked) >= 1 && stats.body_count(&other) >= 1
        },
    )
    .await;
    let refused = rig.server.stats().auth_attempts;
    rig.server.set_faults(Faults {
        auth_fail: true,
        ..lacking
    });
    drops.set_faults(Faults {
        hold: [asked.clone()].into(),
        disconnect_mid_body: [other.clone()].into(),
        ..Faults::default()
    });
    rig.eventually(
        "the probe that judges the job's end asked both",
        async || {
            drops.stats().body_count(&asked) >= 2 && rig.server.stats().auth_attempts > refused
        },
    )
    .await;

    let right = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerSetup::new(rig.source.clone())
    })
    .await
    .unwrap();
    rig.status.follow(vec![
        NewsServer::new(SERVER.into(), engine_server(&right)),
        NewsServer::new("drops".into(), engine_server(&drops)),
    ]);
    rig.slot.servers_changed();
    drops.set_faults(Faults {
        disconnect_mid_body: [asked, other].into(),
        ..Faults::default()
    });

    rig.completed(&id).await;
    assert!(right.stats().total_bodies() > 0, "the new news delivered");
    assert!(
        matches!(
            rig.status.get(SERVER).map(|checked| checked.probe),
            Some(Probe::Ok { .. })
        ),
        "{:?}",
        rig.status.get(SERVER)
    );
}

/// A machine whose clock was a year ahead held the queue for the servers then, and was started again with
/// the clock right: the next probe is not a year away.
#[tokio::test]
async fn a_queue_held_by_a_clock_that_was_ahead_goes_on_once_it_is_set_right() {
    let (rig, ids) = held_queue(Faults {
        close_new_sessions: true,
        ..Faults::default()
    })
    .await;
    let (data, places, setup) = rig.stop().await;
    let changed = rusqlite::Connection::open(data.path().join("fusenet.db"))
        .unwrap()
        .execute(
            "UPDATE job SET next_try = next_try + 365 * 86400 WHERE next_try IS NOT NULL",
            [],
        )
        .unwrap();
    assert!(changed > 0);
    let setup = Setup {
        faults: Faults::default(),
        ..setup
    };
    let rig = Rig::open(data, places, setup).await;
    all_complete(&rig, &ids).await;
}
