//! A set of many volumes unpacked while it downloads keeps only a few files open at once, so a
//! post of more volumes than the process may have open files does not fail.
//!
//! The test counts the process's open file descriptors while the job runs. It is the only test
//! in this binary, so nothing else opens files meanwhile.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use fusenet::{JobEvent, PostProcess};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const VOLUMES: usize = 64;
const VOLUME_DATA: usize = 4_000;

fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A RAR 5.0 block: CRC32, size, then `body`, then `data`.
fn block(body: &[u8], data: &[u8]) -> Vec<u8> {
    let mut sized = vint(body.len() as u64);
    sized.extend_from_slice(body);
    let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
    out.extend(sized);
    out.extend_from_slice(data);
    out
}

/// Volume `number` of a stored RAR 5.0 set, holding one whole file of its own.
fn volume(number: usize, name: &str, data: &[u8], last: bool) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();

    let mut main = vec![1, 0];
    if number == 0 {
        main.push(0x01);
    } else {
        main.push(0x03);
        main.extend(vint(number as u64));
    }
    out.extend(block(&main, &[]));

    let mut file = vec![2, 0x02];
    file.extend(vint(data.len() as u64));
    file.push(0x04);
    file.extend(vint(data.len() as u64));
    file.extend(vint(0o644));
    file.extend(crc32fast::hash(data).to_le_bytes());
    file.extend([0, 1]);
    file.extend(vint(name.len() as u64));
    file.extend_from_slice(name.as_bytes());
    out.extend(block(&file, data));

    out.extend(block(&[5, 0, u8::from(!last)], &[]));
    out
}

/// Files by name, with their bytes.
type Named = Vec<(String, Vec<u8>)>;

/// The set's volumes, and the files it holds.
fn many_volumes() -> (Named, Named) {
    (0..VOLUMES)
        .map(|number| {
            let name = format!("f{number:02}.bin");
            let data = noise(number as u64 + 1, VOLUME_DATA);
            let bytes = volume(number, &name, &data, number + 1 == VOLUMES);
            (
                (format!("many.part{:02}.rar", number + 1), bytes),
                (name, data),
            )
        })
        .unzip()
}

fn open_descriptors() -> usize {
    let dir = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    std::fs::read_dir(dir).unwrap().count()
}

#[tokio::test]
async fn a_set_of_many_volumes_unpacked_while_it_downloads_keeps_few_files_open() {
    let (volumes, contents) = many_volumes();
    let source = ArticleSource::Files {
        files: volumes,
        part_size: 10_000,
    };
    let slow = Faults {
        slow_bytes_per_sec: Some(40_000),
        ..Faults::default()
    };
    let rig = Rig::start(source, slow, false, 4).await;
    let before = open_descriptors();

    let (done, most) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let counting = std::thread::spawn({
        let (done, most) = (Arc::clone(&done), Arc::clone(&most));
        move || {
            while !done.load(Ordering::Relaxed) {
                most.fetch_max(open_descriptors(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    done.store(true, Ordering::Relaxed);
    counting.join().unwrap();

    let report = result.unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, JobEvent::DirectUnpackStarted { .. }))
    );
    assert!(report.direct_unpack, "the set was unpacked as it came");
    assert_eq!(report.extracted_files as usize, VOLUMES);
    for (name, data) in &contents {
        assert_eq!(sha256_file(&rig.output(name)), sha256(data), "{name}");
    }
    let opened = most.load(Ordering::Relaxed).saturating_sub(before);
    assert!(
        opened < VOLUMES / 2,
        "{opened} files were open at once for a set of {VOLUMES} volumes"
    );
}
