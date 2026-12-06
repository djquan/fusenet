//! The moves of a job's life through the store: each one lands from the stages the plan's
//! lifecycle names and is refused, with nothing written, from every other, and what each leaves
//! on the row is what the plan says.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use common::{Pending, TempDir, nzo, poll_once};
use fusenet_server::domain::{
    CategoryName, FailKind, FetchUrl, Fetched, JobRow, NzoId, Outcome, Phase, PhaseKind, PostStep,
    Pp, Priority, QueueState, Source,
};
use fusenet_server::store::{CategoryChange, Fetch, Place, Store, StoreError};
use jobs_kit::{
    Stage, add_grabbing, add_waiting, at, busy_hold, completion, disk_hold, failure, fetch_nzb,
    nzb_bytes, open, post_input, progress, reach, read, servers_hold, target,
};
use rusqlite::Connection;

#[derive(Clone, Copy, Debug)]
enum Step {
    Fetched,
    FetchAgain,
    Submit,
    Suspend,
    Hold,
    Release,
    RecordProgress,
    BeginMoving,
    Complete,
    Fail,
    Retarget,
    Rename,
    ChangeCategory,
    SetPp,
    SetPaused,
    SetPriority,
    MoveJob,
    Retry,
}

impl Step {
    const ALL: [Self; 18] = [
        Self::Fetched,
        Self::FetchAgain,
        Self::Submit,
        Self::Suspend,
        Self::Hold,
        Self::Release,
        Self::RecordProgress,
        Self::BeginMoving,
        Self::Complete,
        Self::Fail,
        Self::Retarget,
        Self::Rename,
        Self::ChangeCategory,
        Self::SetPp,
        Self::SetPaused,
        Self::SetPriority,
        Self::MoveJob,
        Self::Retry,
    ];

    async fn run(self, store: &Store, id: &NzoId) -> Result<(), StoreError> {
        match self {
            Self::Fetched => {
                let staged = store.stage(nzb_bytes(500)).await.unwrap();
                store
                    .fetched(
                        id,
                        Fetch {
                            nzb: staged,
                            name: "Fetched".into(),
                            target: target(500),
                            bytes_total: 1,
                            files_total: 1,
                            dupes: fusenet_config::NoDupes::Off,
                            password: None,
                        },
                    )
                    .await
                    .map(drop)
            }
            Self::FetchAgain => store.fetch_again(id, at(900)).await,
            Self::Submit => store.submit(id, at(20)).await,
            Self::Suspend => store.suspend(id, 7).await,
            Self::Hold => store.hold(id, servers_hold(), progress(5, 1)).await,
            Self::Release => store.release(id).await,
            Self::RecordProgress => store.record_progress(id, progress(6, 2)).await,
            Self::BeginMoving => store.begin_moving(id, post_input()).await,
            Self::Complete => store.complete(id, completion()).await,
            Self::Fail => store.fail(id, failure(FailKind::Damaged)).await,
            Self::Retarget => store.retarget(id, target(501)).await.map(drop),
            Self::Rename => store.rename(id, "Renamed".into(), None, None).await,
            Self::ChangeCategory => {
                store
                    .change_category(
                        id,
                        CategoryChange {
                            category: CategoryName::new("movies").unwrap(),
                            pp: Pp::Repair,
                            priority: Priority::High,
                            script: None,
                            target: None,
                        },
                    )
                    .await
            }
            Self::SetPp => store.set_pp(id, Pp::Repair).await,
            Self::SetPaused => store.set_paused(id, true).await,
            Self::SetPriority => store.set_priority(id, Priority::High).await.map(drop),
            Self::MoveJob => store.move_job(id, Place::Last).await,
            Self::Retry => {
                store
                    .retry(id, NzoId::generate().unwrap(), at(30), None)
                    .await
            }
        }
    }

    /// The stages the plan's lifecycle lets the move start from.
    fn accepts(self, stage: Stage) -> bool {
        use Stage::*;
        let held = matches!(stage, HeldServers | HeldDisk | HeldBusy);
        let unfinished = matches!(
            stage,
            Grabbing
                | Waiting
                | PausedWaiting
                | HeldServers
                | HeldDisk
                | HeldBusy
                | Active
                | Moving
        );
        match self {
            Self::Fetched | Self::FetchAgain => stage == Grabbing,
            Self::Submit => stage == Waiting,
            Self::Hold => matches!(stage, Waiting | PausedWaiting | Active) || held,
            Self::Release => held,
            Self::RecordProgress => unfinished && stage != Grabbing,
            Self::Suspend | Self::BeginMoving => stage == Active,
            Self::Complete => stage == Moving,
            Self::Fail | Self::SetPaused | Self::SetPriority | Self::MoveJob => unfinished,
            Self::Retarget => unfinished && !matches!(stage, Grabbing | Moving),
            Self::Rename | Self::ChangeCategory | Self::SetPp => unfinished && stage != Moving,
            Self::Retry => matches!(stage, Failed | FailedFetch),
        }
    }
}

#[tokio::test]
async fn every_move_lands_from_the_stages_the_lifecycle_names_and_is_refused_from_every_other() {
    for step in Step::ALL {
        let dir = TempDir::new(&format!("lifecycle-{step:?}"));
        let store = open(&dir);
        let mut jobs = Vec::new();
        for (n, stage) in (1..).zip(Stage::ALL) {
            jobs.push((stage, reach(&store, n, stage).await));
        }
        for (stage, id) in jobs {
            let before = read(&store, &id).await;
            assert_eq!(
                before.kind(),
                stage.kind(),
                "{stage:?} is where {step:?} starts"
            );
            let result = step.run(&store, &id).await;
            assert_eq!(
                result.is_ok(),
                step.accepts(stage),
                "{step:?} on {stage:?}: {result:?}"
            );
            match result {
                Ok(()) => {
                    if !matches!(step, Step::Retry) {
                        read(&store, &id).await;
                    }
                }
                Err(StoreError::JobMoved {
                    nzo_id,
                    found,
                    wanted,
                }) => {
                    assert_eq!(nzo_id, id);
                    assert_eq!(found, stage.kind(), "{step:?} on {stage:?}");
                    assert!(!wanted.is_empty());
                    assert_eq!(
                        read(&store, &id).await,
                        before,
                        "{step:?} on {stage:?} changed a job it refused"
                    );
                }
                Err(other) => panic!("{step:?} on {stage:?}: {other:?}"),
            }
        }
        store.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_move_on_a_job_that_is_not_there_is_no_such_job() {
    let dir = TempDir::new("lifecycle-nobody");
    let store = open(&dir);
    for step in Step::ALL {
        let error = step.run(&store, &nzo(777)).await.unwrap_err();
        assert!(
            matches!(&error, StoreError::NoSuchJob(id) if *id == nzo(777)),
            "{step:?}: {error:?}"
        );
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_goes_from_a_url_to_history_through_every_stage_and_keeps_its_id() {
    let dir = TempDir::new("lifecycle-journey");
    let store = open(&dir);
    let id = add_grabbing(&store, 1).await;
    let row = read(&store, &id).await;
    assert_eq!(row.kind(), PhaseKind::Grabbing);
    assert_eq!(
        row.source,
        Source::Url {
            url: "https://indexer.example/get?id=1&apikey=".into()
        },
        "the row shows the URL with its key blanked"
    );

    store.fetch_again(&id, at(10)).await.unwrap();
    fetch_nzb(&store, &id, 1).await;
    let row = read(&store, &id).await;
    assert_eq!(row.kind(), PhaseKind::Waiting);
    assert_eq!(
        (row.name.as_str(), row.bytes_total, row.files_total),
        ("From.Nzb.1", 2_000_000, 4)
    );
    assert_eq!(row.nzb().unwrap().target, target(1));
    assert!(store.nzb_path(&row.nzb().unwrap().content).exists());

    store.submit(&id, at(20)).await.unwrap();
    store
        .hold(&id, disk_hold(), progress(900, 1))
        .await
        .unwrap();
    store.release(&id).await.unwrap();
    store.submit(&id, at(40)).await.unwrap();
    store.begin_moving(&id, post_input()).await.unwrap();
    let row = read(&store, &id).await;
    assert_eq!(row.first_submit, Some(at(20)), "the first submit stays");
    assert!(matches!(
        &row.phase,
        Phase::Queued { state: QueueState::Active { post: Some(PostStep::Moving(input)) }, .. }
            if *input == post_input()
    ));
    store.complete(&id, completion()).await.unwrap();

    let row = read(&store, &id).await;
    assert_eq!(row.nzo_id, id);
    let Phase::Finished(Outcome::Completed {
        storage, finished, ..
    }) = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!(storage, &completion().storage);
    assert_eq!(*finished, at(500));
    assert!(store.queue(0, 10).await.unwrap().is_empty());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn fetching_keeps_the_real_url_and_drops_it_once_the_nzb_is_stored() {
    let dir = TempDir::new("lifecycle-url");
    let store = open(&dir);
    let id = add_grabbing(&store, 1).await;
    store.fetch_again(&id, at(10)).await.unwrap();
    store.fetch_again(&id, at(50)).await.unwrap();
    let Phase::Grabbing {
        url,
        attempts,
        next_try,
    } = read(&store, &id).await.phase
    else {
        panic!()
    };
    assert_eq!(
        (url.expose(), attempts, next_try),
        ("https://indexer.example/get?id=1&apikey=s3cret", 2, at(50))
    );
    fetch_nzb(&store, &id, 1).await;
    let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
    let left: Option<String> = db
        .query_row("SELECT fetch_url FROM job", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, None, "no copy of the key stays on a job that fetched");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_fetch_keeps_its_url_and_a_retry_fetches_it_again_under_a_new_id() {
    let dir = TempDir::new("lifecycle-fetch-retry");
    let store = open(&dir);
    let id = reach(&store, 1, Stage::FailedFetch).await;
    let Phase::Finished(Outcome::Failed {
        nzb,
        fetch_url,
        kind,
        storage,
        ..
    }) = read(&store, &id).await.phase
    else {
        panic!()
    };
    assert_eq!(nzb, None);
    assert_eq!(
        fetch_url.as_ref().map(FetchUrl::expose),
        Some("https://indexer.example/get?id=1&apikey=s3cret")
    );
    assert_eq!(kind, FailKind::FetchFailed);
    let _ = storage;

    store.retry(&id, nzo(2), at(100), None).await.unwrap();
    assert_eq!(store.job(&id).await.unwrap(), None, "the old id is gone");
    let again = read(&store, &nzo(2)).await;
    assert_eq!(
        again.phase,
        Phase::Grabbing {
            url: FetchUrl::new(
                "https://indexer.example/get?id=1&apikey=s3cret",
                fusenet_server::domain::Credential::Nzb,
            ),
            attempts: 0,
            next_try: at(100),
        }
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn failing_a_queued_job_keeps_its_nzb_and_target_and_drops_the_hold_and_the_step() {
    let dir = TempDir::new("lifecycle-fail");
    let store = open(&dir);
    for (n, stage) in (1..).zip([
        Stage::Waiting,
        Stage::HeldDisk,
        Stage::Active,
        Stage::Moving,
    ]) {
        let id = reach(&store, n, stage).await;
        let Phase::Queued { nzb: before, .. } = read(&store, &id).await.phase else {
            panic!()
        };
        store
            .fail(&id, failure(FailKind::Incomplete))
            .await
            .unwrap();
        let row = read(&store, &id).await;
        let Phase::Finished(Outcome::Failed {
            nzb,
            fetch_url,
            kind,
            message,
            storage,
            journal_untrusted,
            ..
        }) = &row.phase
        else {
            panic!("{stage:?}: {row:?}");
        };
        assert_eq!(nzb.as_ref(), Some(&before), "{stage:?}");
        assert_eq!(*fetch_url, None);
        assert_eq!(*kind, FailKind::Incomplete);
        assert_eq!(message, "it did not work");
        assert!(storage.is_some() && !journal_untrusted);
        let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
        let leftovers: (Option<String>, Option<String>, Option<String>) = db
            .query_row(
                "SELECT hold, post_step, post_input FROM job WHERE nzo_id = ?1",
                [id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(leftovers, (None, None, None), "{stage:?}");
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_hold_keeps_what_was_fetched_and_the_strikes_and_a_release_keeps_the_place() {
    let dir = TempDir::new("lifecycle-hold");
    let store = open(&dir);
    for n in 1..=3 {
        add_waiting(&store, n).await;
    }
    let before = read(&store, &nzo(2)).await;
    store.submit(&nzo(2), at(5)).await.unwrap();
    store
        .hold(&nzo(2), servers_hold(), progress(123_456, 1))
        .await
        .unwrap();

    let held = read(&store, &nzo(2)).await;
    assert_eq!((held.bytes_done, held.strikes), (123_456, 1));
    assert!(matches!(
        held.phase,
        Phase::Queued { state: QueueState::Held(ref hold), .. } if *hold == servers_hold()
    ));
    store
        .hold(&nzo(2), busy_hold(), progress(123_456, 2))
        .await
        .unwrap();
    assert_eq!(read(&store, &nzo(2)).await.strikes, 2);

    store.release(&nzo(2)).await.unwrap();
    let released = read(&store, &nzo(2)).await;
    assert_eq!(released.kind(), PhaseKind::Waiting);
    assert_eq!(released.position, before.position);
    assert_eq!((released.bytes_done, released.strikes), (123_456, 2));
    let order: Vec<_> = store
        .queue(0, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|job| job.nzo_id)
        .collect();
    assert_eq!(order, [nzo(1), nzo(2), nzo(3)], "back where it was");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn releasing_one_cause_takes_back_only_the_jobs_held_for_it() {
    let dir = TempDir::new("lifecycle-release-holds");
    let store = open(&dir);
    let stages = [
        Stage::HeldServers,
        Stage::HeldDisk,
        Stage::HeldServers,
        Stage::HeldBusy,
        Stage::Active,
    ];
    let mut ids = Vec::new();
    for (n, stage) in (1..).zip(stages) {
        ids.push(reach(&store, n, stage).await);
    }
    let released = store
        .release_holds(fusenet_server::domain::HoldKind::Servers)
        .await
        .unwrap();
    assert_eq!(released, [ids[0].clone(), ids[2].clone()]);
    let kinds: Vec<_> = ids
        .iter()
        .map(|id| async { read(&store, id).await.kind() })
        .collect();
    let mut seen = Vec::new();
    for kind in kinds {
        seen.push(kind.await);
    }
    assert_eq!(
        seen,
        [
            PhaseKind::Waiting,
            PhaseKind::Held,
            PhaseKind::Waiting,
            PhaseKind::Held,
            PhaseKind::Active
        ]
    );
    assert!(
        store
            .release_holds(fusenet_server::domain::HoldKind::Servers)
            .await
            .unwrap()
            .is_empty(),
        "nothing is left to release"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_paused_job_is_not_submitted_and_a_resumed_one_is() {
    let dir = TempDir::new("lifecycle-paused");
    let store = open(&dir);
    let id = reach(&store, 1, Stage::PausedWaiting).await;
    let error = store.submit(&id, at(9)).await.unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::JobMoved {
                found: PhaseKind::Waiting,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(read(&store, &id).await.first_submit, None);
    store.set_paused(&id, false).await.unwrap();
    store.submit(&id, at(9)).await.unwrap();
    store.set_paused(&id, true).await.unwrap();
    store.set_paused(&id, true).await.unwrap();
    assert!(read(&store, &id).await.paused, "pausing twice is pausing");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn retarget_changes_the_folder_of_a_queued_job_and_nothing_else() {
    let dir = TempDir::new("lifecycle-retarget");
    let store = open(&dir);
    let id = reach(&store, 1, Stage::Active).await;
    let before = read(&store, &id).await;
    let new_target = fusenet_server::domain::Target {
        output_dir: "/data/complete/tv".into(),
        folder: "Show.1.1".into(),
    };
    store.retarget(&id, new_target.clone()).await.unwrap();
    let after = read(&store, &id).await;
    let Phase::Queued { nzb, state } = after.phase.clone() else {
        panic!()
    };
    assert_eq!(nzb.target, new_target);
    assert_eq!(nzb.content, before.nzb().unwrap().content);
    assert_eq!(state, QueueState::Active { post: None });
    assert_eq!(
        JobRow {
            phase: before.phase.clone(),
            ..after
        },
        before
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn progress_is_recorded_without_a_change_of_stage() {
    let dir = TempDir::new("lifecycle-progress");
    let store = open(&dir);
    let id = reach(&store, 1, Stage::Active).await;
    store.record_progress(&id, progress(777, 1)).await.unwrap();
    let row = read(&store, &id).await;
    assert_eq!(
        (row.bytes_done, row.strikes, row.kind()),
        (777, 1, PhaseKind::Active)
    );
    store.record_progress(&id, progress(0, 0)).await.unwrap();
    let row = read(&store, &id).await;
    assert_eq!(
        (row.bytes_done, row.strikes),
        (0, 0),
        "a discarded job starts over"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn fetched_publishes_the_nzb_even_when_the_job_has_moved_and_leaves_no_staged_file() {
    let dir = TempDir::new("lifecycle-fetched-stale");
    let store = open(&dir);
    let id = add_waiting(&store, 1).await;
    let staged = store.stage(nzb_bytes(2)).await.unwrap();
    let content = staged.content();
    let error = store
        .fetched(
            &id,
            Fetch {
                nzb: staged,
                name: "x".into(),
                target: target(2),
                bytes_total: 1,
                files_total: 1,
                dupes: fusenet_config::NoDupes::Off,
                password: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::JobMoved { .. }), "{error:?}");
    assert!(
        std::fs::read_dir(dir.path().join("nzb/tmp"))
            .unwrap()
            .next()
            .is_none(),
        "no staged file is left"
    );
    assert!(
        store.nzb_path(&content).exists(),
        "the file was published before the row was judged; the prune takes it"
    );
    assert_eq!(read(&store, &id).await.nzb().unwrap().target, target(1));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_fetched_nzb_whose_file_cannot_be_published_changes_nothing() {
    let dir = TempDir::new("lifecycle-fetched-vanished");
    let store = open(&dir);
    let id = add_grabbing(&store, 1).await;
    let staged = store.stage(nzb_bytes(1)).await.unwrap();
    for entry in std::fs::read_dir(dir.path().join("nzb/tmp")).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    let error = store
        .fetched(
            &id,
            Fetch {
                nzb: staged,
                name: "x".into(),
                target: target(1),
                bytes_total: 1,
                files_total: 1,
                dupes: fusenet_config::NoDupes::Off,
                password: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::Io(_)), "{error:?}");
    assert_eq!(read(&store, &id).await.kind(), PhaseKind::Grabbing);
    store.shutdown().await.unwrap();
}

/// Holds the database's write lock from a second connection, so the writer waits at `BEGIN`.
fn hold_the_write_lock(dir: &TempDir) -> Connection {
    let conn = Connection::open(dir.path().join("fusenet.db")).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    conn
}

#[tokio::test]
async fn a_stale_command_in_a_batch_fails_alone_and_its_neighbours_commit() {
    let dir = TempDir::new("lifecycle-batch");
    let store = open(&dir);
    let (a, b, c) = (
        add_waiting(&store, 1).await,
        add_waiting(&store, 2).await,
        add_waiting(&store, 3).await,
    );
    let blocker = hold_the_write_lock(&dir);
    let before = store.stats();
    let mut writes: Vec<Pending<'_>> = vec![
        Box::pin(store.submit(&a, at(1))),
        Box::pin(store.submit(&a, at(2))),
        Box::pin(store.submit(&b, at(3))),
        Box::pin(async { store.hold(&c, servers_hold(), progress(9, 1)).await }),
        Box::pin(store.complete(&c, completion())),
    ];
    for write in &mut writes {
        assert!(poll_once(write).await.is_pending());
    }
    blocker.execute_batch("ROLLBACK").unwrap();
    let mut results = Vec::new();
    for write in writes {
        results.push(write.await);
    }
    assert!(results[0].is_ok());
    assert!(matches!(
        results[1],
        Err(StoreError::JobMoved {
            found: PhaseKind::Active,
            ..
        })
    ));
    assert!(results[2].is_ok());
    assert!(results[3].is_ok());
    assert!(matches!(
        results[4],
        Err(StoreError::JobMoved {
            found: PhaseKind::Held,
            ..
        })
    ));
    assert_eq!(read(&store, &a).await.first_submit, Some(at(1)));
    assert_eq!(read(&store, &b).await.kind(), PhaseKind::Active);
    assert_eq!(read(&store, &c).await.kind(), PhaseKind::Held);
    assert!(
        store.stats().batches - before.batches <= 2,
        "five commands queued behind a busy writer share a transaction"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn two_tasks_that_read_the_same_job_cannot_both_move_it() {
    let dir = TempDir::new("lifecycle-race");
    let store = open(&dir);
    let id = add_waiting(&store, 1).await;
    let seen_by_both = read(&store, &id).await;
    assert_eq!(seen_by_both.kind(), PhaseKind::Waiting);
    let (first, second) = tokio::join!(store.submit(&id, at(1)), store.submit(&id, at(2)));
    assert_eq!(
        [first.is_ok(), second.is_ok()]
            .iter()
            .filter(|ok| **ok)
            .count(),
        1,
        "one of two submits lands"
    );
    let loser = first.err().or(second.err()).unwrap();
    assert!(matches!(
        loser,
        StoreError::JobMoved {
            found: PhaseKind::Active,
            ..
        }
    ));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_job_and_its_stage_survive_a_restart() {
    let dir = TempDir::new("lifecycle-restart");
    let store = open(&dir);
    let mut expected = Vec::new();
    for (n, stage) in (1..).zip(Stage::ALL) {
        let id = reach(&store, n, stage).await;
        expected.push(read(&store, &id).await);
    }
    store.shutdown().await.unwrap();
    let store = open(&dir);
    for row in expected {
        assert_eq!(read(&store, &row.nzo_id).await, row);
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_suspended_job_is_waiting_in_its_place_with_its_bytes_and_a_restart_keeps_it_so() {
    let dir = TempDir::new("lifecycle-suspend");
    let store = open(&dir);
    let first = reach(&store, 1, Stage::Waiting).await;
    let running = reach(&store, 2, Stage::Active).await;
    let third = reach(&store, 3, Stage::Waiting).await;
    store.set_paused(&running, true).await.unwrap();
    let before = read(&store, &running).await;
    assert_eq!(before.kind(), PhaseKind::Active);

    store.suspend(&running, 123_456).await.unwrap();
    let after = read(&store, &running).await;
    assert_eq!(after.kind(), PhaseKind::Waiting);
    assert_eq!(after.bytes_done, 123_456);
    assert!(after.paused, "the pause that asked for it is kept");
    assert_eq!(after.first_submit, before.first_submit);
    assert_eq!(
        (after.priority, after.position, after.strikes),
        (before.priority, before.position, before.strikes)
    );
    let queue: Vec<NzoId> = store
        .queue(0, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.nzo_id)
        .collect();
    assert_eq!(queue.len(), 3);
    assert_eq!(
        store.queue_index(&running).await.unwrap(),
        queue.iter().position(|id| *id == running).unwrap() as u64,
        "the job keeps its place in the queue"
    );
    assert!(queue.contains(&first) && queue.contains(&third));
    let refused = store.submit(&running, at(40)).await.unwrap_err();
    assert!(
        matches!(refused, StoreError::JobMoved { .. }),
        "a paused job is not submitted: {refused:?}"
    );

    store.shutdown().await.unwrap();
    let store = open(&dir);
    assert_eq!(read(&store, &running).await, after);
    store.set_paused(&running, false).await.unwrap();
    store.submit(&running, at(50)).await.unwrap();
    assert_eq!(read(&store, &running).await.kind(), PhaseKind::Active);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_fetched_nzb_of_an_unfinished_job_is_not_the_nzb_of_a_failed_one() {
    let dir = TempDir::new("lifecycle-fetched-kind");
    let store = open(&dir);
    let id = add_grabbing(&store, 1).await;
    fetch_nzb(&store, &id, 1).await;
    let row = read(&store, &id).await;
    let Phase::Queued { nzb, .. } = &row.phase else {
        panic!()
    };
    assert_eq!(
        *nzb,
        Fetched {
            content: fusenet::JobId::from_nzb_bytes(&nzb_bytes(1)),
            target: target(1)
        }
    );
    store.shutdown().await.unwrap();
}
