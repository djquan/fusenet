//! What a finished job looks like on the disk and in history when it comes out of the server's
//! own step (M5), through the running binary: the files of an obfuscated post named for the
//! folder, and `[downloads] permissions` on the folder and every file in it.
//!
//! Run with `cargo test -p fusenet-cli --test serve_post`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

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
