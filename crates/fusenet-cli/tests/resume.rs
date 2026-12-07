//! Stopping the real binary, by Ctrl-C and by `kill -9`, and running the same command again:
//! DoD item 7 and the promise that a kill never corrupts what a rerun produces.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use crate::support;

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
    // The server holds the last article, so the job is still downloading when the Ctrl-C comes.
    let held = holding(&slow(1_000_000), [last_article(&source, 1)]);
    let rig = Rig::start(source, held, false).await;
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
/// requests than it had and `ready` holds of the job's work directory, unless it ends first.
async fn run_until_killed(
    rig: &Rig,
    args: &[String],
    bodies: u64,
    ready: impl Fn(&std::path::Path) -> bool,
) -> Ended {
    let target = rig.server.stats().total_bodies() + bodies;
    let mut child = Command::new(fusenet_binary())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Ended::Exited(status.code());
        }
        if rig.server.stats().total_bodies() >= target
            && the_work_dir(&rig.scratch).is_some_and(|work| ready(&work))
        {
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

/// Kills the binary three times, at random points, with the post and the pace the caller
/// chooses, tears the journal's tail between some runs, and then lets a run finish. The output
/// must be the source byte for byte, and the articles fetched twice must fit in what the
/// journal's flush window and the connections in flight can lose. The server holds the post's
/// last article through the kills, so no killed run can finish first, and the first kill waits
/// for a record in the journal.
async fn kill_nine_loop(files: &[(&str, usize)], pace: u64, thresholds: (u64, u64)) {
    let seed = seed();
    println!("kill -9 seed {seed} (repeat with FUSENET_KILL_SEED={seed})");
    let mut random = Seeded(seed);
    let source = files_source(files, PART);
    let held = holding(&slow(pace), [last_article(&source, files.len() - 1)]);
    let rig = Rig::start(source, held, false).await;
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
        let ready = |work: &std::path::Path| round > 0 || recorded_segments(work) > 0;
        match run_until_killed(&rig, &args, bodies, ready).await {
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
    rig.server.set_faults(slow(pace));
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
        // The server holds the last article, so the run is killed before it can finish, once
        // the journal has written its first 256 records.
        let held = holding(&slow(500_000), [last_article(&source, 0)]);
        let rig = Rig::start(source, held, false).await;
        let config = rig.config(&Setup {
            connections: CONNECTIONS,
            ..rig.setup()
        });
        let args = rig.download_args(&config, &["--download-only"]);
        let written = |work: &std::path::Path| recorded_segments(work) >= 256;
        assert!(
            matches!(
                run_until_killed(&rig, &args, 330, written).await,
                Ended::Killed
            ),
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
        rig.server.set_faults(slow(500_000));
        let run = run_binary(args, Vec::new()).await;
        assert_eq!(run.code(), 0, "{how}: {}", run.stderr());
        assert_identical(&rig);
    }
}

/// Runs `fusenet download --json <flags>`, sends Ctrl-C at the first event `stop_at` matches,
/// gives the server `faults`, and runs the same command again. Returns the second run.
async fn interrupted_then_rerun(
    rig: &Rig,
    flags: &[&str],
    faults: Faults,
    stop_at: impl Fn(&Json) -> bool + Send + 'static,
) -> Run {
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, flags);
    let first = tokio::task::spawn_blocking({
        let args = args.clone();
        move || {
            follow(args, |event| {
                if stop_at(event) {
                    Signal::Interrupt
                } else {
                    Signal::Continue
                }
            })
        }
    })
    .await
    .unwrap();
    assert_eq!(first.code, Some(130), "{:?}", first.events);
    rig.server.set_faults(faults);
    run_binary(args, Vec::new()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn segments_a_subject_total_promises_past_a_file_s_end_are_dropped_once_across_a_resume() {
    let source = files_source(&[("a.bin", 500_000), ("b.bin", 3_000_000)], 50_000);
    // The server holds the last article, so the job is still downloading when the Ctrl-C comes.
    let held = holding(&slow(1_000_000), [last_article(&source, 1)]);
    let rig = Rig::start(source, held, false).await;
    let nzb = std::fs::read_to_string(rig.scratch.nzb()).unwrap();
    std::fs::write(rig.scratch.nzb(), with_subject_totals_raised(&nzb, 3)).unwrap();
    let second = interrupted_then_rerun(&rig, &["--download-only"], Faults::default(), |event| {
        event.event() == "progress" && event.get("bytes_done").uint() >= 1_500_000
    })
    .await;
    assert_eq!(second.code(), 0, "{}", second.stdout());
    assert_identical(&rig);
    let events = second.events();
    let resumed = resumed_segments(&events).expect("the second run says it resumed");
    assert!(
        resumed >= 10,
        "a.bin was whole when the first run stopped: {resumed} segments kept"
    );
    for progress in events.iter().filter(|event| event.event() == "progress") {
        let (total, missing) = (
            progress.get("segments_total").uint(),
            progress.get("segments_missing").uint(),
        );
        assert!(
            (70..=76).contains(&total) && total - missing == 70,
            "the 6 segments the subjects promise past the files' ends leave the count as each \
             end is seen, and only once: {progress:?}"
        );
    }
    let done = second.last_event();
    assert_eq!(done.event(), "completed");
    assert_eq!(done.get("exit_code").uint(), 0);
    assert_eq!(done.get("unlisted_segments").uint(), 0);
    assert!(done.get("missing").arr().is_empty());
    assert_eq!(done.get("resumed_segments").uint(), resumed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovery_volume_fetched_in_a_lost_index_s_place_is_fetched_with_the_post_on_the_rerun() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let mut missing = ids_of_named(&source, "post.par2");
    missing.push(id_of(&source, "alpha.bin", 3));
    let lost = Faults {
        missing: missing.into_iter().collect(),
        ..Faults::default()
    };
    // The first run fetches post.vol00+1.par2 in the lost index's place once it has verified, and
    // the server holds it, so the job is still fetching it when the Ctrl-C comes.
    let held = holding(&lost, ids_of_named(&source, "post.vol00+1.par2"));
    let rig = Rig::start(source.clone(), held, false).await;
    let second = interrupted_then_rerun(&rig, &[], lost, |event| {
        event.event() == "state"
            && event.get("from").str() == "verifying"
            && event.get("to").str() == "downloading"
    })
    .await;
    assert_eq!(second.code(), 0, "{}", second.stdout());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let transitions: Vec<String> = second
        .events()
        .iter()
        .filter(|event| event.event() == "state")
        .map(|event| format!("{}>{}", event.get("from").str(), event.get("to").str()))
        .collect();
    assert_eq!(
        transitions,
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>downloading",
            "downloading>verifying",
            "verifying>repairing",
            "repairing>completed"
        ],
        "the rerun fetches the stand-in with the post, and goes back only for the block repair needs"
    );
    let done = second.last_event();
    assert_eq!(done.get("repair").get("slices_rebuilt").uint(), 2);
    let skipped: Vec<&str> = done
        .get("skipped")
        .arr()
        .iter()
        .map(|file| file.get("name").str())
        .collect();
    assert_eq!(skipped, ["post.vol03+4.par2", "post.vol07+8.par2"]);
}
