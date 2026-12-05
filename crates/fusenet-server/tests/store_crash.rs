//! Crash safety of the store, against real processes.
//!
//! The test binary runs itself as the process under test (`store_child`): it opens a store in a
//! data directory and adds NZBs from several tasks, writing each id to `acks.log` with one
//! `write` after the store acknowledged it. A `write` survives a SIGKILL, so every line in the log
//! is an add the client was told succeeded.
//!
//! * `killed_children_lose_no_acknowledged_add` kills such a child at random moments, again and
//!   again, and after each kill checks an image of what the child left: the database recovers,
//!   `integrity_check` is `ok`, every acknowledged id is a row and has its NZB file.
//! * `an_add_is_acknowledged_only_after_its_syncs` runs a child under `strace` and checks the
//!   order of the system calls. A SIGKILL leaves the page cache intact, so no kill test can see
//!   a missing fsync (a store at `synchronous=OFF` passes them all); the trace can.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
#[path = "store_crash/strace.rs"]
mod strace;

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::{READY, Rng, TempDir, child_invocation, new_job, rerun_as_child, spawn_until_ready};
use fusenet::JobId;
use fusenet_server::domain::NzoId;
use fusenet_server::store::{DataDirLock, Store};
use rusqlite::Connection;

const ENTRY: &str = "store_crash::store_child";
const DIR: &str = "FUSENET_TEST_CHILD_DIR";
const GENERATION: &str = "FUSENET_TEST_CHILD_GEN";
const CLIENTS: &str = "FUSENET_TEST_CHILD_CLIENTS";
const THINK_MS: &str = "FUSENET_TEST_CHILD_THINK_MS";
const ADDS: &str = "FUSENET_TEST_CHILD_ADDS";
const MARKER: &str = "FUSENET_TEST_CHILD_MARKER";
const NZB_BYTES: usize = 20_000;

fn env_number(name: &str) -> u64 {
    std::env::var(name).unwrap().parse().unwrap()
}

/// The process under test. A plain `cargo test` runs it with no environment and it returns.
#[test]
fn store_child() {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let store = Store::open(DataDirLock::acquire(&dir).unwrap()).unwrap();
    println!("{READY}");
    let generation = env_number(GENERATION);
    let adds = env_number(ADDS);
    let marker = std::env::var_os(MARKER).is_some();
    let think = std::env::var(THINK_MS).unwrap();
    let (think_low, think_high) = think.split_once(':').unwrap();
    let think = (think_low.parse().unwrap(), think_high.parse().unwrap());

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
        let mut clients = Vec::new();
        for client in 0..env_number(CLIENTS) {
            let (store, acks, next) = (store.clone(), Arc::clone(&acks), Arc::clone(&next));
            clients.push(tokio::spawn(async move {
                let mut rng = Rng::new(generation << 16 | client);
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if adds != 0 && n >= adds {
                        break;
                    }
                    add_one(&store, &acks, &mut rng, marker, (generation, client, n)).await;
                    tokio::time::sleep(Duration::from_millis(rng.between(think.0, think.1))).await;
                }
            }));
        }
        for client in clients {
            client.await.unwrap();
        }
    });
    runtime.block_on(store.shutdown()).unwrap();
}

async fn add_one(store: &Store, acks: &File, rng: &mut Rng, marker: bool, id: (u64, u64, u64)) {
    let mut bytes = format!(
        "<nzb generation=\"{}\" client=\"{}\" n=\"{}\">",
        id.0, id.1, id.2
    )
    .into_bytes();
    while bytes.len() < NZB_BYTES {
        bytes.extend_from_slice(&rng.next().to_le_bytes());
    }
    let staged = store.stage(bytes).await.unwrap();
    let content = staged.content();
    let nzo_id = NzoId::generate().unwrap();
    store
        .add_job(new_job(nzo_id.clone(), staged))
        .await
        .unwrap();
    if marker {
        let _ = File::open(format!("/fusenet-ack-marker/{nzo_id}/{content}"));
    }
    let mut acks = acks;
    acks.write_all(format!("{nzo_id} {content}\n").as_bytes())
        .unwrap();
}

struct Ack {
    nzo_id: String,
    content: String,
}

fn read_acks(dir: &Path) -> Vec<Ack> {
    let Ok(text) = std::fs::read_to_string(dir.join("acks.log")) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (nzo_id, content) = line.split_once(' ')?;
            (nzo_id.len() == 20 && content.len() == 64).then(|| Ack {
                nzo_id: nzo_id.into(),
                content: content.into(),
            })
        })
        .collect()
}

#[derive(Default)]
struct Verdict {
    failures: Vec<String>,
    /// Rows committed whose acknowledgement the client never wrote down: the plan's
    /// `after_add_commit`.
    committed_but_unacknowledged: usize,
    /// NZB files published with no row: the plan's `after_nzb_rename`.
    files_without_a_row: usize,
}

/// Checks what a killed child left, without disturbing it: the database and its WAL are copied
/// aside and recovered there, so the next child still starts from the crash.
fn verify(dir: &Path, scratch: &Path) -> Verdict {
    let mut verdict = Verdict::default();
    let _ = std::fs::remove_dir_all(scratch);
    std::fs::create_dir_all(scratch).unwrap();
    for name in ["fusenet.db", "fusenet.db-wal"] {
        if dir.join(name).exists() {
            std::fs::copy(dir.join(name), scratch.join(name)).unwrap();
        }
    }
    let conn = Connection::open(scratch.join("fusenet.db")).unwrap();
    let integrity: String = conn
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .unwrap();
    if integrity != "ok" {
        verdict
            .failures
            .push(format!("integrity_check said {integrity}"));
    }
    let broken_keys = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(()))
        .unwrap()
        .count();
    if broken_keys != 0 {
        verdict
            .failures
            .push(format!("{broken_keys} foreign key violations"));
    }
    let has_jobs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'job'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let rows: HashSet<String> = if has_jobs == 0 {
        HashSet::new()
    } else {
        conn.prepare("SELECT nzo_id FROM job")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };

    let acks = read_acks(dir);
    for ack in &acks {
        if !rows.contains(&ack.nzo_id) {
            verdict
                .failures
                .push(format!("acknowledged {} is not a row", ack.nzo_id));
        }
        match std::fs::read(dir.join("nzb").join(format!("{}.nzb", ack.content))) {
            Err(error) => verdict.failures.push(format!(
                "acknowledged {} has no NZB file: {error}",
                ack.nzo_id
            )),
            Ok(bytes) if JobId::from_nzb_bytes(&bytes).to_string() != ack.content => verdict
                .failures
                .push(format!("the NZB file of {} is not its content", ack.nzo_id)),
            Ok(_) => {}
        }
    }
    let acked: HashSet<&str> = acks.iter().map(|ack| ack.nzo_id.as_str()).collect();
    verdict.committed_but_unacknowledged = rows
        .iter()
        .filter(|id| !acked.contains(id.as_str()))
        .count();
    let published = std::fs::read_dir(dir.join("nzb"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|x| x == "nzb"))
                .count()
        })
        .unwrap_or(0);
    verdict.files_without_a_row = published.saturating_sub(rows.len());
    verdict
}

struct Run {
    clients: u64,
    think_ms: (u64, u64),
    kill_ms: (u64, u64),
    /// Children are killed until this many adds were acknowledged...
    adds: usize,
    /// ...and at least this many were killed, however fast the machine is.
    kills: usize,
    /// A run that needs more children than this is not making progress.
    most_children: usize,
    seed: u64,
}

/// Kills children and checks the data directory after each kill. Returns the number of kills.
fn kill_until_acknowledged(name: &str, run: &Run) -> usize {
    let dir = TempDir::new(name);
    let scratch = TempDir::new(&format!("{name}-image"));
    let mut rng = Rng::new(run.seed);
    let mut kills = 0;
    let mut unacknowledged = 0;
    let mut orphans = 0;
    let mut generation = 0;
    while read_acks(dir.path()).len() < run.adds || kills < run.kills {
        generation += 1;
        assert!(
            generation <= run.most_children,
            "{} of {} adds acknowledged after {} children",
            read_acks(dir.path()).len(),
            run.adds,
            run.most_children
        );
        let mut child = spawn_until_ready(
            rerun_as_child(ENTRY)
                .env(DIR, dir.path())
                .env(GENERATION, generation.to_string())
                .env(CLIENTS, run.clients.to_string())
                .env(THINK_MS, format!("{}:{}", run.think_ms.0, run.think_ms.1))
                .env(ADDS, "0"),
        );
        std::thread::sleep(Duration::from_millis(
            rng.between(run.kill_ms.0, run.kill_ms.1),
        ));
        if let Some(status) = child.try_wait().unwrap() {
            panic!("generation {generation} stopped by itself: {status}");
        }
        child.kill().unwrap();
        child.wait().unwrap();
        kills += 1;

        let verdict = verify(dir.path(), &scratch.path().join("image"));
        assert!(
            verdict.failures.is_empty(),
            "after kill {kills} (generation {generation}): {:#?}",
            verdict.failures
        );
        unacknowledged = unacknowledged.max(verdict.committed_but_unacknowledged);
        orphans = orphans.max(verdict.files_without_a_row);
    }
    eprintln!(
        "{name}: {} adds acknowledged over {kills} kills; most rows committed with no \
         acknowledgement {unacknowledged}, most files with no row {orphans}",
        read_acks(dir.path()).len()
    );

    let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
    let rows = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let rows = store.queue(0, 100_000).await.unwrap();
            store.shutdown().await.unwrap();
            rows
        });
    let acked: HashSet<String> = read_acks(dir.path())
        .into_iter()
        .map(|ack| ack.nzo_id)
        .collect();
    let stored: HashSet<String> = rows.iter().map(|job| job.nzo_id.to_string()).collect();
    assert!(
        acked.is_subset(&stored),
        "a clean open after the last kill has every acknowledged job"
    );
    assert!(
        std::fs::read_dir(dir.path().join("nzb/tmp"))
            .unwrap()
            .next()
            .is_none(),
        "the open after the last kill swept nzb/tmp"
    );
    kills
}

#[test]
fn killed_children_lose_no_acknowledged_add() {
    let kills = kill_until_acknowledged(
        "crash-kills",
        &Run {
            clients: 2,
            think_ms: (2, 8),
            kill_ms: (15, 150),
            adds: 200,
            kills: 20,
            most_children: 1_000,
            seed: 11,
        },
    );
    assert!(kills >= 20, "the run killed {kills} children");
}

#[test]
fn many_clients_sharing_transactions_lose_no_acknowledged_add_either() {
    let kills = kill_until_acknowledged(
        "crash-kills-concurrent",
        &Run {
            clients: 16,
            think_ms: (0, 1),
            kill_ms: (10, 80),
            adds: 400,
            kills: 12,
            most_children: 1_000,
            seed: 13,
        },
    );
    assert!(kills >= 12, "the run killed {kills} children");
}

/// Runs a child that adds `adds` NZBs from 8 tasks under `strace -f -y` and returns the trace.
/// `None`, with the reason printed, where `strace` is missing or may not trace here.
fn trace_adds(dir: &Path, adds: u64) -> Option<String> {
    if Command::new("strace").arg("--version").output().is_err() {
        eprintln!("skipped: strace is not installed");
        return None;
    }
    let trace = dir.join("strace.txt");
    let data = dir.join("data");
    let invocation = child_invocation(ENTRY);
    let output = Command::new("strace")
        .args([
            "-f",
            "-y",
            "-e",
            "trace=fsync,fdatasync,rename,renameat,renameat2,pwrite64,openat",
        ])
        .arg("-o")
        .arg(&trace)
        .args(&invocation)
        .env(DIR, &data)
        .env(GENERATION, "1")
        .env(CLIENTS, "8")
        .env(THINK_MS, "0:3")
        .env(ADDS, adds.to_string())
        .env(MARKER, "1")
        .stdout(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        assert!(
            stderr.contains("ptrace"),
            "the traced child failed: {} {stderr}",
            output.status
        );
        eprintln!("skipped: strace may not trace here: {stderr}");
        return None;
    }
    Some(std::fs::read_to_string(trace).unwrap())
}

#[test]
fn an_add_is_acknowledged_only_after_its_syncs() {
    let dir = TempDir::new("crash-strace");
    let Some(text) = trace_adds(dir.path(), 40) else {
        return;
    };
    let events = strace::parse(&text);
    let report = strace::check(&events);
    assert_eq!(
        report.acknowledged, 40,
        "every add left its marker in the trace"
    );
    assert!(report.broken.is_empty(), "{:#?}", report.broken);
    eprintln!(
        "strace: 40 acknowledged adds in {} transactions, order kept",
        report.batches
    );

    // The check can fail on this very trace: take each of the three syncs out in turn.
    for (what, drops) in [
        ("the staged file's sync", "/nzb/tmp/"),
        ("nzb/'s sync", "/nzb"),
        ("the WAL's sync", "-wal"),
    ] {
        let without: Vec<_> = events
            .iter()
            .filter(|e| {
                let sync = matches!(e.call.as_str(), "fsync" | "fdatasync");
                let path = e.args.split(['<', '>']).nth(1).unwrap_or_default();
                let hit = if drops == "/nzb/tmp/" {
                    path.contains(drops)
                } else {
                    path.ends_with(drops)
                };
                !(sync && hit)
            })
            .cloned()
            .collect();
        let broken = strace::check(&without);
        assert_eq!(
            broken.broken.len(),
            40,
            "without {what}, every acknowledgement should be broken: {:#?}",
            broken.broken.first()
        );
    }
}
