//! Archives that are large in what they hold or how they are cut, built in the test.

use std::time::{Duration, Instant};

use super::archives::{rar5_block, stored_entry, vint};
use super::support::{Rig, finished, names};
use crate::options::PostProcess;

/// A one-volume RAR 5 archive of `count` one-byte entries that are all called `name`.
fn same_named_rar5(name: &str, count: usize) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(rar5_block(1, &vint(0), None));
    let block = stored_entry(name, b"x");
    for _ in 0..count {
        out.extend_from_slice(&block);
    }
    out.extend(rar5_block(5, &vint(0), None));
    out
}

#[test]
fn twenty_thousand_entries_of_one_name_unpack_each_under_its_own_number_in_seconds() {
    let count = 20_000;
    let mut rig = Rig::new("same-named");
    rig.add_bytes("bomb.rar", &same_named_rar5("a", count));
    let started = Instant::now();
    let done = finished(rig.run(PostProcess::Unpack).0);
    let took = started.elapsed();
    let mut want: Vec<String> = (1..count).map(|n| format!("a.{n}")).collect();
    want.push("a".to_owned());
    want.sort();
    assert_eq!(names(&done.results), want);
    // Numbering each name by trying every number from 1 took 111 s here in a debug build.
    assert!(took < Duration::from_secs(20), "{took:?}");
}
