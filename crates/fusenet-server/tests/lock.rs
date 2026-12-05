//! The data-directory lock against real processes and real files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::{TempDir, rerun_as_child};
use fusenet_server::store::{DataDirLock, LOCK_FILE, LockError};

const CHILD_DIR: &str = "FUSENET_TEST_LOCK_DIR";

/// A child forked while another test drops its lock still holds a copy of that lock's file until
/// it execs, and an `flock` lasts as long as any copy does. These tests take turns so that a
/// release is a release.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The other process of these tests: it takes the lock, says so, and holds it until its stdin
/// closes. Without the environment variable it does nothing.
#[test]
fn child_holds_the_lock() {
    let Some(dir) = std::env::var_os(CHILD_DIR) else {
        return;
    };
    let _lock = DataDirLock::acquire(dir.as_ref()).unwrap();
    println!("LOCKED");
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn spawn_holder(dir: &std::path::Path) -> Child {
    let mut child = rerun_as_child("child_holds_the_lock")
        .env(CHILD_DIR, dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let locked = BufReader::new(child.stdout.as_mut().unwrap())
        .lines()
        .map_while(Result::ok)
        .any(|line| line.contains("LOCKED"));
    assert!(locked, "the child never took the lock");
    child
}

#[test]
fn a_second_process_is_refused_and_told_the_holders_pid() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-process");
    let mut holder = spawn_holder(dir.path());

    let error = DataDirLock::acquire(dir.path()).unwrap_err();
    let message = error.to_string();
    match &error {
        LockError::Held { pid, dir: held } => {
            assert_eq!(*pid, Some(holder.id()), "{message}");
            assert_eq!(held, dir.path());
        }
        other => panic!("expected Held, got {other:?}"),
    }
    assert!(
        message.contains(&format!("(pid {})", holder.id())),
        "{message}"
    );
    assert!(
        message.contains(&dir.path().display().to_string()),
        "{message}"
    );

    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    DataDirLock::acquire(dir.path()).expect("the lock is free once its holder exited");
}

#[test]
fn a_killed_holder_leaves_no_lock_behind_and_its_pid_is_replaced() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-killed");
    let mut holder = spawn_holder(dir.path());
    let dead = holder.id();
    holder.kill().unwrap();
    holder.wait().unwrap();

    let lock = DataDirLock::acquire(dir.path()).expect("the kernel dropped the dead holder's lock");
    let written = std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap();
    assert_eq!(written.trim(), std::process::id().to_string());
    assert_ne!(dead, std::process::id());
    assert_eq!(lock.data_dir(), dir.path());
}

#[test]
fn a_second_handle_in_the_same_process_is_refused_too() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-handle");
    let first = DataDirLock::acquire(dir.path()).unwrap();
    let error = DataDirLock::acquire(dir.path()).unwrap_err();
    assert!(
        matches!(error, LockError::Held { pid: Some(pid), .. } if pid == std::process::id()),
        "{error:?}"
    );
    drop(first);
    DataDirLock::acquire(dir.path()).expect("dropping the lock frees the directory");
}

#[test]
fn a_refused_opener_does_not_wipe_the_holders_pid() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-wipe");
    let _first = DataDirLock::acquire(dir.path()).unwrap();
    for _ in 0..3 {
        DataDirLock::acquire(dir.path()).unwrap_err();
    }
    let written = std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap();
    assert_eq!(written.trim(), std::process::id().to_string());
}

#[test]
fn a_missing_data_dir_is_created_private_and_the_lock_file_too() {
    let _turn = one_at_a_time();
    use std::os::unix::fs::PermissionsExt;
    let parent = TempDir::new("lock-create");
    let dir = parent.path().join("a").join("data");
    let _lock = DataDirLock::acquire(&dir).unwrap();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(dir.parent().unwrap()), 0o700);
    assert_eq!(mode(&dir.join(LOCK_FILE)), 0o600);
}

#[test]
fn an_existing_data_dir_keeps_its_mode() {
    let _turn = one_at_a_time();
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("lock-existing");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let _lock = DataDirLock::acquire(dir.path()).unwrap();
    let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "a mounted /config is the operator's to chmod");
}

#[test]
fn an_unusable_data_dir_is_an_io_error_naming_it() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-io");
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    let error = DataDirLock::acquire(&file).unwrap_err();
    assert!(matches!(error, LockError::Io { .. }), "{error:?}");
    assert!(
        error.to_string().contains(&file.display().to_string()),
        "{error}"
    );
}
