//! HP4's numbering, through the store: a job asks for a folder and gets the first free one at or
//! after it. A folder is taken by any row in any stage (archived history too, without regard to
//! case) and by anything on the disk, and the pick runs in the writer's transaction, so adds that
//! race for one name each get their own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use std::collections::BTreeSet;
use std::path::Path;

use common::{TempDir, new_job, nzo};
use fusenet::{MAX_FOLDER_BYTES, folder_name};
use fusenet_server::domain::{NzoId, Target};
use fusenet_server::store::{Fetch, Store};
use jobs_kit::{Stage, add_grabbing, nzb_bytes, open, reach, read};

fn target_in(output_dir: &Path, folder: &str) -> Target {
    Target {
        output_dir: output_dir.to_owned(),
        folder: folder.to_owned(),
    }
}

async fn add(store: &Store, n: u32, wanted: Target) -> Target {
    let staged = store.stage(nzb_bytes(n)).await.unwrap();
    let mut job = new_job(nzo(n), staged);
    job.target = wanted;
    store.add_job(job).await.unwrap().target().unwrap().clone()
}

async fn stored_target(store: &Store, id: &NzoId) -> Target {
    read(store, id).await.nzb().unwrap().target.clone()
}

#[tokio::test]
async fn a_second_job_that_wants_a_name_gets_the_next_number() {
    let dir = TempDir::new("folders-next");
    let store = open(&dir);
    let out = dir.path().join("complete");
    let got: Vec<String> = [
        add(&store, 1, target_in(&out, "Show")).await,
        add(&store, 2, target_in(&out, "Show")).await,
        add(&store, 3, target_in(&out, "Show")).await,
    ]
    .into_iter()
    .map(|target| target.folder)
    .collect();
    assert_eq!(got, ["Show", "Show.1", "Show.2"]);
    for (n, folder) in [(1, "Show"), (2, "Show.1"), (3, "Show.2")] {
        assert_eq!(stored_target(&store, &nzo(n)).await.folder, folder);
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_folder_the_add_answers_is_the_folder_the_row_holds() {
    let dir = TempDir::new("folders-answer");
    let store = open(&dir);
    let out = dir.path().join("complete");
    add(&store, 1, target_in(&out, "X")).await;
    let answered = add(&store, 2, target_in(&out, "X")).await;
    assert_eq!(answered, stored_target(&store, &nzo(2)).await);
    assert_eq!(answered.output_dir, out);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_same_folder_in_another_directory_is_not_taken() {
    let dir = TempDir::new("folders-other-dir");
    let store = open(&dir);
    let tv = dir.path().join("complete/tv");
    let movies = dir.path().join("complete/movies");
    add(&store, 1, target_in(&tv, "Name")).await;
    assert_eq!(
        add(&store, 2, target_in(&movies, "Name")).await.folder,
        "Name"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_name_differing_only_in_case_is_taken() {
    let dir = TempDir::new("folders-case");
    let store = open(&dir);
    let out = dir.path().join("complete");
    add(&store, 1, target_in(&out, "Show.S01E01")).await;
    assert_eq!(
        add(&store, 2, target_in(&out, "SHOW.s01e01")).await.folder,
        "SHOW.s01e01.1"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_name_taken_only_by_an_archived_history_row_is_numbered() {
    let dir = TempDir::new("folders-archived");
    let store = open(&dir);
    let archived = reach(&store, 1, Stage::Archived).await;
    let taken = stored_target(&store, &archived).await;
    assert!(read(&store, &archived).await.archived);
    let got = add(&store, 2, taken.clone()).await;
    assert_eq!(got.output_dir, taken.output_dir);
    assert_eq!(got.folder, format!("{}.1", taken.folder));
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_folder_rows_of_every_stage_hold_is_taken() {
    let dir = TempDir::new("folders-stages");
    let store = open(&dir);
    let mut folders = BTreeSet::new();
    for (n, stage) in Stage::ALL.into_iter().enumerate() {
        if matches!(stage, Stage::Grabbing | Stage::FailedFetch) {
            continue;
        }
        let n = u32::try_from(n).unwrap() + 1;
        let id = reach(&store, n, stage).await;
        let taken = stored_target(&store, &id).await;
        let got = add(&store, 100 + n, taken.clone()).await;
        assert_eq!(got.folder, format!("{}.1", taken.folder), "{stage:?}");
        folders.insert(taken.folder);
    }
    assert!(folders.len() >= 8);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_folder_on_the_disk_is_taken_and_so_is_each_number_after_it() {
    let dir = TempDir::new("folders-disk");
    let store = open(&dir);
    let out = dir.path().join("complete/tv");
    std::fs::create_dir_all(out.join("Show")).unwrap();
    std::fs::create_dir_all(out.join("Show.1")).unwrap();
    std::fs::write(out.join("Show.2"), b"a file is as taken as a folder").unwrap();
    assert_eq!(
        add(&store, 1, target_in(&out, "Show")).await.folder,
        "Show.3"
    );
    assert_eq!(
        add(&store, 2, target_in(&out, "Other")).await.folder,
        "Other"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_long_name_keeps_its_number_and_is_still_the_engines_own_folder_name() {
    let dir = TempDir::new("folders-long");
    let store = open(&dir);
    let out = dir.path().join("complete");
    let long = folder_name(&"x".repeat(300)).unwrap();
    assert_eq!(long.len(), MAX_FOLDER_BYTES);
    let mut seen = BTreeSet::new();
    for n in 1..=12 {
        let got = add(&store, n, target_in(&out, &long)).await;
        assert!(got.folder.len() <= MAX_FOLDER_BYTES, "{}", got.folder);
        assert_eq!(
            folder_name(&got.folder).as_deref(),
            Some(got.folder.as_str())
        );
        if n > 1 {
            assert!(
                got.folder.ends_with(&format!(".{}", n - 1)),
                "{}",
                got.folder
            );
        }
        assert!(seen.insert(got.folder.to_lowercase()));
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn adds_that_race_for_one_name_each_get_their_own() {
    let dir = TempDir::new("folders-race");
    let store = open(&dir);
    let out = dir.path().join("complete");
    let mut adds = Vec::new();
    for n in 1..=48 {
        let store = store.clone();
        let wanted = target_in(&out, "Same.Name");
        adds.push(tokio::spawn(async move { add(&store, n, wanted).await }));
    }
    let mut folders = BTreeSet::new();
    for task in adds {
        assert!(folders.insert(task.await.unwrap().folder.to_lowercase()));
    }
    let expected: BTreeSet<String> = std::iter::once("same.name".to_owned())
        .chain((1..48).map(|n| format!("same.name.{n}")))
        .collect();
    assert_eq!(folders, expected);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_fetched_nzb_is_numbered_against_every_row_and_the_disk() {
    let dir = TempDir::new("folders-fetched");
    let store = open(&dir);
    let out = dir.path().join("complete/tv");
    add(&store, 1, target_in(&out, "From.Url")).await;
    std::fs::create_dir_all(out.join("From.Url.1")).unwrap();
    let grabbing = add_grabbing(&store, 2).await;
    let staged = store.stage(nzb_bytes(2)).await.unwrap();
    let got = store
        .fetched(
            &grabbing,
            Fetch {
                nzb: staged,
                name: "From.Url".into(),
                target: target_in(&out, "From.Url"),
                bytes_total: 10,
                files_total: 1,
                dupes: fusenet_config::NoDupes::Off,
                password: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(got.folder, "From.Url.2");
    assert_eq!(stored_target(&store, &grabbing).await, got);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_that_asks_for_its_own_folder_again_keeps_it() {
    let dir = TempDir::new("folders-retarget-own");
    let store = open(&dir);
    let out = dir.path().join("complete");
    let first = add(&store, 1, target_in(&out, "Show")).await;
    let second = add(&store, 2, target_in(&out, "Show")).await;
    assert_eq!(first.folder, "Show");
    assert_eq!(second.folder, "Show.1");
    assert_eq!(
        store.retarget(&nzo(2), second.clone()).await.unwrap(),
        second
    );
    assert_eq!(store.retarget(&nzo(1), first.clone()).await.unwrap(), first);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_that_asks_for_a_folder_another_job_holds_is_numbered() {
    let dir = TempDir::new("folders-retarget-other");
    let store = open(&dir);
    let out = dir.path().join("complete");
    add(&store, 1, target_in(&out, "Show")).await;
    add(&store, 2, target_in(&out, "Other")).await;
    let got = store
        .retarget(&nzo(2), target_in(&out, "Show"))
        .await
        .unwrap();
    assert_eq!(got.folder, "Show.1");
    assert_eq!(stored_target(&store, &nzo(2)).await, got);
    assert_eq!(stored_target(&store, &nzo(1)).await.folder, "Show");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_re_pick_after_output_exists_takes_the_next_free_number() {
    let dir = TempDir::new("folders-re-pick");
    let store = open(&dir);
    let out = dir.path().join("complete");
    let had = add(&store, 1, target_in(&out, "Show")).await;
    std::fs::create_dir_all(out.join("Show")).unwrap();
    let got = store.retarget(&nzo(1), had.clone()).await.unwrap();
    assert_eq!(got.folder, "Show.1");
    std::fs::create_dir_all(out.join("Show.1")).unwrap();
    let again = store.retarget(&nzo(1), had).await.unwrap();
    assert_eq!(again.folder, "Show.2");
    store.shutdown().await.unwrap();
}
