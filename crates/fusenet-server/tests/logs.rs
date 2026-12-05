//! The log file of `fusenet serve` as `showlog` and `purge_log_files` use it, on a real file: where
//! it is, the end of it read at a line boundary and never whole, and the purge, which removes the
//! rolled-over files and empties the current one while the process goes on writing to it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::TempDir;
use fusenet_server::logging::{LOG_FILE, Logs};
use fusenet_server::redact::Redactor;
use tracing_subscriber::fmt::MakeWriter;

fn attached(dir: &TempDir) -> Logs {
    let logs = Logs::new(Redactor::new());
    logs.attach_file(dir.path()).unwrap();
    logs
}

/// One event as the subscriber hands it over: a whole line, in one write.
fn event(logs: &Logs, text: &str) {
    logs.make_writer()
        .write_all(format!("{text}\n").as_bytes())
        .unwrap();
}

fn current(dir: &TempDir) -> String {
    fs::read_to_string(dir.path().join("logs").join(LOG_FILE)).unwrap()
}

#[test]
fn the_path_is_known_once_the_file_is_attached() {
    let dir = TempDir::new("logs-path");
    let logs = Logs::new(Redactor::new());
    assert_eq!(logs.path(), None, "no file yet");
    logs.attach_file(dir.path()).unwrap();
    assert_eq!(
        logs.path().as_deref(),
        Some(dir.path().join("logs").join(LOG_FILE).as_path())
    );
    assert_eq!(logs.clone().path(), logs.path(), "a clone is the same log");
}

#[test]
fn a_log_with_no_file_has_no_end_and_nothing_to_purge() {
    let logs = Logs::new(Redactor::new());
    assert_eq!(logs.tail(1024).unwrap(), None);
    logs.purge().unwrap();
}

#[test]
fn a_file_that_fits_is_read_whole_and_an_empty_one_is_empty() {
    let dir = TempDir::new("logs-tail-small");
    let logs = attached(&dir);
    assert_eq!(logs.tail(1024).unwrap().as_deref(), Some(""));
    event(&logs, "first");
    event(&logs, "second");
    assert_eq!(logs.tail(1024).unwrap().as_deref(), Some("first\nsecond\n"));
    assert_eq!(
        logs.tail(13).unwrap().as_deref(),
        Some("first\nsecond\n"),
        "exactly the length of the file"
    );
}

#[test]
fn a_longer_file_gives_its_end_from_the_first_whole_line() {
    let dir = TempDir::new("logs-tail-cut");
    let logs = attached(&dir);
    for n in 0..10 {
        event(&logs, &format!("line {n}"));
    }
    // Each line is 7 bytes with its line feed: 70 in all.
    assert_eq!(
        logs.tail(21).unwrap().as_deref(),
        Some("line 7\nline 8\nline 9\n"),
        "the last three lines are 21 bytes, and the first of them starts the answer"
    );
    assert_eq!(
        logs.tail(22).unwrap().as_deref(),
        Some("line 7\nline 8\nline 9\n"),
        "one byte of the line before is not a line, so it is left out"
    );
    assert_eq!(
        logs.tail(27).unwrap().as_deref(),
        Some("line 7\nline 8\nline 9\n"),
        "six bytes of the line before are not a line either"
    );
    assert_eq!(
        logs.tail(28).unwrap().as_deref(),
        Some("line 6\nline 7\nline 8\nline 9\n")
    );
    assert_eq!(
        logs.tail(3).unwrap().as_deref(),
        Some(""),
        "no whole line in the end: nothing"
    );
}

#[test]
fn the_end_of_a_big_file_is_all_that_is_read() {
    let dir = TempDir::new("logs-tail-big");
    let logs = attached(&dir);
    let path = logs.path().unwrap();
    let line = format!("{}\n", "x".repeat(99));
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    for n in 0..60_000 {
        write!(file, "{n:07} {line}").unwrap();
    }
    drop(file);
    let size = fs::metadata(&path).unwrap().len();
    assert!(size > 6_000_000, "{size}");
    let tail = logs.tail(4 * 1024 * 1024).unwrap().unwrap();
    assert!(tail.len() <= 4 * 1024 * 1024, "{}", tail.len());
    assert!(tail.len() > 4 * 1024 * 1024 - 120, "{}", tail.len());
    assert!(tail.ends_with(&format!("0059999 {line}")));
    let first = tail.lines().next().unwrap();
    assert_eq!(first.len(), 107, "the first line is whole: {first:?}");
    assert!(first.ends_with(&"x".repeat(99)));
}

fn logs_dir(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("logs")
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_purge_removes_every_rolled_over_file_and_empties_the_current_one_and_nothing_else() {
    let dir = TempDir::new("logs-purge");
    let logs = attached(&dir);
    let logs_path = logs_dir(&dir);
    for rolled in ["fusenet.log.1", "fusenet.log.2", "fusenet.log.17"] {
        fs::write(logs_path.join(rolled), "old\n").unwrap();
    }
    for stays in [
        "notes.txt",
        "fusenet.log.old",
        "fusenet.log.1.bak",
        "fusenet.log.",
        "other.log.1",
        "fusenet.logx1",
    ] {
        fs::write(logs_path.join(stays), "keep\n").unwrap();
    }
    fs::create_dir(logs_path.join("fusenet.log.3")).unwrap();
    fs::write(logs_path.join("fusenet.log.3").join("inner"), "keep\n").unwrap();
    event(&logs, "before the purge");

    logs.purge().unwrap();

    assert_eq!(
        names(&logs_path),
        [
            "fusenet.log",
            "fusenet.log.",
            "fusenet.log.1.bak",
            "fusenet.log.3",
            "fusenet.log.old",
            "fusenet.logx1",
            "notes.txt",
            "other.log.1"
        ]
    );
    assert_eq!(
        fs::read_to_string(logs_path.join("fusenet.log.3").join("inner")).unwrap(),
        "keep\n",
        "a directory is not a log file"
    );
    assert_eq!(current(&dir), "", "the current file is empty");
    event(&logs, "after the purge");
    assert_eq!(current(&dir), "after the purge\n");
}

#[test]
fn a_purge_never_follows_a_link_out_of_the_log_directory() {
    let dir = TempDir::new("logs-purge-link");
    let logs = attached(&dir);
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "precious\n").unwrap();
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("inner.txt"), "precious\n").unwrap();
    let logs_path = logs_dir(&dir);
    symlink(&outside, logs_path.join("fusenet.log.2")).unwrap();
    symlink(&elsewhere, logs_path.join("fusenet.log.4")).unwrap();
    symlink("nowhere at all", logs_path.join("fusenet.log.5")).unwrap();
    event(&logs, "a line");

    logs.purge().unwrap();

    assert_eq!(names(&logs_path), ["fusenet.log"], "the links are gone");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "precious\n");
    assert_eq!(
        fs::read_to_string(elsewhere.join("inner.txt")).unwrap(),
        "precious\n"
    );
}

#[test]
fn a_purge_of_a_log_that_nobody_wrote_to_and_twice_in_a_row_is_the_same_empty_file() {
    let dir = TempDir::new("logs-purge-twice");
    let logs = attached(&dir);
    logs.purge().unwrap();
    logs.purge().unwrap();
    assert_eq!(current(&dir), "");
    event(&logs, "x");
    logs.purge().unwrap();
    logs.purge().unwrap();
    assert_eq!(current(&dir), "");
}

/// Writers that never stop while a purge runs: the file holds, after it, only whole lines of what
/// was written, in the order each writer wrote them and with no gap at the start (a hole of zeroes
/// is what a write at an offset the truncation left behind makes), and what was written once the
/// purge had returned is all there.
#[test]
fn lines_written_while_a_purge_runs_are_whole_and_those_written_after_it_are_all_there() {
    let dir = TempDir::new("logs-purge-race");
    let logs = Arc::new(attached(&dir));
    let stop = Arc::new(AtomicBool::new(false));
    let writers: Vec<_> = (0..4)
        .map(|writer| {
            let logs = Arc::clone(&logs);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    event(&logs, &format!("w{writer} {n:010} {}", "y".repeat(40)));
                    n += 1;
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
                n
            })
        })
        .collect();
    std::thread::sleep(std::time::Duration::from_millis(100));
    for _ in 0..20 {
        logs.purge().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    logs.purge().unwrap();
    event(&logs, "marker after the last purge");
    std::thread::sleep(std::time::Duration::from_millis(100));
    stop.store(true, Ordering::Relaxed);
    let written: Vec<u64> = writers.into_iter().map(|w| w.join().unwrap()).collect();
    assert!(written.iter().all(|n| *n > 50), "{written:?}");

    let bytes = fs::read(logs_dir(&dir).join(LOG_FILE)).unwrap();
    assert!(!bytes.contains(&0), "a hole of zeroes in the file");
    let text = String::from_utf8(bytes).unwrap();
    assert!(
        text.ends_with('\n'),
        "the file ends in the middle of a line"
    );
    let mut next = [None::<u64>; 4];
    let mut marker = false;
    for line in text.lines() {
        if line == "marker after the last purge" {
            marker = true;
            continue;
        }
        let mut parts = line.split(' ');
        let writer: usize = parts
            .next()
            .unwrap()
            .trim_start_matches('w')
            .parse()
            .unwrap();
        let n: u64 = parts.next().unwrap().parse().unwrap();
        assert_eq!(parts.next().unwrap(), "y".repeat(40), "{line}");
        assert_eq!(parts.next(), None, "{line}");
        if let Some(expected) = next[writer] {
            assert_eq!(n, expected, "writer {writer} lost or repeated a line");
        }
        next[writer] = Some(n + 1);
    }
    assert!(marker, "the line written after the last purge is gone");
    for (writer, last) in next.iter().enumerate() {
        assert_eq!(
            *last,
            Some(written[writer]),
            "writer {writer}: the lines written after the last purge are not all there"
        );
    }
}
