//! The global pause: its reasons and its end time are kept in `meta`, written together, and
//! changed one at a time by the writer so two tasks cannot lose each other's change.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use common::TempDir;
use fusenet_server::domain::{PauseReason, PauseState};
use fusenet_server::store::{MetaKey, StoreError};
use jobs_kit::{at, open};

#[tokio::test]
async fn a_new_store_is_not_paused() {
    let dir = TempDir::new("pause-new");
    let store = open(&dir);
    let state = store.pause_state().await.unwrap();
    assert_eq!(state, PauseState::running());
    assert!(!state.is_paused());
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_user_pauses_for_a_while_and_resuming_ends_the_end_time_with_the_pause() {
    let dir = TempDir::new("pause-user");
    let store = open(&dir);
    let state = store.pause_user(Some(at(600))).await.unwrap();
    assert!(state.has(PauseReason::User) && !state.has(PauseReason::Disk));
    assert_eq!(state.until(), Some(at(600)));
    assert_eq!(store.pause_state().await.unwrap(), state);
    assert_eq!(
        store.meta(MetaKey::PauseUntil).await.unwrap(),
        Some(b"1800000600".to_vec()),
        "the end time is decimal epoch seconds"
    );
    assert_eq!(
        store.meta(MetaKey::PauseReasons).await.unwrap(),
        Some(b"[\"user\"]".to_vec())
    );

    let state = store.pause_user(None).await.unwrap();
    assert_eq!(
        state.until(),
        None,
        "pausing for good replaces the end time"
    );
    assert_eq!(store.meta(MetaKey::PauseUntil).await.unwrap(), None);

    store.pause_user(Some(at(900))).await.unwrap();
    let state = store.resume_user().await.unwrap();
    assert_eq!(state, PauseState::running());
    assert_eq!(store.meta(MetaKey::PauseUntil).await.unwrap(), None);
    assert_eq!(
        store.meta(MetaKey::PauseReasons).await.unwrap(),
        Some(b"[]".to_vec())
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_disk_pause_and_the_users_are_separate_and_resuming_leaves_the_disks() {
    let dir = TempDir::new("pause-disk");
    let store = open(&dir);
    store.set_disk_pause(true).await.unwrap();
    store.pause_user(None).await.unwrap();
    let state = store.resume_user().await.unwrap();
    assert!(state.has(PauseReason::Disk) && !state.has(PauseReason::User));
    assert!(state.is_paused(), "the disk pause holds the queue");
    let state = store.set_disk_pause(false).await.unwrap();
    assert!(!state.is_paused());
    assert_eq!(
        store.set_disk_pause(false).await.unwrap(),
        state,
        "lifting a pause that is lifted is no change"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_pause_survives_a_restart() {
    let dir = TempDir::new("pause-restart");
    let store = open(&dir);
    store.pause_user(Some(at(300))).await.unwrap();
    store.set_disk_pause(true).await.unwrap();
    let before = store.pause_state().await.unwrap();
    store.shutdown().await.unwrap();
    let store = open(&dir);
    assert_eq!(store.pause_state().await.unwrap(), before);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn changes_from_many_tasks_at_once_all_land() {
    let dir = TempDir::new("pause-concurrent");
    let store = open(&dir);
    let user = store.pause_user(Some(at(5)));
    let disk = store.set_disk_pause(true);
    let also_user = store.pause_user(Some(at(5)));
    let (a, b, c) = tokio::join!(user, disk, also_user);
    a.unwrap();
    b.unwrap();
    c.unwrap();
    let state = store.pause_state().await.unwrap();
    assert!(state.has(PauseReason::User) && state.has(PauseReason::Disk));
    assert_eq!(state.until(), Some(at(5)));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_stored_pause_nobody_wrote_is_an_error_to_read_and_to_change() {
    let dir = TempDir::new("pause-corrupt");
    let store = open(&dir);
    store
        .set_meta(MetaKey::PauseReasons, "[\"sleepy\"]")
        .await
        .unwrap();
    assert!(matches!(
        store.pause_state().await.unwrap_err(),
        StoreError::CorruptPause(_)
    ));
    assert!(matches!(
        store.resume_user().await.unwrap_err(),
        StoreError::CorruptPause(_)
    ));
    store
        .set_meta(MetaKey::PauseReasons, "[\"disk\"]")
        .await
        .unwrap();
    store.set_meta(MetaKey::PauseUntil, "5").await.unwrap();
    assert!(
        store.pause_state().await.is_err(),
        "an end time with no user pause is no pause"
    );
    store.delete_meta(MetaKey::PauseUntil).await.unwrap();
    store.resume_user().await.unwrap();
    store.shutdown().await.unwrap();
}
