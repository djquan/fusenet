//! The store's commands for the UI session, the setup token's hash and the warning rows, through
//! a real database file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::TempDir;
use fusenet_server::domain::Timestamp;
use fusenet_server::store::{MetaKey, Store};
use rusqlite::Connection;

fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

fn hash(n: u8) -> [u8; 32] {
    [n; 32]
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(secs)
}

#[tokio::test]
async fn a_session_is_stored_by_the_hash_of_its_token_and_read_back() {
    let dir = TempDir::new("session-read");
    let store = open(&dir);
    assert_eq!(store.session(hash(1)).await.unwrap(), None);
    store
        .create_session(hash(1), at(1_000), [7; 32])
        .await
        .unwrap();
    let row = store.session(hash(1)).await.unwrap().unwrap();
    assert_eq!((row.created, row.last_seen), (at(1_000), at(1_000)));
    assert_eq!(
        row.credentials,
        Some([7; 32]),
        "with the credentials it was made under"
    );
    assert_eq!(store.session(hash(2)).await.unwrap(), None);
    store.shutdown().await.unwrap();

    let again = open(&dir);
    assert!(
        again.session(hash(1)).await.unwrap().is_some(),
        "survives a restart"
    );
    again.shutdown().await.unwrap();
}

#[tokio::test]
async fn touching_a_session_moves_last_seen_and_not_created() {
    let dir = TempDir::new("session-touch");
    let store = open(&dir);
    store
        .create_session(hash(1), at(1_000), [0; 32])
        .await
        .unwrap();
    store.touch_session(hash(1), at(5_000)).await.unwrap();
    let row = store.session(hash(1)).await.unwrap().unwrap();
    assert_eq!((row.created, row.last_seen), (at(1_000), at(5_000)));
    store.touch_session(hash(9), at(5_000)).await.unwrap();
    assert_eq!(
        store.session(hash(9)).await.unwrap(),
        None,
        "touch makes none"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn one_session_can_end_and_all_of_them_can() {
    let dir = TempDir::new("session-delete");
    let store = open(&dir);
    for n in 1..=3 {
        store
            .create_session(hash(n), at(1_000), [0; 32])
            .await
            .unwrap();
    }
    store.delete_session(hash(2)).await.unwrap();
    assert!(store.session(hash(1)).await.unwrap().is_some());
    assert_eq!(store.session(hash(2)).await.unwrap(), None);
    assert_eq!(store.delete_sessions().await.unwrap(), 2);
    for n in 1..=3 {
        assert_eq!(store.session(hash(n)).await.unwrap(), None);
    }
    assert_eq!(store.delete_sessions().await.unwrap(), 0);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn sessions_idle_for_too_long_or_older_than_the_limit_are_removed_and_the_rest_kept() {
    let dir = TempDir::new("session-expire");
    let store = open(&dir);
    store
        .create_session(hash(1), at(100), [0; 32])
        .await
        .unwrap(); // old and idle
    store
        .create_session(hash(2), at(100), [0; 32])
        .await
        .unwrap(); // old but in use
    store.touch_session(hash(2), at(900)).await.unwrap();
    store
        .create_session(hash(3), at(800), [0; 32])
        .await
        .unwrap(); // new
    // Created before 500, or last seen before 700, goes.
    let removed = store
        .delete_expired_sessions(at(500), at(700))
        .await
        .unwrap();
    assert_eq!(removed, 2);
    assert_eq!(store.session(hash(1)).await.unwrap(), None);
    assert_eq!(
        store.session(hash(2)).await.unwrap(),
        None,
        "past the absolute limit"
    );
    assert!(store.session(hash(3)).await.unwrap().is_some());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_meta_key_can_be_deleted_and_deleting_an_absent_one_is_not_an_error() {
    let dir = TempDir::new("meta-delete");
    let store = open(&dir);
    store
        .set_meta(MetaKey::SetupTokenHash, vec![7u8; 32])
        .await
        .unwrap();
    store.delete_meta(MetaKey::SetupTokenHash).await.unwrap();
    assert_eq!(store.meta(MetaKey::SetupTokenHash).await.unwrap(), None);
    store.delete_meta(MetaKey::SetupTokenHash).await.unwrap();
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_warning_is_a_row_with_its_time_kind_and_text() {
    let dir = TempDir::new("warning");
    let store = open(&dir);
    store
        .add_warning(at(1_234), "auth", "3 failed logins from 192.0.2.7")
        .await
        .unwrap();
    store.shutdown().await.unwrap();
    let conn = Connection::open(dir.path().join("fusenet.db")).unwrap();
    let row: (i64, String, String) = conn
        .query_row("SELECT at, kind, text FROM warning", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert_eq!(
        row,
        (
            1_234,
            "auth".into(),
            "3 failed logins from 192.0.2.7".into()
        )
    );
}

#[tokio::test]
async fn the_newest_warnings_are_read_back_oldest_first_and_at_most_the_limit() {
    let dir = TempDir::new("recent-warnings");
    let store = open(&dir);
    assert_eq!(store.recent_warnings(20).await.unwrap(), []);
    for n in 1..=5 {
        store
            .add_warning(
                at(100 + n),
                if n % 2 == 0 { "disk" } else { "auth" },
                &format!("w{n}"),
            )
            .await
            .unwrap();
    }
    let rows = store.recent_warnings(3).await.unwrap();
    let seen: Vec<(i64, &str, &str)> = rows
        .iter()
        .map(|row| (row.at.secs(), row.kind.as_str(), row.text.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (103, "auth", "w3"),
            (104, "disk", "w4"),
            (105, "auth", "w5")
        ]
    );
    assert_eq!(store.recent_warnings(20).await.unwrap().len(), 5);
    assert_eq!(store.recent_warnings(0).await.unwrap(), []);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_session_table_holds_hashes_and_no_token() {
    let dir = TempDir::new("session-bytes");
    let store = open(&dir);
    store
        .create_session(hash(0xAB), at(1), [0; 32])
        .await
        .unwrap();
    store.shutdown().await.unwrap();
    let conn = Connection::open(dir.path().join("fusenet.db")).unwrap();
    let stored: Vec<u8> = conn
        .query_row("SELECT token_hash FROM session", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored, hash(0xAB));
}
