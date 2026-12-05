//! The server step after the engine, end to end: a real engine, store and NNTP server, and the
//! files a job leaves in its folder. A poster that hid the names of its files gets them named for
//! the folder (HP4's deobfuscation), and every rename is in the stored input of the step before the
//! first one is made.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod dispatch_kit;

use dispatch_kit::*;
use fusenet_server::domain::{Outcome, Phase};

const MKV: &str = "9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.mkv";
const SRT: &str = "9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.srt";

/// The whole post as one job: every file of the source in one NZB.
async fn add_all(rig: &Rig, n: u32) -> fusenet_server::domain::NzoId {
    let nzb = rig.source.nzb("news.test").into_bytes();
    rig.add_nzb(n, nzb, |_| {}).await
}

fn names_in(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn moving_lines(row: &fusenet_server::domain::JobRow) -> Vec<String> {
    let Phase::Finished(Outcome::Completed { report, .. }) = &row.phase else {
        panic!("{row:?}");
    };
    report
        .stage_log
        .iter()
        .find(|stage| stage.name == "Moving")
        .unwrap()
        .actions
        .clone()
}

#[tokio::test]
async fn an_obfuscated_post_is_published_under_the_folders_name_with_its_bytes_unchanged() {
    let rig = Rig::start(&[(MKV, 150_000), (SRT, 3_000), ("readme.nfo", 500)]).await;
    let id = add_all(&rig, 1).await;
    let row = rig.completed(&id).await;
    assert_eq!(
        names_in(&rig.folder(1)),
        ["Job.1.mkv", "Job.1.srt", "readme.nfo"]
    );
    for (name, file) in [("Job.1.mkv", 0), ("Job.1.srt", 1), ("readme.nfo", 2)] {
        let bytes = std::fs::read(rig.folder(1).join(name)).unwrap();
        assert_eq!(
            sha256(&bytes),
            rig.source.expected_sha256(file).unwrap(),
            "{name}"
        );
    }
    let lines = moving_lines(&row);
    assert!(
        lines.contains(&format!("Renamed {MKV} to Job.1.mkv"))
            && lines.contains(&format!("Renamed {SRT} to Job.1.srt")),
        "history says what was renamed: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("readme")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn a_post_with_its_own_names_is_published_as_it_is() {
    let rig = Rig::start(&[("Show.S01E01.720p.mkv", 150_000), ("Show.S01E01.nfo", 500)]).await;
    let id = add_all(&rig, 1).await;
    let row = rig.completed(&id).await;
    assert_eq!(
        names_in(&rig.folder(1)),
        ["Show.S01E01.720p.mkv", "Show.S01E01.nfo"]
    );
    assert!(
        !moving_lines(&row)
            .iter()
            .any(|line| line.starts_with("Renamed")),
        "{:?}",
        moving_lines(&row)
    );
}

#[tokio::test]
async fn a_post_that_already_has_a_file_named_for_the_folder_is_not_renamed_over_it() {
    let rig = Rig::start(&[(MKV, 150_000), ("Job.1.mkv", 500)]).await;
    let id = add_all(&rig, 1).await;
    rig.completed(&id).await;
    assert_eq!(names_in(&rig.folder(1)), [MKV, "Job.1.mkv"]);
    for (name, file) in [("Job.1.mkv", 1), (MKV, 0)] {
        let bytes = std::fs::read(rig.folder(1).join(name)).unwrap();
        assert_eq!(
            sha256(&bytes),
            rig.source.expected_sha256(file).unwrap(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn the_second_of_two_jobs_with_one_obfuscated_name_is_named_for_its_own_folder() {
    let rig = Rig::start(&[(MKV, 100_000)]).await;
    let first = add_all(&rig, 1).await;
    rig.completed(&first).await;
    let second = rig
        .add_nzb(2, rig.source.nzb("news.test").into_bytes(), |job| {
            job.target.folder = "Job.2".into();
        })
        .await;
    rig.completed(&second).await;
    assert_eq!(names_in(&rig.folder(1)), ["Job.1.mkv"]);
    assert_eq!(names_in(&rig.folder(2)), ["Job.2.mkv"]);
}

#[tokio::test]
async fn permissions_in_the_settings_are_on_the_folder_and_its_files_when_history_says_completed() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::with(Setup {
        permissions: Some("0770"),
        ..Setup::new(&[("a.bin", 120_000), ("b.nfo", 500)])
    })
    .await;
    let id = add_all(&rig, 1).await;
    rig.completed(&id).await;
    let bits =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(bits(&rig.folder(1)), 0o770);
    assert_eq!(bits(&rig.folder(1).join("a.bin")), 0o660);
    assert_eq!(bits(&rig.folder(1).join("b.nfo")), 0o660);
}
