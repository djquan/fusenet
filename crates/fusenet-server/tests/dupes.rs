//! `no_dupes` in the writer's add transaction (HP14), against a real store: what a job that has
//! the content or the name of another becomes under each policy, which jobs it is compared with,
//! and what the row, the history counter and the NZB file look like afterwards. The rule as a
//! function is held by the unit tests of `domain/dupes.rs`; the running server and the recorded
//! requests are `fusenet-cli`'s.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod jobs_kit;

use common::{TempDir, new_job, nzo};
use fusenet_config::NoDupes;
use fusenet_server::domain::{
    DUPLICATE_MESSAGE, FailKind, JobRow, Label, NzoId, Outcome, Phase, PhaseKind, Priority,
};
use fusenet_server::store::{Added, Fetch, NewJob, Store};
use jobs_kit::{Stage, add_grabbing, at, nzb_bytes, open, reach, read, target};

const POLICIES: [NoDupes; 4] = [
    NoDupes::Discard,
    NoDupes::Pause,
    NoDupes::Fail,
    NoDupes::Tag,
];

/// Adds job `n` with the NZB of job `content` under `name`, and says what came of it.
async fn add_as(
    store: &Store,
    n: u32,
    content: u32,
    name: &str,
    policy: NoDupes,
    edit: impl FnOnce(&mut NewJob),
) -> Added {
    let staged = store.stage(nzb_bytes(content)).await.unwrap();
    let mut job = new_job(nzo(n), staged);
    job.name = name.to_owned();
    job.target = target(n);
    job.dupes = policy;
    edit(&mut job);
    store.add_job(job).await.unwrap()
}

fn label_of(row: &JobRow) -> (Option<Label>, bool) {
    (row.label, row.paused)
}

fn failed_with(row: &JobRow) -> Option<(FailKind, &str, bool)> {
    match &row.phase {
        Phase::Finished(Outcome::Failed {
            kind, message, nzb, ..
        }) => Some((*kind, message.as_str(), nzb.is_some())),
        _ => None,
    }
}

#[tokio::test]
async fn each_policy_decides_a_duplicate_of_a_completed_job_as_hp14_says() {
    for policy in POLICIES {
        let dir = TempDir::new("dupes-completed");
        let store = open(&dir);
        reach(&store, 1, Stage::Completed).await;
        let counter = store.history_counter().await.unwrap();

        let added = add_as(&store, 2, 1, "Show.1", policy, |_| {}).await;
        let row = store.job(&nzo(2)).await.unwrap();
        match policy {
            NoDupes::Discard => {
                assert_eq!(added, Added::Discarded);
                assert!(row.is_none(), "a discarded job has no row");
                assert_eq!(store.history_counter().await.unwrap(), counter);
            }
            NoDupes::Pause | NoDupes::Tag => {
                assert!(matches!(added, Added::Queued(_)), "{policy:?}");
                let row = row.unwrap();
                assert_eq!(
                    label_of(&row),
                    (Some(Label::Duplicate), policy == NoDupes::Pause),
                    "{policy:?}"
                );
                assert_eq!(row.kind(), PhaseKind::Waiting);
                assert_eq!(store.history_counter().await.unwrap(), counter);
            }
            NoDupes::Fail => {
                let Added::Failed(target) = added else {
                    panic!("{added:?}");
                };
                // The folder is numbered past the job that holds `Show.1`, so deleting that job
                // with its files can never take this row's folder, and the other way round.
                assert_eq!(target.folder, "Show.2");
                let row = row.unwrap();
                assert_eq!(
                    failed_with(&row),
                    Some((FailKind::Duplicate, DUPLICATE_MESSAGE, true))
                );
                assert_eq!(row.label, None);
                assert_eq!(
                    store.history_counter().await.unwrap(),
                    counter + 1,
                    "the failed row is a change of history"
                );
            }
            NoDupes::Off => unreachable!(),
        }
    }
}

#[tokio::test]
async fn a_duplicate_of_a_queued_job_is_an_alternative_under_every_policy_but_tag() {
    for policy in POLICIES {
        for stage in [
            Stage::Waiting,
            Stage::PausedWaiting,
            Stage::HeldServers,
            Stage::Active,
            Stage::Moving,
            Stage::Grabbing,
        ] {
            let dir = TempDir::new("dupes-queued");
            let store = open(&dir);
            reach(&store, 1, stage).await;
            // A grabbing job has no NZB yet, so only its name can be what the new job duplicates.
            let content = if stage == Stage::Grabbing { 9 } else { 1 };
            let added = add_as(&store, 2, content, "Show.1", policy, |_| {}).await;
            assert!(matches!(added, Added::Queued(_)), "{policy:?} {stage:?}");
            let row = read(&store, &nzo(2)).await;
            let expected = if policy == NoDupes::Tag {
                (Some(Label::Duplicate), false)
            } else {
                (Some(Label::Alternative), true)
            };
            assert_eq!(label_of(&row), expected, "{policy:?} {stage:?}");
        }
    }
}

#[tokio::test]
async fn off_and_a_force_job_add_a_duplicate_as_it_is() {
    let dir = TempDir::new("dupes-off");
    let store = open(&dir);
    reach(&store, 1, Stage::Completed).await;
    reach(&store, 2, Stage::Waiting).await;
    let added = add_as(&store, 3, 1, "Show.1", NoDupes::Off, |_| {}).await;
    assert!(matches!(added, Added::Queued(_)));
    assert_eq!(read(&store, &nzo(3)).await.label, None);
    for (at, policy) in POLICIES.into_iter().enumerate() {
        let n = 10 + u32::try_from(at).unwrap();
        let added = add_as(&store, n, 1, "Show.1", policy, |job| {
            job.priority = Priority::Force;
        })
        .await;
        assert!(matches!(added, Added::Queued(_)), "{policy:?}");
        assert_eq!(label_of(&read(&store, &nzo(n)).await), (None, false));
    }
}

#[tokio::test]
async fn the_name_is_compared_in_ascii_case_and_the_content_by_its_hash() {
    let dir = TempDir::new("dupes-names");
    let store = open(&dir);
    reach(&store, 1, Stage::Completed).await;
    // Other content and the name in other case: a duplicate.
    let added = add_as(&store, 2, 7, "sHoW.1", NoDupes::Discard, |_| {}).await;
    assert_eq!(added, Added::Discarded);
    // The same content under no likeness of name: a duplicate.
    let added = add_as(&store, 3, 1, "Entirely.Else", NoDupes::Discard, |_| {}).await;
    assert_eq!(added, Added::Discarded);
    // A name that only looks like it, and other content: no duplicate.
    let added = add_as(&store, 4, 8, "Show.1.", NoDupes::Discard, |_| {}).await;
    assert!(matches!(added, Added::Queued(_)));
    assert_eq!(read(&store, &nzo(4)).await.label, None);
    // SQLite folds the case of ASCII letters only, which is what the history search does too.
    let staged = store.stage(nzb_bytes(55)).await.unwrap();
    let mut job = new_job(nzo(6), staged);
    job.name = "Éclair.Show".into();
    job.target = target(6);
    job.dupes = NoDupes::Off;
    store.add_job(job).await.unwrap();
    store.submit(&nzo(6), at(10)).await.unwrap();
    store
        .begin_moving(&nzo(6), jobs_kit::post_input())
        .await
        .unwrap();
    store
        .complete(&nzo(6), jobs_kit::completion())
        .await
        .unwrap();
    let added = add_as(&store, 7, 56, "éCLAIR.show", NoDupes::Discard, |_| {}).await;
    assert!(
        matches!(added, Added::Queued(_)),
        "a name that differs only in the case of a letter outside ASCII is a different name"
    );
}

#[tokio::test]
async fn a_failed_job_a_failed_fetch_and_a_discarded_add_are_no_duplicates() {
    for stage in [Stage::Failed, Stage::FailedFetch] {
        let dir = TempDir::new("dupes-failed");
        let store = open(&dir);
        reach(&store, 1, stage).await;
        let content = if stage == Stage::Failed { 1 } else { 9 };
        let added = add_as(&store, 2, content, "Show.1", NoDupes::Discard, |_| {}).await;
        assert!(matches!(added, Added::Queued(_)), "{stage:?}");
        assert_eq!(read(&store, &nzo(2)).await.label, None, "{stage:?}");
    }
}

#[tokio::test]
async fn an_archived_completed_job_is_still_a_duplicate_and_a_deleted_one_is_not() {
    let dir = TempDir::new("dupes-archived");
    let store = open(&dir);
    reach(&store, 1, Stage::Archived).await;
    let added = add_as(&store, 2, 1, "Show.1", NoDupes::Discard, |_| {}).await;
    assert_eq!(added, Added::Discarded);
    store
        .delete_history(&[nzo(1)], fusenet_server::store::Removal::Delete)
        .await
        .unwrap();
    let added = add_as(&store, 3, 1, "Show.1", NoDupes::Discard, |_| {}).await;
    assert!(matches!(added, Added::Queued(_)));
}

#[tokio::test]
async fn an_alternative_is_not_what_the_next_add_is_compared_with() {
    let dir = TempDir::new("dupes-alternatives");
    let store = open(&dir);
    reach(&store, 1, Stage::Waiting).await;
    add_as(&store, 2, 1, "Show.1", NoDupes::Pause, |_| {}).await;
    assert_eq!(read(&store, &nzo(2)).await.label, Some(Label::Alternative));
    // The first job goes, and the alternative is no job to be a duplicate of.
    store.delete_queued(&[nzo(1)]).await.unwrap();
    add_as(&store, 3, 1, "Show.1", NoDupes::Pause, |_| {}).await;
    assert_eq!(read(&store, &nzo(3)).await.label, None);
    add_as(&store, 4, 1, "Show.1", NoDupes::Pause, |_| {}).await;
    assert_eq!(read(&store, &nzo(4)).await.label, Some(Label::Alternative));
}

#[tokio::test]
async fn a_label_stays_through_the_moves_of_the_job_and_a_retry_has_none() {
    let dir = TempDir::new("dupes-label-moves");
    let store = open(&dir);
    reach(&store, 1, Stage::Completed).await;
    add_as(&store, 2, 1, "Show.1", NoDupes::Pause, |_| {}).await;
    store.set_paused(&nzo(2), false).await.unwrap();
    store.submit(&nzo(2), at(20)).await.unwrap();
    store.suspend(&nzo(2), 100).await.unwrap();
    assert_eq!(read(&store, &nzo(2)).await.label, Some(Label::Duplicate));

    // A job failed as a duplicate is retried as a plain job, and `no_dupes` does not judge it
    // again: retry is no add.
    add_as(&store, 3, 1, "Show.1", NoDupes::Fail, |_| {}).await;
    store.retry(&nzo(3), nzo(4), at(30)).await.unwrap();
    let again = read(&store, &nzo(4)).await;
    assert_eq!(label_of(&again), (None, false));
    assert_eq!(again.kind(), PhaseKind::Waiting);
    assert!(store.job(&nzo(3)).await.unwrap().is_none());
}

/// A grabbing job `n` whose NZB is the one of job `content`, fetched under `policy`.
async fn fetched_as(store: &Store, n: u32, content: u32, name: &str, policy: NoDupes) -> NzoId {
    let id = add_grabbing(store, n).await;
    let staged = store.stage(nzb_bytes(content)).await.unwrap();
    store
        .fetched(
            &id,
            Fetch {
                nzb: staged,
                name: name.to_owned(),
                target: target(n),
                bytes_total: 1_000,
                files_total: 1,
                dupes: policy,
                password: None,
            },
        )
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn a_fetched_nzb_is_judged_as_an_add_is_and_never_lost() {
    for policy in POLICIES {
        let dir = TempDir::new("dupes-fetched");
        let store = open(&dir);
        reach(&store, 1, Stage::Completed).await;
        let id = fetched_as(&store, 2, 1, "Show.1", policy).await;
        let row = read(&store, &id).await;
        match policy {
            // The id was given out when the link was added, so a refusal is a failed row.
            NoDupes::Discard | NoDupes::Fail => assert_eq!(
                failed_with(&row),
                Some((FailKind::Duplicate, DUPLICATE_MESSAGE, true)),
                "{policy:?}"
            ),
            NoDupes::Pause | NoDupes::Tag => assert_eq!(
                label_of(&row),
                (Some(Label::Duplicate), policy == NoDupes::Pause),
                "{policy:?}"
            ),
            NoDupes::Off => unreachable!(),
        }

        let dir = TempDir::new("dupes-fetched-queued");
        let store = open(&dir);
        reach(&store, 1, Stage::Waiting).await;
        let id = fetched_as(&store, 2, 1, "Show.1", policy).await;
        let expected = if policy == NoDupes::Tag {
            (Some(Label::Duplicate), false)
        } else {
            (Some(Label::Alternative), true)
        };
        assert_eq!(label_of(&read(&store, &id).await), expected, "{policy:?}");
    }
}

#[tokio::test]
async fn a_grabbing_job_does_not_count_against_itself() {
    let dir = TempDir::new("dupes-fetched-self");
    let store = open(&dir);
    // The job's own row has the name the NZB brings, and is the only one with it.
    let id = fetched_as(&store, 1, 1, "Show.1", NoDupes::Discard).await;
    assert_eq!(label_of(&read(&store, &id).await), (None, false));
    assert_eq!(read(&store, &id).await.kind(), PhaseKind::Waiting);
}

#[tokio::test]
async fn two_hundred_identical_adds_in_one_batch_leave_one_plain_job() {
    let dir = TempDir::new("dupes-batch");
    let store = open(&dir);
    let mut adds = Vec::new();
    for n in 1..=200 {
        let store = store.clone();
        adds.push(tokio::spawn(async move {
            add_as(&store, n, 1, "Same", NoDupes::Discard, |_| {}).await
        }));
    }
    for add in adds {
        assert!(matches!(add.await.unwrap(), Added::Queued(_)));
    }
    let rows = store.queue(0, 1000).await.unwrap();
    assert_eq!(rows.len(), 200);
    let plain = rows.iter().filter(|row| row.label.is_none()).count();
    assert_eq!(plain, 1);
    assert!(
        rows.iter()
            .filter(|row| row.label.is_some())
            .all(|row| label_of(row) == (Some(Label::Alternative), true))
    );
}
