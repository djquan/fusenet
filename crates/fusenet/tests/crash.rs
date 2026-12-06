//! The `crash-points` feature through real processes: a process that reaches the point the
//! environment names aborts there, and the same job run again in the same directories completes.
//!
//! Run with `cargo test -p fusenet --features crash-points --test crash`. The tests that start
//! with `child_` are the other processes: each is `#[ignore]`d so a plain run leaves them alone,
//! and the tests that spawn them run them with `--ignored`.

#![cfg(feature = "crash-points")]
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use fusenet::{Engine, JobError, JobOptions, JobState, PostProcess};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};
use support::*;

const SIGABRT: i32 = 6;

/// The directory a child process puts its work directory and its output in.
const DIR: &str = "FUSENET_CRASH_DIR";

/// A RAR set with PAR2 data: the job has a verify and an unpack stage and publishes three files.
const CASE: &str = "dod4-stored-multivolume";

const CHILD_POST: &str = "child_runs_the_post_in_the_directory_it_is_given";
const CHILD_DROPPED: &str = "child_runs_a_post_whose_server_drops_every_body";

async fn serving(source: &ArticleSource, faults: Faults) -> TestServer {
    TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults,
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap()
}

fn root_given() -> PathBuf {
    std::env::var_os(DIR)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("{DIR} names the directory; the crash tests set it"))
}

/// Runs the post of [`CASE`] in `$DIR/work` and `$DIR/out`, and takes what the environment says
/// about crashing: this is the process the parent tests abort.
#[tokio::test]
#[ignore = "started by the tests of this file, as a process of its own, with FUSENET_CRASH_DIR set"]
async fn child_runs_the_post_in_the_directory_it_is_given() {
    let root = root_given();
    let source = fixture(CASE, &[]);
    let server = serving(&source, Faults::default()).await;
    let engine = Engine::new(engine_config(&server, false, root.join("work"), 4)).unwrap();
    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::Unpack,
        ..JobOptions::new(root.join("out"))
    };
    let handle = engine
        .submit(source.nzb("news.test").into_bytes(), options)
        .await
        .unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert_eq!(report.files.len(), 3);
    engine.acknowledge(report.id).await.unwrap();
}

/// A job whose server logs in and drops every body, with the engine's own timings: they take
/// hours to give up, unless the environment asks for the quick ones.
#[tokio::test]
#[ignore = "started by the tests of this file, as a process of its own, with FUSENET_TEST_TUNING=quick"]
async fn child_runs_a_post_whose_server_drops_every_body() {
    assert_eq!(
        std::env::var("FUSENET_TEST_TUNING").as_deref(),
        Ok("quick"),
        "without it this test waits for hours"
    );
    let source = files_source(&[("a.bin", 300_000)], 30_000);
    let every_id = (1..=source.part_count(0).unwrap())
        .map(|part| source.message_id(0, part))
        .collect();
    let server = serving(
        &source,
        Faults {
            disconnect_mid_body: every_id,
            ..Faults::default()
        },
    )
    .await;
    let root = root_given();
    let engine = Engine::new(engine_config(&server, false, root.join("work"), 2)).unwrap();
    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::Unpack,
        ..JobOptions::new(root.join("out"))
    };
    let handle = engine
        .submit(source.nzb("news.test").into_bytes(), options)
        .await
        .unwrap();
    let error = patiently(handle.wait()).await.unwrap_err();
    assert!(matches!(error, JobError::ServersFailed { .. }), "{error}");
}

/// Starts the test `test` of this file in a process of its own.
fn child(root: &Path, test: &str, environment: &[(&str, &str)]) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            test,
            "--nocapture",
            "--test-threads=1",
        ])
        .env(DIR, root)
        .env_remove("FUSENET_CRASH_AT")
        .env_remove("FUSENET_TEST_TUNING")
        .envs(environment.iter().copied())
        .output()
        .unwrap()
}

fn said(run: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    )
}

/// SHA-256 of every file under `dir` by its path from `dir`.
fn files_under(dir: &Path) -> BTreeMap<String, [u8; 32]> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_string_lossy();
                found.insert(name.into_owned(), sha256_file(&path));
            }
        }
    }
    found
}

/// What the post unpacks to, from the fixture's `expected.sha256`.
fn unpacked() -> BTreeMap<String, [u8; 32]> {
    let list = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(CASE)
        .join("expected.sha256");
    std::fs::read_to_string(list)
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, name) = line.split_once("  ").unwrap();
            let bytes: Vec<u8> = (0..hash.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hash[at..at + 2], 16).unwrap())
                .collect();
            (name.to_owned(), bytes.try_into().unwrap())
        })
        .collect()
}

fn entries_in(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, Iterator::count)
}

#[test]
fn a_process_that_dies_while_it_publishes_leaves_one_file_and_the_rerun_publishes_them_all() {
    let scratch = Scratch::new("crash-publish");
    let crashed = child(
        &scratch.root,
        CHILD_POST,
        &[("FUSENET_CRASH_AT", "mid_publish")],
    );
    assert_eq!(crashed.status.signal(), Some(SIGABRT), "{}", said(&crashed));
    let half = files_under(&scratch.root.join("out/job"));
    assert_eq!(half.len(), 1, "the point is after the first file is placed");
    assert!(unpacked().len() > 1);

    let rerun = child(&scratch.root, CHILD_POST, &[]);
    assert!(rerun.status.success(), "{}", said(&rerun));
    assert_eq!(files_under(&scratch.root.join("out/job")), unpacked());
    assert_eq!(entries_in(&scratch.work()), 0, "the work directory went");
}

#[test]
fn a_process_that_dies_between_repair_and_unpack_publishes_nothing_and_the_rerun_completes() {
    let scratch = Scratch::new("crash-post");
    let crashed = child(
        &scratch.root,
        CHILD_POST,
        &[("FUSENET_CRASH_AT", "mid_post")],
    );
    assert_eq!(crashed.status.signal(), Some(SIGABRT), "{}", said(&crashed));
    assert!(!scratch.out().join("job").exists());
    assert_eq!(entries_in(&scratch.work()), 1, "the job's directory stays");

    let rerun = child(&scratch.root, CHILD_POST, &[]);
    assert!(rerun.status.success(), "{}", said(&rerun));
    assert_eq!(files_under(&scratch.out().join("job")), unpacked());
    assert_eq!(entries_in(&scratch.work()), 0);
}

#[test]
fn a_point_the_environment_does_not_name_lets_the_job_through() {
    for named in ["mid_publis", "mid_publish ", "MID_PUBLISH", "", "nowhere"] {
        let scratch = Scratch::new("crash-elsewhere");
        let run = child(&scratch.root, CHILD_POST, &[("FUSENET_CRASH_AT", named)]);
        assert!(run.status.success(), "{named:?}: {}", said(&run));
        assert_eq!(files_under(&scratch.out().join("job")), unpacked());
    }
}

#[test]
fn the_quick_tuning_the_environment_asks_for_reaches_an_engine_that_was_given_the_defaults() {
    let scratch = Scratch::new("crash-quick");
    let started = Instant::now();
    let run = child(
        &scratch.root,
        CHILD_DROPPED,
        &[("FUSENET_TEST_TUNING", "quick")],
    );
    assert!(run.status.success(), "{}", said(&run));
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

/// A job a dead process left between repair and unpack has nothing left to fetch, so a restart
/// post-processes it at once, beside a job that downloads, instead of waiting for that job's
/// whole download: the restart order the server relies on with two active rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_with_nothing_left_to_fetch_post_processes_while_another_job_downloads() {
    let scratch = Scratch::new("crash-skip");
    let crashed = child(
        &scratch.root,
        CHILD_POST,
        &[("FUSENET_CRASH_AT", "mid_post")],
    );
    assert_eq!(crashed.status.signal(), Some(SIGABRT), "{}", said(&crashed));

    // The engine of the restart knows only the downloading job's server: the job the dead
    // process left asks no server for anything.
    let other = files_source(&[("other.bin", 12_000_000)], 100_000);
    let server = serving(
        &other,
        Faults {
            slow_bytes_per_sec: Some(600_000),
            ..Faults::default()
        },
    )
    .await;
    let engine = Engine::new(engine_config(&server, false, scratch.work(), 2)).unwrap();
    let downloading = engine
        .submit(
            other.nzb("news.test").into_bytes(),
            JobOptions {
                name: Some("other".into()),
                post_process: PostProcess::DownloadOnly,
                ..JobOptions::new(scratch.root.join("other-out"))
            },
        )
        .await
        .unwrap();
    let progress = downloading.progress();
    patiently(async {
        while progress.borrow().bytes_done == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;

    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::Unpack,
        ..JobOptions::new(scratch.out())
    };
    let left = engine
        .submit(fixture(CASE, &[]).nzb("news.test").into_bytes(), options)
        .await
        .unwrap();
    let report = patiently(left.wait()).await.unwrap();
    assert_eq!(
        progress.borrow().state,
        JobState::Downloading,
        "the other job still downloads"
    );
    assert!(
        report.resumed_segments > 0,
        "it took what the dead process wrote"
    );
    assert_eq!(files_under(&scratch.out().join("job")), unpacked());
    downloading.cancel().await;
    let _ = patiently(downloading.wait()).await;
}
