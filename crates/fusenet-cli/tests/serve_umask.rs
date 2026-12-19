//! `fusenet serve --umask`: the modes of what a job makes follow the mask the flag gives, not the
//! one the server was started with, and the data directory stays private under any mask.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;

use support::serve::{Opts, Serve, mode_of};
use support::stack::{Make, Stack};

/// Runs one job to the end on a server started with `--umask <mask>`, and says the modes of its
/// category folder, its finished folder and each file in it.
async fn modes_of_a_finished_job(name: &str, mask: &str) -> (u32, u32, Vec<(String, u32)>) {
    let stack = Stack::start(
        name,
        Make {
            files: vec![("a.bin", 1000), ("b.bin", 700)],
            part_size: 500,
            args: vec!["--umask".into(), mask.into()],
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Some.Show.S01E01").await;
    stack.completed(&id).await;
    let folder = stack.folder("Some.Show.S01E01");
    let mut files: Vec<(String, u32)> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, mode_of(&path))
        })
        .collect();
    files.sort();
    let category = mode_of(folder.parent().unwrap());
    (category, mode_of(&folder), files)
}

fn named(files: &[(String, u32)]) -> Vec<&str> {
    files.iter().map(|(name, _)| name.as_str()).collect()
}

#[tokio::test]
async fn a_umask_of_002_leaves_what_a_job_makes_writable_by_the_group() {
    let (category, folder, files) = modes_of_a_finished_job("umask-002", "002").await;
    assert_eq!(category, 0o775);
    assert_eq!(folder, 0o775);
    assert_eq!(named(&files), ["a.bin", "b.bin"]);
    for (name, mode) in &files {
        assert_eq!(*mode, 0o664, "{name}");
    }
}

#[tokio::test]
async fn a_umask_of_027_keeps_what_a_job_makes_from_everyone_outside_the_group() {
    let (category, folder, files) = modes_of_a_finished_job("umask-027", "027").await;
    assert_eq!(category, 0o750);
    assert_eq!(folder, 0o750);
    assert_eq!(named(&files), ["a.bin", "b.bin"]);
    for (name, mode) in &files {
        assert_eq!(*mode, 0o640, "{name}");
    }
}

#[tokio::test]
async fn the_data_directory_stays_private_under_a_umask_of_000() {
    let mut serve = Serve::start(
        "umask-000-data",
        Opts {
            args: vec!["--umask".into(), "000".into()],
            ..Opts::default()
        },
    )
    .await;
    let data = serve.data_dir();
    assert_eq!(mode_of(&data), 0o700);
    for file in [
        "config.toml",
        "fusenet.db",
        "fusenet.lock",
        "fusenet.running",
        "logs/fusenet.log",
    ] {
        assert_eq!(mode_of(&data.join(file)), 0o600, "{file}");
    }
    for dir in ["logs", "nzb", "nzb/tmp"] {
        assert_eq!(mode_of(&data.join(dir)), 0o700, "{dir}");
    }
    for extra in ["fusenet.db-wal", "fusenet.db-shm"] {
        let path: &Path = &data.join(extra);
        if path.exists() {
            assert_eq!(mode_of(path), 0o600, "{extra}");
        }
    }
    serve.stop().await;
}
