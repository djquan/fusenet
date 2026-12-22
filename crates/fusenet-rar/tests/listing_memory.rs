//! What listing an archive of many files takes in memory: the growth of the resident set of this
//! process, which runs no other test.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

mod support;

use std::io::Cursor;

use fusenet_rar::{Archive, OpenOptions, VolumeSet};
use support::*;

/// The resident memory of the process, in bytes.
fn resident() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
    let kib = line.unwrap().trim().trim_end_matches("kB").trim();
    kib.parse::<usize>().unwrap() * 1024
}

/// A header can be 16 bytes, so what each entry takes decides what a small archive can make the
/// listing hold.
#[test]
fn an_entry_takes_less_than_two_hundred_bytes() {
    const ENTRIES: usize = 300_000;
    let mut volume = archive5(&[main5(None)]);
    for number in 0..ENTRIES {
        let name = format!("{number:x}");
        let file = File5 {
            crc: None,
            ..File5::new(&name, b"")
        };
        volume.extend(file.build());
    }
    volume.extend(end5(false));

    let set = VolumeSet::new(vec![Cursor::new(volume)], None).unwrap();
    let mut archive = Archive::open(set, &OpenOptions::default()).unwrap();
    let before = resident();
    archive.list_all().unwrap();
    let each = resident().saturating_sub(before) / ENTRIES;
    assert_eq!(archive.entries().len(), ENTRIES);
    println!("{each} bytes an entry");
    assert!(each < 200, "{each} bytes an entry");
}
