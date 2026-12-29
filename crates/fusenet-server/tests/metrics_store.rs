//! What a scrape of `/metrics` reads of the store (M9): the jobs that are not finished, the
//! global pause, the jobs in history by how they ended (archived ones too), every row of
//! `server_day`, and the grabs each indexer served. All of it comes from one transaction, so a job
//! that finishes while it is read is in the queue or in history, never in both and never in
//! neither.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::TempDir;
use fusenet::JobId;
use fusenet_server::domain::stats::DayCount;
use fusenet_server::domain::{
    CategoryName, Completion, FailKind, Failure, GrabOrigin, NzoId, PhaseKind, Pp, Priority,
    Report, Source, Target, Timestamp,
};
use fusenet_server::store::{
    EventKind, GrabRecord, NewEvent, NewGrab, NewJob, NewRelease, Removal, Store,
};

fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

fn id(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

/// A waiting job of its own bytes.
async fn add(store: &Store, n: u32) -> NzoId {
    let nzb = store
        .stage(format!("<nzb>scrape {n}</nzb>").into_bytes())
        .await
        .unwrap();
    let job = NewJob {
        nzo_id: id(n),
        name: format!("Show.{n}"),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        pp: Pp::UnpackDelete,
        script: None,
        paused: false,
        passwords: Vec::new(),
        source: Source::Upload {
            file_name: format!("Show.{n}.nzb"),
        },
        target: Target {
            output_dir: "/data/complete/tv".into(),
            folder: format!("Show.{n}"),
        },
        bytes_total: 1_000,
        files_total: 1,
        added: Timestamp::from_secs(1_800_000_000 + i64::from(n)),
        nzb,
        dupes: fusenet_config::NoDupes::Off,
    };
    let id = job.nzo_id.clone();
    store.add_job(job).await.unwrap();
    id
}

async fn complete(store: &Store, id: &NzoId) {
    store.submit(id, Timestamp::now()).await.unwrap();
    store
        .begin_moving(id, fusenet_server::domain::PostInput::default())
        .await
        .unwrap();
    store
        .complete(
            id,
            Completion {
                storage: PathBuf::from("/data/complete/tv/done"),
                finished: Timestamp::now(),
                report: Report::default(),
            },
        )
        .await
        .unwrap();
}

async fn fail(store: &Store, id: &NzoId) {
    store.submit(id, Timestamp::now()).await.unwrap();
    store
        .fail(
            id,
            Failure {
                kind: FailKind::Incomplete,
                message: "missing articles".into(),
                storage: None,
                finished: Timestamp::now(),
                report: None,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_scrape_of_an_empty_store_is_empty_and_the_queue_is_not_paused() {
    let dir = TempDir::new("scrape-empty");
    let store = open(&dir);
    let scrape = store.scrape().await.unwrap();
    assert!(scrape.queue.is_empty());
    assert_eq!((scrape.completed, scrape.failed), (0, 0));
    assert!(scrape.days.is_empty());
    assert!(scrape.grabs.is_empty());
    assert_eq!(scrape.pause, store.pause_state().await.unwrap());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_queue_is_every_job_that_is_not_finished_and_history_counts_how_the_others_ended() {
    let dir = TempDir::new("scrape-jobs");
    let store = open(&dir);
    let waiting = add(&store, 1).await;
    let running = add(&store, 2).await;
    store.submit(&running, Timestamp::now()).await.unwrap();
    let linked = id(3);
    store
        .add_grab(NewGrab {
            nzo_id: linked.clone(),
            name: "Fetching".into(),
            category: CategoryName::none(),
            priority: Priority::Normal,
            pp: Pp::UnpackDelete,
            script: None,
            paused: false,
            passwords: Vec::new(),
            shown_url: "http://indexer.test/get?apikey=".into(),
            fetch_url: fusenet_server::domain::FetchUrl::new(
                "http://indexer.test/get?apikey=SECRET",
                fusenet_server::domain::Credential::Nzb,
            ),
            added: Timestamp::now(),
        })
        .await
        .unwrap();
    let (done_a, done_b, done_c) = (
        add(&store, 4).await,
        add(&store, 5).await,
        add(&store, 6).await,
    );
    let (broke_a, broke_b) = (add(&store, 7).await, add(&store, 8).await);
    for finished in [&done_a, &done_b, &done_c] {
        complete(&store, finished).await;
    }
    for broken in [&broke_a, &broke_b] {
        fail(&store, broken).await;
    }

    let scrape = store.scrape().await.unwrap();
    let mut queued: Vec<NzoId> = scrape.queue.iter().map(|row| row.nzo_id.clone()).collect();
    queued.sort_by_key(|id| id.to_string());
    assert_eq!(queued, [waiting.clone(), running.clone(), linked.clone()]);
    assert!(
        scrape
            .queue
            .iter()
            .all(|row| row.kind() != PhaseKind::Finished),
        "a finished job is not in the queue"
    );
    assert_eq!((scrape.completed, scrape.failed), (3, 2));

    // History that is archived is still history, and so is a job that history's list hides.
    store
        .delete_history(std::slice::from_ref(&done_a), Removal::Archive)
        .await
        .unwrap();
    let scrape = store.scrape().await.unwrap();
    assert_eq!(
        (scrape.completed, scrape.failed),
        (3, 2),
        "archived jobs count"
    );
    store
        .delete_history(&[done_b, broke_a], Removal::Delete)
        .await
        .unwrap();
    let scrape = store.scrape().await.unwrap();
    assert_eq!(
        (scrape.completed, scrape.failed),
        (2, 1),
        "deleted jobs do not"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_pause_and_every_row_of_server_day_are_in_the_scrape() {
    let dir = TempDir::new("scrape-pause-days");
    let store = open(&dir);
    let rows = vec![
        DayCount {
            server: "news".into(),
            day: "2026-12-04".into(),
            bytes: 10,
            tried: 2,
            ok: 1,
            contribution: Default::default(),
        },
        DayCount {
            server: "news".into(),
            day: "2026-12-05".into(),
            bytes: 20,
            tried: 3,
            ok: 3,
            contribution: Default::default(),
        },
        DayCount {
            server: "backup".into(),
            day: "2026-12-05".into(),
            bytes: 5,
            tried: 1,
            ok: 0,
            contribution: Default::default(),
        },
    ];
    store.add_server_days(rows).await.unwrap();
    store.pause_user(None).await.unwrap();
    let scrape = store.scrape().await.unwrap();
    assert_eq!(scrape.days, store.server_days().await.unwrap());
    assert_eq!(scrape.days.len(), 3);
    assert_eq!(scrape.pause, store.pause_state().await.unwrap());
    assert!(scrape.pause.has(fusenet_server::domain::PauseReason::User));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_indexers_grabs_are_the_ones_that_gave_an_app_its_nzb() {
    let dir = TempDir::new("scrape-grabs");
    let store = open(&dir);
    let release = |guid: &str| NewRelease {
        guid: guid.to_owned(),
        title: format!("Title {guid}"),
        size: Some(1),
        posted: None,
        category: Some(5040),
        upstream_url: "http://indexer.test/get/{{indexer_key}}".into(),
        info_url: None,
        indexer_url: "http://indexer.test".into(),
    };
    let at = Timestamp::from_secs(1_800_000_000);
    let mut ids = std::collections::HashMap::new();
    for indexer in [1u16, 2, 3] {
        let found = store
            .record_search(
                NewEvent {
                    indexer_id: indexer,
                    at,
                    kind: EventKind::Query,
                    ok: true,
                    millis: Some(5),
                    user_agent: None,
                    host: None,
                    error: None,
                },
                vec![release("a"), release("b")],
            )
            .await
            .unwrap();
        ids.insert(indexer, found);
    }
    let grab = |indexer: u16, which: usize, error: Option<&str>, from_cache: bool| GrabRecord {
        release_id: ids[&indexer][which],
        indexer_id: indexer,
        origin: GrabOrigin::NewznabLink,
        user_agent: None,
        staged: None,
        content: error
            .is_none()
            .then(|| JobId::from_nzb_bytes(format!("{indexer}-{which}").as_bytes())),
        from_cache,
        error: error.map(str::to_owned),
        at,
        millis: None,
        host: None,
        reached_indexer: !from_cache,
    };
    for record in [
        grab(1, 0, None, false),
        grab(1, 1, None, false),
        grab(1, 0, None, true),
        grab(1, 1, Some("404"), false),
        grab(2, 0, None, false),
        grab(3, 0, Some("took down"), false),
    ] {
        store.record_grab(record).await.unwrap();
    }
    let scrape = store.scrape().await.unwrap();
    assert_eq!(
        scrape.grabs,
        [(1, 3), (2, 1)],
        "by indexer id, counting what was served and not what failed; an indexer with none is absent"
    );
    store.shutdown().await.unwrap();
}

/// A job finishes while the scrape reads. Read in separate transactions, the scrape would see it
/// in the queue and in history, or in neither, now and then.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_finishes_while_a_scrape_reads_is_in_the_queue_or_in_history_never_both_or_neither()
 {
    const JOBS: u32 = 40;
    let dir = TempDir::new("scrape-consistent");
    let store = open(&dir);
    let mut jobs = Vec::new();
    for n in 1..=JOBS {
        jobs.push(add(&store, n).await);
    }
    let finishing = Arc::new(AtomicBool::new(true));
    let finisher = {
        let (store, finishing) = (store.clone(), Arc::clone(&finishing));
        tokio::spawn(async move {
            for (n, job) in jobs.iter().enumerate() {
                if n % 4 == 0 {
                    fail(&store, job).await;
                } else {
                    complete(&store, job).await;
                }
            }
            finishing.store(false, Ordering::SeqCst);
        })
    };
    let mut scrapes = 0u32;
    while finishing.load(Ordering::SeqCst) {
        let scrape = store.scrape().await.unwrap();
        let total = scrape.queue.len() as u64 + scrape.completed + scrape.failed;
        assert_eq!(total, u64::from(JOBS), "scrape {scrapes}");
        scrapes += 1;
    }
    finisher.await.unwrap();
    let scrape = store.scrape().await.unwrap();
    assert!(scrape.queue.is_empty());
    assert_eq!((scrape.completed, scrape.failed), (30, 10));
    assert!(scrapes > 1, "the scrape ran while the jobs finished");
    store.shutdown().await.unwrap();
}
