//! Setting the library: what is looked at on the disk before `[series] library` is written, and
//! that what is written is live.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::series_kit;

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::TempDir;
use fusenet_server::category_dir::Refusal;
use fusenet_server::domain::Monitor;
use fusenet_server::series::SeriesError;
use series_kit::{OFFICE, Rig, how, office};

async fn rig() -> Rig {
    let rig = Rig::without_library(Vec::new()).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    rig
}

fn library_of(rig: &Rig) -> (Option<PathBuf>, Option<PathBuf>) {
    (
        rig.on_disk().series.library,
        rig.live.snapshot().settings.series.library.clone(),
    )
}

#[tokio::test]
async fn a_library_that_is_there_is_written_to_the_file_and_is_live_at_once() {
    let rig = rig().await;
    assert_eq!(library_of(&rig), (None, None));
    assert!(matches!(
        rig.series.add(OFFICE, how(Monitor::All)).await,
        Err(SeriesError::NoLibrary)
    ));

    let media = TempDir::new("series-media");
    rig.series
        .set_library(media.path().to_owned())
        .await
        .unwrap();
    let expected = Some(media.path().to_owned());
    assert_eq!(library_of(&rig), (expected.clone(), expected));
    assert_eq!(
        std::fs::read_dir(media.path()).unwrap().count(),
        0,
        "the probe left nothing in it"
    );
    let text = std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap();
    assert!(text.contains("[web]"), "{text}");
    assert!(
        text.contains("metadata_url"),
        "what the file had stays: {text}"
    );
    rig.add_all(OFFICE).await;
}

#[tokio::test]
async fn a_library_set_again_replaces_the_one_before_and_a_show_keeps_its_folder() {
    let rig = rig().await;
    let (first, second) = (
        TempDir::new("series-media-a"),
        TempDir::new("series-media-b"),
    );
    rig.series
        .set_library(first.path().to_owned())
        .await
        .unwrap();
    let id = rig.add_all(OFFICE).await;
    rig.series
        .set_library(second.path().to_owned())
        .await
        .unwrap();
    assert_eq!(rig.on_disk().series.library, Some(second.path().to_owned()));
    assert_eq!(
        rig.series.detail(id).await.unwrap().unwrap().show.folder,
        "The Office (2005)"
    );
    rig.series
        .set_library(second.path().to_owned())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_library_that_is_not_a_full_path_of_plain_folder_names_is_refused() {
    let rig = rig().await;
    for path in [
        "",
        "media/tv",
        "./tv",
        "/media/../etc",
        "/media//tv",
        "/",
        "/media/./tv",
    ] {
        assert!(
            matches!(
                rig.series.set_library(PathBuf::from(path)).await,
                Err(SeriesError::LibraryPath)
            ),
            "{path:?}"
        );
    }
    let not_utf8 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/media/\xff"));
    assert!(matches!(
        rig.series.set_library(not_utf8).await,
        Err(SeriesError::LibraryPath)
    ));
    assert_eq!(library_of(&rig), (None, None));
}

#[tokio::test]
async fn a_library_that_is_missing_or_a_file_or_unwritable_or_the_servers_own_is_refused_and_nothing_is_written()
 {
    let rig = rig().await;
    let media = TempDir::new("series-media");
    std::fs::write(media.path().join("file"), b"x").unwrap();
    let shut = media.path().join("shut");
    std::fs::create_dir(&shut).unwrap();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o555)).unwrap();
    let can_write_anyway = std::fs::File::create(shut.join("x")).is_ok();

    let refusal = |result: Result<(), SeriesError>| match result {
        Err(SeriesError::Library(refusal)) => refusal,
        other => panic!("{other:?}"),
    };
    assert!(matches!(
        refusal(rig.series.set_library(media.path().join("none")).await),
        Refusal::Missing(_)
    ));
    assert!(matches!(
        refusal(rig.series.set_library(media.path().join("file")).await),
        Refusal::NotAFolder(_)
    ));
    assert!(matches!(
        refusal(rig.series.set_library(rig.dir.path().to_owned()).await),
        Refusal::Own {
            what: "data folder",
            ..
        }
    ));
    if !can_write_anyway {
        assert!(matches!(
            refusal(rig.series.set_library(shut.clone()).await),
            Refusal::Unwritable { .. }
        ));
    }
    assert_eq!(library_of(&rig), (None, None));
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
}
