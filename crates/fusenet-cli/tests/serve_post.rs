//! What a finished job looks like on the disk and in history when it comes out of the server's
//! own step (M5), through the running binary: the files of an obfuscated post named for the
//! folder, and `[downloads] permissions` on the folder and every file in it.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_post::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;

use std::os::unix::fs::PermissionsExt;

use support::stack::{Make, Stack};

const MKV: &str = "9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.mkv";
const SRT: &str = "9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.srt";

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn an_obfuscated_post_is_named_for_its_folder_in_history_and_on_the_disk() {
    let stack = Stack::start(
        "post-deobfuscate",
        Make {
            files: vec![(MKV, 200_000), (SRT, 3_000), ("readme.nfo", 500)],
            part_size: 50_000,
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Obfuscated.Show.S01E01").await;
    let slot = stack.completed(&id).await;
    let folder = stack.folder("Obfuscated.Show.S01E01");
    assert_eq!(slot.get("storage").str(), folder.to_str().unwrap());
    assert_eq!(slot.get("name").str(), "Obfuscated.Show.S01E01");
    assert_eq!(
        names_in(&folder),
        [
            "Obfuscated.Show.S01E01.mkv",
            "Obfuscated.Show.S01E01.srt",
            "readme.nfo"
        ]
    );
    for (name, file) in [
        ("Obfuscated.Show.S01E01.mkv", 0),
        ("Obfuscated.Show.S01E01.srt", 1),
        ("readme.nfo", 2),
    ] {
        let bytes = std::fs::read(folder.join(name)).unwrap();
        assert_eq!(
            sha256(&bytes),
            stack.source.expected_sha256(file).unwrap(),
            "{name}"
        );
    }
    let moving = slot
        .get("stage_log")
        .arr()
        .iter()
        .find(|stage| stage.get("name").str() == "Moving")
        .expect("a Moving stage");
    let lines: Vec<&str> = moving
        .get("actions")
        .arr()
        .iter()
        .map(|line| line.str())
        .collect();
    assert!(
        lines.contains(&format!("Renamed {MKV} to Obfuscated.Show.S01E01.mkv").as_str()),
        "{lines:?}"
    );
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

fn bits(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// The post of `fixtures/e2e/dod3-obfuscated-rar`: a RAR set with PAR2 data, which unpacks to
/// `movie.bin`, `readme.txt` and `sub/extra.bin`.
async fn rar_stack(name: &str, downloads: &str) -> Stack {
    Stack::start(
        name,
        Make {
            fixture: Some("dod3-obfuscated-rar"),
            part_size: 10_000,
            downloads: downloads.to_owned(),
            ..Make::default()
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn permissions_are_set_on_the_folder_the_folders_in_it_and_every_file() {
    let stack = rar_stack("post-permissions", "permissions = \"0750\"\n").await;
    let id = stack.add("Some.Show.S01E01").await;
    stack.completed(&id).await;
    let folder = stack.folder("Some.Show.S01E01");
    assert_eq!(
        names_in(&folder),
        ["movie.bin", "readme.txt", "sub"],
        "the post, as the engine unpacked it"
    );
    assert_eq!(bits(&folder), 0o750);
    assert_eq!(bits(&folder.join("sub")), 0o750);
    for file in ["movie.bin", "readme.txt", "sub/extra.bin"] {
        assert_eq!(bits(&folder.join(file)), 0o640, "{file}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_mode_is_the_mode_of_the_next_job_with_no_restart() {
    let stack = rar_stack("post-permissions-reload", "permissions = \"0750\"\n").await;
    let first = stack.add("First.Job").await;
    stack.completed(&first).await;
    assert_eq!(bits(&stack.folder("First.Job")), 0o750);

    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    assert!(text.contains("permissions = \"0750\""), "{text}");
    std::fs::write(
        &stack.serve.config,
        text.replace("permissions = \"0750\"", "permissions = \"0775\""),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    let second = stack.add("Second.Job").await;
    stack.completed(&second).await;
    let folder = stack.folder("Second.Job");
    assert_eq!(bits(&folder), 0o775);
    assert_eq!(bits(&folder.join("sub/extra.bin")), 0o664);
    assert_eq!(
        bits(&stack.folder("First.Job")),
        0o750,
        "a finished job is left alone"
    );
}
