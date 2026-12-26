//! Adding jobs and reading them back, with the NZB files they own, against a real data directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{Pending, TempDir, new_job, nzo, poll_once};
use fusenet::JobId;
use fusenet_server::domain::{
    CategoryName, FailKind, Failure, Fetched, GrabOrigin, JobRow, NzoId, Phase, PhaseKind, Pp,
    Priority, QueueState, Source, Target, Timestamp,
};
use fusenet_server::store::{MetaKey, Store, StoreError};
use rusqlite::Connection;

fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

fn nzb_bytes(n: u32) -> Vec<u8> {
    format!("<?xml version=\"1.0\"?><nzb><file subject=\"{n}\"/></nzb>").into_bytes()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

async fn add(store: &Store, n: u32, edit: impl FnOnce(&mut fusenet_server::store::NewJob)) {
    let staged = store.stage(nzb_bytes(n)).await.unwrap();
    let mut job = new_job(nzo(n), staged);
    edit(&mut job);
    store.add_job(job).await.unwrap();
}

#[tokio::test]
async fn an_added_job_reads_back_with_everything_it_was_given_and_its_file_is_published() {
    let dir = TempDir::new("jobs-roundtrip");
    let store = open(&dir);
    let bytes = nzb_bytes(1);
    let content = JobId::from_nzb_bytes(&bytes);
    let staged = store.stage(bytes.clone()).await.unwrap();
    assert_eq!(staged.content(), content);

    let job = fusenet_server::store::NewJob {
        name: "Show.S01E01".into(),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::High,
        pp: Pp::Repair,
        paused: true,
        passwords: vec!["hunter2".into(), "päss \"quoted\"".into()],
        source: Source::Grab {
            origin: GrabOrigin::NewznabLink,
        },
        target: Target {
            output_dir: "/data/complete/tv".into(),
            folder: "Show.S01E01".into(),
        },
        bytes_total: 5_000_000_000,
        files_total: 41,
        added: Timestamp::from_secs(1_800_000_123),
        ..new_job(nzo(1), staged)
    };
    store.add_job(job).await.unwrap();

    let read = store.job(&nzo(1)).await.unwrap().unwrap();
    assert_eq!(
        read,
        JobRow {
            nzo_id: nzo(1),
            name: "Show.S01E01".into(),
            category: CategoryName::new("tv").unwrap(),
            priority: Priority::High,
            paused: true,
            position: 1,
            pp: Pp::Repair,
            script: None,
            passwords: vec!["hunter2".into(), "päss \"quoted\"".into()],
            source: Source::Grab {
                origin: GrabOrigin::NewznabLink
            },
            release: None,
            bytes_total: 5_000_000_000,
            bytes_done: 0,
            files_total: 41,
            strikes: 0,
            added: Timestamp::from_secs(1_800_000_123),
            first_submit: None,
            archived: false,
            phase: Phase::Queued {
                nzb: Fetched {
                    content,
                    target: Target {
                        output_dir: "/data/complete/tv".into(),
                        folder: "Show.S01E01".into()
                    }
                },
                state: QueueState::Waiting,
            },
            label: None,
        }
    );
    assert_eq!(std::fs::read(store.nzb_path(&content)).unwrap(), bytes);
    assert_eq!(
        entries(&dir.path().join("nzb")),
        [format!("{content}.nzb"), "tmp".into()]
    );
    assert!(entries(&dir.path().join("nzb/tmp")).is_empty());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_nobody_added_is_none() {
    let dir = TempDir::new("jobs-none");
    let store = open(&dir);
    add(&store, 1, |_| {}).await;
    assert_eq!(store.job(&nzo(2)).await.unwrap(), None);
    assert!(store.job(&nzo(1)).await.unwrap().is_some());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_queue_runs_highest_priority_first_then_in_the_order_added() {
    let dir = TempDir::new("jobs-queue");
    let store = open(&dir);
    let priorities = [
        Priority::Normal,
        Priority::High,
        Priority::Low,
        Priority::Force,
        Priority::Normal,
    ];
    for (n, priority) in (1..).zip(priorities) {
        add(&store, n, |job| job.priority = priority).await;
    }
    let order = |jobs: Vec<JobRow>| jobs.into_iter().map(|j| j.nzo_id).collect::<Vec<_>>();

    assert_eq!(
        order(store.queue(0, 100).await.unwrap()),
        [nzo(4), nzo(2), nzo(1), nzo(5), nzo(3)]
    );
    assert_eq!(order(store.queue(0, 2).await.unwrap()), [nzo(4), nzo(2)]);
    assert_eq!(order(store.queue(2, 2).await.unwrap()), [nzo(1), nzo(5)]);
    assert_eq!(order(store.queue(4, 100).await.unwrap()), [nzo(3)]);
    assert!(store.queue(5, 100).await.unwrap().is_empty());
    assert!(store.queue(0, 0).await.unwrap().is_empty());

    let positions: Vec<i64> = store
        .queue(0, 100)
        .await
        .unwrap()
        .iter()
        .map(|job| job.position)
        .collect();
    assert_eq!(
        positions,
        [4, 2, 1, 5, 3],
        "a job's position is the order it arrived in"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_finished_job_is_not_in_the_queue_but_can_still_be_read() {
    let dir = TempDir::new("jobs-finished");
    let store = open(&dir);
    add(&store, 1, |_| {}).await;
    add(&store, 2, |_| {}).await;
    store
        .fail(
            &nzo(1),
            Failure {
                kind: FailKind::Incomplete,
                message: "15 articles are missing".into(),
                storage: None,
                finished: Timestamp::from_secs(1_800_000_500),
                report: None,
            },
        )
        .await
        .unwrap();

    let queue = store.queue(0, 100).await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].nzo_id, nzo(2));
    assert_eq!(
        store.job(&nzo(1)).await.unwrap().unwrap().kind(),
        PhaseKind::Finished
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn adding_a_job_with_a_taken_id_is_refused_and_leaves_the_rest_of_its_batch_alone() {
    let dir = TempDir::new("jobs-duplicate-id");
    let store = open(&dir);
    add(&store, 1, |_| {}).await;
    let blocker = Connection::open(dir.path().join("fusenet.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();

    let again = new_job(nzo(1), store.stage(nzb_bytes(100)).await.unwrap());
    let other = new_job(nzo(2), store.stage(nzb_bytes(2)).await.unwrap());
    let mut refused: Pending<'_, fusenet_server::store::Added> = Box::pin(store.add_job(again));
    let mut accepted: Pending<'_, fusenet_server::store::Added> = Box::pin(store.add_job(other));
    assert!(poll_once(&mut refused).await.is_pending());
    assert!(poll_once(&mut accepted).await.is_pending());
    blocker.execute_batch("ROLLBACK").unwrap();

    let error = refused.await.unwrap_err();
    assert!(
        matches!(&error, StoreError::DuplicateNzoId(id) if *id == nzo(1)),
        "{error:?}"
    );
    accepted.await.unwrap();
    let queue: Vec<NzoId> = store
        .queue(0, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|job| job.nzo_id)
        .collect();
    assert_eq!(queue, [nzo(1), nzo(2)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_fresh_upload_replaces_a_damaged_copy_of_the_same_nzb() {
    let dir = TempDir::new("jobs-repair");
    let store = open(&dir);
    add(&store, 1, |_| {}).await;
    let bytes = nzb_bytes(1);
    let path = store.nzb_path(&JobId::from_nzb_bytes(&bytes));
    std::fs::write(&path, b"damaged").unwrap();
    let staged = store.stage(bytes.clone()).await.unwrap();
    store.add_job(new_job(nzo(2), staged)).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(store.queue(0, 10).await.unwrap().len(), 2);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn identical_nzbs_share_one_file_whether_added_apart_or_in_one_batch() {
    let dir = TempDir::new("jobs-same-content");
    let store = open(&dir);
    let bytes = nzb_bytes(7);
    let content = JobId::from_nzb_bytes(&bytes);
    add(&store, 7, |_| {}).await;
    store
        .add_job(new_job(nzo(8), store.stage(bytes.clone()).await.unwrap()))
        .await
        .unwrap();

    let blocker = Connection::open(dir.path().join("fusenet.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut together = Vec::new();
    for n in [9, 10] {
        let job = new_job(nzo(n), store.stage(bytes.clone()).await.unwrap());
        let mut pending: Pending<'_, fusenet_server::store::Added> = Box::pin(store.add_job(job));
        assert!(poll_once(&mut pending).await.is_pending());
        together.push(pending);
    }
    blocker.execute_batch("ROLLBACK").unwrap();
    for pending in together {
        pending.await.unwrap();
    }

    assert_eq!(
        entries(&dir.path().join("nzb")),
        [format!("{content}.nzb"), "tmp".into()]
    );
    assert!(
        entries(&dir.path().join("nzb/tmp")).is_empty(),
        "no staged copy is left"
    );
    for n in [7, 8, 9, 10] {
        let job = store.job(&nzo(n)).await.unwrap().unwrap();
        assert_eq!(job.nzb().map(|nzb| nzb.content), Some(content), "job {n}");
    }
    assert_eq!(store.queue(0, 10).await.unwrap().len(), 4);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn each_staging_makes_its_own_file_and_dropping_a_staged_nzb_removes_it() {
    let dir = TempDir::new("jobs-staged");
    let store = open(&dir);
    let tmp = dir.path().join("nzb/tmp");
    let first = store.stage(nzb_bytes(1)).await.unwrap();
    let second = store.stage(nzb_bytes(1)).await.unwrap();
    assert_eq!(first.content(), second.content());
    assert_eq!(entries(&tmp).len(), 2, "two requests stage two files");
    assert!(
        entries(&tmp)
            .iter()
            .all(|name| name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())),
        "{:?}",
        entries(&tmp)
    );
    drop(first);
    assert_eq!(entries(&tmp).len(), 1);
    drop(second);
    assert!(
        entries(&tmp).is_empty(),
        "a request cancelled after staging leaves nothing"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn opening_a_restored_store_never_sweeps_another_directory_through_an_nzb_link() {
    let dir = TempDir::new("jobs-linked-nzb");
    let other = TempDir::new("jobs-unrelated");
    std::fs::create_dir(other.path().join("tmp")).unwrap();
    std::fs::write(other.path().join("tmp/keep"), b"keep").unwrap();
    let before = mode(other.path());
    std::os::unix::fs::symlink(other.path(), dir.path().join("nzb")).unwrap();
    let result = Store::open(common::lock(dir.path()));
    if let Ok(store) = &result {
        store.shutdown().await.unwrap();
    }
    assert!(
        other.path().join("tmp/keep").is_file(),
        "startup swept an unrelated tmp directory"
    );
    assert_eq!(mode(other.path()), before);
    assert!(matches!(result, Err(StoreError::Io(_))));
}

#[tokio::test]
async fn opening_sweeps_what_a_crash_left_in_nzb_tmp_and_keeps_published_files() {
    let dir = TempDir::new("jobs-sweep");
    let store = open(&dir);
    add(&store, 1, |_| {}).await;
    let kept = JobId::from_nzb_bytes(&nzb_bytes(1));
    std::mem::forget(store.stage(nzb_bytes(2)).await.unwrap());
    let tmp = dir.path().join("nzb/tmp");
    std::fs::write(tmp.join("half-written"), b"<nzb").unwrap();
    std::fs::create_dir(tmp.join("a-dir")).unwrap();
    std::fs::write(tmp.join("a-dir/inside"), b"x").unwrap();
    assert_eq!(entries(&tmp).len(), 3);
    store.shutdown().await.unwrap();

    let store = open(&dir);
    assert!(entries(&tmp).is_empty());
    assert!(
        store.nzb_path(&kept).exists(),
        "a published file is not a crash's leftover"
    );
    assert!(store.job(&nzo(1)).await.unwrap().is_some());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_add_whose_staged_file_is_gone_fails_and_writes_no_row() {
    let dir = TempDir::new("jobs-vanished");
    let store = open(&dir);
    let staged = store.stage(nzb_bytes(1)).await.unwrap();
    for entry in std::fs::read_dir(dir.path().join("nzb/tmp")).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    let error = store.add_job(new_job(nzo(1), staged)).await.unwrap_err();
    assert!(matches!(error, StoreError::Io(_)), "{error:?}");
    assert_eq!(store.job(&nzo(1)).await.unwrap(), None);

    add(&store, 2, |_| {}).await;
    assert_eq!(
        store.queue(0, 10).await.unwrap().len(),
        1,
        "the writer carries on"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn values_the_database_cannot_hold_are_refused_before_anything_is_written() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = TempDir::new("jobs-unrepresentable");
    let store = open(&dir);
    let not_utf8 = |staged| {
        let mut job = new_job(nzo(1), staged);
        job.target.output_dir = OsStr::from_bytes(b"/data/\xff").into();
        job
    };
    let error = store
        .add_job(not_utf8(store.stage(nzb_bytes(1)).await.unwrap()))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::Unrepresentable(_)), "{error:?}");

    let mut huge = new_job(nzo(2), store.stage(nzb_bytes(2)).await.unwrap());
    huge.bytes_total = u64::MAX;
    let error = store.add_job(huge).await.unwrap_err();
    assert!(matches!(error, StoreError::Unrepresentable(_)), "{error:?}");
    assert!(store.queue(0, 10).await.unwrap().is_empty());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn jobs_and_meta_in_one_batch_commit_together() {
    let dir = TempDir::new("jobs-mixed");
    let store = open(&dir);
    let blocker = Connection::open(dir.path().join("fusenet.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let job = new_job(nzo(1), store.stage(nzb_bytes(1)).await.unwrap());
    let mut pending: Vec<Pending<'_>> = vec![
        Box::pin(store.set_meta(MetaKey::BootId, "b")),
        Box::pin(async { store.add_job(job).await.map(drop) }),
        Box::pin(store.set_meta(MetaKey::CleanExit, "0")),
    ];
    for write in &mut pending {
        assert!(poll_once(write).await.is_pending());
    }
    blocker.execute_batch("ROLLBACK").unwrap();
    for write in pending {
        write.await.unwrap();
    }
    assert!(store.stats().batches <= 2);
    assert_eq!(
        store.meta(MetaKey::CleanExit).await.unwrap(),
        Some(b"0".to_vec())
    );
    assert!(store.job(&nzo(1)).await.unwrap().is_some());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn jobs_and_their_files_survive_a_restart() {
    let dir = TempDir::new("jobs-restart");
    let store = open(&dir);
    for n in 1..=5 {
        add(&store, n, |_| {}).await;
    }
    store.shutdown().await.unwrap();
    let store = open(&dir);
    let queue = store.queue(0, 10).await.unwrap();
    assert_eq!(queue.len(), 5);
    for job in queue {
        assert!(store.nzb_path(&job.nzb().unwrap().content).exists());
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_nzb_directories_and_files_are_private() {
    let dir = TempDir::new("jobs-modes");
    let store = open(&dir);
    let staged = store.stage(nzb_bytes(1)).await.unwrap();
    let staged_file = dir
        .path()
        .join("nzb/tmp")
        .join(&entries(&dir.path().join("nzb/tmp"))[0]);
    assert_eq!(mode(&staged_file), 0o600, "a staged file");
    store.add_job(new_job(nzo(1), staged)).await.unwrap();
    assert_eq!(
        mode(&store.nzb_path(&JobId::from_nzb_bytes(&nzb_bytes(1)))),
        0o600,
        "a published file"
    );
    assert_eq!(mode(&dir.path().join("nzb")), 0o700);
    assert_eq!(mode(&dir.path().join("nzb/tmp")), 0o700);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn nzb_directories_an_older_run_left_looser_are_made_private() {
    let dir = TempDir::new("jobs-modes-converge");
    std::fs::create_dir_all(dir.path().join("nzb/tmp")).unwrap();
    for sub in ["nzb", "nzb/tmp"] {
        std::fs::set_permissions(dir.path().join(sub), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let store = open(&dir);
    assert_eq!(mode(&dir.path().join("nzb")), 0o700);
    assert_eq!(mode(&dir.path().join("nzb/tmp")), 0o700);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn generated_ids_make_jobs_that_can_be_found_again() {
    let dir = TempDir::new("jobs-generated");
    let store = open(&dir);
    let mut ids = Vec::new();
    for n in 0..10 {
        let id = NzoId::generate().unwrap();
        let staged = store.stage(nzb_bytes(n)).await.unwrap();
        store.add_job(new_job(id.clone(), staged)).await.unwrap();
        ids.push(id);
    }
    for id in &ids {
        let job = store.job(id).await.unwrap().unwrap();
        assert_eq!(&job.nzo_id, id);
        assert_eq!(NzoId::parse(id.as_str()).as_ref(), Some(id));
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_store_counts_the_commits_that_change_a_job_and_the_sessions_that_end() {
    let dir = TempDir::new("jobs-changes");
    let store = open(&dir);
    assert_eq!(store.job_changes(), 0);

    // Writes that touch no job do not move it: the queue page does not read 300 rows for them.
    store.set_meta(MetaKey::BootId, "boot-1").await.unwrap();
    store
        .add_warning(Timestamp::from_secs(1), "test", "a warning")
        .await
        .unwrap();
    store
        .create_session([1; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    assert_eq!(store.job_changes(), 0, "meta, a warning and a session");

    add(&store, 1, |_| {}).await;
    let added = store.job_changes();
    assert!(added >= 1, "an add inserts a row");
    add(&store, 2, |_| {}).await;
    assert!(store.job_changes() > added);

    let before = store.job_changes();
    store.set_priority(&nzo(2), Priority::High).await.unwrap();
    assert!(store.job_changes() > before, "a priority updates a row");
    let before = store.job_changes();
    store.set_paused(&nzo(1), true).await.unwrap();
    assert!(store.job_changes() > before, "a pause updates a row");
    let before = store.job_changes();
    store.delete_queued(&[nzo(1)]).await.unwrap();
    assert!(store.job_changes() > before, "a delete removes a row");

    // Sessions: only a delete counts, and it counts for a stream's check, not for the queue's.
    assert_eq!(store.session_ends(), 0, "a session was created, not ended");
    let jobs = store.job_changes();
    store.delete_session([1; 32]).await.unwrap();
    assert_eq!(store.session_ends(), 1);
    store
        .create_session([2; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    store
        .create_session([3; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    store.delete_sessions().await.unwrap();
    assert_eq!(store.session_ends(), 3, "one row for each session deleted");
    assert_eq!(store.job_changes(), jobs, "and no job changed");

    // A read, and a write that changes nothing, leave it alone.
    let before = store.job_changes();
    store.queue(0, 10).await.unwrap();
    store.set_meta(MetaKey::BootId, "boot-2").await.unwrap();
    assert_eq!(store.job_changes(), before);
    store.shutdown().await.unwrap();

    // It counts from zero in each run: nothing of it is in the database file.
    let again = open(&dir);
    assert_eq!((again.job_changes(), again.session_ends()), (0, 0));
    again.shutdown().await.unwrap();
}
