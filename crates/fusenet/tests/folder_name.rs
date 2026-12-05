//! The folder-name rule a caller can use before it submits a job: what the engine would call
//! the job's folder is what the caller gets.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet::{MAX_FOLDER_BYTES, folder_name};
use support::Scratch;

#[test]
fn every_text_that_has_a_folder_name_can_be_made_into_a_directory() {
    let scratch = Scratch::new("folder-name");
    let long = "x".repeat(1000);
    let wide = "\u{e9}".repeat(300);
    let texts = [
        "Show.S01E01.1080p",
        "AC/DC: Live",
        "../../etc/passwd",
        "a\\b\\c",
        "tab\there\nand\0nul",
        "  spaced out  ",
        "\u{1f600}\u{6f22}\u{5b57}",
        "...",
        "-rf",
        &long,
        &wide,
    ];
    for text in texts {
        let Some(name) = folder_name(text) else {
            continue;
        };
        assert!(name.len() <= MAX_FOLDER_BYTES, "{text:?}");
        let made = scratch.root.join(&name);
        std::fs::create_dir(&made).unwrap_or_else(|e| panic!("{text:?} as {name:?}: {e}"));
        assert_eq!(
            made.parent(),
            Some(scratch.root.as_path()),
            "{text:?} as {name:?} left the directory it was made in"
        );
    }
}

#[test]
fn a_text_that_is_only_dots_separators_and_underscores_has_no_folder_name() {
    for text in ["", "..", "/", "\\\\", "_/_", " . "] {
        assert_eq!(folder_name(text), None, "{text:?}");
    }
}
