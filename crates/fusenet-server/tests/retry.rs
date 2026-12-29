//! Retry of a failed job against a real store, a real engine and a real news server: a new id for
//! the same NZB and target, a failed fetch back to grabbing with its link and its key, the work
//! directory of an untrusted journal discarded first, and a job that is not a failure left alone
//! (plan HP2's retry row, C-m9).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::dispatch_kit;
use crate::outbound_support;

use std::fs::OpenOptions;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::{TempDir, nzo};
use dispatch_kit::{Rig, Setup, all_ids, nzb_of, sha256, source};
use fusenet_config::{ConfigFile, Env};
use fusenet_server::add::{Adder, Credential, RetryPolicy, Wake, Wanted};
use fusenet_server::domain::{
    FailKind, Failure, JobRow, NzoId, Outcome, Phase, PhaseKind, Report, Timestamp,
};
use fusenet_server::redact::Redactor;
use fusenet_server::retry::{Retried, Retrier, RetryError};
use fusenet_server::settings::Live;
use fusenet_testserver::Faults;
use outbound_support::{Answer, Origin};

/// What every test of a retry needs besides the rig: the adder whose grabber a retried fetch
/// goes back to, over the settings that name the rig's folders.
struct Links {
    _dir: TempDir,
    live: Arc<Live>,
    adder: Adder,
}

/// The id of the new job a retry made, which every failure these tests retry gets: none of them
/// is a job its script failed.
fn downloaded(retried: Retried) -> fusenet_server::domain::NzoId {
    match retried {
        Retried::Download(id) => id,
        Retried::Script(id) => panic!("{id} ran its script again instead of downloading"),
    }
}

fn links(rig: &Rig, downloads: &str) -> Links {
    let dir = TempDir::new("retry-links");
    let text = format!(
        "work_dir = \"{}\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
         [downloads]\ncomplete_dir = \"{}\"\n{downloads}\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n",
        rig.work.display(),
        rig.complete.display()
    );
    let env = Env::fixed(Some(dir.path().to_owned()), None, None);
    let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
    file.ensure_keys().unwrap();
    let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
    let wake = Wake::new();
    let dispatcher = rig.dispatcher.clone();
    assert!(wake.set(Arc::new(move || dispatcher.wake())));
    let adder = Adder::with_policy(
        rig.store.clone(),
        Arc::clone(&live),
        wake,
        RetryPolicy { waits: Vec::new() },
    );
    Links {
        _dir: dir,
        live,
        adder,
    }
}

fn retrier<'a>(rig: &'a Rig, links: &'a Links) -> Retrier<'a> {
    Retrier::new(
        &rig.store,
        &rig.slot,
        links.adder.grabber(),
        &rig.dispatcher,
    )
}

/// A rig whose server lacks the second article of the one file, so its job fails `Incomplete`
/// and keeps what it fetched. `clear` makes the article come back.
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

fn clear(rig: &Rig) {
    rig.server.set_faults(Faults::default());
}

const PARTS: u64 = 5;

fn journal_untrusted(row: &JobRow) -> bool {
    let Phase::Finished(Outcome::Failed {
        journal_untrusted, ..
    }) = &row.phase
    else {
        panic!("{row:?} is not failed");
    };
    *journal_untrusted
}

/// Writes a file into the job's work directory that nothing but a discard would remove.
fn mark_work_dir(dir: &std::path::Path) -> std::path::PathBuf {
    let marker = dir.join("marker-of-the-test");
    std::fs::write(&marker, b"x").unwrap();
    marker
}

mod a_failed_job_with_an_nzb {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn gets_a_new_id_keeps_its_nzb_and_target_and_completes_from_what_it_had() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        let failed = rig.failed(&old).await;
        clear(&rig);
        let before = rig.bodies_of(0);

        let new = retrier(&rig, &links)
            .retry(&old, None)
            .await
            .map(downloaded)
            .unwrap();
        assert_ne!(new, old);
        assert!(
            rig.store.job(&old).await.unwrap().is_none(),
            "the old row is gone"
        );
        let done = rig.completed(&new).await;
        assert_eq!(
            done.nzb().unwrap(),
            failed.nzb().unwrap(),
            "same NZB and target"
        );
        assert_eq!(done.name, failed.name);
        assert_eq!(done.category, failed.category);
        rig.assert_delivered(1, 0);
        assert_eq!(
            rig.bodies_of(0) - before,
            1,
            "only the article that was missing is fetched again: the journal is trusted"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn is_last_in_the_queue_and_starts_unpaused_with_no_strikes() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        rig.failed(&old).await;
        clear(&rig);
        rig.dispatcher.pause_all(None).await.unwrap();
        rig.add_with(2, 0, |job| job.paused = true).await;
        rig.add_with(3, 0, |job| job.paused = true).await;

        let new = retrier(&rig, &links)
            .retry(&old, None)
            .await
            .map(downloaded)
            .unwrap();
        let queue = rig.store.queue(0, 10).await.unwrap();
        let order: Vec<NzoId> = queue.iter().map(|row| row.nzo_id.clone()).collect();
        assert_eq!(order, [nzo(2), nzo(3), new.clone()]);
        let row = rig.row(&new).await;
        assert!(!row.paused);
        assert_eq!(row.strikes, 0);
        assert_eq!(row.label, None);
        assert!(!row.archived);
        assert_eq!(row.kind(), PhaseKind::Waiting);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_goes_first_in_the_list_once_and_an_empty_one_adds_nothing() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let mut ids = Vec::new();
        for (n, passwords) in [(1, &["old"][..]), (2, &["old", "other"][..]), (3, &[][..])] {
            let id = rig
                .add_with(n, 0, |job| {
                    job.passwords = passwords.iter().map(|p| (*p).to_owned()).collect();
                })
                .await;
            rig.failed(&id).await;
            ids.push(id);
        }
        clear(&rig);
        rig.dispatcher.pause_all(None).await.unwrap();
        let retrier = retrier(&rig, &links);

        let first = retrier
            .retry(&ids[0], Some("hunter2"))
            .await
            .map(downloaded)
            .unwrap();
        assert_eq!(rig.row(&first).await.passwords, ["hunter2", "old"]);
        let again = retrier
            .retry(&ids[1], Some("other"))
            .await
            .map(downloaded)
            .unwrap();
        assert_eq!(
            rig.row(&again).await.passwords,
            ["other", "old"],
            "a password the job has moves to the front and is not listed twice"
        );
        let empty = retrier
            .retry(&ids[2], Some(""))
            .await
            .map(downloaded)
            .unwrap();
        assert!(rig.row(&empty).await.passwords.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_an_untrusted_journal_loses_its_work_directory_first_and_fetches_everything_again()
    {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        rig.failed(&old).await;
        clear(&rig);
        assert_eq!(rig.store.distrust_journals().await.unwrap(), 1);
        let work = rig.work_dir_of(&old).await;
        let marker = mark_work_dir(&work);
        assert!(journal_untrusted(&rig.row(&old).await));
        let before = rig.bodies_of(0);

        let new = retrier(&rig, &links)
            .retry(&old, None)
            .await
            .map(downloaded)
            .unwrap();
        assert!(!marker.exists(), "the work directory was discarded");
        rig.completed(&new).await;
        rig.assert_delivered(1, 0);
        assert_eq!(
            rig.bodies_of(0) - before,
            PARTS,
            "every article is fetched again: nothing of the untrusted journal is believed"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn whose_work_directory_cannot_be_discarded_stays_failed_until_it_can() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        rig.failed(&old).await;
        clear(&rig);
        rig.store.distrust_journals().await.unwrap();
        let work = rig.work_dir_of(&old).await;
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .open(work.join("journal"))
            .unwrap();
        holder.try_lock().unwrap();
        let before = rig.row(&old).await;

        let refused = retrier(&rig, &links).retry(&old, Some("x")).await;
        assert!(
            matches!(&refused, Err(RetryError::Discard { job, .. }) if *job == old),
            "{refused:?}"
        );
        assert_eq!(rig.row(&old).await, before, "the old row is as it was");
        assert_eq!(rig.store.queue(0, 10).await.unwrap().len(), 0, "no new row");
        assert!(work.join("journal").is_file(), "nothing was deleted");

        drop(holder);
        let new = retrier(&rig, &links)
            .retry(&old, Some("x"))
            .await
            .map(downloaded)
            .unwrap();
        rig.completed(&new).await;
        rig.assert_delivered(1, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_an_untrusted_journal_and_no_engine_stays_failed_and_a_trusted_one_waits_for_an_engine()
     {
        let rig = Rig::with(Setup {
            engine: false,
            ..Setup::new(&[("f.bin", 100_000)])
        })
        .await;
        let links = links(&rig, "");
        let untrusted = rig.add(1, 0).await;
        rig.store
            .fail(&untrusted, failure(FailKind::Incomplete))
            .await
            .unwrap();
        assert_eq!(rig.store.distrust_journals().await.unwrap(), 1);
        let trusted = rig.add(2, 0).await;
        rig.store
            .fail(&trusted, failure(FailKind::Incomplete))
            .await
            .unwrap();
        assert!(journal_untrusted(&rig.row(&untrusted).await));
        assert!(!journal_untrusted(&rig.row(&trusted).await));

        let retrier = retrier(&rig, &links);
        let before = rig.row(&untrusted).await;
        let refused = retrier.retry(&untrusted, None).await;
        assert!(
            matches!(&refused, Err(RetryError::NoEngine(job)) if *job == untrusted),
            "{refused:?}"
        );
        assert_eq!(rig.row(&untrusted).await, before, "the row is as it was");

        let waiting = retrier.retry(&trusted, None).await.map(downloaded).unwrap();
        assert_eq!(rig.row(&waiting).await.kind(), PhaseKind::Waiting);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn that_no_dupes_failed_as_a_duplicate_is_retried_and_runs_though_the_policy_still_applies()
     {
        let rig = Rig::start(&[("f.bin", 100_000)]).await;
        let links = links(&rig, "no_dupes = \"fail\"\n");
        let first = rig.add(1, 0).await;
        rig.completed(&first).await;
        let duplicate = rig
            .add_with(2, 0, |job| job.dupes = fusenet_config::NoDupes::Fail)
            .await;
        let failed = rig.failed(&duplicate).await;
        let Phase::Finished(Outcome::Failed { kind, message, .. }) = &failed.phase else {
            panic!("{failed:?}");
        };
        assert_eq!(*kind, FailKind::Duplicate, "{message}");

        let new = retrier(&rig, &links)
            .retry(&duplicate, None)
            .await
            .map(downloaded)
            .unwrap();
        let done = rig.completed(&new).await;
        assert_eq!(done.label, None, "a retry carries no duplicate label");
        rig.assert_delivered(2, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn whose_nzb_another_unfinished_job_has_keeps_the_work_directory_that_job_may_be_using() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        rig.failed(&old).await;
        clear(&rig);
        rig.dispatcher.pause_all(None).await.unwrap();
        rig.add_nzb(2, nzb_of(&rig.source, 0), |job| job.paused = true)
            .await;
        rig.store.distrust_journals().await.unwrap();
        let marker = mark_work_dir(&rig.work_dir_of(&old).await);

        let new = retrier(&rig, &links)
            .retry(&old, None)
            .await
            .map(downloaded)
            .unwrap();
        assert!(
            marker.exists(),
            "the other job's files, written after the power loss, are not the retry's to discard"
        );
        assert_eq!(rig.row(&new).await.kind(), PhaseKind::Waiting);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn that_was_archived_comes_back_unarchived() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        rig.failed(&old).await;
        clear(&rig);
        rig.store
            .delete_history(
                std::slice::from_ref(&old),
                fusenet_server::store::Removal::Archive,
            )
            .await
            .unwrap();
        assert!(rig.row(&old).await.archived);
        let new = retrier(&rig, &links)
            .retry(&old, None)
            .await
            .map(downloaded)
            .unwrap();
        assert!(!rig.row(&new).await.archived);
        rig.completed(&new).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_a_changed_nzb_keeps_its_failure_and_work_until_the_file_is_restored() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        rig.failed(&old).await;
        clear(&rig);
        rig.store.distrust_journals().await.unwrap();
        let marker = mark_work_dir(&rig.work_dir_of(&old).await);
        let failed = rig.row(&old).await;
        let path = rig.store.nzb_path(&failed.nzb().unwrap().content);
        let original = std::fs::read(&path).unwrap();
        let mut changed = original.clone();
        changed[0] ^= 1;
        std::fs::write(&path, changed).unwrap();
        let retrier = retrier(&rig, &links);
        let result = retrier.retry(&old, None).await;
        assert!(
            matches!(&result, Err(RetryError::NothingToRetry(job)) if *job == old),
            "{result:?}"
        );
        assert!(marker.exists());
        assert_eq!(rig.row(&old).await, failed);
        assert!(rig.store.queue(0, 10).await.unwrap().is_empty());

        std::fs::write(&path, original).unwrap();
        let new = downloaded(retrier.retry(&old, None).await.unwrap());
        rig.completed(&new).await;
        assert!(!marker.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn whose_nzb_file_is_gone_is_nothing_to_retry_and_stays_as_it_is() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let old = rig.add(1, 0).await;
        let failed = rig.failed(&old).await;
        std::fs::remove_file(rig.store.nzb_path(&failed.nzb().unwrap().content)).unwrap();

        let refused = retrier(&rig, &links).retry(&old, None).await;
        assert!(
            matches!(&refused, Err(RetryError::NothingToRetry(job)) if *job == old),
            "{refused:?}"
        );
        assert_eq!(rig.row(&old).await, failed);
        assert_eq!(rig.store.queue(0, 10).await.unwrap().len(), 0);
    }
}

fn failure(kind: FailKind) -> Failure {
    Failure {
        kind,
        message: "it did not work".into(),
        storage: None,
        finished: Timestamp::now(),
        report: Some(Report::default()),
    }
}

mod a_job_that_is_not_a_failure {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn is_nothing_to_retry_whatever_it_is_doing() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        clear(&rig);
        let done = rig.add(1, 0).await;
        rig.completed(&done).await;
        rig.dispatcher.pause_all(None).await.unwrap();
        let waiting = rig.add(2, 0).await;
        rig.add_with(3, 0, |job| job.paused = true).await;
        rig.store
            .add_grab(fusenet_server::store::NewGrab {
                nzo_id: nzo(4),
                name: "Grabbing".into(),
                category: fusenet_server::domain::CategoryName::new("tv").unwrap(),
                priority: fusenet_server::domain::Priority::Normal,
                pp: fusenet_server::domain::Pp::UnpackDelete,
                script: None,
                paused: false,
                passwords: Vec::new(),
                shown_url: "http://127.0.0.1:9/x.nzb".into(),
                fetch_url: fusenet_server::domain::FetchUrl::new(
                    "http://127.0.0.1:9/x.nzb",
                    Credential::Full,
                ),
                added: Timestamp::now(),
            })
            .await
            .unwrap();

        let retrier = retrier(&rig, &links);
        for (what, id) in [
            ("completed", done),
            ("waiting", waiting),
            ("paused", nzo(3)),
            ("grabbing", nzo(4)),
            ("unknown", nzo(99)),
        ] {
            let before = rig.store.job(&id).await.unwrap();
            let refused = retrier.retry(&id, None).await;
            assert!(
                matches!(&refused, Err(RetryError::NothingToRetry(job)) if *job == id),
                "{what}: {refused:?}"
            );
            assert_eq!(rig.store.job(&id).await.unwrap(), before, "{what}");
        }
        assert_eq!(rig.store.queue(0, 10).await.unwrap().len(), 3);
    }
}

mod a_retry_that_races_a_delete {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn leaves_one_row_or_none_and_never_both() {
        let files: Vec<(&'static str, usize)> = vec![
            ("a.bin", 40_000),
            ("b.bin", 40_000),
            ("c.bin", 40_000),
            ("d.bin", 40_000),
            ("e.bin", 40_000),
            ("f.bin", 40_000),
        ];
        let all = source(&files, 20_000);
        let lost: std::collections::HashSet<String> = (0..files.len())
            .map(|file| all.message_id(file, 2))
            .collect();
        let rig = Rig::with(Setup {
            faults: Faults {
                missing: lost,
                ..Faults::default()
            },
            part_size: 20_000,
            ..Setup::new(&files)
        })
        .await;
        let links = links(&rig, "");
        let mut ids = Vec::new();
        for file in 0..files.len() {
            let id = rig.add(u32::try_from(file).unwrap() + 1, file).await;
            rig.failed(&id).await;
            ids.push(id);
        }
        clear(&rig);
        rig.dispatcher.pause_all(None).await.unwrap();

        let retrier = retrier(&rig, &links);
        let mut retried = Vec::new();
        let mut deleted = 0;
        for id in &ids {
            let (retry, delete) = tokio::join!(
                retrier.retry(id, None),
                rig.dispatcher.delete_history(
                    vec![id.clone()],
                    fusenet_server::store::Removal::Delete,
                    fusenet_server::dispatch::Files::Keep,
                )
            );
            delete.unwrap();
            assert!(rig.store.job(id).await.unwrap().is_none(), "{id} is gone");
            match retry.map(downloaded) {
                Ok(new) => {
                    assert!(
                        rig.store.job(&new).await.unwrap().is_some(),
                        "the id that was answered is a job"
                    );
                    retried.push(new);
                }
                Err(RetryError::NothingToRetry(job)) => {
                    assert_eq!(&job, id);
                    deleted += 1;
                }
                Err(other) => panic!("{other:?}"),
            }
        }
        let queued: Vec<NzoId> = rig
            .store
            .queue(0, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.nzo_id)
            .collect();
        assert_eq!(
            queued, retried,
            "a job is queued for each retry that was answered"
        );
        let history = rig
            .store
            .history(fusenet_server::store::HistoryQuery::default())
            .await
            .unwrap();
        assert_eq!(history.total, 0, "no failed row is left");
        assert_eq!(retried.len() + deleted, ids.len());
    }
}

mod a_failed_fetch {
    use super::*;

    /// A link that answers 404 until `up` is set, and then the post of the rig. Every request's
    /// target is in `origin.seen()`.
    fn origin(rig: &Rig, up: &Arc<AtomicBool>) -> Origin {
        let nzb = rig.source.nzb("news.test").into_bytes();
        let up = Arc::clone(up);
        Origin::start(move |_| {
            if up.load(Ordering::SeqCst) {
                Answer::ok(nzb.clone())
            } else {
                Answer::status(404, "not here")
            }
        })
    }

    fn wanted() -> Wanted {
        Wanted {
            cat: Some("tv".into()),
            nzbname: Some("Linked.Job".into()),
            ..Wanted::default()
        }
    }

    async fn failed_fetch(rig: &Rig, links: &Links, link: &str, credential: Credential) -> NzoId {
        let id = links
            .adder
            .url(&links.live.snapshot(), link, &wanted(), credential)
            .await
            .unwrap();
        let row = rig.failed(&id).await;
        let Phase::Finished(Outcome::Failed { nzb, fetch_url, .. }) = &row.phase else {
            panic!("{row:?}");
        };
        assert!(nzb.is_none() && fetch_url.is_some(), "{row:?}");
        id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn goes_back_to_grabbing_with_its_link_and_completes_when_the_link_answers() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let up = Arc::new(AtomicBool::new(false));
        let origin = origin(&rig, &up);
        clear(&rig);
        let link = origin.url("/post.nzb?apikey=s3cret");
        let old = failed_fetch(&rig, &links, &link, Credential::Full).await;
        assert_eq!(origin.seen().len(), 1);

        up.store(true, Ordering::SeqCst);
        let new = retrier(&rig, &links)
            .retry(&old, None)
            .await
            .map(downloaded)
            .unwrap();
        assert_ne!(new, old);
        assert!(rig.store.job(&old).await.unwrap().is_none());
        let done = rig.completed(&new).await;
        assert_eq!(done.name, "Linked.Job");
        let seen = origin.seen();
        assert_eq!(seen.len(), 2, "the link was asked for again");
        assert_eq!(
            seen[1].target, seen[0].target,
            "with the key it had: the row's link is the real one, not the copy that is shown"
        );
        assert!(seen[1].target.contains("apikey=s3cret"));
        let folder = rig.complete.join("tv").join("Linked.Job");
        let name = rig.source.file_name(0).unwrap();
        assert_eq!(
            sha256(&std::fs::read(folder.join(name)).unwrap()),
            rig.source.expected_sha256(0).unwrap()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn that_fails_again_can_be_retried_again() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let up = Arc::new(AtomicBool::new(false));
        let origin = origin(&rig, &up);
        clear(&rig);
        let link = origin.url("/post.nzb");
        let first = failed_fetch(&rig, &links, &link, Credential::Full).await;

        let second = retrier(&rig, &links)
            .retry(&first, None)
            .await
            .map(downloaded)
            .unwrap();
        rig.failed(&second).await;
        assert_eq!(origin.seen().len(), 2);

        up.store(true, Ordering::SeqCst);
        let third = retrier(&rig, &links)
            .retry(&second, None)
            .await
            .map(downloaded)
            .unwrap();
        rig.completed(&third).await;
        assert!(rig.store.job(&first).await.unwrap().is_none());
        assert!(rig.store.job(&second).await.unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn is_fetched_with_the_key_it_was_added_with_and_never_a_stronger_one() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let up = Arc::new(AtomicBool::new(true));
        let origin = origin(&rig, &up);
        clear(&rig);
        let link = origin.url("/post.nzb");

        // 127.0.0.1 is a private address: the NZB key may not fetch it and the full key may.
        let nzb_key = failed_fetch(&rig, &links, &link, Credential::Nzb).await;
        assert!(
            origin.untouched(),
            "the address was refused before any connection"
        );
        let refused = rig.row(&nzb_key).await;
        let Phase::Finished(Outcome::Failed { kind, .. }) = &refused.phase else {
            panic!("{refused:?}");
        };
        assert_eq!(*kind, FailKind::AddressRefused);

        let again = retrier(&rig, &links)
            .retry(&nzb_key, None)
            .await
            .map(downloaded)
            .unwrap();
        let row = rig.failed(&again).await;
        let Phase::Finished(Outcome::Failed { kind, .. }) = &row.phase else {
            panic!("{row:?}");
        };
        assert_eq!(
            *kind,
            FailKind::AddressRefused,
            "the retry is as refused as the add"
        );
        assert!(origin.untouched());

        let full_key = links
            .adder
            .url(&links.live.snapshot(), &link, &wanted(), Credential::Full)
            .await
            .unwrap();
        rig.completed(&full_key).await;
        assert_eq!(
            origin.seen().len(),
            1,
            "the full key reached the address that the NZB key may not"
        );
    }
}

mod retry_all {
    use super::*;

    /// Six files whose second article the server lacks, each the NZB of a job that fails.
    async fn six_failures() -> (Rig, Vec<NzoId>) {
        let files: Vec<(&'static str, usize)> = vec![
            ("a.bin", 40_000),
            ("b.bin", 40_000),
            ("c.bin", 40_000),
            ("d.bin", 40_000),
            ("e.bin", 40_000),
            ("f.bin", 40_000),
        ];
        let all = source(&files, 20_000);
        let lost = (0..files.len())
            .map(|file| all.message_id(file, 2))
            .collect();
        let rig = Rig::with(Setup {
            faults: Faults {
                missing: lost,
                ..Faults::default()
            },
            part_size: 20_000,
            ..Setup::new(&files)
        })
        .await;
        let mut ids = Vec::new();
        for file in 0..files.len() {
            let id = rig.add(u32::try_from(file).unwrap() + 1, file).await;
            rig.failed(&id).await;
            ids.push(id);
        }
        (rig, ids)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retries_every_failed_job_newest_first_and_says_the_new_ids() {
        let (rig, ids) = six_failures().await;
        let links = links(&rig, "");
        clear(&rig);

        let new = retrier(&rig, &links).retry_all().await.unwrap();
        assert_eq!(new.len(), 6);
        for id in &ids {
            assert!(
                rig.store.job(id).await.unwrap().is_none(),
                "{id} was replaced"
            );
        }
        let names: Vec<String> = {
            let mut names = Vec::new();
            for id in &new {
                names.push(rig.row(id).await.name);
            }
            names
        };
        assert_eq!(
            names,
            ["Job.6", "Job.5", "Job.4", "Job.3", "Job.2", "Job.1"],
            "history's order: the job that failed last is retried first"
        );
        for (n, id) in new.iter().enumerate() {
            rig.completed(id).await;
            rig.assert_delivered(u32::try_from(6 - n).unwrap(), 5 - n);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn with_nothing_failed_retries_nothing() {
        let rig = Rig::start(&[("f.bin", 40_000)]).await;
        let links = links(&rig, "");
        assert_eq!(retrier(&rig, &links).retry_all().await.unwrap(), []);
        let done = rig.add(1, 0).await;
        rig.completed(&done).await;
        assert_eq!(retrier(&rig, &links).retry_all().await.unwrap(), []);
        assert!(rig.store.job(&done).await.unwrap().is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skips_what_cannot_be_retried_and_goes_on_with_the_rest() {
        let (rig, ids) = six_failures().await;
        let links = links(&rig, "");
        clear(&rig);

        // Job 1: its NZB file is gone. Job 2: archived. Job 3: its work directory is in use.
        let first = rig.row(&ids[0]).await;
        std::fs::remove_file(rig.store.nzb_path(&first.nzb().unwrap().content)).unwrap();
        rig.store
            .delete_history(
                std::slice::from_ref(&ids[1]),
                fusenet_server::store::Removal::Archive,
            )
            .await
            .unwrap();
        rig.store.distrust_journals().await.unwrap();
        let third = rig.work_dir_of(&ids[2]).await;
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .open(third.join("journal"))
            .unwrap();
        holder.try_lock().unwrap();

        // The fourth file is a symlink, even though the bytes at its target match.
        let fourth = rig.row(&ids[3]).await;
        let path = rig.store.nzb_path(&fourth.nzb().unwrap().content);
        let moved = path.with_extension("moved");
        std::fs::rename(&path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();

        let new = retrier(&rig, &links).retry_all().await.unwrap();
        assert_eq!(new.len(), 2, "jobs 5 and 6: {new:?}");
        for skipped in &ids[..4] {
            let row = rig.row(skipped).await;
            assert_eq!(
                row.kind(),
                PhaseKind::Finished,
                "{skipped} is still a failure"
            );
        }
        for id in &new {
            rig.completed(id).await;
        }
        drop(holder);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn takes_a_failed_fetch_back_to_its_link_with_the_failed_downloads() {
        let rig = failing_rig().await;
        let links = links(&rig, "");
        let up = Arc::new(AtomicBool::new(false));
        let nzb = rig.source.nzb("news.test").into_bytes();
        let origin = {
            let up = Arc::clone(&up);
            Origin::start(move |_| {
                if up.load(Ordering::SeqCst) {
                    Answer::ok(nzb.clone())
                } else {
                    Answer::status(404, "not here")
                }
            })
        };
        let download = rig.add(1, 0).await;
        rig.failed(&download).await;
        let link = links
            .adder
            .url(
                &links.live.snapshot(),
                &origin.url("/post.nzb"),
                &Wanted {
                    nzbname: Some("Linked.Job".into()),
                    ..Wanted::default()
                },
                Credential::Full,
            )
            .await
            .unwrap();
        rig.failed(&link).await;
        clear(&rig);
        up.store(true, Ordering::SeqCst);

        let new = retrier(&rig, &links).retry_all().await.unwrap();
        assert_eq!(new.len(), 2);
        for id in &new {
            rig.completed(id).await;
        }
        assert_eq!(origin.seen().len(), 2, "the link was fetched again");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reads_every_failed_job_and_not_only_the_first_page_of_history() {
        let rig = Rig::with(Setup {
            engine: false,
            ..Setup::new(&[("f.bin", 40_000)])
        })
        .await;
        let links = links(&rig, "");
        let total = 1_005u32;
        let mut next = 1;
        while next <= total {
            let batch = next..(next + 64).min(total + 1);
            futures_util::future::join_all(batch.map(|n| {
                let rig = &rig;
                async move {
                    let id = rig.add(n, 0).await;
                    rig.store
                        .fail(&id, failure(FailKind::Incomplete))
                        .await
                        .unwrap();
                }
            }))
            .await;
            next += 64;
        }
        let page = rig
            .store
            .history(fusenet_server::store::HistoryQuery::default())
            .await
            .unwrap();
        assert_eq!(page.total, u64::from(total));

        let new = retrier(&rig, &links).retry_all().await.unwrap();
        assert_eq!(new.len(), total as usize);
        assert_eq!(
            rig.store
                .history(fusenet_server::store::HistoryQuery::default())
                .await
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            rig.store.queue(0, 2_000).await.unwrap().len(),
            total as usize
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn of_named_jobs_retries_those_and_leaves_the_other_failures() {
        let (rig, ids) = six_failures().await;
        let links = links(&rig, "");
        clear(&rig);

        rig.store.distrust_journals().await.unwrap();
        let marker = mark_work_dir(&rig.work_dir_of(&ids[1]).await);
        let new = retrier(&rig, &links)
            .retry_each(&[ids[1].clone(), ids[4].clone()])
            .await
            .unwrap();
        assert_eq!(new.len(), 2);
        assert!(!marker.exists(), "the work directory was discarded");
        rig.completed(&new[0]).await;
        rig.completed(&new[1]).await;
        rig.assert_delivered(2, 1);
        rig.assert_delivered(5, 4);
        for (n, id) in ids.iter().enumerate() {
            let left = rig.store.job(id).await.unwrap().is_some();
            assert_eq!(left, n != 1 && n != 4, "{id}");
        }
    }
}
