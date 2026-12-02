//! Stopping the real binary, by Ctrl-C and by `kill -9`, and running the same command again:
//! DoD item 7 and the promise that a kill never corrupts what a rerun produces.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

mod support;

use std::collections::HashSet;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fusenet_testserver::{Faults, Stats};
use support::json::Json;
use support::*;

const PART: usize = 10_000;
const CONNECTIONS: u16 = 4;

fn slow(bytes_per_second: u64) -> Faults {
    Faults {
        slow_bytes_per_sec: Some(bytes_per_second),
        ..Faults::default()
    }
}

fn ids_fetched_since(rig: &Rig, before: &Stats) -> HashSet<String> {
    rig.server
        .stats()
        .bodies
        .iter()
        .filter(|(id, count)| **count > before.body_count(id))
        .map(|(id, _)| id.clone())
        .collect()
}

fn assert_identical(rig: &Rig) {
    for file in 0..rig.source.file_count() {
        let name = rig.source.file_name(file).unwrap();
        assert_eq!(sha256_file(&rig.output(name)), rig.expected(file), "{name}");
    }
}

fn resumed_segments(events: &[Json]) -> Option<u64> {
    events
        .iter()
        .find(|event| event.event() == "resumed")
        .map(|event| event.get("segments").uint())
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_in_the_middle_and_the_same_command_again_finish_without_refetching() {
    let source = files_source(&[("a.bin", 3_000_000), ("b.bin", 1_000_000)], 50_000);
    let rig = Rig::start(source, slow(1_000_000), false).await;
    let total = 80u64;
    let config = rig.config(&Setup {
        connections: CONNECTIONS,
        ..rig.setup()
    });
    let args = rig.download_args(&config, &["--download-only"]);
    let first = tokio::task::spawn_blocking({
        let args = args.clone();
        move || {
            follow(args, |event| {
                if event.event() == "progress" && event.get("bytes_done").uint() >= 1_200_000 {
                    Signal::Interrupt
                } else {
                    Signal::Continue
                }
            })
        }
    })
    .await
    .unwrap();
    assert_eq!(first.code, Some(130));
    let failure = &first.events.last().unwrap().1;
    assert_eq!(failure.get("error").str(), "interrupted");
    assert!(
        failure
            .get("message")
            .str()
            .contains("running it again resumes it")
    );
    let after_first = rig.server.stats();
    let first_run: HashSet<String> = after_first.bodies.keys().cloned().collect();
    assert!(!rig.scratch.out().join("post").exists());

    rig.server.set_faults(Faults::default());
    let second = run_binary(args, Vec::new()).await;
    assert_eq!(second.code(), 0, "{}", second.stderr());
    assert_identical(&rig);
    let events = second.events();
    let resumed = resumed_segments(&events).expect("the second run says it resumed");
    assert!(resumed >= 20, "{resumed} segments were kept");
    assert_eq!(
        events
            .iter()
            .find(|event| event.event() == "completed")
            .unwrap()
            .get("resumed_segments")
            .uint(),
        resumed
    );
    let second_run = ids_fetched_since(&rig, &after_first);
    assert_eq!(
        second_run.len() as u64 + resumed,
        total,
        "every segment is kept or fetched, and none is both"
    );
    let both = first_run.intersection(&second_run).count();
    assert!(
        both <= usize::from(CONNECTIONS),
        "{both} segments were fetched in both runs; only those in flight at the Ctrl-C may be"
    );
}

/// How a run of the binary ended.
enum Ended {
    /// SIGKILL, sent once the server had seen enough requests.
    Killed,
    /// It ended by itself, with this exit code.
    Exited(Option<i32>),
}

/// Starts the binary and kills it with SIGKILL once the server has seen `bodies` more `BODY`
/// requests than it had, unless it ends first.
async fn run_until_killed(rig: &Rig, args: &[String], bodies: u64) -> Ended {
    let target = rig.server.stats().total_bodies() + bodies;
    let mut child = Command::new(fusenet_binary())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Ended::Exited(status.code());
        }
        if rig.server.stats().total_bodies() >= target {
            child.kill().unwrap();
            child.wait().unwrap();
            return Ended::Killed;
        }
        assert!(
            Instant::now() < deadline,
            "the binary neither ended nor reached {target} requests"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn seed() -> u64 {
    std::env::var("FUSENET_KILL_SEED")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(20_261_201)
}

/// How many segments the journal in `work` has recorded.
fn recorded_segments(work: &std::path::Path) -> usize {
    let Ok(journal) = std::fs::read(work.join("journal")) else {
        return 0;
    };
    let mut at = 0;
    let mut done = 0;
    while at + 9 <= journal.len() {
        let length = u32::from_le_bytes(journal[at..at + 4].try_into().unwrap()) as usize;
        if journal[at + 8] == 2 {
            done += 1;
        }
        at += 8 + length;
    }
    done
}

/// Kills the binary three times, at random points, with the post and the pace the caller
/// chooses, tears the journal's tail between some runs, and then lets a run finish. The output
/// must be the source byte for byte, and the articles fetched twice must fit in what the
/// journal's flush window and the connections in flight can lose.
async fn kill_nine_loop(files: &[(&str, usize)], pace: u64, thresholds: (u64, u64)) {
    let seed = seed();
    println!("kill -9 seed {seed} (repeat with FUSENET_KILL_SEED={seed})");
    let mut random = Seeded(seed);
    let rig = Rig::start(files_source(files, PART), slow(pace), false).await;
    let total: u64 = files.iter().map(|(_, len)| (len / PART) as u64).sum();
    let config = rig.config(&Setup {
        connections: CONNECTIONS,
        ..rig.setup()
    });
    let args = rig.download_args(&config, &["--download-only"]);
    let (mut kills, mut kept) = (0u64, 0usize);
    for round in 0..3 {
        let bodies = random.between(thresholds.0, thresholds.1);
        if round > 0
            && let Some(work) = the_work_dir(&rig.scratch)
        {
            tear_the_journal(&work, round, &mut random);
        }
        match run_until_killed(&rig, &args, bodies).await {
            Ended::Killed => {
                kills += 1;
                if let Some(work) = the_work_dir(&rig.scratch) {
                    kept = kept.max(recorded_segments(&work));
                }
            }
            Ended::Exited(code) => {
                panic!("the run ended by itself with {code:?} before {bodies} requests")
            }
        }
    }
    let last = run_binary(args, Vec::new()).await;
    assert_eq!(last.code(), 0, "{}", last.stderr());
    assert_identical(&rig);
    let fetched = rig.server.stats().total_bodies();
    let wasted = fetched - total;
    let allowance = kills * (256 + u64::from(CONNECTIONS) * 4) + 8;
    println!(
        "{kills} kills, {kept} records in the journal after the best one; {fetched} requests for {total} segments, {wasted} fetched again (allowed {allowance})"
    );
    assert!(kept > 0, "no kill left a single record in the journal");
    assert!(
        wasted <= allowance,
        "{wasted} articles were fetched again; {kills} kills may cost 256 records and the ones in flight each"
    );
    assert_eq!(
        std::fs::read_dir(rig.scratch.work()).unwrap().count(),
        0,
        "a finished job removes its work directory"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_nine_after_a_second_never_corrupts_the_download_that_resumes() {
    // About one second of fetching at 1 MB/s is 100 articles, so the journal's timer has
    // written, and its count of 256 has not been reached.
    kill_nine_loop(
        &[
            ("a.bin", 2_000_000),
            ("b.bin", 1_300_000),
            ("c.nfo", 700_000),
        ],
        250_000,
        (110, 126),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_nine_after_many_articles_never_corrupts_the_download_that_resumes() {
    // The journal writes at 256 records, which a run at 4 MB/s reaches in under a second.
    kill_nine_loop(
        &[
            ("a.bin", 6_000_000),
            ("b.bin", 4_000_000),
            ("c.nfo", 2_000_000),
        ],
        1_000_000,
        (270, 300),
    )
    .await;
}

/// What a half-written record or a flipped bit in the journal's tail looks like to the next run.
fn tear_the_journal(work: &std::path::Path, round: u64, random: &mut Seeded) {
    let path = work.join("journal");
    let Ok(mut journal) = std::fs::read(&path) else {
        return;
    };
    if journal.len() < 100 {
        return;
    }
    if round.is_multiple_of(2) {
        let cut = journal.len() - 1 - (random.between(0, 30) as usize);
        journal.truncate(cut);
    } else {
        let last = journal.len() - 1 - (random.between(0, 20) as usize);
        journal[last] ^= 0x5a;
    }
    std::fs::write(&path, journal).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_journal_cut_in_a_record_or_with_a_flipped_bit_is_discarded_and_the_job_completes() {
    for how in ["cut", "flipped"] {
        let source = files_source(&[("a.bin", 4_000_000)], PART);
        let rig = Rig::start(source, slow(500_000), false).await;
        let config = rig.config(&Setup {
            connections: CONNECTIONS,
            ..rig.setup()
        });
        let args = rig.download_args(&config, &["--download-only"]);
        assert!(
            matches!(run_until_killed(&rig, &args, 330).await, Ended::Killed),
            "{how}: it finished first"
        );
        let work = the_work_dir(&rig.scratch).expect("a work directory");
        let path = work.join("journal");
        let mut journal = std::fs::read(&path).unwrap();
        let whole = journal.len();
        assert!(whole > 4000, "{how}: the journal holds only {whole} bytes");
        match how {
            "cut" => journal.truncate(whole - 11),
            _ => journal[whole - 3] ^= 0xff,
        }
        std::fs::write(&path, &journal).unwrap();
        let run = run_binary(args, Vec::new()).await;
        assert_eq!(run.code(), 0, "{how}: {}", run.stderr());
        assert_identical(&rig);
    }
}
