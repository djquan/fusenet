//! The data-directory lock against real processes and real files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::{TempDir, rerun_as_child};
use fusenet_config::{ConfigFile, Env};
use fusenet_server::admin::reload_running;
use fusenet_server::store::{
    DataDirLock, Holder, LOCK_FILE, LockError, RUNNING_FILE, lock_holder, record_listen,
    recorded_listen,
};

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
    let mut child = rerun_as_child("lock::child_holds_the_lock")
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
    assert!(
        !crate::common::lock_file_open(dir.path()),
        "dropping the lock frees the directory"
    );
    crate::common::lock(dir.path());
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

#[test]
fn a_server_records_where_it_listens_and_the_pid_stays_on_the_first_line() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-listen");
    let lock = DataDirLock::acquire(dir.path()).unwrap();
    assert_eq!(
        recorded_listen(dir.path()),
        None,
        "nothing is recorded before the server has bound"
    );
    let address = "127.0.0.1:9123".parse().unwrap();
    record_listen(dir.path(), address).unwrap();
    assert_eq!(recorded_listen(dir.path()), Some(address));
    let written = std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap();
    assert_eq!(written, format!("{}\n127.0.0.1:9123\n", std::process::id()));

    let error = DataDirLock::acquire(dir.path()).unwrap_err();
    assert!(
        matches!(error, LockError::Held { pid: Some(pid), .. } if pid == std::process::id()),
        "a second opener is still told the pid: {error:?}"
    );
    assert_eq!(
        recorded_listen(dir.path()),
        Some(address),
        "and wipes nothing"
    );

    let other = "[::1]:7272".parse().unwrap();
    record_listen(dir.path(), other).unwrap();
    assert_eq!(
        recorded_listen(dir.path()),
        Some(other),
        "the last word stands"
    );
    drop(lock);
}

#[test]
fn a_new_holder_forgets_what_the_one_before_recorded() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-forget");
    let first = DataDirLock::acquire(dir.path()).unwrap();
    record_listen(dir.path(), "127.0.0.1:9123".parse().unwrap()).unwrap();
    drop(first);
    let _second = DataDirLock::acquire(dir.path()).unwrap();
    assert_eq!(recorded_listen(dir.path()), None);
}

#[test]
fn an_address_is_found_only_when_its_holder_is_alive_and_the_file_is_whole() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-stale");
    let file = dir.path().join(LOCK_FILE);
    let alive = std::process::id();
    let cases = [
        (format!("{alive}\n127.0.0.1:9123\n"), Some("127.0.0.1:9123")),
        (
            "4294967295\n127.0.0.1:9123\n".to_owned(),
            None, // a process that cannot exist: the server died and left its file
        ),
        (format!("{alive}\n"), None),
        (format!("{alive}\nnot an address\n"), None),
        (format!("{alive}\n127.0.0.1\n"), None),
        ("not a pid\n127.0.0.1:9123\n".to_owned(), None),
        (String::new(), None),
    ];
    for (text, expected) in cases {
        std::fs::write(&file, &text).unwrap();
        assert_eq!(
            recorded_listen(dir.path()).map(|address| address.to_string()),
            expected.map(str::to_owned),
            "{text:?}"
        );
    }
    std::fs::remove_file(&file).unwrap();
    assert_eq!(recorded_listen(dir.path()), None, "no lock file at all");
}

#[test]
fn a_server_runs_only_while_it_holds_the_lock_whatever_the_file_says() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-holder");
    assert_eq!(lock_holder(dir.path()).unwrap(), Holder::Nobody, "no file");
    let address = "127.0.0.1:9123".parse().unwrap();

    let lock = DataDirLock::acquire(dir.path()).unwrap();
    assert_eq!(lock_holder(dir.path()).unwrap(), Holder::Starting);
    record_listen(dir.path(), address).unwrap();
    assert_eq!(lock_holder(dir.path()).unwrap(), Holder::Listening(address));
    drop(lock);
    assert_eq!(
        lock_holder(dir.path()).unwrap(),
        Holder::Nobody,
        "a file that still names a live pid and an address is no server"
    );
    assert!(
        DataDirLock::acquire(dir.path()).is_ok(),
        "and looking leaves the lock free"
    );
}

#[test]
fn fusenet_auth_tells_of_a_holder_that_recorded_no_address_that_nothing_was_sent_to_it() {
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-no-address");
    let env = Env::fixed(Some(dir.path().to_owned()), None, None);
    let mut file = ConfigFile::create(
        dir.path().join("config.toml"),
        env,
        "[web]\nlisten = \"127.0.0.1:7272\"\n",
    )
    .unwrap();
    file.ensure_keys().unwrap();
    let _lock = DataDirLock::acquire(dir.path()).unwrap();
    assert_eq!(
        reload_running(&file, "a key").unwrap_err(),
        "it holds the data directory but has not recorded where it listens, so nothing was sent to it"
    );
}

/// Takes the lock `lock_holder` takes while it looks for a server, and holds it.
fn look_and_hold(dir: &std::path::Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(RUNNING_FILE))
        .unwrap();
    fs4::FileExt::try_lock(&file).unwrap();
    file
}

/// Whether a thread of this process is waiting for a lock, as the kernel lists it.
fn waits_for_a_lock() -> bool {
    let me = std::process::id().to_string();
    std::fs::read_to_string("/proc/locks")
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .any(|fields| fields.get(1) == Some(&"->") && fields.get(5) == Some(&me.as_str()))
}

#[test]
fn a_server_that_starts_while_fusenet_auth_looks_still_gets_the_data_directory() {
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(90);
    let _turn = one_at_a_time();
    let dir = TempDir::new("lock-look");
    drop(DataDirLock::acquire(dir.path()).unwrap());

    let looking = look_and_hold(dir.path());
    let server = std::thread::spawn({
        let dir = dir.path().to_owned();
        move || DataDirLock::acquire(&dir)
    });
    let started = std::time::Instant::now();
    while !server.is_finished() && !waits_for_a_lock() {
        assert!(
            started.elapsed() < PATIENCE,
            "the server neither started nor waited"
        );
        std::thread::yield_now();
    }
    drop(looking);
    let lock = server.join().unwrap();
    assert!(
        lock.is_ok(),
        "the server was refused the data directory: {}",
        lock.unwrap_err()
    );
}
