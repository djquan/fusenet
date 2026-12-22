//! The partial files of a failed job against a real dispatcher, engine, store and news server: a
//! week after the job failed the engine discards them and the row stays, and until then, or while
//! another job needs them, they stay. A test makes a failure older by writing its time in the
//! database, which is what a clock that went on by as much would find.
//!
//! That something is *not* deleted is asked after [`Rig::two_looks`]: files that must go are made,
//! and have gone, twice, so the dispatcher has judged everything else in the work directory too.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::{self, rerun_as_child};
use crate::dispatch_kit;

use std::fs::{File, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use common::{new_job, nzo};
use dispatch_kit::*;
use fusenet::{Config, Engine, JobId, JobOptions, Tuning};
use fusenet_config::HistoryRetention;
use fusenet_server::dispatch::Files;
use fusenet_server::domain::{
    FailKind, Failure, JobRow, NzoId, Outcome, Phase, Storage, Timestamp,
};
use fusenet_testserver::Faults;
use tracing_subscriber::fmt::MakeWriter;

const HOUR: i64 = 3_600;
const WEEK: i64 = 7 * 24 * HOUR;
const FILES: &[(&str, usize)] = &[("f.bin", 100_000)];
const PART: usize = 20_000;
const PARTS: u64 = 5;

fn missing_one() -> Faults {
    Faults {
        missing: [all_ids(&source(FILES, PART))[1].clone()].into(),
        ..Faults::default()
    }
}

/// A rig whose server lacks one article of the one file, so that its job fails with the other
/// four in its work directory.
async fn failing_rig() -> Rig {
    Rig::with(Setup {
        faults: missing_one(),
        part_size: PART,
        ..Setup::new(FILES)
    })
    .await
}

fn database(rig: &Rig) -> rusqlite::Connection {
    rusqlite::Connection::open(rig.data.path().join("fusenet.db")).unwrap()
}

/// Makes what `dir`'s journal vouches for `age` seconds old.
fn written_ago(dir: &Path, age: i64) {
    let journal = File::options()
        .append(true)
        .create(true)
        .open(dir.join("journal"))
        .unwrap();
    let age = Duration::from_secs(age.unsigned_abs());
    journal.set_modified(SystemTime::now() - age).unwrap();
}

/// Makes the failure of `id` and what it left `age` seconds old.
async fn failed_ago(rig: &Rig, id: &NzoId, age: i64) {
    written_ago(&rig.work_dir_of(id).await, age);
    row_failed_ago(rig, id, age);
}

/// Makes the failure of `id` `age` seconds old, and leaves the files as they are.
fn row_failed_ago(rig: &Rig, id: &NzoId, age: i64) {
    let changed = database(rig)
        .execute(
            "UPDATE job SET finished = ?2 WHERE nzo_id = ?1 AND outcome = 'failed'",
            (id.as_str(), Timestamp::now().secs() - age),
        )
        .unwrap();
    assert_eq!(changed, 1, "{id} is a failed job");
}

/// What a failed row says of its files, and of the bytes a retry would go on from.
fn left(row: &JobRow) -> (Option<PathBuf>, u64) {
    let Phase::Finished(Outcome::Failed { storage, .. }) = &row.phase else {
        panic!("{row:?} is not failed");
    };
    let storage = storage.as_ref().map(|storage| storage.path().to_owned());
    (storage, row.bytes_done)
}

/// The message of a failed row and its stage log, a line each.
fn said(row: &JobRow) -> String {
    let Phase::Finished(Outcome::Failed {
        message,
        report: Some(report),
        ..
    }) = &row.phase
    else {
        panic!("{row:?} is not a job that ran and failed");
    };
    let actions = report.stage_log.iter().flat_map(|stage| &stage.actions);
    let lines: Vec<&str> = [message]
        .into_iter()
        .chain(actions)
        .map(String::as_str)
        .collect();
    lines.join("\n")
}

/// Returns as soon as the row of `id` says its files are gone, which is before they are.
async fn let_go(rig: &Rig, id: &NzoId) {
    let started = Instant::now();
    while left(&rig.row(id).await).0.is_some() {
        assert!(started.elapsed() < PATIENCE, "the files of {id} stay");
        tokio::task::yield_now().await;
    }
}

/// A failed job made in the store, whose partial files are `age` seconds old, for an NZB of its
/// own that nothing downloads.
async fn made(rig: &Rig, n: u32, age: i64) -> (NzoId, PathBuf) {
    let nzb = format!("<nzb><!-- {n} --></nzb>").into_bytes();
    let dir = rig.work.join(JobId::from_nzb_bytes(&nzb).to_string());
    std::fs::create_dir_all(dir.join("partial")).unwrap();
    std::fs::write(dir.join("partial/file-0"), b"half").unwrap();
    written_ago(&dir, age);
    let mut job = new_job(nzo(n), rig.store.stage(nzb).await.unwrap());
    job.paused = true;
    job.target.folder = format!("Made.{n}");
    rig.store.add_job(job).await.unwrap();
    rig.store
        .fail(
            &nzo(n),
            Failure {
                kind: FailKind::Incomplete,
                message: "articles were missing".into(),
                storage: Some(Storage::Work(dir.clone())),
                finished: Timestamp::from_secs(Timestamp::now().secs() - age),
                report: None,
            },
        )
        .await
        .unwrap();
    (nzo(n), dir)
}

impl Rig {
    /// Waits for two looks at the work directory that began after this call, by the files of a
    /// failed job made for each: `n` and `n + 1` are ids nothing else has.
    async fn two_looks(&self, n: u32) {
        for n in [n, n + 1] {
            let (_, dir) = made(self, n, 2 * WEEK).await;
            self.eventually(
                "the files of the job made for the look are gone",
                async || !dir.exists(),
            )
            .await;
        }
    }
}

#[tokio::test]
async fn a_week_after_it_failed_a_jobs_files_go_its_row_stays_and_a_retry_fetches_it_all_again() {
    let rig = failing_rig().await;
    let old = rig.add(1, 0).await;
    let failed = rig.failed(&old).await;
    let dir = rig.work_dir_of(&old).await;
    let others = [
        rig.work.join("a folder of the user/file"),
        rig.work
            .join(JobId::from_nzb_bytes(b"no job").to_string())
            .join("partial/file-0"),
        rig.complete.join("tv/Job.1/file"),
        rig.complete.join(dir.file_name().unwrap()).join("file"),
    ];
    for file in &others {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"not a failed job's").unwrap();
    }

    failed_ago(&rig, &old, WEEK - HOUR).await;
    rig.two_looks(50).await;
    assert!(dir.join("partial").is_dir(), "an hour short of a week");
    assert_eq!(left(&rig.row(&old).await), left(&failed));
    assert!(left(&failed).1 > 0 && left(&failed).0.is_some());

    failed_ago(&rig, &old, WEEK + HOUR).await;
    rig.eventually("the files are gone", async || !dir.exists())
        .await;
    let row = rig.row(&old).await;
    assert_eq!(left(&row), (None, 0), "the row says no file is left");
    let (said, now) = (said(&failed), said(&row));
    assert_eq!(said, now, "and is the failure it was");
    assert!(said.contains("1 of 5 segments is missing"), "{said}");
    assert!(!said.contains(dir.to_str().unwrap()), "{said}");
    for file in &others {
        assert!(file.is_file(), "{} is not the job's", file.display());
    }
    std::fs::remove_dir_all(rig.complete.join("tv/Job.1")).unwrap();

    rig.server.set_faults(Faults::default());
    let before = rig.bodies_of(0);
    let new = nzo(2);
    rig.store
        .retry(&old, new.clone(), Timestamp::now(), None)
        .await
        .unwrap();
    rig.dispatcher.wake();
    rig.completed(&new).await;
    rig.assert_delivered(1, 0);
    assert_eq!(rig.bodies_of(0) - before, PARTS, "every article again");
}

#[tokio::test]
async fn the_files_two_failures_of_one_nzb_share_stay_for_the_younger_one_and_go_from_both() {
    let rig = failing_rig().await;
    let first = rig.add(1, 0).await;
    rig.failed(&first).await;
    let second = rig.add(2, 0).await;
    rig.failed(&second).await;
    let dir = rig.work_dir_of(&first).await;
    assert_eq!(dir, rig.work_dir_of(&second).await);

    failed_ago(&rig, &first, 3 * WEEK).await;
    failed_ago(&rig, &second, WEEK - HOUR).await;
    rig.two_looks(50).await;
    assert!(dir.join("partial").is_dir());
    for id in [&first, &second] {
        assert_eq!(left(&rig.row(id).await).0, Some(dir.clone()));
    }

    failed_ago(&rig, &second, WEEK + HOUR).await;
    rig.eventually("the files are gone", async || !dir.exists())
        .await;
    for id in [&first, &second] {
        assert_eq!(left(&rig.row(id).await), (None, 0), "{id}");
    }
}

#[tokio::test]
async fn history_that_forgets_an_old_failure_leaves_the_files_of_a_younger_one_of_the_same_nzb() {
    let rig = failing_rig().await;
    let first = rig.add(1, 0).await;
    rig.failed(&first).await;
    let second = rig.add(2, 0).await;
    let row = rig.failed(&second).await;
    let dir = rig.work_dir_of(&second).await;
    failed_ago(&rig, &first, WEEK + HOUR).await;
    rig.set_history_retention(HistoryRetention::Days(7));
    rig.eventually("the older row has left history", async || {
        rig.store.job(&first).await.unwrap().is_none()
    })
    .await;
    rig.set_history_retention(HistoryRetention::All);
    rig.two_looks(50).await;
    assert!(dir.join("partial").is_dir());
    assert_eq!(left(&rig.row(&second).await), left(&row));
}

#[tokio::test]
async fn files_that_another_job_waits_with_or_downloads_into_stay_and_that_job_ends_whole() {
    let mut setup = Setup {
        faults: missing_one(),
        part_size: PART,
        ..Setup::new(FILES)
    };
    setup.tuning = patient();
    let rig = Rig::with(setup).await;
    let old = rig.add(1, 0).await;
    rig.failed(&old).await;
    let dir = rig.work_dir_of(&old).await;
    let again = rig.add_with(2, 0, |job| job.paused = true).await;
    failed_ago(&rig, &old, 2 * WEEK).await;
    rig.two_looks(50).await;
    assert!(dir.join("partial").is_dir(), "a paused job waits with them");

    let held = all_ids(&rig.source)[1].clone();
    let before = rig.bodies_of(0);
    rig.server.set_faults(Faults {
        hold: [held].into(),
        ..Faults::default()
    });
    rig.dispatcher.resume_job(&again).await.unwrap();
    rig.eventually("the article that was missing is asked for", async || {
        rig.bodies_of(0) > before
    })
    .await;
    rig.two_looks(60).await;
    assert!(dir.join("partial").is_dir(), "a job downloads into them");
    rig.server.set_faults(Faults::default());
    rig.completed(&again).await;
    rig.assert_delivered(2, 0);
    assert_eq!(rig.bodies_of(0) - before, 1, "it had the other four");
}

/// `fusenet download` may share the work directory, and what it left for the NZB is its user's to
/// resume.
#[tokio::test]
async fn files_that_another_program_left_since_the_job_failed_stay_until_they_are_a_week_old() {
    let rig = failing_rig().await;
    let old = rig.add(1, 0).await;
    rig.failed(&old).await;
    let dir = rig.work_dir_of(&old).await;
    failed_ago(&rig, &old, WEEK - HOUR).await;
    let mut config = Config::new(vec![engine_server(&rig.server)], &rig.work);
    config.tuning = Tuning::quick();
    let other = Engine::new(config).unwrap();
    let options = JobOptions::new(rig.places.path().join("elsewhere"));
    let job = other.submit(nzb_of(&rig.source, 0), options).await.unwrap();
    assert!(job.wait().await.is_err());
    other.shutdown().await;

    row_failed_ago(&rig, &old, 2 * WEEK);
    let (_, no_journal) = made(&rig, 40, 2 * HOUR).await;
    std::fs::remove_file(no_journal.join("journal")).unwrap();
    row_failed_ago(&rig, &nzo(40), 2 * WEEK);
    rig.two_looks(50).await;
    assert!(dir.join("partial").is_dir(), "its files are of today");
    assert!(left(&rig.row(&old).await).0.is_some());
    assert!(no_journal.is_dir(), "nothing says how old these are");

    written_ago(&dir, WEEK + HOUR);
    rig.eventually("the files are gone", async || !dir.exists())
        .await;
}

/// The rounds move the retry from before the look, over the discard, to after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_at_any_moment_of_the_discard_has_all_the_files_or_fetches_them_all() {
    let rig = failing_rig().await;
    for round in 0..16u32 {
        rig.server.set_faults(missing_one());
        let (old, new) = (nzo(100 + round), nzo(200 + round));
        rig.add(100 + round, 0).await;
        rig.failed(&old).await;
        rig.answered_all().await;
        rig.server.set_faults(Faults::default());
        let before = rig.bodies_of(0);
        failed_ago(&rig, &old, 2 * WEEK).await;
        if round % 2 == 0 {
            let_go(&rig, &old).await;
        } else {
            tokio::time::sleep(Duration::from_millis(u64::from(round) * 25)).await;
        }
        rig.store
            .retry(&old, new.clone(), Timestamp::now(), None)
            .await
            .unwrap();
        rig.dispatcher.wake();
        rig.completed(&new).await;
        rig.assert_delivered(100 + round, 0);
        let fetched = rig.bodies_of(0) - before;
        assert!(
            fetched == 1 || fetched == PARTS,
            "round {round} fetched {fetched} of {PARTS}"
        );
    }
}

/// The many files make the discard outlast the retry's first pass on any machine this runs on; were
/// it over sooner, the test would hold nothing and still pass.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_waits_for_a_discard_that_is_under_way_and_is_not_held() {
    let rig = failing_rig().await;
    let (old, new) = (rig.add(1, 0).await, nzo(2));
    rig.failed(&old).await;
    rig.server.set_faults(Faults::default());
    let partial = rig.work_dir_of(&old).await.join("partial");
    for n in 0..30_000 {
        File::create(partial.join(format!("more-{n}"))).unwrap();
    }
    failed_ago(&rig, &old, 2 * WEEK).await;
    let_go(&rig, &old).await;
    rig.store
        .retry(&old, new.clone(), Timestamp::now(), None)
        .await
        .unwrap();
    rig.dispatcher.wake();
    rig.until(&new, "completed", |row| {
        assert!(!is_held(row), "{row:?}");
        row.is_finished()
    })
    .await;
    rig.completed(&new).await;
    rig.assert_delivered(1, 0);
}

#[tokio::test]
async fn files_another_process_has_stay_with_their_row_and_go_once_it_lets_go() {
    let rig = failing_rig().await;
    let old = rig.add(1, 0).await;
    let failed = rig.failed(&old).await;
    let dir = rig.work_dir_of(&old).await;
    let journal = File::options()
        .read(true)
        .write(true)
        .open(dir.join("journal"))
        .unwrap();
    journal.try_lock().unwrap();
    failed_ago(&rig, &old, 2 * WEEK).await;
    rig.two_looks(50).await;
    rig.eventually("the row says where the files are", async || {
        left(&rig.row(&old).await).0 == left(&failed).0
    })
    .await;
    assert!(dir.join("partial").is_dir());

    drop(journal);
    rig.eventually("the files are gone", async || !dir.exists())
        .await;
    rig.eventually("and the row says so", async || {
        left(&rig.row(&old).await).0.is_none()
    })
    .await;
}

#[tokio::test]
async fn a_server_that_was_off_for_a_month_starts_answers_and_clears_what_is_old() {
    const OLD: u32 = 200;
    let rig = failing_rig().await;
    rig.dispatcher.pause_all(None).await.unwrap();
    for n in 1..=OLD {
        made(&rig, n, WEEK - HOUR).await;
    }
    let (young, kept) = made(&rig, OLD + 1, 0).await;
    let dirs = rig.work_dirs().len();
    assert_eq!(dirs, OLD as usize + 1);
    database(&rig)
        .execute(
            "UPDATE job SET finished = finished - ?1 WHERE nzo_id != ?2",
            (4 * WEEK, young.as_str()),
        )
        .unwrap();

    for n in 1..=OLD {
        written_ago(&rig.work_dir_of(&nzo(n)).await, 5 * WEEK);
    }

    let rig = Rig::reopen(rig.stop().await).await;
    rig.dispatcher.resume_all().await.unwrap();
    assert!(
        rig.work_dirs().len() > 1,
        "a command is answered before the last of them is gone"
    );
    rig.eventually("only the young one's files are left", async || {
        rig.work_dirs().len() == 1
    })
    .await;
    assert!(kept.is_dir());
    assert_eq!(left(&rig.row(&nzo(1)).await), (None, 0));
    assert_eq!(left(&rig.row(&young).await).0, Some(kept));
}

#[tokio::test]
async fn a_failed_job_deleted_while_its_files_go_leaves_neither_files_nor_row() {
    let rig = failing_rig().await;
    for n in 1..=20 {
        let (id, dir) = made(&rig, n, 2 * WEEK).await;
        if n % 2 == 0 {
            let_go(&rig, &id).await;
        }
        let gone = rig
            .dispatcher
            .delete_history(
                vec![id.clone()],
                fusenet_server::store::Removal::Delete,
                Files::Delete,
            )
            .await
            .unwrap();
        assert_eq!(gone.len(), 1);
        rig.eventually("the files are gone", async || !dir.exists())
            .await;
        assert!(rig.store.job(&id).await.unwrap().is_none());
    }
}

// ---------------------------------------------------------------------------------------------
// What the log says of files that cannot be deleted

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    /// How many lines have `level` and `text`.
    fn lines(&self, level: &str, text: &str) -> usize {
        let log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&log)
            .lines()
            .filter(|line| line.contains(level) && line.contains(text))
            .count()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

const CHILD_ENV: &str = "FUSENET_PARTIALS_LOG_CHILD";
const REFUSED: &str = "partial files of a failed job could not be deleted";
const AWAY: &str = "the work directory cannot be read";

/// The log has one subscriber for the whole process, so the test is a process of its own.
#[test]
fn files_that_stay_undeletable_and_a_work_directory_that_is_away_are_said_once() {
    let run = rerun_as_child("dispatch_partials::child_counts_what_is_said")
        .env(CHILD_ENV, "1")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{out}\n{err}");
    assert!(out.contains("1 passed"), "the child ran no test: {out}");
}

#[tokio::test]
async fn child_counts_what_is_said() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let log = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();

    let rig = failing_rig().await;
    let old = rig.add(1, 0).await;
    rig.failed(&old).await;
    let journal = File::open(rig.work_dir_of(&old).await.join("journal")).unwrap();
    journal.try_lock().unwrap();
    failed_ago(&rig, &old, 2 * WEEK).await;
    rig.eventually("the files were refused three times", async || {
        log.lines("DEBUG", REFUSED) >= 2
    })
    .await;
    assert_eq!(log.lines("WARN", REFUSED), 1);
    drop(journal);

    let readable = std::fs::metadata(&rig.work).unwrap().permissions();
    std::fs::set_permissions(&rig.work, Permissions::from_mode(0o000)).unwrap();
    let root = std::fs::read_dir(&rig.work).is_ok();
    if !root {
        rig.eventually("the directory was away three times", async || {
            log.lines("DEBUG", AWAY) >= 2
        })
        .await;
        assert_eq!(log.lines("WARN", AWAY), 1);
    }
    std::fs::set_permissions(&rig.work, readable).unwrap();
    rig.two_looks(50).await;
}
