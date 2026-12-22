//! Which partial files of failed jobs the store lets go, by a clock the test sets, and what the
//! rows say after: every failed job of the NZB failed a week ago or more, and no job that is not
//! finished has it, at the moment of the write.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use std::path::PathBuf;

use common::{TempDir, nzo};
use fusenet::JobId;
use fusenet_server::domain::{FailKind, Failure, Outcome, Phase, Storage, Timestamp};
use fusenet_server::store::{Removal, Store};
use jobs_kit::{Stage, add_waiting, at, failure, open, progress, reach, read};

const WEEK: i64 = 7 * 86_400;
/// When [`jobs_kit::failure`] says a job failed, in the seconds of [`at`].
const FAILED: i64 = 400;

fn dir() -> PathBuf {
    "/data/incomplete/abc".into()
}

async fn content(store: &Store, n: u32) -> JobId {
    read(store, &nzo(n)).await.nzb().unwrap().content
}

/// The answer of both the read that finds the files and the write that lets them go, which must
/// be one answer.
async fn goes(store: &Store, content: JobId, before: Timestamp) -> bool {
    let found = store.old_partials(vec![content], before).await.unwrap();
    let went = store.lose_partials(content, dir(), before).await.unwrap();
    assert_eq!(found == [content], went.is_some());
    went.is_some()
}

/// Gives job `n` the NZB of job 1, unless its own was never fetched.
fn share_nzb(scratch: &TempDir, n: u32) {
    rusqlite::Connection::open(scratch.path().join("fusenet.db"))
        .unwrap()
        .execute(
            "UPDATE job SET content = (SELECT content FROM job WHERE nzo_id = ?1) \
             WHERE nzo_id = ?2 AND content IS NOT NULL",
            (nzo(1).as_str(), nzo(n).as_str()),
        )
        .unwrap();
}

#[tokio::test]
async fn files_go_at_a_week_to_the_second_and_a_clock_that_went_back_keeps_them() {
    let scratch = TempDir::new("partials-clock");
    let store = open(&scratch);
    reach(&store, 1, Stage::Failed).await;
    let content = content(&store, 1).await;
    let of_clock = |now: i64| at(now - WEEK);
    assert!(!goes(&store, content, of_clock(FAILED + WEEK - 1)).await);
    assert!(!goes(&store, content, of_clock(FAILED - 52 * WEEK)).await);
    assert!(!goes(&store, content, Timestamp::from_secs(i64::MIN)).await);
    assert!(goes(&store, content, of_clock(FAILED + WEEK)).await);
}

#[tokio::test]
async fn a_job_in_any_stage_before_history_keeps_the_files_and_a_finished_one_does_not() {
    for stage in Stage::ALL {
        let scratch = TempDir::new("partials-stage");
        let store = open(&scratch);
        reach(&store, 1, Stage::Failed).await;
        reach(&store, 2, stage).await;
        share_nzb(&scratch, 2);
        let content = content(&store, 1).await;
        let kept = matches!(
            stage,
            Stage::Waiting
                | Stage::PausedWaiting
                | Stage::HeldServers
                | Stage::HeldDisk
                | Stage::HeldBusy
                | Stage::Active
                | Stage::Moving
        );
        assert_eq!(
            goes(&store, content, at(FAILED)).await,
            !kept,
            "beside a job in {stage:?}"
        );
        store.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn no_job_or_only_a_completed_one_is_no_failure_to_let_go_of() {
    let scratch = TempDir::new("partials-none");
    let store = open(&scratch);
    reach(&store, 1, Stage::Completed).await;
    let completed = content(&store, 1).await;
    assert!(!goes(&store, completed, at(WEEK)).await);
    assert!(!goes(&store, JobId::from_nzb_bytes(b"an orphan"), at(WEEK)).await);
}

#[tokio::test]
async fn a_retry_before_the_files_go_keeps_them_and_one_after_starts_at_nothing() {
    let scratch = TempDir::new("partials-retry");
    let store = open(&scratch);
    for (n, retried_first) in [(1, true), (2, false)] {
        let id = add_waiting(&store, n).await;
        store.submit(&id, at(10)).await.unwrap();
        store.record_progress(&id, progress(700, 0)).await.unwrap();
        store
            .fail(&id, failure(FailKind::Incomplete))
            .await
            .unwrap();
        let content = content(&store, n).await;
        let new = nzo(n + 10);
        if retried_first {
            store.retry(&id, new.clone(), at(WEEK), None).await.unwrap();
            assert!(!goes(&store, content, at(WEEK)).await);
            assert_eq!(read(&store, &new).await.bytes_done, 700);
        } else {
            let rows = store
                .lose_partials(content, dir(), at(WEEK))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(rows, std::slice::from_ref(&id));
            store.retry(&id, new.clone(), at(WEEK), None).await.unwrap();
            store.keep_partials(rows, dir()).await.unwrap();
            assert_eq!(read(&store, &new).await.bytes_done, 0);
        }
    }
}

#[tokio::test]
async fn only_the_rows_that_named_the_files_name_them_again_when_the_engine_keeps_them() {
    let scratch = TempDir::new("partials-named");
    let store = open(&scratch);
    let published = Storage::Published("/data/complete/tv/Show.2".into());
    let elsewhere = Storage::Work("/old/incomplete/abc".into());
    reach(&store, 1, Stage::Failed).await;
    for (n, storage) in [(2, &published), (3, &elsewhere)] {
        let id = add_waiting(&store, n).await;
        let failed = Failure {
            storage: Some(storage.clone()),
            ..failure(FailKind::Io)
        };
        store.fail(&id, failed).await.unwrap();
        share_nzb(&scratch, n);
    }
    store
        .delete_history(&[nzo(1)], Removal::Archive)
        .await
        .unwrap();
    let storages = async || {
        let mut found = Vec::new();
        for n in 1..=3 {
            let Phase::Finished(Outcome::Failed { storage, .. }) =
                read(&store, &nzo(n)).await.phase
            else {
                panic!("job {n} is not failed");
            };
            found.push(storage);
        }
        found
    };
    let before = storages().await;
    let content = content(&store, 1).await;
    let rows = store
        .lose_partials(content, dir(), at(WEEK))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows, [nzo(1)], "an archived row is one of them");
    assert_eq!(
        storages().await,
        [None, Some(published.clone()), Some(elsewhere.clone())]
    );
    store.keep_partials(rows, dir()).await.unwrap();
    assert_eq!(storages().await, before);
}

/// A row that an earlier version wrote says in its message, and again in its stage log, where the
/// files are.
#[tokio::test]
async fn a_row_no_longer_says_in_words_where_the_files_were() {
    let scratch = TempDir::new("partials-words");
    let store = open(&scratch);
    let id = reach(&store, 1, Stage::Failed).await;
    let reason = "2 of 5 segments are missing";
    let old = format!("{reason}; the partial files are in {}", dir().display());
    let log = serde_json::json!([{ "name": "Download", "actions": [old, "kept"] }]);
    rusqlite::Connection::open(scratch.path().join("fusenet.db"))
        .unwrap()
        .execute(
            "UPDATE job SET fail_message = ?1, stage_log = ?2",
            (&old, log.to_string()),
        )
        .unwrap();
    assert!(goes(&store, content(&store, 1).await, at(WEEK)).await);
    let Phase::Finished(Outcome::Failed {
        message, report, ..
    }) = read(&store, &id).await.phase
    else {
        unreachable!()
    };
    assert_eq!(message, reason);
    assert_eq!(report.unwrap().stage_log[0].actions, [reason, "kept"]);
}
