//! Archives that are large in what they hold or how they are cut, built in the test.

use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use super::archives::{rar5_block, stored_entry, stored_rar5, vint};
use super::support::{Rig, finished, names};
use crate::options::PostProcess;
use crate::postprocess::Update;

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
    // timing: numbering each name by trying every number from 1 took 111 s here in a debug
    // build, and this takes 0.45 s idle, so a slow machine has 44 times over.
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// The name of the one file that volume or archive `number` stores, which it also holds.
fn member(number: usize) -> String {
    format!("f{number:05}.txt")
}

/// Volume `number` of a RAR 5 set of `count` volumes, which stores [`member`] `number`.
fn volume_rar5(number: usize, count: usize) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    let mut main = vint(if number == 0 { 0x1 } else { 0x3 });
    if number > 0 {
        main.extend(vint(number as u64));
    }
    out.extend(rar5_block(1, &main, None));
    let name = member(number);
    out.extend(stored_entry(&name, name.as_bytes()));
    out.extend(rar5_block(5, &vint(u64::from(number + 1 < count)), None));
    out
}

/// How many files under `dir` the process has open.
#[cfg(target_os = "linux")]
fn open_under(dir: &std::path::Path) -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|target| target.starts_with(dir))
        .count()
}

/// Unpacks the rig's files, checks that each file made holds its own name, and returns their
/// names and the most of the job's files that were open at once whenever post-processing
/// reported progress. That count is only taken on Linux, and is 0 elsewhere.
fn unpack_counting_open(rig: &Rig) -> (Vec<String>, usize) {
    let most = AtomicUsize::new(0);
    let observe = |_: Update| {
        #[cfg(target_os = "linux")]
        most.fetch_max(
            open_under(&rig.work.files),
            std::sync::atomic::Ordering::Relaxed,
        );
        true
    };
    let done = finished(rig.processor(PostProcess::Unpack).run(&observe));
    for result in &done.results {
        let name = result.relative.to_string_lossy();
        assert_eq!(std::fs::read(&result.path).unwrap(), name.as_bytes());
    }
    (names(&done.results), most.into_inner())
}

#[test]
fn a_set_of_more_volumes_than_a_process_may_often_open_unpacks_with_one_volume_open_at_a_time() {
    let count = 1_100;
    let mut rig = Rig::new("many-volumes");
    for number in 0..count {
        let name = format!("big.part{:04}.rar", number + 1);
        rig.add_bytes(&name, &volume_rar5(number, count));
    }
    let (made, most_open) = unpack_counting_open(&rig);
    assert_eq!(made, (0..count).map(member).collect::<Vec<_>>());
    assert!(most_open <= 1, "{most_open} volumes open at once");
}

#[test]
fn more_archives_than_a_process_may_often_open_unpack_one_at_a_time() {
    let count = 1_100;
    let mut rig = Rig::new("many-archives");
    for number in 0..count {
        let name = member(number);
        rig.add_bytes(
            &format!("a{number:05}.rar"),
            &stored_rar5(&[(&name, name.as_bytes())]),
        );
    }
    let (made, most_open) = unpack_counting_open(&rig);
    assert_eq!(made, (0..count).map(member).collect::<Vec<_>>());
    assert!(most_open <= 1, "{most_open} archives open at once");
}
