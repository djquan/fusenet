//! The bulk words of a history delete (`all`, `failed`, `completed`) against a real dispatcher,
//! store and engine: a history of thousands of rows goes in pages, `search` keeps what it does not
//! name, the archive and the delete differ in what they take, `del_files` discards the work
//! directories of failed jobs and no other folder, a row that is not finished is never touched,
//! and a job that finishes while the delete runs is left whole. The mapping that reads the words
//! is `sab_act.rs`; the same words through the running binary are `fusenet-cli`'s `serve_bulk.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;
use crate::jobs_kit;

use std::time::Duration;

use common::nzo;
use dispatch_kit::*;
use fusenet_config::HistoryRetention;
use fusenet_server::dispatch::{Files, HistoryBulk, Which, delete_history_bulk};
use fusenet_server::domain::{Outcome, Phase};
use fusenet_server::store::{HistoryQuery, Removal};
use fusenet_testserver::Faults;
use jobs_kit::{Stage, reach};

fn bulk(which: Which) -> HistoryBulk {
    HistoryBulk {
        which,
        search: None,
        archive: true,
        failed_files: Files::Keep,
        archived_too: true,
    }
}

/// A rig with no engine, so that the rows made in the store are left alone.
async fn quiet() -> Rig {
    Rig::with(Setup {
        engine: false,
        history_retention: HistoryRetention::All,
        ..Setup::new(&[("a.bin", 10_000)])
    })
    .await
}

async fn run(rig: &Rig, bulk: HistoryBulk) -> u64 {
    delete_history_bulk(&rig.store, &rig.dispatcher, &bulk)
        .await
        .unwrap()
}

async fn count(rig: &Rig, archived: bool, failed: bool, completed: bool) -> u64 {
    rig.store
        .history(HistoryQuery {
            archived,
            failed_only: failed,
            completed_only: completed,
            ..HistoryQuery::default()
        })
        .await
        .unwrap()
        .total
}

/// Finished rows made by the store's own commands: `failed` that failed, then `completed` that
/// completed, numbered from 1, and whether each is archived.
async fn history_of(rig: &Rig, failed: u32, completed: u32) {
    for n in 1..=failed {
        reach(&rig.store, n, Stage::Failed).await;
    }
    for n in failed + 1..=failed + completed {
        reach(&rig.store, n, Stage::Completed).await;
    }
}

#[tokio::test]
async fn a_history_of_over_a_thousand_rows_is_archived_in_pages_and_the_archive_holds_them_all() {
    let rig = quiet().await;
    history_of(&rig, 520, 600).await;
    assert_eq!(count(&rig, false, false, false).await, 1_120);

    assert_eq!(run(&rig, bulk(Which::All)).await, 1_120);

    assert_eq!(
        count(&rig, false, false, false).await,
        0,
        "history is empty"
    );
    assert_eq!(count(&rig, true, true, false).await, 520);
    assert_eq!(count(&rig, true, false, true).await, 600);
    assert_eq!(
        run(&rig, bulk(Which::All)).await,
        0,
        "a second one finds nothing to take: the archived rows are not archived again"
    );
}

#[tokio::test]
async fn a_page_of_finished_rows_leaves_history_in_one_write_and_not_one_for_each_row() {
    let rig = quiet().await;
    history_of(&rig, 0, 40).await;
    for archive in [true, false] {
        let commands = rig.store.stats().commands;
        let taken = run(
            &rig,
            HistoryBulk {
                archive,
                archived_too: !archive,
                ..bulk(Which::Completed)
            },
        )
        .await;
        assert_eq!(taken, 40, "archive: {archive}");
        assert_eq!(
            rig.store.stats().commands,
            commands + 1,
            "archive: {archive}: each write is a sync of the disk that the next one waits for"
        );
    }
}

#[tokio::test]
async fn archive_zero_deletes_the_rows_and_the_archived_ones_too() {
    let rig = quiet().await;
    history_of(&rig, 520, 600).await;
    for n in [3, 4, 700] {
        rig.store
            .delete_history(&[nzo(n)], Removal::Archive)
            .await
            .unwrap();
    }
    assert_eq!(count(&rig, true, false, false).await, 3);

    let delete = HistoryBulk {
        archive: false,
        ..bulk(Which::All)
    };
    assert_eq!(run(&rig, delete).await, 1_120);

    assert_eq!(count(&rig, false, false, false).await, 0);
    assert_eq!(
        count(&rig, true, false, false).await,
        0,
        "4.5.4's remove_with_status has no archive condition"
    );
    for n in [1, 3, 520, 521, 700, 1_120] {
        assert!(rig.store.job(&nzo(n)).await.unwrap().is_none(), "job {n}");
    }
}

#[tokio::test]
async fn a_word_takes_the_rows_of_its_outcome_and_no_others() {
    let rig = quiet().await;
    history_of(&rig, 30, 40).await;

    assert_eq!(run(&rig, bulk(Which::Failed)).await, 30);
    assert_eq!(count(&rig, false, true, false).await, 0);
    assert_eq!(count(&rig, false, false, true).await, 40, "completed stay");
    assert_eq!(count(&rig, true, true, false).await, 30);

    assert_eq!(run(&rig, bulk(Which::Completed)).await, 40);
    assert_eq!(count(&rig, false, false, false).await, 0);
    assert_eq!(count(&rig, true, false, true).await, 40);
}

#[tokio::test]
async fn search_keeps_the_rows_whose_name_does_not_have_it_in_any_case() {
    let rig = quiet().await;
    history_of(&rig, 30, 40).await;
    // The rows are named `Show.1` to `Show.70`, and two of them have `show.7` in them.
    let wanted: Vec<u32> = (1..=70)
        .filter(|n| format!("show.{n}").contains("show.7"))
        .collect();
    assert_eq!(wanted, [7, 70]);

    let taken = run(
        &rig,
        HistoryBulk {
            search: Some("SHOW.7".to_owned()),
            ..bulk(Which::All)
        },
    )
    .await;

    assert_eq!(taken, 2);
    assert_eq!(count(&rig, true, false, false).await, 2);
    assert_eq!(count(&rig, false, false, false).await, 68);
    for n in [7, 70] {
        assert!(rig.store.job(&nzo(n)).await.unwrap().unwrap().archived);
    }
    let none = run(
        &rig,
        HistoryBulk {
            search: Some("no such name".to_owned()),
            ..bulk(Which::All)
        },
    )
    .await;
    assert_eq!(none, 0);
}

#[tokio::test]
async fn a_row_that_is_not_finished_is_never_taken_by_a_word() {
    let rig = quiet().await;
    let mut before = Vec::new();
    for (n, stage) in [
        Stage::Grabbing,
        Stage::Waiting,
        Stage::PausedWaiting,
        Stage::HeldServers,
        Stage::HeldDisk,
        Stage::HeldBusy,
        Stage::Active,
        Stage::Moving,
    ]
    .into_iter()
    .enumerate()
    {
        let id = reach(&rig.store, n as u32 + 1, stage).await;
        before.push(rig.store.job(&id).await.unwrap().unwrap());
    }
    reach(&rig.store, 20, Stage::Completed).await;
    reach(&rig.store, 21, Stage::FailedFetch).await;

    for archive in [true, false] {
        let taken = run(
            &rig,
            HistoryBulk {
                archive,
                ..bulk(Which::All)
            },
        )
        .await;
        assert!(taken <= 2, "{taken} with archive {archive}");
    }

    for was in before {
        let now = rig.store.job(&was.nzo_id).await.unwrap().unwrap();
        assert_eq!(now, was, "{}", was.nzo_id);
    }
    assert!(rig.store.job(&nzo(20)).await.unwrap().is_none());
    assert!(rig.store.job(&nzo(21)).await.unwrap().is_none());
}

/// Four small jobs on one server: `a.bin` is delivered and `b.bin` and `c.bin` are not, because
/// an article of each is missing, so their jobs fail and keep their work directories.
async fn rig_with_failures() -> Rig {
    let probe = source(
        &[("a.bin", 50_000), ("b.bin", 50_000), ("c.bin", 50_000)],
        50_000,
    );
    let ids = all_ids(&probe);
    Rig::with(Setup {
        faults: Faults {
            missing: [ids[1].clone(), ids[2].clone()].into(),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 50_000), ("b.bin", 50_000), ("c.bin", 50_000)])
    })
    .await
}

fn is_failed(row: &fusenet_server::domain::JobRow) -> bool {
    matches!(row.phase, Phase::Finished(Outcome::Failed { .. }))
}

#[tokio::test]
async fn del_files_discards_the_work_directories_of_failed_jobs_and_no_other_folder() {
    let rig = rig_with_failures().await;
    let good = rig.add(1, 0).await;
    rig.completed(&good).await;
    let visible = rig.add(2, 1).await;
    rig.failed(&visible).await;
    let archived_before = rig.add(3, 2).await;
    rig.failed(&archived_before).await;
    // A failed job that was archived without `del_files`: its files stay, and the archive still
    // holds the row.
    rig.dispatcher
        .delete_history(vec![archived_before.clone()], Removal::Archive, Files::Keep)
        .await
        .unwrap();
    let (work_visible, work_archived) = (
        rig.work_dir_of(&visible).await,
        rig.work_dir_of(&archived_before).await,
    );
    assert!(work_visible.is_dir() && work_archived.is_dir());
    let stray = fusenet::JobId::from_nzb_bytes(b"a work directory nobody has");
    let orphan = rig.work.join(stray.to_string());
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("partial.bin"), b"half").unwrap();

    let taken = run(
        &rig,
        HistoryBulk {
            failed_files: Files::Delete,
            ..bulk(Which::All)
        },
    )
    .await;

    assert_eq!(
        taken, 2,
        "the completed row and the failed one that was not archived"
    );
    assert!(!work_visible.exists(), "the failed job's folder goes");
    assert!(
        !work_archived.exists(),
        "and so does the one of the failed job that was archived before, as 4.5.4's paths of every failed row do"
    );
    assert!(
        orphan.join("partial.bin").is_file(),
        "a folder no row has is not a failed job's"
    );
    rig.assert_delivered(1, 0);
    assert!(
        rig.store.job(&visible).await.unwrap().unwrap().archived,
        "the rows are archived, not deleted"
    );
    assert!(is_failed(
        &rig.store.job(&archived_before).await.unwrap().unwrap()
    ));
    assert!(rig.store.job(&good).await.unwrap().unwrap().archived);
}

#[tokio::test]
async fn without_del_files_every_folder_stays_and_with_archive_zero_the_rows_go() {
    let rig = rig_with_failures().await;
    let good = rig.add(1, 0).await;
    rig.completed(&good).await;
    let bad = rig.add(2, 1).await;
    rig.failed(&bad).await;
    let work = rig.work_dir_of(&bad).await;

    assert_eq!(run(&rig, bulk(Which::All)).await, 2);
    assert!(work.is_dir(), "an archived failed job keeps its files");
    rig.assert_delivered(1, 0);

    let delete = HistoryBulk {
        archive: false,
        ..bulk(Which::All)
    };
    assert_eq!(run(&rig, delete).await, 2);
    assert!(rig.store.job(&bad).await.unwrap().is_none());
    assert!(
        work.is_dir(),
        "deleting the row without del_files leaves the folder, as 4.5.4 does"
    );
    rig.assert_delivered(1, 0);
    assert!(
        rig.dispatcher.orphans().await.unwrap().contains(
            &fusenet::JobId::from_hex(work.file_name().unwrap().to_str().unwrap()).unwrap()
        ),
        "and it is an orphan now"
    );
}

#[tokio::test]
async fn a_failed_job_whose_nzb_another_job_waits_on_keeps_its_work_directory() {
    let rig = rig_with_failures().await;
    let bad = rig.add(1, 1).await;
    rig.failed(&bad).await;
    let work = rig.work_dir_of(&bad).await;
    // Another job with the same NZB, held back so that it does not run: its directory is the
    // one the failed job had.
    rig.add_with(2, 1, |job| job.paused = true).await;

    run(
        &rig,
        HistoryBulk {
            failed_files: Files::Delete,
            ..bulk(Which::Failed)
        },
    )
    .await;

    assert!(
        work.is_dir(),
        "a work directory that a job that is not finished has is not discarded"
    );
}

#[tokio::test]
async fn a_delete_that_races_a_job_finishing_leaves_the_job_whole() {
    let rig = Rig::with(Setup {
        faults: Faults {
            slow_bytes_per_sec: Some(100_000),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 300_000), ("b.bin", 300_000)])
    })
    .await;
    let earlier = rig.add(1, 0).await;
    rig.completed(&earlier).await;
    let racing = rig.add(2, 1).await;
    rig.until(&racing, "downloading", |row| {
        row.bytes_done > 0 || is_active(row)
    })
    .await;

    let mut passes = 0;
    while rig
        .store
        .job(&racing)
        .await
        .unwrap()
        .is_some_and(|row| !matches!(row.phase, Phase::Finished(Outcome::Completed { .. })))
    {
        run(&rig, bulk(Which::All)).await;
        passes += 1;
        assert!(passes < 2_000, "the job never finished");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    run(&rig, bulk(Which::Completed)).await;

    rig.assert_delivered(1, 0);
    rig.assert_delivered(2, 1);
    let row = rig.store.job(&racing).await.unwrap().unwrap();
    assert!(
        matches!(row.phase, Phase::Finished(Outcome::Completed { .. })),
        "{row:?}"
    );
    assert!(row.archived, "the pass after it finished took it");
    assert!(rig.store.job(&earlier).await.unwrap().unwrap().archived);
}
