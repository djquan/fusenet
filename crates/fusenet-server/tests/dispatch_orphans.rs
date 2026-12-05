//! The engine's work directories that no job has, against a real dispatcher, store and engine:
//! which ones the server may discard, and the ones it never does. A directory is an orphan only
//! when the engine has it and no row, in any stage, archived or not, has its NZB; a job's own
//! directory, the one the engine is running and the one a failed job keeps are never discarded,
//! whatever is asked. The reader of the orphan actions is `sab_orphans.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod dispatch_kit;

use std::fs::OpenOptions;

use dispatch_kit::*;
use fusenet::JobId;
use fusenet_server::dispatch::{Discarded, Files, Timing};
use fusenet_server::domain::{LiveStage, NzoId};
use fusenet_server::store::Removal;
use fusenet_testserver::Faults;

/// A news server slow enough to stop a job in the middle: 20 kB/s on each of four connections,
/// so a file of 600 kB in thirty articles takes about 7 s.
async fn slow_rig(files: &[(&'static str, usize)]) -> Rig {
    Rig::with(Setup {
        faults: Faults {
            slow_bytes_per_sec: Some(20_000),
            ..Faults::default()
        },
        part_size: 20_000,
        timing: Timing::quick(),
        ..Setup::new(files)
    })
    .await
}

fn done_of(rig: &Rig, id: &NzoId) -> u64 {
    rig.dispatcher
        .board()
        .view()
        .job(id)
        .map_or(0, |job| job.bytes_done)
}

fn stage_of(rig: &Rig, id: &NzoId) -> Option<LiveStage> {
    rig.dispatcher.board().view().job(id).map(|job| job.stage)
}

async fn content_of(rig: &Rig, id: &NzoId) -> JobId {
    rig.row(id).await.nzb().unwrap().content
}

/// A directory the engine did not make, with a file in it.
fn stray(rig: &Rig, what: &[u8]) -> (JobId, std::path::PathBuf) {
    let id = JobId::from_nzb_bytes(what);
    let dir = rig.work.join(id.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("partial.bin"), b"half").unwrap();
    (id, dir)
}

/// A failing news server: the second article of `b.bin` is missing, so its job fails and keeps
/// its work directory.
async fn failing_rig() -> Rig {
    let probe = source(&[("a.bin", 50_000), ("b.bin", 100_000)], 50_000);
    let ids = all_ids(&probe);
    Rig::with(Setup {
        faults: Faults {
            missing: [ids[2].clone()].into(),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 50_000), ("b.bin", 100_000)])
    })
    .await
}

#[tokio::test]
async fn an_orphan_a_real_run_left_is_discarded_and_the_directory_of_the_job_that_runs_is_not() {
    let rig = slow_rig(&[("one.bin", 600_000), ("two.bin", 600_000)]).await;
    let one = rig.add(1, 0).await;
    let two = rig.add(2, 1).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &one) > 0)
        .await;
    rig.dispatcher.pause_job(&one).await.unwrap();
    rig.eventually("the second job takes the slot", async || {
        done_of(&rig, &two) > 0
    })
    .await;
    let (content_one, content_two) = (content_of(&rig, &one).await, content_of(&rig, &two).await);
    let (work_one, work_two) = (rig.work_dir_of(&one).await, rig.work_dir_of(&two).await);
    let (stray_id, stray_dir) = stray(&rig, b"a work directory nobody has");
    let unknown = JobId::from_nzb_bytes(b"a job that never was");

    // The first job is suspended, with its row: its directory is the row's.
    let asked = vec![content_one, content_two, stray_id, unknown];
    let first = rig.dispatcher.discard_orphans(asked.clone()).await.unwrap();
    assert_eq!(
        first,
        Discarded {
            gone: vec![stray_id],
            kept: vec![content_one, content_two, unknown],
            refused: Vec::new(),
        }
    );
    assert!(work_one.is_dir() && work_two.is_dir());
    assert!(!stray_dir.exists());

    // Without its row it is an orphan, and the job the engine runs still is not.
    rig.dispatcher
        .delete_queued(vec![one.clone()], Files::Keep)
        .await
        .unwrap();
    assert_eq!(rig.dispatcher.orphans().await.unwrap(), [content_one]);
    let second = rig.dispatcher.discard_orphans(asked).await.unwrap();
    assert_eq!(second.gone, [content_one]);
    assert_eq!(second.kept, [content_two, stray_id, unknown]);
    assert!(!work_one.exists(), "the orphan is gone");
    assert!(
        work_two.is_dir(),
        "the running job's directory is not touched"
    );
    assert!(
        matches!(
            stage_of(&rig, &two),
            Some(LiveStage::Downloading | LiveStage::Submitted)
        ),
        "{:?}",
        stage_of(&rig, &two)
    );

    rig.completed(&two).await;
    rig.assert_delivered(2, 1);
    assert!(rig.dispatcher.orphans().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_directory_a_failed_job_keeps_is_never_an_orphan_until_its_row_is_gone() {
    let rig = failing_rig().await;
    let id = rig.add(1, 1).await;
    rig.failed(&id).await;
    let content = content_of(&rig, &id).await;
    let work = rig.work_dir_of(&id).await;

    let asked = rig.dispatcher.discard_orphans(vec![content]).await.unwrap();
    assert_eq!(asked.kept, [content]);
    assert!(asked.gone.is_empty());
    assert!(work.is_dir(), "a failed job's files are for its retry");

    // An archived row has the directory too.
    rig.dispatcher
        .delete_history(vec![id.clone()], Removal::Archive, Files::Keep)
        .await
        .unwrap();
    let archived = rig.dispatcher.discard_orphans(vec![content]).await.unwrap();
    assert_eq!(archived.kept, [content]);
    assert!(work.is_dir());

    rig.dispatcher
        .delete_history(vec![id.clone()], Removal::Delete, Files::Keep)
        .await
        .unwrap();
    assert_eq!(rig.dispatcher.orphans().await.unwrap(), [content]);
    let gone = rig.dispatcher.discard_orphans(vec![content]).await.unwrap();
    assert_eq!(gone.gone, [content]);
    assert!(!work.exists());
}

#[tokio::test]
async fn a_job_that_has_not_begun_has_no_directory_to_discard_and_a_name_that_is_nothing_is_kept() {
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let id = rig.add(1, 0).await;
    let content = content_of(&rig, &id).await;
    let none = rig.dispatcher.discard_orphans(vec![content]).await.unwrap();
    assert_eq!(none.kept, [content]);
    assert!(none.gone.is_empty() && none.refused.is_empty());
    let nothing = rig.dispatcher.discard_orphans(Vec::new()).await.unwrap();
    assert_eq!(nothing, Discarded::default());
}

#[tokio::test]
async fn a_directory_the_engine_would_not_discard_is_refused_and_the_others_go() {
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let (held_id, held_dir) = stray(&rig, b"held by another process");
    let (free_id, free_dir) = stray(&rig, b"held by nobody");
    let journal = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(held_dir.join("journal"))
        .unwrap();
    journal.try_lock().unwrap();

    let first = rig
        .dispatcher
        .discard_orphans(vec![held_id, free_id])
        .await
        .unwrap();

    assert_eq!(first.refused, [held_id]);
    assert_eq!(first.gone, [free_id]);
    assert!(
        held_dir.join("partial.bin").is_file(),
        "nothing of it was deleted"
    );
    assert!(!free_dir.exists());
    assert_eq!(rig.dispatcher.orphans().await.unwrap(), [held_id]);

    drop(journal);
    let second = rig.dispatcher.discard_orphans(vec![held_id]).await.unwrap();
    assert_eq!(second.gone, [held_id]);
    assert!(!held_dir.exists());
}

#[tokio::test]
async fn the_nzb_of_an_orphan_is_given_and_none_is_given_for_what_is_not_one() {
    let rig = slow_rig(&[("one.bin", 600_000)]).await;
    let one = rig.add(1, 0).await;
    rig.eventually("it downloads", async || done_of(&rig, &one) > 0)
        .await;
    rig.dispatcher.pause_job(&one).await.unwrap();
    let content = content_of(&rig, &one).await;
    let work = rig.work_dir_of(&one).await;

    assert_eq!(
        rig.dispatcher.orphan_nzb(content).await.unwrap(),
        None,
        "a job has it"
    );
    rig.dispatcher
        .delete_queued(vec![one], Files::Keep)
        .await
        .unwrap();
    assert_eq!(
        rig.dispatcher.orphan_nzb(content).await.unwrap(),
        Some(work.join("job.nzb"))
    );
    assert_eq!(
        std::fs::read(work.join("job.nzb")).unwrap(),
        nzb_of(&rig.source, 0),
        "it is the NZB the job was added with"
    );
    let (no_nzb, _) = stray(&rig, b"a directory with no NZB in it");
    assert_eq!(rig.dispatcher.orphan_nzb(no_nzb).await.unwrap(), None);
    let unknown = JobId::from_nzb_bytes(b"nothing");
    assert_eq!(rig.dispatcher.orphan_nzb(unknown).await.unwrap(), None);
}

#[tokio::test]
async fn without_an_engine_nothing_is_an_orphan_and_nothing_is_discarded() {
    let rig = Rig::with(Setup {
        engine: false,
        ..Setup::new(&[("a.bin", 10_000)])
    })
    .await;
    let (id, dir) = stray(&rig, b"a directory and no engine");
    assert!(rig.dispatcher.orphans().await.unwrap().is_empty());
    let asked = rig.dispatcher.discard_orphans(vec![id]).await.unwrap();
    assert_eq!(asked.kept, [id]);
    assert!(dir.join("partial.bin").is_file());
    assert_eq!(rig.dispatcher.orphan_nzb(id).await.unwrap(), None);
}
