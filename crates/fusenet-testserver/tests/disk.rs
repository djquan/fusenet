//! `DiskFiller` on a real filesystem: what it holds, the size it says a job must claim, and the
//! lock that keeps two fillers apart.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use fusenet_testserver::{DiskFiller, MOST_FILLED};

/// A fresh directory under the target's temporary one: the filesystem the lock is taken on, and
/// the one the filler is written to.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("disk-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn shared() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

#[test]
fn a_filler_holds_what_it_says_and_a_claim_that_is_too_big_with_it_fits_without_it() {
    let dir = scratch("holds");
    let before = fs4::available_space(&dir).unwrap();
    let filler = DiskFiller::fill(&shared(), &dir).unwrap();

    assert_eq!(filler.filled(), MOST_FILLED.min(before / 4));
    assert!(filler.filled() > 0);
    let file = dir.join("filler.bin");
    assert_eq!(std::fs::metadata(&file).unwrap().len(), filler.filled());

    let margin = filler.filled() / 2;
    let with = fs4::available_space(&dir).unwrap();
    assert!(
        with + margin / 2 < filler.claim(),
        "a job of {} bytes must not fit with {with} free",
        filler.claim()
    );

    filler.release().unwrap();
    assert!(!file.exists());
    filler.release().unwrap();
    let without = fs4::available_space(&dir).unwrap();
    assert!(
        without > filler.claim() + margin / 2,
        "a job of {} bytes must fit with {without} free",
        filler.claim()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dropping_a_filler_removes_its_file() {
    let dir = scratch("drop");
    let filler = DiskFiller::fill(&shared(), &dir).unwrap();
    assert!(dir.join("filler.bin").exists());
    drop(filler);
    assert!(!dir.join("filler.bin").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_second_filler_waits_until_the_first_is_dropped() {
    let first_dir = scratch("first");
    let second_dir = scratch("second");
    let first = DiskFiller::fill(&shared(), &first_dir).unwrap();

    let (done, filled) = mpsc::channel();
    let waiting = thread::spawn({
        let second_dir = second_dir.clone();
        move || {
            let second = DiskFiller::fill(&shared(), &second_dir).unwrap();
            done.send(()).unwrap();
            second
        }
    });
    assert!(
        filled.recv_timeout(Duration::from_millis(500)).is_err(),
        "the second filler took the filesystem while the first held it"
    );
    assert!(
        !second_dir.join("filler.bin").exists(),
        "the second filler wrote before it had the lock"
    );

    drop(first);
    filled
        .recv_timeout(Duration::from_secs(60))
        .expect("the second filler never got the filesystem");
    drop(waiting.join().unwrap());
    std::fs::remove_dir_all(&first_dir).unwrap();
    std::fs::remove_dir_all(&second_dir).unwrap();
}
