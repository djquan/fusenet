//! What a run that was killed in the middle of a copy leaves to the next. It starts a process, so it is
//! not among the unit tests: until a child execs it shares every file that is open here, and a journal
//! that another test closed meanwhile would still be locked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use fusenet::fuzzing::files::copy;

const MIB: usize = 1 << 20;

fn listed(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Run as a process of its own by the test below, it dies in the middle of a copy.
#[test]
#[ignore = "the process that the test of a killed run starts"]
fn child_dies_in_the_middle_of_a_copy() {
    let dir = PathBuf::from(std::env::var_os("FUSENET_TEST_COPY_IN").unwrap());
    let chunks = std::cell::Cell::new(0);
    let killed_after_two = || {
        chunks.set(chunks.get() + 1);
        if chunks.get() > 2 {
            std::process::abort();
        }
        false
    };
    let _ = copy(&dir.join("a"), &dir.join("b"), &killed_after_two);
}

/// The next run has another process id, but for one in a container.
#[test]
fn a_half_copy_goes_whatever_process_left_it() {
    let dir = std::env::temp_dir().join(format!("fusenet-copy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a"), vec![1u8; 3 * MIB]).unwrap();
    let killed = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "child_dies_in_the_middle_of_a_copy"])
        .env("FUSENET_TEST_COPY_IN", &dir)
        .output()
        .unwrap();
    assert!(!killed.status.success());
    assert_eq!(listed(&dir).len(), 2, "the killed run left its half copy");

    copy(&dir.join("a"), &dir.join("b"), &|| false).unwrap();
    assert_eq!(listed(&dir), ["a", "b"], "the half copy is gone");
    fs::remove_dir_all(&dir).unwrap();
}
