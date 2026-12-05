//! The real binary unpacking a RAR set while it downloads: what it says, what a kill leaves, and
//! that the same command again finishes with the right files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

use crate::support;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fusenet_testserver::{ArticleSource, Faults};
use support::json::Json;
use support::*;

const PART: usize = 10_000;
const CASE: &str = "dod4-stored-multivolume";

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(40_000),
        ..Faults::default()
    }
}

/// The unpacked files `expected.sha256` of the case lists, by path.
fn expected() -> BTreeMap<String, String> {
    expected_outputs(CASE)
}

fn hex(hash: [u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn assert_output_is_the_archive(rig: &Rig) {
    assert_output_is(rig, &expected());
}

fn assert_output_is(rig: &Rig, want: &BTreeMap<String, String>) {
    let root = rig.scratch.out().join("post");
    let mut found = BTreeMap::new();
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                found.insert(name, hex(sha256_file(&path)));
            }
        }
    }
    assert_eq!(&found, want);
}

/// The index of the first event named `name`.
fn at(events: &[Json], name: &str) -> Option<usize> {
    events.iter().position(|event| event.event() == name)
}

fn left_downloading(event: &Json) -> bool {
    event.event() == "state"
        && event.get("from").str() == "downloading"
        && event.get("to").str() == "verifying"
}

#[tokio::test(flavor = "multi_thread")]
async fn the_binary_unpacks_while_downloading_and_says_so_and_the_flag_turns_it_off() {
    for direct in [true, false] {
        let rig = Rig::start(fixture_source(CASE, PART), slow(), false).await;
        let extra: &[&str] = if direct { &[] } else { &["--no-direct-unpack"] };
        let config = rig.config(&rig.setup());
        let run = run_binary(rig.download_args(&config, extra), Vec::new()).await;
        assert_eq!(run.code(), 0, "{}", run.stderr());
        let events = run.events();
        let done = events.last().unwrap();
        assert_eq!(done.event(), "completed");
        assert_eq!(done.get("direct_unpack").bool(), direct);
        assert_eq!(done.get("extracted_files").uint(), 3);
        assert_output_is_the_archive(&rig);
        match direct {
            true => {
                let began = at(&events, "direct_unpack_started").expect("it did not say it began");
                assert_eq!(events[began].get("archive").str(), "archive.part1.rar");
                let ended = events.iter().position(left_downloading).unwrap();
                assert!(began < ended, "unpacking began after the download ended");
                assert!(at(&events, "direct_unpack_discarded").is_none());
            }
            false => {
                assert!(at(&events, "direct_unpack_started").is_none());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_nine_while_a_set_unpacks_and_the_same_command_again_finish_with_the_right_files() {
    let rig = Rig::start(fixture_source(CASE, PART), slow(), false).await;
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, &[]);
    let mut child = Command::new(fusenet_binary())
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let staging = loop {
        if let Some(work) = the_work_dir(&rig.scratch) {
            let staging = work.join("early-0");
            if has_a_file(&staging) {
                break staging;
            }
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "the binary ended before it began unpacking"
        );
        assert!(Instant::now() < deadline, "no unpacking began");
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(staging.is_dir(), "a kill leaves what the unpacker had made");
    assert!(!rig.scratch.out().join("post").exists());

    rig.server.set_faults(Faults::default());
    let second = run_binary(args, Vec::new()).await;
    assert_eq!(second.code(), 0, "{}", second.stderr());
    let events = second.events();
    assert!(at(&events, "resumed").is_some(), "the second run resumed");
    assert_eq!(events.last().unwrap().get("extracted_files").uint(), 3);
    assert_output_is_the_archive(&rig);
    assert_eq!(
        std::fs::read_dir(rig.scratch.work()).unwrap().count(),
        0,
        "a finished job removes its work directory, the killed run's unpacked files with it"
    );
}

fn has_a_file(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        entry
            .file_type()
            .is_ok_and(|kind| !kind.is_dir() || has_a_file(&entry.path()))
    })
}

/// The stored set of `dod4-stored-multivolume` with its PAR2 files, and beside it a second set,
/// the compressed volumes of `dod9-rar5-compressed` under another name and with no PAR2 data.
fn two_sets() -> ArticleSource {
    let mut files = fixture_files(CASE);
    let par2: Vec<_> = files
        .iter()
        .filter(|(name, _)| name.ends_with(".par2"))
        .cloned()
        .collect();
    files.retain(|(name, _)| !name.ends_with(".par2"));
    for (name, bytes) in fixture_files("dod9-rar5-compressed") {
        if name.ends_with(".rar") {
            files.push((name.replace("archive.", "subs."), bytes));
        }
    }
    files.extend(par2);
    ArticleSource::Files {
        files,
        part_size: PART,
    }
}

fn two_sets_expected() -> BTreeMap<String, String> {
    let mut want = expected();
    want.extend(expected_outputs("dod9-rar5-compressed"));
    want
}

fn started_before_the_download_ended(events: &[Json]) -> Vec<String> {
    let ended = events.iter().position(left_downloading).unwrap();
    events[..ended]
        .iter()
        .filter(|event| event.event() == "direct_unpack_started")
        .map(|event| event.get("archive").str().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_binary_unpacks_two_sets_while_downloading_and_names_the_set_it_discards() {
    for damaged in [false, true] {
        let source = two_sets();
        let faults = if damaged {
            let file = (0..source.file_count())
                .find(|&file| source.file_name(file) == Some("archive.part3.rar"))
                .unwrap();
            Faults {
                missing: [source.message_id(file, 3)].into(),
                ..slow()
            }
        } else {
            slow()
        };
        let rig = Rig::start(source, faults, false).await;
        let config = rig.config(&rig.setup());
        let run = run_binary(rig.download_args(&config, &[]), Vec::new()).await;
        assert_eq!(run.code(), 0, "{}", run.stderr());
        let events = run.events();
        let done = events.last().unwrap();
        assert_eq!(done.get("extracted_files").uint(), 5);
        assert_eq!(done.get("direct_unpack").bool(), !damaged);
        assert_output_is(&rig, &two_sets_expected());
        let early = started_before_the_download_ended(&events);
        let discarded: Vec<&Json> = events
            .iter()
            .filter(|event| event.event() == "direct_unpack_discarded")
            .collect();
        if damaged {
            assert!(early.contains(&"subs.part01.rar".to_owned()), "{early:?}");
            let named: Vec<(&str, &str)> = discarded
                .iter()
                .map(|event| (event.get("archive").str(), event.get("reason").str()))
                .collect();
            assert_eq!(
                named,
                [
                    ("archive.part1.rar", "damaged_volume"),
                    ("subs.part01.rar", "earlier_set")
                ],
                "the set after the damaged one is unpacked after the download too"
            );
            assert_eq!(done.get("damaged_files").uint(), 1);
        } else {
            assert_eq!(early, ["archive.part1.rar", "subs.part01.rar"]);
            assert!(discarded.is_empty());
            assert_eq!(done.get("damaged_files").uint(), 0);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_binary_unpacks_an_obfuscated_post_while_downloading_and_says_what_the_set_is_called() {
    // The names are random and the first of them is the PAR2 index (the one that sorts first),
    // so what the post is can be known before its volumes are in.
    let case = "dod3-obfuscated-rar";
    let rig = Rig::start(fixture_source(case, PART), slow(), false).await;
    let config = rig.config(&rig.setup());
    let run = run_binary(rig.download_args(&config, &[]), Vec::new()).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let events = run.events();
    assert_eq!(
        started_before_the_download_ended(&events),
        ["archive.part1.rar"]
    );
    assert!(at(&events, "direct_unpack_discarded").is_none());
    assert!(events.last().unwrap().get("direct_unpack").bool());
    assert_output_is(&rig, &expected_outputs(case));
}
