//! `app_remote` through a real database file: what fusenet made in each app is remembered across a
//! restart, a row is replaced and not doubled, an app's rows are its own, and the rows of an app
//! that left the settings are dropped.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::TempDir;
use fusenet_server::domain::appsync::KeyDigest;
use fusenet_server::store::{AppRemote, DataDirLock, RemoteKind, Store};

fn open(dir: &TempDir) -> Store {
    Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap()
}

fn client(remote_id: i64, key: Option<&str>) -> AppRemote {
    AppRemote {
        kind: RemoteKind::Client,
        local_id: 0,
        remote_id,
        key: key.map(KeyDigest::of),
    }
}

fn indexer(local_id: u16, remote_id: i64, key: Option<&str>) -> AppRemote {
    AppRemote {
        kind: RemoteKind::Indexer,
        local_id,
        remote_id,
        key: key.map(KeyDigest::of),
    }
}

#[tokio::test]
async fn an_app_s_rows_are_read_back_with_their_digests_and_survive_a_restart() {
    let dir = TempDir::new("app-remote-read");
    let store = open(&dir);
    assert_eq!(store.app_remotes("sonarr").await.unwrap(), []);
    store
        .set_app_remote("sonarr", indexer(3, 31, Some("feed")))
        .await
        .unwrap();
    store
        .set_app_remote("sonarr", client(7, Some("full")))
        .await
        .unwrap();
    store
        .set_app_remote("sonarr", indexer(1, 11, None))
        .await
        .unwrap();
    let rows = store.app_remotes("sonarr").await.unwrap();
    assert_eq!(
        rows,
        [
            client(7, Some("full")),
            indexer(1, 11, None),
            indexer(3, 31, Some("feed")),
        ],
        "the client first, then the indexers by number; a row with no digest has none"
    );
    store.shutdown().await.unwrap();

    let again = open(&dir);
    assert_eq!(again.app_remotes("sonarr").await.unwrap(), rows);
    again.shutdown().await.unwrap();
}

#[tokio::test]
async fn setting_a_row_again_replaces_it_and_one_app_never_sees_another_s() {
    let dir = TempDir::new("app-remote-replace");
    let store = open(&dir);
    store
        .set_app_remote("sonarr", indexer(3, 31, Some("old")))
        .await
        .unwrap();
    store
        .set_app_remote("sonarr", indexer(3, 32, Some("new")))
        .await
        .unwrap();
    store
        .set_app_remote("radarr", indexer(3, 99, None))
        .await
        .unwrap();
    assert_eq!(
        store.app_remotes("sonarr").await.unwrap(),
        [indexer(3, 32, Some("new"))]
    );
    assert_eq!(
        store.app_remotes("radarr").await.unwrap(),
        [indexer(3, 99, None)]
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn forgetting_a_row_leaves_the_others_and_forgetting_a_row_that_is_not_there_is_fine() {
    let dir = TempDir::new("app-remote-forget");
    let store = open(&dir);
    store
        .set_app_remote("sonarr", client(7, None))
        .await
        .unwrap();
    store
        .set_app_remote("sonarr", indexer(1, 11, None))
        .await
        .unwrap();
    store
        .forget_app_remote("sonarr", RemoteKind::Indexer, 1)
        .await
        .unwrap();
    store
        .forget_app_remote("sonarr", RemoteKind::Indexer, 1)
        .await
        .unwrap();
    store
        .forget_app_remote("radarr", RemoteKind::Client, 0)
        .await
        .unwrap();
    assert_eq!(
        store.app_remotes("sonarr").await.unwrap(),
        [client(7, None)]
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_rows_of_an_app_that_left_the_settings_are_dropped_and_no_other() {
    let dir = TempDir::new("app-remote-keep");
    let store = open(&dir);
    for app in ["sonarr", "radarr", "lidarr"] {
        store.set_app_remote(app, client(1, None)).await.unwrap();
        store
            .set_app_remote(app, indexer(2, 3, None))
            .await
            .unwrap();
    }
    let dropped = store
        .keep_app_remotes_of(vec!["sonarr".into(), "lidarr".into()])
        .await
        .unwrap();
    assert_eq!(dropped, 2);
    assert_eq!(store.app_remotes("sonarr").await.unwrap().len(), 2);
    assert_eq!(store.app_remotes("radarr").await.unwrap(), []);
    assert_eq!(store.app_remotes("lidarr").await.unwrap().len(), 2);
    assert_eq!(
        store.keep_app_remotes_of(vec![]).await.unwrap(),
        4,
        "no app in the settings drops them all"
    );
    store.shutdown().await.unwrap();
}
