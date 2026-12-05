//! Crash safety of the moves, against real processes.
//!
//! The test binary runs itself as the process under test (`lifecycle_child`): from several tasks
//! it takes jobs through scripted lives, add, submit, hold, release, move, complete, fail, retry,
//! archive, and writes `<id> <step>` to `acks.log` with one `write` after the store acknowledged
//! each step. A `write` survives a SIGKILL, so every line is a step the caller was told landed.
//!
//! `killed_children_leave_every_acknowledged_step_in_place` kills such a child at random moments,
//! again and again. After each kill it recovers a copy of what the child left and checks that the
//! database is sound, that every row is a job the model can read, that no job went back past a
//! step it was told, that a retry left exactly one of its two rows, and that the history counter
//! counts at least every row that is in history. Whether each acknowledged step was synced first
//! is `store_crash.rs`'s trace: a kill cannot see a missing fsync.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::{READY, Rng, TempDir, rerun_as_child, spawn_until_ready};
use fusenet_server::domain::{FailKind, JobRow, NzoId, Outcome, Phase, PhaseKind, QueueState};
use fusenet_server::store::{DataDirLock, Removal, Store};
use jobs_kit::{add_waiting, at, busy_hold, completion, failure, post_input, progress};
use rusqlite::Connection;

const ENTRY: &str = "lifecycle_crash::lifecycle_child";
const DIR: &str = "FUSENET_TEST_CHILD_DIR";
const GENERATION: &str = "FUSENET_TEST_CHILD_GEN";
const WORKERS: u64 = 6;

/// Where a job is, as far as the script cares.
fn label(row: &JobRow) -> &'static str {
    match &row.phase {
        Phase::Grabbing { .. } => "grabbing",
        Phase::Queued { state, .. } => match state {
            QueueState::Waiting if row.paused => "paused",
            QueueState::Waiting => "waiting",
            QueueState::Held(_) => "held",
            QueueState::Active { post: None } => "active",
            QueueState::Active { post: Some(_) } => "moving",
        },
        Phase::Finished(Outcome::Completed { .. }) if row.archived => "archived",
        Phase::Finished(Outcome::Completed { .. }) => "completed",
        Phase::Finished(Outcome::Failed { .. }) => "failed",
    }
}

/// The label a job has after each step of its script. `n % 4` picks the script.
fn script(n: u32) -> &'static [&'static str] {
    match n % 4 {
        0 => &["waiting", "active", "moving", "completed"],
        1 => &["waiting", "active", "held", "waiting", "active", "failed"],
        2 => &[
            "waiting",
            "paused",
            "waiting",
            "active",
            "held",
            "waiting",
            "active",
            "moving",
            "completed",
            "archived",
        ],
        _ => &["waiting", "active", "failed"],
    }
}

fn old_id(n: u32) -> NzoId {
    common::nzo(n)
}

/// The id the retry of job `n` gets.
fn new_id(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_r{n:07}")).unwrap()
}

fn env_number(name: &str) -> u64 {
    std::env::var(name).unwrap().parse().unwrap()
}

/// The process under test. A plain `cargo test` runs it with no environment and it returns.
#[test]
fn lifecycle_child() {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let store = Store::open(DataDirLock::acquire(&dir).unwrap()).unwrap();
    println!("{READY}");
    let generation = env_number(GENERATION);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let acks = Arc::new(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("acks.log"))
                .unwrap(),
        );
        let next = Arc::new(AtomicU64::new(0));
        let mut workers = Vec::new();
        for worker in 0..WORKERS {
            let (store, acks, next) = (store.clone(), Arc::clone(&acks), Arc::clone(&next));
            workers.push(tokio::spawn(async move {
                let mut rng = Rng::new(generation << 8 | worker);
                loop {
                    let n =
                        u32::try_from(generation * 100_000 + next.fetch_add(1, Ordering::Relaxed))
                            .unwrap();
                    live(&store, &acks, n).await;
                    tokio::time::sleep(Duration::from_millis(rng.between(0, 3))).await;
                }
            }));
        }
        futures_util::future::join_all(workers).await;
    });
}

fn ack(mut acks: &std::fs::File, line: String) {
    acks.write_all(format!("{line}\n").as_bytes()).unwrap();
}

/// Takes job `n` through its script, acknowledging each step after the store did.
async fn live(store: &Store, acks: &std::fs::File, n: u32) {
    let id = add_waiting(store, n).await;
    let mut step = 0;
    let mut done = |acks: &std::fs::File| {
        ack(acks, format!("{id} {step}"));
        step += 1;
    };
    done(acks);
    let strikes = progress(1_000, 1);
    match n % 4 {
        0 => {
            store.submit(&id, at(1)).await.unwrap();
            done(acks);
            store.begin_moving(&id, post_input()).await.unwrap();
            done(acks);
            store.complete(&id, completion()).await.unwrap();
            done(acks);
        }
        1 => {
            store.submit(&id, at(1)).await.unwrap();
            done(acks);
            store.hold(&id, busy_hold(), strikes).await.unwrap();
            done(acks);
            store.release(&id).await.unwrap();
            done(acks);
            store.submit(&id, at(2)).await.unwrap();
            done(acks);
            store
                .fail(&id, failure(FailKind::Incomplete))
                .await
                .unwrap();
            done(acks);
        }
        2 => {
            store.set_paused(&id, true).await.unwrap();
            done(acks);
            store.set_paused(&id, false).await.unwrap();
            done(acks);
            store.submit(&id, at(1)).await.unwrap();
            done(acks);
            store.hold(&id, busy_hold(), strikes).await.unwrap();
            done(acks);
            store.release(&id).await.unwrap();
            done(acks);
            store.submit(&id, at(2)).await.unwrap();
            done(acks);
            store.begin_moving(&id, post_input()).await.unwrap();
            done(acks);
            store.complete(&id, completion()).await.unwrap();
            done(acks);
            store
                .delete_history(std::slice::from_ref(&id), Removal::Archive)
                .await
                .unwrap();
            done(acks);
        }
        _ => {
            store.submit(&id, at(1)).await.unwrap();
            done(acks);
            store
                .fail(&id, failure(FailKind::Incomplete))
                .await
                .unwrap();
            done(acks);
            store.retry(&id, new_id(n), at(3), None).await.unwrap();
            ack(acks, format!("retried {id}"));
        }
    }
}

struct Verdict {
    failures: Vec<String>,
    acked_steps: usize,
    ahead_of_the_acks: usize,
}

fn read_acks(dir: &Path) -> (HashMap<NzoId, usize>, Vec<u32>) {
    let mut highest: HashMap<NzoId, usize> = HashMap::new();
    let mut retried = Vec::new();
    let Ok(text) = std::fs::read_to_string(dir.join("acks.log")) else {
        return (highest, retried);
    };
    for line in text.lines() {
        let mut words = line.split(' ');
        match (words.next(), words.next(), words.next()) {
            (Some("retried"), Some(id), None) => {
                if let Some(id) = NzoId::parse(id) {
                    retried.push(id_number(&id));
                }
            }
            (Some(id), Some(step), None) => {
                if let (Some(id), Ok(step)) = (NzoId::parse(id), step.parse::<usize>()) {
                    let seen = highest.entry(id).or_insert(0);
                    *seen = (*seen).max(step);
                }
            }
            _ => {}
        }
    }
    (highest, retried)
}

fn id_number(id: &NzoId) -> u32 {
    id.as_str()[12..].parse().unwrap()
}

/// Recovers a copy of the data directory the child left, and checks the invariants on it.
fn verify(dir: &Path, scratch: &Path) -> Verdict {
    let _ = std::fs::remove_dir_all(scratch);
    std::fs::create_dir_all(scratch).unwrap();
    for name in ["fusenet.db", "fusenet.db-wal"] {
        if dir.join(name).exists() {
            std::fs::copy(dir.join(name), scratch.join(name)).unwrap();
        }
    }
    let mut failures = Vec::new();
    {
        let conn = Connection::open(scratch.join("fusenet.db")).unwrap();
        let integrity: String = conn
            .pragma_query_value(None, "integrity_check", |row| row.get(0))
            .unwrap();
        if integrity != "ok" {
            failures.push(format!("integrity_check said {integrity}"));
        }
    }
    let store = Store::open(DataDirLock::acquire(scratch).unwrap()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (rows, counter) = runtime.block_on(async {
        let rows = match store
            .jobs_in(&[
                PhaseKind::Grabbing,
                PhaseKind::Waiting,
                PhaseKind::Held,
                PhaseKind::Active,
                PhaseKind::Finished,
            ])
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                failures.push(format!("a row is not a job: {error}"));
                Vec::new()
            }
        };
        let counter = store.history_counter().await.unwrap();
        store.shutdown().await.unwrap();
        (rows, counter)
    });
    let by_id: HashMap<NzoId, &JobRow> = rows.iter().map(|row| (row.nzo_id.clone(), row)).collect();

    let (highest, retried) = read_acks(dir);
    let mut ahead = 0;
    for (id, step) in &highest {
        let n = id_number(id);
        let steps = script(n);
        let Some(row) = by_id.get(id) else {
            if !(n % 4 == 3 && by_id.contains_key(&new_id(n))) {
                failures.push(format!("{id} acknowledged at step {step} is not a row"));
            }
            continue;
        };
        let now = label(row);
        if !steps[*step..].contains(&now) {
            failures.push(format!(
                "{id} was told {} at step {step} and is {now}",
                steps[*step]
            ));
        }
        if steps
            .get(*step + 1..)
            .is_some_and(|more| more.contains(&now))
            && now != steps[*step]
        {
            ahead += 1;
        }
    }
    for n in retried {
        if by_id.contains_key(&old_id(n)) || !by_id.contains_key(&new_id(n)) {
            failures.push(format!("job {n} was told it was retried and is not"));
        }
    }
    for id in highest.keys().filter(|id| id_number(id) % 4 == 3) {
        let n = id_number(id);
        let rows_of_the_pair = usize::from(by_id.contains_key(&old_id(n)))
            + usize::from(by_id.contains_key(&new_id(n)));
        if rows_of_the_pair != 1 {
            failures.push(format!("a retry of job {n} left {rows_of_the_pair} rows"));
        }
    }
    let in_history = rows.iter().filter(|row| row.in_history()).count() as u64;
    if counter < in_history {
        failures.push(format!(
            "the history counter is {counter} and {in_history} rows are in history"
        ));
    }
    Verdict {
        failures,
        acked_steps: highest.values().map(|step| step + 1).sum(),
        ahead_of_the_acks: ahead,
    }
}

#[test]
fn killed_children_leave_every_acknowledged_step_in_place() {
    let dir = TempDir::new("lifecycle-crash");
    let scratch = TempDir::new("lifecycle-crash-image");
    let mut rng = Rng::new(21);
    let mut kills = 0;
    let mut ahead = 0;
    let mut steps = 0;
    while kills < 24 || steps < 600 {
        let generation = kills + 1;
        assert!(
            generation <= 1_000,
            "{steps} of 600 steps acknowledged after 1,000 children"
        );
        let mut child = spawn_until_ready(
            rerun_as_child(ENTRY)
                .env(DIR, dir.path())
                .env(GENERATION, generation.to_string()),
        );
        std::thread::sleep(Duration::from_millis(rng.between(40, 220)));
        if let Some(status) = child.try_wait().unwrap() {
            panic!("generation {generation} stopped by itself: {status}");
        }
        child.kill().unwrap();
        child.wait().unwrap();
        kills += 1;
        let verdict = verify(dir.path(), &scratch.path().join("image"));
        assert!(
            verdict.failures.is_empty(),
            "after kill {kills}: {:#?}",
            verdict.failures
        );
        ahead = ahead.max(verdict.ahead_of_the_acks);
        steps = verdict.acked_steps;
    }
    eprintln!(
        "lifecycle: {steps} acknowledged steps over {kills} kills; most jobs found a step ahead \
         of their acknowledgement {ahead}"
    );
}
