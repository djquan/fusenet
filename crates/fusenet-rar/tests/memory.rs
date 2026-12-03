//! What decoding costs in memory the process holds, read from the kernel's own count. Nothing
//! else runs in this binary, and these tests touch little memory when they pass, so the peak
//! is the one each test checks.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

mod support;

use std::fs;
use std::io::{self, Cursor, ErrorKind};

use fusenet_rar::{CorruptReason, OpenOptions, RarError};
use support::*;

/// The most resident memory the process has held, in bytes.
fn peak_resident() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line
        .trim_start_matches("VmHWM:")
        .trim_end_matches("kB")
        .trim()
        .parse()
        .unwrap();
    kib * 1024
}

/// Extracts a compressed RAR 5 entry of 100 zero bytes that declares a dictionary of
/// 128 KiB << `shift` and that many bytes of output.
fn extract_declaring(shift: u64) -> RarError {
    let packed = [0u8; 100];
    let entry = File5 {
        unpacked: Some(128 << 10 << shift),
        crc: None,
        compression: (1 << 7) | (shift << 10),
        ..File5::new("big.bin", &packed)
    };
    let volume = simple5(&[entry]);
    let options = OpenOptions {
        dictionary_cap: u64::MAX,
        ..OpenOptions::default()
    };
    let mut archive = open_set(vec![Cursor::new(volume)], &options).unwrap();
    archive.extract(0, &mut io::sink()).unwrap_err()
}

fn is_bad_block_header(err: &RarError) -> bool {
    matches!(
        err,
        RarError::Corrupt {
            reason: CorruptReason::BlockHeader,
            ..
        }
    )
}

#[test]
fn a_tiny_rar5_entry_that_declares_a_gib_holds_only_what_it_decodes() {
    let err = extract_declaring(13);
    assert!(is_bad_block_header(&err), "{err:?}");
    let peak = peak_resident();
    assert!(peak < 256 << 20, "peak resident memory {peak} bytes");
}

#[test]
fn a_rar5_window_the_system_will_not_give_is_an_error_and_not_an_abort() {
    // 1 TiB. Where the kernel refuses an allocation that large the decoder reports it; where it
    // grants address space freely the entry fails on its data instead.
    let err = extract_declaring(23);
    let refused = matches!(&err, RarError::Io(e) if e.kind() == ErrorKind::OutOfMemory);
    assert!(refused || is_bad_block_header(&err), "{err:?}");
}
