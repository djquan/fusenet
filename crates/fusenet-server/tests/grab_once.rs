//! A grab that is once only (the Search page's) against a real store: the job is added linked to
//! its release in one commit, unless a job that is not finished already has one of the
//! release's copies, which is then the answer. The check is in the writer's transaction, so
//! grabs at once cannot both find no job.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use common::{TempDir, new_job, nzo};
use fusenet_server::domain::{NzoId, ReleaseLink, Timestamp};
use fusenet_server::store::{Added, EventKind, JobRelease, NewEvent, NewRelease, Store};
use jobs_kit::{at, completion, failure, nzb_bytes, open, post_input, target};

/// Two copies of one release, at two indexers, and a release of something else.
async fn releases(store: &Store) -> (i64, i64, i64) {
    let mut ids = Vec::new();
    for (indexer, guid) in [(1u16, "a"), (2, "a"), (1, "b")] {
        let release = NewRelease {
            guid: guid.to_owned(),
            title: format!("Show.S01E0{}", if guid == "a" { 1 } else { 2 }),
            size: None,
            posted: None,
            category: None,
            upstream_url: "http://indexer.test/get".into(),
            info_url: None,
            indexer_url: "http://indexer.test".into(),
        };
        let event = NewEvent {
            indexer_id: indexer,
            at: Timestamp::from_secs(1_800_000_000),
            kind: EventKind::Query,
            ok: true,
            millis: None,
            user_agent: None,
            host: None,
            error: None,
        };
        ids.push(store.record_search(event, vec![release]).await.unwrap()[0]);
    }
    (ids[0], ids[1], ids[2])
}

/// Adds job `n` grabbed as release `id`, once only of `once_of`.
async fn grab(store: &Store, n: u32, id: i64, once_of: &[i64]) -> Added {
    let staged = store.stage(nzb_bytes(n)).await.unwrap();
    let mut job = new_job(nzo(n), staged);
    job.target = target(n);
    let release = JobRelease {
        link: ReleaseLink {
            id: Some(id),
            indexer: "Fake".to_owned(),
            title: "Show.S01E01".to_owned(),
        },
        once_of: once_of.to_vec(),
    };
    store.add_grabbed(job, release).await.unwrap()
}

#[tokio::test]
async fn grabs_of_one_release_at_once_by_either_copy_add_one_job_and_the_rest_answer_with_it() {
    let dir = TempDir::new("grab-once-at-once");
    let store = open(&dir);
    let (one, two, _) = releases(&store).await;
    let mut grabs = Vec::new();
    for n in 1..=40 {
        let store = store.clone();
        let copy = if n % 2 == 0 { one } else { two };
        grabs.push(tokio::spawn(async move {
            (n, grab(&store, n, copy, &[one, two]).await)
        }));
    }
    let mut added = Vec::new();
    let mut existing = Vec::new();
    for grab in grabs {
        match grab.await.unwrap() {
            (n, Added::Queued(_)) => added.push(nzo(n)),
            (_, Added::Existing(job)) => existing.push(job),
            (n, other) => panic!("{n}: {other:?}"),
        }
    }
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(existing.len(), 39);
    assert!(existing.iter().all(|job| *job == added[0]), "{existing:?}");
    let rows = store.queue(0, 100).await.unwrap();
    assert_eq!(rows.len(), 1);
    let link = rows[0]
        .release
        .as_ref()
        .expect("the job is linked in its commit");
    assert!(link.id == Some(one) || link.id == Some(two), "{link:?}");
}

#[tokio::test]
async fn a_grab_that_is_not_once_only_and_one_of_another_release_add_their_jobs() {
    let dir = TempDir::new("grab-once-others");
    let store = open(&dir);
    let (one, two, other) = releases(&store).await;
    assert!(matches!(
        grab(&store, 1, one, &[one, two]).await,
        Added::Queued(_)
    ));
    assert!(
        matches!(grab(&store, 2, one, &[]).await, Added::Queued(_)),
        "an app's grab adds a job each time"
    );
    assert!(matches!(
        grab(&store, 3, other, &[other]).await,
        Added::Queued(_)
    ));
    assert_eq!(store.queue(0, 100).await.unwrap().len(), 3);
    assert_eq!(
        store.open_job_of(vec![two, one]).await.unwrap(),
        Some(nzo(1)),
        "the oldest open job of the release"
    );
    assert_eq!(store.open_job_of(Vec::new()).await.unwrap(), None);
}

/// Takes job `id` from waiting to completed, or to failed.
async fn finish(store: &Store, id: &NzoId, completed: bool) {
    store.submit(id, at(10)).await.unwrap();
    if completed {
        store.begin_moving(id, post_input()).await.unwrap();
        store.complete(id, completion()).await.unwrap();
    } else {
        store
            .fail(id, failure(fusenet_server::domain::FailKind::Incomplete))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_release_whose_job_finished_or_went_is_grabbed_again() {
    let dir = TempDir::new("grab-once-again");
    let store = open(&dir);
    let (one, two, _) = releases(&store).await;
    let once = [one, two];
    assert!(matches!(
        grab(&store, 1, one, &once).await,
        Added::Queued(_)
    ));
    finish(&store, &nzo(1), true).await;
    assert!(
        matches!(grab(&store, 2, one, &once).await, Added::Queued(_)),
        "a completed job: Grab again"
    );
    finish(&store, &nzo(2), false).await;
    assert!(
        matches!(grab(&store, 3, two, &once).await, Added::Queued(_)),
        "a failed one"
    );
    store.delete_queued(&[nzo(3)]).await.unwrap();
    assert!(
        matches!(grab(&store, 4, two, &once).await, Added::Queued(_)),
        "a deleted one"
    );
    assert_eq!(grab(&store, 5, one, &once).await, Added::Existing(nzo(4)));
}
