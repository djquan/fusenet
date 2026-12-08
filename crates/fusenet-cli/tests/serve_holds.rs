//! Outages, a full disk and a power loss through the running binary: HP20's two outage shapes (a
//! server that refuses the login, one that logs in and drops every body, and one that closes
//! every session), HP17's disk hold and its release, and HP2's power-loss rule. The library-level
//! versions are `fusenet-server/tests/dispatch_holds.rs` and `dispatch_restart.rs`; these go
//! through the router, the SABnzbd API and a real process that is killed and started again.
//!
//! They need the binary built with `--features crash-points`, for the fake boot id and the quick
//! clocks (`FUSENET_BOOT_ID`, `FUSENET_TEST_TUNING=quick`): a probe of the held servers comes a
//! second after the hold, not 30 s. Without the feature this file is empty.
//!
//! Run with `cargo test -p fusenet-cli --features crash-points --test cli serve_holds::`.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fusenet_testserver::{DiskFiller, Faults};
use rusqlite::Connection;
use support::sab::nzb as bogus_nzb;
use support::stack::{Make, Stack};
use support::tree_hashes;

const FILES: [(&str, usize); 3] = [("a.bin", 200_000), ("b.bin", 200_000), ("c.bin", 200_000)];

fn quick() -> Vec<(String, String)> {
    vec![("FUSENET_TEST_TUNING".into(), "quick".into())]
}

fn make(faults: Faults) -> Make {
    Make {
        files: FILES.to_vec(),
        part_size: 50_000,
        faults,
        env: quick(),
        ..Make::default()
    }
}

fn all_ids(stack: &Stack) -> Vec<String> {
    (0..stack.source.file_count())
        .flat_map(|file| (1..=stack.source.part_count(file).unwrap()).map(move |part| (file, part)))
        .map(|(file, part)| stack.source.message_id(file, part))
        .collect()
}

fn delivered(stack: &Stack, name: &str, file: usize) {
    let bytes = std::fs::read(stack.folder(name).join(FILES[file].0)).unwrap();
    let hash: [u8; 32] = sha2::Sha256::digest(&bytes).into();
    assert_eq!(hash, stack.source.expected_sha256(file).unwrap(), "{name}");
}

use sha2::Digest;

/// Three jobs queued behind a fault that stops the servers: all stay in the queue under their ids
/// and say why, nothing reaches history, the servers are probed again, and when the fault clears
/// all three complete. A first job whose download ends with its articles lost, and whose
/// post-processing then fails for the servers, has left its download first: the engine may have
/// the second job by then (M13), which is held in turn. Nothing is submitted behind a held job.
async fn the_queue_survives(name: &str, faults: impl FnOnce(&Stack) -> Faults) {
    let stack = Stack::start(name, make(Faults::default())).await;
    stack.news.set_faults(faults(&stack));
    let names = ["Held.One", "Held.Two", "Held.Three"];
    let mut ids = Vec::new();
    for (file, name) in names.iter().enumerate() {
        ids.push(stack.add_nzb(name, &stack.nzb_of(file), "").await);
    }
    let first = stack
        .until(&ids[0], "held", |list, slot| {
            list == "queue" && Stack::labels(slot).iter().any(|l| l.starts_with("HELD:"))
        })
        .await;
    assert_eq!(first.get("status").str(), "Queued", "{first:?}");
    assert!(
        Stack::labels(&first)
            .iter()
            .any(|label| label == "HELD: no news server delivers articles"),
        "{first:?}"
    );
    for id in &ids[1..] {
        let (list, _) = stack.find(id).await.unwrap();
        assert_eq!(list, "queue");
    }
    let (_, third) = stack.find(&ids[2]).await.unwrap();
    assert_eq!(
        third.get("status").str(),
        "Queued",
        "nothing is submitted behind a held job"
    );
    let queue = stack.call("mode=queue").await;
    assert!(
        !queue.get("queue").get("paused").bool(),
        "a held queue is not the user's pause, so no app marks its jobs paused"
    );
    let attempts = stack.news.stats().connections_opened;
    support::eventually("a probe of the held servers", || {
        stack.news.stats().connections_opened > attempts
    })
    .await;
    let history = stack.call("mode=history&limit=0").await;
    assert!(
        history.get("history").get("slots").arr().is_empty(),
        "a held queue writes no failed row: {history:?}"
    );
    assert!(
        stack.warnings().iter().any(|(kind, _)| kind == "servers"),
        "System says the servers are down: {:?}",
        stack.warnings()
    );

    stack.news.set_faults(Faults::default());
    for (file, (id, name)) in ids.iter().zip(names).enumerate() {
        let slot = stack.completed(id).await;
        assert_eq!(
            slot.get("nzo_id").str(),
            id.as_str(),
            "the same id throughout"
        );
        delivered(&stack, name, file);
    }
    let log = stack.serve.log();
    let first: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(&format!("job={}", ids[0])))
        .collect();
    let position = |event: &str| {
        first
            .iter()
            .position(|line| line.contains(event))
            .unwrap_or_else(|| panic!("no {event:?} in {first:#?}"))
    };
    assert!(
        position("job held") < position("job released"),
        "held, then released: {first:#?}"
    );
    assert!(
        first[position("job held")].contains("cause=servers"),
        "{first:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_logins_hold_every_queued_job_and_the_probe_releases_them_when_the_fault_clears() {
    the_queue_survives("hold-auth", |_| Faults {
        auth_fail: true,
        ..Faults::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_logs_in_and_drops_every_body_holds_every_queued_job_until_it_delivers() {
    the_queue_survives("hold-bodies", |stack| Faults {
        disconnect_mid_body: all_ids(stack).into_iter().collect(),
        ..Faults::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_closes_every_session_holds_the_queue_and_the_jobs_complete_when_it_answers()
{
    the_queue_survives("hold-sessions", |_| Faults {
        close_new_sessions: true,
        ..Faults::default()
    })
    .await;
}

/// An NZB that lists `bytes` in articles that no server has.
fn listing(bytes: u64, domain: &str) -> Vec<u8> {
    let largest = fusenet::nzb::MAX_SEGMENT_BYTES;
    let mut nzb = String::from(
        "<?xml version=\"1.0\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n\
         <file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">\n\
         <groups><group>alt.binaries.test</group></groups>\n<segments>\n",
    );
    let (mut left, mut number) = (bytes, 1);
    while left > 0 {
        let size = left.min(largest);
        nzb.push_str(&format!(
            "<segment bytes=\"{size}\" number=\"{number}\">{number}@{domain}</segment>\n"
        ));
        left -= size;
        number += 1;
    }
    nzb.push_str("</segments>\n</file>\n</nzb>\n");
    nzb.into_bytes()
}

/// The filesystem the disk test fills: the memory disk when there is one, so that the space it
/// takes costs a disk nothing. Every filler on the machine takes its lock here.
fn shared_disk() -> PathBuf {
    let shm = std::path::Path::new("/dev/shm");
    if shm.is_dir() {
        shm.to_owned()
    } else {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
    }
}

/// A directory of the test's own on the shared disk.
fn scratch_disk(name: &str) -> PathBuf {
    let dir = shared_disk().join(format!("fusenet-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_the_disk_cannot_hold_is_held_while_a_job_that_fits_runs_and_goes_on_when_room_returns()
 {
    let root = scratch_disk("disk-hold");
    let _cleanup = Cleanup(root.clone());
    let stack = Stack::start(
        "hold-disk",
        Make {
            files: vec![("small.bin", 40_000)],
            part_size: 20_000,
            env: quick(),
            root: Some(root.clone()),
            ..Make::default()
        },
    )
    .await;
    let filler = {
        let (shared, root) = (shared_disk(), root.clone());
        tokio::task::spawn_blocking(move || DiskFiller::fill(&shared, &root))
            .await
            .unwrap()
            .unwrap()
    };
    let claim = filler.claim();
    let big = stack
        .add_nzb("Too.Big", &listing(claim, "disk.test"), "")
        .await;
    let small = stack.add_nzb("Small.One", &stack.nzb_of(0), "").await;
    let held = stack
        .until(&big, "held", |list, slot| {
            list == "queue"
                && Stack::labels(slot)
                    .iter()
                    .any(|label| label == "HELD: not enough free disk space")
        })
        .await;
    assert_eq!(held.get("status").str(), "Queued", "{held:?}");
    let bodies = |stack: &Stack| {
        stack
            .news
            .stats()
            .bodies
            .keys()
            .filter(|id| id.ends_with("@disk.test"))
            .count()
    };
    assert_eq!(bodies(&stack), 0, "a refused job fetches nothing");
    stack.completed(&small).await;
    let (list, slot) = stack.find(&big).await.unwrap();
    assert_eq!(list, "queue");
    assert!(
        Stack::labels(&slot)
            .iter()
            .any(|label| label == "HELD: not enough free disk space"),
        "it stays held while the disk is short: {slot:?}"
    );
    assert!(
        stack.warnings().iter().any(|(kind, _)| kind == "disk"),
        "{:?}",
        stack.warnings()
    );
    filler.release().unwrap();
    let started = Instant::now();
    while bodies(&stack) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the job was never submitted again"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // None of its articles exists, so by now it may have failed and be in history, which has no
    // labels: that is a job that is not held, and the same one.
    let (list, slot) = stack.find(&big).await.unwrap();
    assert!(
        list == "history" || !Stack::labels(&slot).iter().any(|l| l.starts_with("HELD:")),
        "{slot:?}"
    );
    assert_eq!(slot.get("nzo_id").str(), big, "under the same id");
}

fn untrusted(stack: &Stack, id: &str) -> bool {
    let conn = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    conn.query_row(
        "SELECT journal_untrusted FROM job WHERE nzo_id = ?1",
        [id],
        |row| row.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

/// The requests the server has seen for the articles of file `file`.
fn asked(stack: &Stack, file: usize) -> u64 {
    let prefix = format!("{file}.");
    stack
        .news
        .stats()
        .bodies
        .iter()
        .filter(|(id, _)| id.starts_with(&prefix))
        .map(|(_, count)| count)
        .sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_power_loss_a_job_is_fetched_again_from_its_first_article_and_a_failed_job_keeps_its_files()
 {
    let mut stack = Stack::start(
        "power-loss",
        Make {
            files: vec![("big.bin", 400_000), ("paused.bin", 200_000)],
            part_size: 10_000,
            // The default tuning: the quick one would give up on a held article after 400 ms.
            env: vec![("FUSENET_BOOT_ID".into(), "boot-1".into())],
            ..Make::default()
        },
    )
    .await;
    let articles = 40;
    // The news server holds the last article of each file, so neither job can finish before the
    // test pauses one of them and kills `fusenet serve` under the other.
    stack.news.set_faults(Faults {
        hold: [(0, 40), (1, 20)]
            .map(|(file, part)| stack.source.message_id(file, part))
            .into(),
        ..Faults::default()
    });

    // A job that failed with its files in the engine's work directory: no server has its
    // articles. A retry could resume from them, so a power loss must mark its journal.
    let failed = stack
        .add_nzb("Gone.Articles", &bogus_nzb("gone", None), "")
        .await;
    let slot = stack.failed(&failed).await;
    let work = PathBuf::from(slot.get("storage").str());
    assert!(work.starts_with(&stack.work), "{work:?}");
    assert!(!untrusted(&stack, &failed));

    // A job its user paused after it fetched part of its articles: suspended, waiting, with its
    // journal and its files in a work directory of its own (V8).
    let paused_nzb = stack.nzb_of(1);
    let paused = stack.add_nzb("Power.Loss.Paused", &paused_nzb, "").await;
    stack
        .until(&paused, "downloading", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.7 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    stack
        .call(&format!("mode=queue&name=pause&value={paused}"))
        .await;
    stack
        .until(&paused, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    let paused_work = stack
        .work
        .join(fusenet::JobId::from_nzb_bytes(&paused_nzb).to_string());
    assert!(
        paused_work.is_dir(),
        "the suspend kept the files of {paused}: {:?}",
        std::fs::read_dir(&stack.work)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>()
    );
    let paused_before = asked(&stack, 1);
    assert!(paused_before > 0, "{paused_before}");

    let id = stack.add_nzb("Power.Loss.Job", &stack.nzb_of(0), "").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.7 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    // Long enough for the journal's flush window, so that a resume would keep what was fetched.
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    let before = stack.news.stats().total_bodies();
    assert!(before > 5, "{before}");
    stack.serve.kill().await;

    stack.news.set_faults(Faults::default());
    stack.serve.set_env("FUSENET_BOOT_ID", "boot-2");
    stack.serve.restart().await;
    assert!(
        stack
            .serve
            .stderr_text()
            .contains("the machine rebooted after the last run stopped without finishing"),
        "{}",
        stack.serve.stderr_text()
    );
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("nzo_id").str(), id.as_str());
    let after = stack.news.stats().total_bodies();
    assert!(
        after - before >= articles,
        "every article was fetched again, those the first run had made included: \
         {before} before the kill, {after} after the end, {articles} articles"
    );
    let folder = stack.folder("Power.Loss.Job");
    let hashes = tree_hashes(&folder);
    let expected = sha2::Sha256::digest(
        stack
            .source
            .read(0, 0..400_000)
            .expect("the source has the file"),
    );
    assert_eq!(
        hashes.get("big.bin").map(String::as_str),
        Some(support::hex(&expected).as_str())
    );

    assert!(work.exists(), "a failed job keeps its files");
    assert!(untrusted(&stack, &failed), "and its journal is not trusted");
    let (list, slot) = stack.find(&failed).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("history", "Failed"));

    let (list, slot) = stack.find(&paused).await.unwrap();
    assert_eq!(
        (list, slot.get("status").str()),
        ("queue", "Paused"),
        "the user's pause outlives the restart"
    );
    assert!(
        !paused_work.exists(),
        "the files of a suspended job were discarded like any other unfinished job's"
    );
    assert_eq!(
        asked(&stack, 1),
        paused_before,
        "and nothing of it was fetched"
    );
    stack
        .call(&format!("mode=queue&name=resume&value={paused}"))
        .await;
    stack.completed(&paused).await;
    let again = asked(&stack, 1) - paused_before;
    assert!(
        again >= 20,
        "all 20 articles of the resumed job were fetched again: {again}"
    );
    let hashes = tree_hashes(&stack.folder("Power.Loss.Paused"));
    let expected = sha2::Sha256::digest(
        stack
            .source
            .read(1, 0..200_000)
            .expect("the source has the file"),
    );
    assert_eq!(
        hashes.get("paused.bin").map(String::as_str),
        Some(support::hex(&expected).as_str())
    );
}
