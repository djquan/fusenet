//! The crash points of HP2 that the store owns, against real processes: `after_tmp_write`,
//! `after_nzb_rename` and `after_add_commit`. A child process opens a store, adds one NZB with
//! `FUSENET_CRASH_AT` naming a point, and aborts there. The parent reopens the data directory and
//! reads the end state the plan's table says, and that the client was never told the add worked.
//!
//! Run with `cargo test -p fusenet-server --features crash-points --test server crash_points::`.
//! Without the feature the file is empty.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Stdio;

use common::{TempDir, new_job, nzo, rerun_as_child};
use fusenet_server::store::{DataDirLock, Store};

const ENTRY: &str = "crash_points::crash_child";
const DIR: &str = "FUSENET_TEST_CHILD_DIR";
const BYTES: &[u8] = b"<nzb>crash point</nzb>";

/// The process that dies. A plain `cargo test` runs it with no environment and it returns.
#[test]
fn crash_child() {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    let store = Store::open(DataDirLock::acquire(&PathBuf::from(dir)).unwrap()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let staged = store.stage(BYTES).await.unwrap();
        store.add_job(new_job(nzo(1), staged)).await.unwrap();
        println!("acknowledged");
    });
}

struct Child {
    dir: TempDir,
    signal: Option<i32>,
    stdout: String,
}

fn crash_at(point: &str) -> Child {
    let dir = TempDir::new(point);
    let output = rerun_as_child(ENTRY)
        .env(DIR, dir.path())
        .env("FUSENET_CRASH_AT", point)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .unwrap();
    Child {
        signal: output.status.signal(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        dir,
    }
}

fn nzb_files(child: &Child) -> usize {
    std::fs::read_dir(child.dir.path().join("nzb"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".nzb")
        })
        .count()
}

fn tmp_files(child: &Child) -> usize {
    std::fs::read_dir(child.dir.path().join("nzb/tmp"))
        .unwrap()
        .count()
}

async fn queue_after_restart(child: &Child) -> usize {
    let store = Store::open(DataDirLock::acquire(child.dir.path()).unwrap()).unwrap();
    let queue = store.queue(0, 10).await.unwrap().len();
    store.shutdown().await.unwrap();
    queue
}

#[test]
fn without_a_named_point_the_child_acknowledges_the_add() {
    let dir = TempDir::new("no-point");
    let output = rerun_as_child(ENTRY)
        .env(DIR, dir.path())
        .env("FUSENET_CRASH_AT", "no_such_point")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("acknowledged"));
}

#[tokio::test]
async fn a_crash_after_the_tmp_write_leaves_a_temp_file_and_no_row_and_the_restart_sweeps_it() {
    let child = crash_at("after_tmp_write");
    assert_eq!(child.signal, Some(6), "aborted");
    assert!(!child.stdout.contains("acknowledged"));
    assert_eq!(tmp_files(&child), 1, "the staged file is still there");
    assert_eq!(nzb_files(&child), 0);
    assert_eq!(queue_after_restart(&child).await, 0);
    assert_eq!(tmp_files(&child), 0, "the sweep at open removed it");
}

#[tokio::test]
async fn a_crash_after_the_rename_leaves_an_nzb_file_and_no_row() {
    let child = crash_at("after_nzb_rename");
    assert_eq!(child.signal, Some(6), "aborted");
    assert!(!child.stdout.contains("acknowledged"));
    assert_eq!(nzb_files(&child), 1, "the published file is there");
    assert_eq!(queue_after_restart(&child).await, 0, "no row was committed");
}

#[tokio::test]
async fn a_crash_after_the_commit_leaves_a_waiting_row_the_client_never_heard_of() {
    let child = crash_at("after_add_commit");
    assert_eq!(child.signal, Some(6), "aborted");
    assert!(!child.stdout.contains("acknowledged"));
    assert_eq!(nzb_files(&child), 1);
    assert_eq!(
        queue_after_restart(&child).await,
        1,
        "the row is in the queue"
    );
}
