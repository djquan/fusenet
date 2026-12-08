//! The dispatcher against a real engine, a real store and a real NNTP server: a job runs to
//! `Completed`, the queue runs one job at a time in its order, a pause keeps the engine's slot,
//! and a delete stops the job before it removes the row and the files. HP1's M3 column, end to
//! end.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;

use std::time::Duration;

use dispatch_kit::*;
use fusenet::Tuning;
use fusenet_server::dispatch::Files;
use fusenet_server::domain::Storage;
use fusenet_server::domain::{FailKind, LiveStage, Outcome, Phase, Priority, Timestamp};
use fusenet_server::store::Removal;
use fusenet_testserver::Faults;
use tokio::sync::broadcast::error::RecvError;

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(20_000),
        ..Faults::default()
    }
}

/// A rig whose server is slow enough to pause a job in the middle of its download.
async fn slow_rig(files: &[(&'static str, usize)]) -> Rig {
    Rig::with(Setup {
        faults: slow(),
        part_size: 20_000,
        ..Setup::new(files)
    })
    .await
}

fn stage_of(rig: &Rig, id: &fusenet_server::domain::NzoId) -> Option<LiveStage> {
    rig.dispatcher.board().view().job(id).map(|job| job.stage)
}

fn done_of(rig: &Rig, id: &fusenet_server::domain::NzoId) -> u64 {
    rig.dispatcher
        .board()
        .view()
        .job(id)
        .map_or(0, |job| job.bytes_done)
}

#[tokio::test]
async fn a_waiting_job_runs_to_completed_with_the_files_the_post_holds() {
    let rig = Rig::start(&[("a.bin", 250_000)]).await;
    let id = rig.add(1, 0).await;
    let row = rig.completed(&id).await;
    let Phase::Finished(Outcome::Completed {
        storage,
        report,
        nzb,
        ..
    }) = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!(storage, &rig.folder(1));
    assert_eq!(nzb.target.folder, "Job.1");
    rig.assert_delivered(1, 0);
    assert!(row.first_submit.is_some());
    assert_eq!(row.strikes, 0);
    assert!(report.bytes_fetched > 0);
    let names: Vec<&str> = report
        .stage_log
        .iter()
        .map(|stage| stage.name.as_str())
        .collect();
    assert_eq!(names.first(), Some(&"Source"));
    assert!(
        names.contains(&"Download") && names.contains(&"Moving"),
        "{names:?}"
    );
    assert_eq!(
        report.stage_log[0].actions,
        ["Job.1.nzb"],
        "the source is what the row says it came from"
    );
    assert!(
        rig.work_dirs().is_empty(),
        "the engine's record is dropped: {:?}",
        rig.work_dirs()
    );
    assert!(rig.engine.leftovers().await.is_empty());
    assert!(rig.store.queue(0, 10).await.unwrap().is_empty());
    assert!(rig.dispatcher.orphans().await.unwrap().is_empty());
    rig.eventually("the live snapshot empties", async || {
        rig.dispatcher.board().view().jobs.is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_folder_that_appears_after_the_add_is_not_the_jobs_and_the_job_takes_the_next_number() {
    let rig = Rig::start(&[("a.bin", 120_000)]).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let id = rig.add(1, 0).await;
    let foreign = rig.folder(1);
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("theirs.txt"), b"not the job's").unwrap();
    rig.dispatcher.resume_all().await.unwrap();
    let row = rig.completed(&id).await;
    let Phase::Finished(Outcome::Completed { storage, nzb, .. }) = &row.phase else {
        panic!("{row:?}");
    };
    assert_eq!(
        nzb.target.folder, "Job.1.1",
        "the row says where the job went"
    );
    assert_eq!(storage, &rig.complete.join("tv/Job.1.1"));
    let name = rig.source.file_name(0).unwrap();
    assert_eq!(
        sha256(&std::fs::read(storage.join(name)).unwrap()),
        rig.source.expected_sha256(0).unwrap()
    );
    assert_eq!(
        std::fs::read(foreign.join("theirs.txt")).unwrap(),
        b"not the job's"
    );
    assert!(
        !foreign.join(name).exists(),
        "nothing of the job went there"
    );
    assert!(rig.work_dirs().is_empty());
}

#[tokio::test]
async fn history_never_says_completed_before_the_folder_holds_every_file() {
    // The default tuning waits on a held article as long as the test needs.
    let rig = Rig::with(Setup {
        tuning: Tuning::default(),
        ..Setup::new(&[("a.bin", 400_000)])
    })
    .await;
    rig.server.set_faults(Faults {
        hold: [rig.source.message_id(0, 1)].into(),
        ..Faults::default()
    });
    let id = rig.add(1, 0).await;
    assert!(
        !rig.row(&id).await.is_finished(),
        "a job with an article held is finished"
    );
    rig.server.set_faults(Faults::default());
    loop {
        let row = rig.row(&id).await;
        if row.is_finished() {
            rig.assert_delivered(1, 0);
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn the_queue_runs_one_job_at_a_time_by_priority_and_then_position() {
    let rig = Rig::start(&[
        ("a.bin", 60_000),
        ("b.bin", 60_000),
        ("c.bin", 60_000),
        ("d.bin", 60_000),
    ])
    .await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let first = rig.add(1, 0).await;
    let high = rig
        .add_with(2, 1, |job| job.priority = Priority::High)
        .await;
    let third = rig.add(3, 2).await;
    let low = rig.add_with(4, 3, |job| job.priority = Priority::Low).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.server.stats().total_bodies(),
        0,
        "a paused queue fetches nothing"
    );
    rig.dispatcher.resume_all().await.unwrap();
    for id in [&first, &high, &third, &low] {
        rig.completed(id).await;
    }
    let mut order: Vec<usize> = rig
        .server
        .stats()
        .body_order
        .iter()
        .map(|id| id.split('.').next().unwrap().parse().unwrap())
        .collect();
    order.dedup();
    assert_eq!(
        order,
        [1, 0, 2, 3],
        "high first, then the two normals by position, then low, and never two at once"
    );
    for (n, file) in [(1, 0), (2, 1), (3, 2), (4, 3)] {
        rig.assert_delivered(n, file);
    }
}

#[tokio::test]
async fn the_global_pause_pauses_the_active_job_in_place_and_a_resume_runs_it_on() {
    let rig = slow_rig(&[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let state = rig.dispatcher.pause_all(None).await.unwrap();
    assert!(state.is_paused());
    assert!(
        rig.store.pause_state().await.unwrap().is_paused(),
        "the pause is stored"
    );
    rig.eventually("it is paused in place", async || {
        stage_of(&rig, &big) == Some(LiveStage::PausedInPlace)
    })
    .await;
    let small = rig.add(2, 1).await;
    rig.answered_all().await;
    let asked = rig.server.stats().bodies_read;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        rig.server.stats().bodies_read,
        asked,
        "a job paused in place asks for nothing"
    );
    assert!(is_active(&rig.row(&big).await));
    assert!(is_waiting(&rig.row(&small).await));
    assert!(
        !rig.row(&big).await.paused,
        "the job's own pause is not the queue's"
    );
    let state = rig.dispatcher.resume_all().await.unwrap();
    assert!(!state.is_paused());
    rig.completed(&big).await;
    rig.completed(&small).await;
}

#[tokio::test]
async fn resuming_the_queue_leaves_a_job_its_user_paused_paused() {
    let rig = slow_rig(&[("big.bin", 600_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the job downloads", async || done_of(&rig, &big) > 0)
        .await;
    rig.dispatcher.pause_job(&big).await.unwrap();
    rig.dispatcher.pause_all(None).await.unwrap();
    rig.dispatcher.resume_all().await.unwrap();
    rig.until(&big, "waiting and paused", |row| {
        is_waiting(row) && row.paused
    })
    .await;
    let asked = rig.server.stats().bodies_read;
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let row = rig.row(&big).await;
    assert!(is_waiting(&row) && row.paused, "{row:?}");
    assert_eq!(
        rig.server.stats().bodies_read,
        asked,
        "it was not started again"
    );
    rig.dispatcher.resume_job(&big).await.unwrap();
    rig.completed(&big).await;
}

#[tokio::test]
async fn a_timed_pause_ends_by_itself_and_the_queue_runs() {
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let until = Timestamp::from_secs(Timestamp::now().secs() + 3);
    rig.dispatcher.pause_all(Some(until)).await.unwrap();
    let id = rig.add(1, 0).await;
    // Each look counts only if the clock, read after the count, is still before the end. A slow
    // machine makes fewer looks count, never a wrong one.
    loop {
        let asked = rig.server.stats().bodies_read;
        if Timestamp::now().secs() >= until.secs() {
            break;
        }
        assert_eq!(asked, 0, "paused until its end time");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    rig.completed(&id).await;
    assert!(!rig.store.pause_state().await.unwrap().is_paused());
}

#[tokio::test]
async fn a_job_its_user_paused_is_skipped_and_runs_when_it_is_resumed() {
    let rig = Rig::start(&[("a.bin", 60_000), ("b.bin", 60_000)]).await;
    let paused = rig.add_with(1, 0, |job| job.paused = true).await;
    let other = rig.add(2, 1).await;
    rig.completed(&other).await;
    assert!(is_waiting(&rig.row(&paused).await));
    assert_eq!(rig.bodies_of(0), 0);
    rig.dispatcher.resume_job(&paused).await.unwrap();
    rig.completed(&paused).await;
}

#[tokio::test]
async fn jobs_added_with_no_engine_wait_and_run_when_the_engine_arrives_with_no_restart() {
    let rig = Rig::with(Setup {
        engine: false,
        ..Setup::new(&[("a.bin", 60_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(is_waiting(&rig.row(&id).await), "no row changes phase");
    assert_eq!(rig.server.stats().connections_opened, 0);
    assert!(rig.slot.fill(rig.engine.clone()));
    rig.completed(&id).await;
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn a_queue_delete_of_the_active_job_cancels_it_and_removes_its_row_and_work_dir_and_the_next_job_runs()
 {
    let rig = slow_rig(&[("big.bin", 600_000), ("small.bin", 40_000)]).await;
    let big = rig.add(1, 0).await;
    let small = rig.add(2, 1).await;
    rig.eventually("the first job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let work = rig.work_dir_of(&big).await;
    assert!(work.is_dir());
    let removed = rig
        .dispatcher
        .delete_queued(vec![big.clone()], Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].row.nzo_id, big);
    assert!(
        rig.store.job(&big).await.unwrap().is_none(),
        "the row is gone when it answers"
    );
    assert!(
        !work.exists(),
        "the engine's cancel deleted the work directory"
    );
    assert!(!rig.folder(1).exists());
    rig.completed(&small).await;
    rig.assert_delivered(2, 1);
    let history = rig.store.history(Default::default()).await.unwrap();
    assert_eq!(history.total, 1, "a deleted job leaves nothing in history");
    assert_eq!(rig.dispatcher.orphans().await.unwrap(), []);
}

#[tokio::test]
async fn a_queue_delete_of_an_active_job_paused_in_place_cancels_it_with_or_without_files() {
    let rig = slow_rig(&[("big.bin", 600_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the job downloads", async || done_of(&rig, &big) > 0)
        .await;
    rig.dispatcher.pause_all(None).await.unwrap();
    rig.eventually("it is paused", async || {
        stage_of(&rig, &big) == Some(LiveStage::PausedInPlace)
    })
    .await;
    let content = rig.row(&big).await.nzb().unwrap().content;
    let removed = rig
        .dispatcher
        .delete_queued(vec![big.clone()], Files::Keep)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.store.job(&big).await.unwrap().is_none());
    assert!(
        !rig.work.join(content.to_string()).exists(),
        "the engine's cancel deletes the job's directory, whatever del_files says"
    );
    assert!(rig.dispatcher.orphans().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_queue_delete_of_a_waiting_job_removes_its_row_and_touches_no_file() {
    let rig = Rig::with(Setup::new(&[("a.bin", 60_000), ("b.bin", 60_000)])).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let one = rig.add(1, 0).await;
    let two = rig.add(2, 1).await;
    let removed = rig
        .dispatcher
        .delete_queued(vec![one.clone(), nzo_missing()], Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1, "an id that names no job is skipped");
    assert!(rig.store.job(&one).await.unwrap().is_none());
    rig.dispatcher.resume_all().await.unwrap();
    rig.completed(&two).await;
    assert_eq!(rig.bodies_of(0), 0);
}

fn nzo_missing() -> fusenet_server::domain::NzoId {
    common::nzo(999)
}

#[tokio::test]
async fn a_failed_job_keeps_its_work_dir_and_a_history_delete_with_files_removes_it() {
    let source_ids = {
        let probe = source(&[("a.bin", 200_000)], 50_000);
        all_ids(&probe)
    };
    let rig = Rig::with(Setup {
        faults: Faults {
            missing: [source_ids[2].clone()].into(),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 200_000)])
    })
    .await;
    let id = rig.add(1, 0).await;
    let row = rig.failed(&id).await;
    let Phase::Finished(Outcome::Failed {
        kind,
        message,
        storage,
        journal_untrusted,
        ..
    }) = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!(*kind, FailKind::Incomplete, "{message}");
    assert!(message.contains("missing"), "{message}");
    assert!(!journal_untrusted);
    let work = rig.work_dir_of(&id).await;
    assert_eq!(
        storage.as_ref(),
        Some(&Storage::Work(work.clone())),
        "history points at where the files are"
    );
    assert!(work.is_dir(), "a failed job keeps its files");
    let content = row.nzb().unwrap().content;
    assert!(rig.engine.leftovers().await.contains(&content));
    assert!(
        !rig.dispatcher.orphans().await.unwrap().contains(&content),
        "a failed job's directory is its row's, not an orphan"
    );
    let removed = rig
        .dispatcher
        .delete_history(vec![id.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(
        !work.exists(),
        "del_files discards the work directory of a failed job"
    );
    assert!(rig.store.job(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_failed_jobs_work_dir_inside_complete_dir_is_kept_while_another_job_has_its_nzb() {
    let probe = source(&[("a.bin", 200_000)], 50_000);
    let rig = Rig::with(Setup {
        faults: Faults {
            missing: [all_ids(&probe)[2].clone()].into(),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 200_000)])
    })
    .await;
    rig.rules.lock().unwrap().complete_dir = rig.places.path().to_owned();
    assert!(rig.work.starts_with(rig.places.path()));
    let failed = rig.add(1, 0).await;
    rig.failed(&failed).await;
    let work = rig.work_dir_of(&failed).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    rig.add_nzb(2, nzb_of(&rig.source, 0), |job| job.paused = true)
        .await;
    rig.dispatcher
        .delete_history(vec![failed.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert!(rig.store.job(&failed).await.unwrap().is_none());
    assert!(
        work.join("journal").is_file(),
        "the other job has this NZB, and its work directory is the same directory"
    );
}

#[tokio::test]
async fn a_history_delete_of_a_completed_job_removes_its_folder_with_files_and_archive_keeps_the_row()
 {
    let rig = Rig::start(&[("a.bin", 60_000), ("b.bin", 60_000)]).await;
    let one = rig.add(1, 0).await;
    let two = rig.add(2, 1).await;
    rig.completed(&one).await;
    rig.completed(&two).await;
    let removed = rig
        .dispatcher
        .delete_history(vec![one.clone()], Removal::Archive, Files::Keep)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.row(&one).await.archived);
    assert!(rig.folder(1).is_dir(), "without del_files the folder stays");
    let removed = rig
        .dispatcher
        .delete_history(vec![two.clone()], Removal::Archive, Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(rig.row(&two).await.archived, "archive keeps the row");
    assert!(!rig.folder(2).exists(), "and del_files removes the folder");
    assert!(rig.folder(1).is_dir(), "another job's folder is untouched");
    let removed = rig
        .dispatcher
        .delete_history(vec![one.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(!rig.folder(1).exists());
    assert!(rig.store.job(&one).await.unwrap().is_none());
}

#[tokio::test]
async fn deleting_a_job_with_files_never_removes_a_folder_other_jobs_published_into() {
    let rig = Rig::start(&[("a.bin", 60_000), ("b.bin", 60_000)]).await;
    let stray = rig
        .add_with(1, 0, |job| {
            job.target.output_dir = rig.complete.clone();
            job.target.folder = "tv".into();
        })
        .await;
    rig.completed(&stray).await;
    let show = rig.add(2, 1).await;
    rig.completed(&show).await;
    rig.assert_delivered(2, 1);
    let removed = rig
        .dispatcher
        .delete_history(vec![stray.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    rig.assert_delivered(2, 1);
}

#[tokio::test]
async fn a_folder_that_is_gone_already_is_success_and_one_outside_complete_dir_is_never_removed() {
    let rig = Rig::start(&[("a.bin", 60_000)]).await;
    let id = rig.add(1, 0).await;
    rig.completed(&id).await;
    std::fs::remove_dir_all(rig.folder(1)).unwrap();
    let removed = rig
        .dispatcher
        .delete_history(vec![id.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert_eq!(
        removed.len(),
        1,
        "Sonarr deletes the folder itself before it calls delete"
    );
    let elsewhere = common::TempDir::new("elsewhere");
    std::fs::write(elsewhere.path().join("keep.txt"), b"mine").unwrap();
    let outside = rig
        .add_with(2, 0, |job| {
            job.target.output_dir = elsewhere.path().to_owned();
            job.target.folder = "Out".into();
        })
        .await;
    rig.completed(&outside).await;
    rig.dispatcher
        .delete_history(vec![outside.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert!(
        elsewhere.path().join("Out").is_dir() && elsewhere.path().join("keep.txt").is_file(),
        "a folder is deleted only from inside complete_dir"
    );
}

#[tokio::test]
async fn a_history_delete_of_a_job_that_is_still_downloading_does_nothing() {
    let rig = slow_rig(&[("big.bin", 600_000)]).await;
    let big = rig.add(1, 0).await;
    rig.eventually("the job downloads", async || done_of(&rig, &big) > 0)
        .await;
    let removed = rig
        .dispatcher
        .delete_history(vec![big.clone()], Removal::Delete, Files::Delete)
        .await
        .unwrap();
    assert!(removed.is_empty());
    assert!(is_active(&rig.row(&big).await));
    rig.completed(&big).await;
}

#[tokio::test]
async fn the_live_snapshot_follows_the_active_job_and_publishes_it() {
    let rig = slow_rig(&[("big.bin", 300_000)]).await;
    let mut stream = rig.dispatcher.board().subscribe();
    let big = rig.add(1, 0).await;
    let mut stages = Vec::new();
    let mut moved_bytes = false;
    loop {
        let view = match tokio::time::timeout(PATIENCE, stream.recv())
            .await
            .expect("a view arrives")
        {
            Ok(view) => view,
            // A test that falls behind skips the views it missed; the latest is still to come.
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => panic!("the board stopped publishing"),
        };
        if let Some(job) = view.job(&big) {
            if stages.last() != Some(&job.stage) {
                stages.push(job.stage);
            }
            moved_bytes |= job.bytes_done > 0 && view.speed > 0;
        } else if !stages.is_empty() {
            break;
        }
    }
    assert!(
        moved_bytes,
        "a view shows bytes and a speed while the job downloads"
    );
    assert!(stages.contains(&LiveStage::Downloading), "{stages:?}");
    rig.completed(&big).await;
}
