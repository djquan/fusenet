//! The store through its public surface: a real database file, real connections, real threads.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::time::Duration;

use common::{Pending, TempDir, poll_once};
use fusenet_server::store::{DataDirLock, MetaKey, Store, StoreError, WriterStats};
use rusqlite::Connection;

fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

fn db(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("fusenet.db")
}

#[tokio::test]
async fn a_new_data_dir_gets_a_database_and_what_was_stored_survives_a_restart() {
    let dir = TempDir::new("store-restart");
    let store = open(&dir);
    assert_eq!(store.meta(MetaKey::LinkSecret).await.unwrap(), None);
    let secret = (0..32).collect::<Vec<u8>>();
    store
        .set_meta(MetaKey::LinkSecret, secret.clone())
        .await
        .unwrap();
    store.set_meta(MetaKey::BootId, "boot-1").await.unwrap();
    assert_eq!(
        store.meta(MetaKey::LinkSecret).await.unwrap(),
        Some(secret.clone())
    );
    store.shutdown().await.unwrap();

    let again = open(&dir);
    assert_eq!(again.meta(MetaKey::LinkSecret).await.unwrap(), Some(secret));
    assert_eq!(
        again.meta(MetaKey::BootId).await.unwrap(),
        Some(b"boot-1".to_vec())
    );
    assert_eq!(again.meta(MetaKey::CleanExit).await.unwrap(), None);
    again.shutdown().await.unwrap();
}

#[tokio::test]
async fn setting_a_key_again_replaces_its_value() {
    let dir = TempDir::new("store-replace");
    let store = open(&dir);
    for value in ["0", "1", "0"] {
        store.set_meta(MetaKey::CleanExit, value).await.unwrap();
        assert_eq!(
            store.meta(MetaKey::CleanExit).await.unwrap(),
            Some(value.as_bytes().to_vec())
        );
    }
    store
        .set_meta(MetaKey::CleanExit, Vec::new())
        .await
        .unwrap();
    assert_eq!(
        store.meta(MetaKey::CleanExit).await.unwrap(),
        Some(Vec::new())
    );
    store.shutdown().await.unwrap();
}

/// Holds the database's write lock from a second connection, so the writer waits at `BEGIN`.
fn hold_the_write_lock(dir: &TempDir) -> Connection {
    let conn = Connection::open(db(dir)).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    conn
}

#[tokio::test]
async fn writes_queued_behind_a_busy_writer_commit_in_a_few_transactions() {
    let dir = TempDir::new("store-group");
    let store = open(&dir);
    let blocker = hold_the_write_lock(&dir);

    let mut pending: Vec<Pending<'_>> = (0..64)
        .map(|n| -> Pending<'_> {
            let store = &store;
            Box::pin(async move { store.set_meta(MetaKey::HistoryCounter, n.to_string()).await })
        })
        .collect();
    for write in &mut pending {
        assert!(poll_once(write).await.is_pending(), "the writer is blocked");
    }
    blocker.execute_batch("ROLLBACK").unwrap();
    for write in pending {
        write.await.unwrap();
    }

    let stats = store.stats();
    assert_eq!(stats.commands, 64);
    assert!(
        stats.batches <= 2,
        "64 commands queued behind one busy wake shared transactions: {stats:?}"
    );
    assert_eq!(
        store.meta(MetaKey::HistoryCounter).await.unwrap(),
        Some(b"63".to_vec()),
        "commands run in the order they were sent"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_lone_command_is_a_transaction_of_its_own() {
    let dir = TempDir::new("store-single");
    let store = open(&dir);
    store.set_meta(MetaKey::BootId, "a").await.unwrap();
    store.set_meta(MetaKey::BootId, "b").await.unwrap();
    assert_eq!(
        store.stats(),
        WriterStats {
            batches: 2,
            commands: 2
        }
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn reads_are_answered_while_the_writer_is_stuck() {
    let dir = TempDir::new("store-reads");
    let store = open(&dir);
    store.set_meta(MetaKey::BootId, "before").await.unwrap();
    let blocker = hold_the_write_lock(&dir);

    let mut stuck: Pending<'_> = Box::pin(store.set_meta(MetaKey::BootId, "after"));
    assert!(poll_once(&mut stuck).await.is_pending());
    let read = tokio::time::timeout(Duration::from_secs(5), store.meta(MetaKey::BootId))
        .await
        .expect("a read does not wait for the writer")
        .unwrap();
    assert_eq!(read, Some(b"before".to_vec()));

    blocker.execute_batch("ROLLBACK").unwrap();
    stuck.await.unwrap();
    assert_eq!(
        store.meta(MetaKey::BootId).await.unwrap(),
        Some(b"after".to_vec())
    );
    store.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_more_readers_than_connections_all_get_answers() {
    let dir = TempDir::new("store-many-readers");
    let store = open(&dir);
    store.set_meta(MetaKey::HistoryCounter, "7").await.unwrap();
    let tasks: Vec<_> = (0..200)
        .map(|_| {
            let store = store.clone();
            tokio::spawn(async move { store.meta(MetaKey::HistoryCounter).await })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap(), Some(b"7".to_vec()));
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_commits_what_was_sent_before_it_and_refuses_what_comes_after() {
    let dir = TempDir::new("store-shutdown");
    let store = open(&dir);
    let blocker = hold_the_write_lock(&dir);
    let mut before: Vec<Pending<'_>> = (0..20)
        .map(|n| -> Pending<'_> {
            let store = &store;
            Box::pin(async move { store.set_meta(MetaKey::HistoryCounter, n.to_string()).await })
        })
        .collect();
    for write in &mut before {
        assert!(poll_once(write).await.is_pending());
    }
    let mut stop: Pending<'_> = Box::pin(store.shutdown());
    assert!(poll_once(&mut stop).await.is_pending());

    blocker.execute_batch("ROLLBACK").unwrap();
    stop.await.unwrap();
    for write in before {
        write
            .await
            .expect("a write sent before shutdown is committed and answered");
    }

    assert!(matches!(
        store.set_meta(MetaKey::BootId, "late").await,
        Err(StoreError::Closed)
    ));
    assert!(matches!(store.shutdown().await, Err(StoreError::Closed)));
    assert_eq!(
        store.meta(MetaKey::HistoryCounter).await.unwrap(),
        Some(b"19".to_vec()),
        "a read still sees what was committed"
    );
    assert_eq!(store.meta(MetaKey::BootId).await.unwrap(), None);
}

#[tokio::test]
async fn shutdown_releases_the_data_dir_before_it_returns() {
    let dir = TempDir::new("store-release");
    let store = open(&dir);
    assert!(
        DataDirLock::acquire(dir.path()).is_err(),
        "the store holds the directory"
    );
    store.shutdown().await.unwrap();
    assert!(
        !crate::common::lock_file_open(dir.path()),
        "the lock went with the writer"
    );
    crate::common::lock(dir.path());
}

#[tokio::test]
async fn a_database_from_a_newer_fusenet_is_not_opened_and_does_not_keep_the_lock() {
    let dir = TempDir::new("store-newer");
    open(&dir).shutdown().await.unwrap();
    Connection::open(db(&dir))
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();

    let error = Store::open(crate::common::lock(dir.path()))
        .err()
        .expect("opening refuses");
    assert!(
        matches!(
            error,
            StoreError::SchemaTooNew {
                found: 99,
                supported: 22
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("version 99"), "{error}");
    assert!(
        !crate::common::lock_file_open(dir.path()),
        "a refused open frees the directory"
    );
    crate::common::lock(dir.path());
}

#[tokio::test]
async fn the_database_is_in_wal_mode_on_disk() {
    let dir = TempDir::new("store-wal");
    let store = open(&dir);
    let mode: String = Connection::open(db(&dir))
        .unwrap()
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(
        mode, "wal",
        "WAL is a property of the file, so any opener sees it"
    );
    store.shutdown().await.unwrap();
}

fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn the_database_and_its_wal_are_readable_by_the_server_alone() {
    let dir = TempDir::new("store-modes");
    let store = open(&dir);
    store.set_meta(MetaKey::BootId, "x").await.unwrap();
    for name in ["fusenet.db", "fusenet.db-wal", "fusenet.db-shm"] {
        let path = dir.path().join(name);
        assert!(path.exists(), "{name} exists while the store is open");
        assert_eq!(mode(&path), 0o600, "{name}");
    }
    store.shutdown().await.unwrap();
    assert_eq!(mode(&db(&dir)), 0o600);
}

#[tokio::test]
async fn a_database_an_older_run_left_with_looser_modes_is_made_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("store-converge");
    let held_open = Connection::open(db(&dir)).unwrap();
    held_open
        .pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))
        .unwrap();
    held_open
        .execute_batch("CREATE TABLE early (a); INSERT INTO early VALUES (1)")
        .unwrap();
    for name in ["fusenet.db", "fusenet.db-wal", "fusenet.db-shm"] {
        let path = dir.path().join(name);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    let store = open(&dir);
    for name in ["fusenet.db", "fusenet.db-wal", "fusenet.db-shm"] {
        assert_eq!(mode(&dir.path().join(name)), 0o600, "{name}");
    }
    store.shutdown().await.unwrap();
    drop(held_open);
}

/// The log of a large commit is not kept beside the database at its size for as long as the server
/// runs: the writes after it take it back to what it is on any other day.
#[tokio::test]
async fn the_write_ahead_log_of_a_large_commit_shrinks_with_the_writes_after_it() {
    let dir = TempDir::new("store-wal");
    let store = open(&dir);
    let wal = || {
        std::fs::metadata(dir.path().join("fusenet.db-wal"))
            .unwrap()
            .len()
    };
    let large = vec![7; 32 << 20];
    store.set_meta(MetaKey::BootId, large).await.unwrap();
    assert!(wal() > 32 << 20, "{} bytes", wal());
    for _ in 0..3 {
        store.set_meta(MetaKey::BootId, "small").await.unwrap();
    }
    assert!(wal() <= 4 << 20, "{} bytes are kept", wal());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropping_the_last_handle_stops_the_writer_and_frees_the_data_dir() {
    let dir = TempDir::new("store-drop");
    let store = open(&dir);
    store.set_meta(MetaKey::BootId, "kept").await.unwrap();
    let other = store.clone();
    drop(store);
    assert!(
        DataDirLock::acquire(dir.path()).is_err(),
        "a clone is still alive, so the writer is too"
    );
    other
        .set_meta(MetaKey::BootId, "still works")
        .await
        .unwrap();
    drop(other);

    crate::support::net::until(
        "the writer thread to stop and release the directory",
        || !crate::common::lock_file_open(dir.path()),
    )
    .await;
    let store = Store::open(crate::common::lock(dir.path())).unwrap();
    assert_eq!(
        store.meta(MetaKey::BootId).await.unwrap(),
        Some(b"still works".to_vec())
    );
    store.shutdown().await.unwrap();
}
