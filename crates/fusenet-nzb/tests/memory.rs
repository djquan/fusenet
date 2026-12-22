//! What a large NZB takes in memory while it is parsed: the peak resident set of this process, which
//! runs no other test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(target_os = "linux")]

use std::fmt::Write as _;

/// A figure of `/proc/self/status`, in bytes.
fn status(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix(name));
    let kib = line.unwrap().trim().trim_end_matches("kB").trim();
    kib.parse::<usize>().unwrap() * 1024
}

/// A post of a million articles is 100 MB of NZB, and its message-ids are half of it. They are held
/// once, with little beside them.
#[test]
fn a_segment_takes_its_message_id_and_little_more() {
    const SEGMENTS: usize = 300_000;
    let id = |number: usize| format!("part{number:07}.abcdefghijklmn@example.invalid");
    let mut text = String::from(r#"<nzb><file subject="a"><segments>"#);
    for number in 1..=SEGMENTS {
        let id = id(number);
        write!(
            text,
            r#"<segment bytes="700000" number="{number}">{id}</segment>"#
        )
        .unwrap();
    }
    text.push_str("</segments></file></nzb>");

    // Makes the peak what is resident now.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let nzb = fusenet_nzb::parse(text.as_bytes()).unwrap();
    let each = status("VmHWM:").saturating_sub(before) / SEGMENTS;

    assert_eq!(nzb.files[0].segments.len(), SEGMENTS);
    println!(
        "{each} bytes a segment at the peak, its id is {}",
        id(1).len()
    );
    assert!(
        each <= id(1).len() + 32,
        "{each} bytes a segment, whose id is {}",
        id(1).len()
    );
}
