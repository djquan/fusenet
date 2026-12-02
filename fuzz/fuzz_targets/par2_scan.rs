#![no_main]

use std::io::Cursor;

use fusenet_par2::{RecoverySet, scan};
use libfuzzer_sys::fuzz_target;
use md5::{Digest, Md5};

const MAGIC: &[u8; 8] = b"PAR2\0PKT";

/// Scans, merges and verifies `data`, checking the invariants the engine relies on.
fn exercise(data: &[u8]) {
    let Ok(scan) = scan(&mut Cursor::new(data)) else {
        return;
    };
    assert!(scan.corrupt_packets as usize <= data.len());
    // Twice, so the merge path that dedupes repeated packets runs on every input.
    let Ok(set) = RecoverySet::from_scans([scan.clone(), scan]) else {
        return;
    };
    assert!(set.slice_size >= 4 && set.slice_size.is_multiple_of(4));
    for file in &set.files {
        assert_eq!(file.slices.len() as u64, file.length.div_ceil(set.slice_size));
        assert_eq!(set.file(file.id).map(|f| f.id), Some(file.id));
        let candidates = set.candidates(file.hash_16k, file.length).count();
        assert!(candidates >= 1);
        assert_eq!(set.identify(file.hash_16k, file.length).is_some(), candidates == 1);
    }
    for block in &set.recovery_blocks {
        assert_eq!(block.source, 0);
        assert!(block.offset + set.slice_size <= data.len() as u64);
    }
    // Padding the last slice costs up to a slice of hashing, so keep fuzzing fast.
    if set.slice_size <= 1 << 20 {
        for file in set.files.iter().take(4) {
            let _ = set.verify_file(file.id, Cursor::new(data));
        }
    }
}

/// Recomputes the MD5 of every packet that is framed well enough to find, so mutated inputs get
/// past the checksum and reach the body parsers.
fn fix_hashes(buf: &mut [u8]) {
    let mut pos = 0;
    while let Some(found) = buf[pos..].windows(MAGIC.len()).position(|w| w == MAGIC) {
        let start = pos + found;
        pos = start + 1;
        let Some(header) = buf.get(start..start + 64) else {
            return;
        };
        let length = u64::from_le_bytes(header[8..16].try_into().unwrap_or([0; 8]));
        let Ok(length) = usize::try_from(length) else {
            continue;
        };
        if length < 64 || !length.is_multiple_of(4) || length > buf.len() - start {
            continue;
        }
        let digest = Md5::digest(&buf[start + 32..start + length]);
        buf[start + 16..start + 32].copy_from_slice(&digest);
        pos = start + length;
    }
}

fuzz_target!(|data: &[u8]| {
    exercise(data);
    let mut fixed = data.to_vec();
    fix_hashes(&mut fixed);
    if fixed != data {
        exercise(&fixed);
    }
});
