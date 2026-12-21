//! Files that wait for a last article from a slow or absent server do not each keep a file open,
//! so a post of more files than the process may have open does not fail while a backup is away.
//!
//! The test counts the process's open file descriptors. It is the only test in this binary, so
//! nothing else opens files meanwhile.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;

use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const FILES: usize = 256;
const PART: usize = 10_000;

fn open_descriptors() -> usize {
    let dir = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    std::fs::read_dir(dir).unwrap().count()
}

/// Two articles a file. The primary lacks the second of each, and the backup holds its answers.
#[tokio::test]
async fn files_that_wait_for_a_backups_article_do_not_each_stay_open() {
    let source = ArticleSource::Files {
        files: (0..FILES)
            .map(|n| (format!("f{n:03}.bin"), noise(n as u64 + 1, 2 * PART - 7)))
            .collect(),
        part_size: PART,
    };
    let second: HashSet<String> = (0..FILES).map(|file| source.message_id(file, 2)).collect();
    let primary = Faults {
        missing: second.clone(),
        ..Faults::default()
    };
    let backup = Faults {
        hold: second,
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![primary, backup], 4, holding()).await;
    let before = open_descriptors();
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    until("every first article to be written", || {
        progress.borrow().segments_done as usize == FILES
    })
    .await;
    let opened = open_descriptors().saturating_sub(before);
    assert!(
        opened < FILES / 2,
        "{opened} files were open at once for {FILES} files that wait for an article"
    );

    farm.servers[1].set_faults(Faults::default());
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
}
