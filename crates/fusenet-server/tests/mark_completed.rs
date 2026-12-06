//! `history` `mark_as_completed` against a real store, engine and news server. 4.5.4 sets a
//! history row's status to Completed and removes the incomplete folder of a failed job. A
//! completed outcome here promises the files are in `storage`, so a failed job cannot honestly
//! become one: it leaves the failed list as an archived row, and what the engine kept of it is
//! discarded, which is what a client asks for with this mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;

use std::fs::OpenOptions;

use common::nzo;
use dispatch_kit::{Rig, Setup, all_ids, nzb_of, source};
use fusenet_server::domain::{FailKind, Failure, NzoId, Timestamp};
use fusenet_server::store::HistoryQuery;
use fusenet_testserver::Faults;

async fn failing_rig() -> Rig {
    let files = [("f.bin", 100_000)];
    let lost = all_ids(&source(&files, 20_000))[1].clone();
    Rig::with(Setup {
        faults: Faults {
            missing: [lost].into(),
            ..Faults::default()
        },
        part_size: 20_000,
        ..Setup::new(&files)
    })
    .await
}

async fn listed(rig: &Rig) -> Vec<NzoId> {
    ids(rig
        .store
        .history(HistoryQuery::default())
        .await
        .unwrap()
        .jobs)
}

async fn archived(rig: &Rig) -> Vec<NzoId> {
    ids(rig
        .store
        .history(HistoryQuery {
            archived: true,
            ..HistoryQuery::default()
        })
        .await
        .unwrap()
        .jobs)
}

fn ids(rows: Vec<fusenet_server::domain::JobRow>) -> Vec<NzoId> {
    rows.into_iter().map(|row| row.nzo_id).collect()
}

fn failure() -> Failure {
    Failure {
        kind: FailKind::Incomplete,
        message: "it did not work".into(),
        storage: None,
        finished: Timestamp::now(),
        report: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_job_leaves_the_failed_list_and_its_work_directory_goes() {
    let rig = failing_rig().await;
    let id = rig.add(1, 0).await;
    let before = rig.failed(&id).await;
    let work = rig.work_dir_of(&id).await;
    assert!(work.is_dir());
    let counter = rig.store.history_counter().await.unwrap();

    let marked = rig
        .dispatcher
        .mark_completed(vec![id.clone()])
        .await
        .unwrap();
    assert_eq!(marked.len(), 1);
    assert_eq!(marked[0].row.nzo_id, id);
    assert!(
        listed(&rig).await.is_empty(),
        "the default history no longer lists it"
    );
    assert_eq!(archived(&rig).await, std::slice::from_ref(&id));
    let row = rig.row(&id).await;
    assert!(row.archived);
    assert_eq!(
        row.phase, before.phase,
        "it was a failure and is still one: the outcome says what happened"
    );
    assert!(
        !work.exists(),
        "the incomplete folder is removed, as 4.5.4 removes it"
    );
    assert!(
        rig.store.history_counter().await.unwrap() > counter,
        "history changed, so a client that polls last_history_update looks again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completed_job_a_queued_job_and_an_unknown_id_are_left_alone() {
    let rig = failing_rig().await;
    rig.server.set_faults(Faults::default());
    let done = rig.add(1, 0).await;
    rig.completed(&done).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    let waiting = rig.add(2, 0).await;
    let folder = rig.folder(1);
    assert!(folder.is_dir());
    let before = (rig.row(&done).await, rig.row(&waiting).await);

    let marked = rig
        .dispatcher
        .mark_completed(vec![done.clone(), waiting.clone(), nzo(99)])
        .await
        .unwrap();
    assert!(marked.is_empty());
    assert_eq!((rig.row(&done).await, rig.row(&waiting).await), before);
    assert!(folder.is_dir(), "a completed job's files are the user's");
    assert_eq!(listed(&rig).await, [done]);
}

#[tokio::test(flavor = "multi_thread")]
async fn several_ids_mark_the_failed_ones_and_only_those_and_a_second_mark_changes_nothing() {
    let files = [("a.bin", 40_000), ("b.bin", 40_000), ("c.bin", 40_000)];
    let all = source(&files, 20_000);
    let rig = Rig::with(Setup {
        faults: Faults {
            missing: [all.message_id(0, 2), all.message_id(2, 2)].into(),
            ..Faults::default()
        },
        part_size: 20_000,
        ..Setup::new(&files)
    })
    .await;
    let first = rig.add(1, 0).await;
    rig.failed(&first).await;
    let second = rig.add(2, 1).await;
    rig.completed(&second).await;
    let third = rig.add(3, 2).await;
    rig.failed(&third).await;

    let ids = vec![first.clone(), second.clone(), third.clone()];
    let marked = rig.dispatcher.mark_completed(ids.clone()).await.unwrap();
    let marked: Vec<NzoId> = marked
        .into_iter()
        .map(|removed| removed.row.nzo_id)
        .collect();
    assert_eq!(marked, [first.clone(), third.clone()]);
    assert_eq!(listed(&rig).await, [second]);
    assert_eq!(archived(&rig).await, [third, first]);

    let again = rig.dispatcher.mark_completed(ids).await.unwrap();
    assert!(
        again.is_empty(),
        "a row that left the list is not marked again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_fetch_leaves_the_failed_list_too() {
    let rig = Rig::with(Setup {
        engine: false,
        ..Setup::new(&[("f.bin", 40_000)])
    })
    .await;
    rig.store
        .add_grab(fusenet_server::store::NewGrab {
            nzo_id: nzo(1),
            name: "Fetch.Failed".into(),
            category: fusenet_server::domain::CategoryName::new("tv").unwrap(),
            priority: fusenet_server::domain::Priority::Normal,
            pp: fusenet_server::domain::Pp::UnpackDelete,
            script: None,
            paused: false,
            passwords: Vec::new(),
            shown_url: "http://127.0.0.1:9/x.nzb".into(),
            fetch_url: fusenet_server::domain::FetchUrl::new(
                "http://127.0.0.1:9/x.nzb",
                fusenet_server::domain::Credential::Nzb,
            ),
            added: Timestamp::now(),
        })
        .await
        .unwrap();
    rig.store.fail(&nzo(1), failure()).await.unwrap();
    assert_eq!(listed(&rig).await, [nzo(1)]);

    let marked = rig.dispatcher.mark_completed(vec![nzo(1)]).await.unwrap();
    assert_eq!(marked.len(), 1);
    assert!(listed(&rig).await.is_empty());
    assert_eq!(archived(&rig).await, [nzo(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_work_directory_another_job_may_be_using_is_kept() {
    let rig = failing_rig().await;
    let id = rig.add(1, 0).await;
    rig.failed(&id).await;
    rig.dispatcher.pause_all(None).await.unwrap();
    rig.add_nzb(2, nzb_of(&rig.source, 0), |job| job.paused = true)
        .await;
    let work = rig.work_dir_of(&id).await;

    rig.dispatcher
        .mark_completed(vec![id.clone()])
        .await
        .unwrap();
    assert!(rig.row(&id).await.archived);
    assert!(
        work.is_dir(),
        "the other job has this NZB, and its work directory is the same directory"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_work_directory_the_engine_will_not_discard_does_not_keep_the_row_in_the_list() {
    let rig = failing_rig().await;
    let id = rig.add(1, 0).await;
    rig.failed(&id).await;
    let work = rig.work_dir_of(&id).await;
    let holder = OpenOptions::new()
        .read(true)
        .write(true)
        .open(work.join("journal"))
        .unwrap();
    holder.try_lock().unwrap();

    rig.dispatcher
        .mark_completed(vec![id.clone()])
        .await
        .unwrap();
    assert!(rig.row(&id).await.archived);
    assert!(
        work.join("journal").is_file(),
        "a folder nothing points at is the safe way to be wrong"
    );
    drop(holder);
}
