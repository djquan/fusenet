//! The RAR 5.0 decoder reads blocks ahead of the one it writes and decodes them on other
//! threads. These tests pin what that must not change: a wrong stored checksum is still found
//! after the bytes have streamed out, and a damaged block is the error reported even when the
//! read-ahead has already failed to read what comes after it.
//!
//! They use `rar5-bench-64m`: one entry of 64 blocks of about 17 KB each, so every block but
//! the first goes to a helper.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fusenet_rar::{Archive, Checksum, CorruptReason, OpenOptions, RarError, VolumeSet};
use sha2::{Digest, Sha256};
use support::blocks5;

const CASE: &str = "rar5-bench-64m";

fn archive_bytes() -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar")
            .join(CASE)
            .join("archive.rar"),
    )
    .unwrap()
}

fn expected_sha256() -> String {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar")
            .join(CASE)
            .join("expected.sha256"),
    )
    .unwrap();
    text.split_whitespace().next().unwrap().to_owned()
}

fn open<R: Read + Seek>(volume: R) -> Archive<VolumeSet<R>> {
    let mut archive = Archive::open(
        VolumeSet::new(vec![volume], None).unwrap(),
        &OpenOptions::default(),
    )
    .unwrap();
    archive.list_all().unwrap();
    archive
}

fn read_vint(bytes: &[u8], at: &mut usize) -> u64 {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = bytes[*at];
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

/// Where the only file block starts, where its header ends, and where its data ends.
fn file_block(bytes: &[u8]) -> (usize, usize, usize) {
    let mut start = support::SIG5.len();
    for (kind, block) in blocks5(bytes) {
        if kind == 2 {
            let mut at = start + 4;
            let size = read_vint(bytes, &mut at) as usize;
            let header_end = at + size;
            return (start, header_end, start + block.len());
        }
        start += block.len();
    }
    panic!("no file block");
}

/// Offsets and lengths, headers included, of the compressed blocks in `data`.
fn compressed_blocks(data: &[u8]) -> Vec<(usize, usize)> {
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let flags = data[at];
        let size_bytes = usize::from((flags >> 3) & 7) + 1;
        let mut raw = [0u8; 4];
        raw[..size_bytes].copy_from_slice(&data[at + 2..at + 2 + size_bytes]);
        let len = 2 + size_bytes + u32::from_le_bytes(raw) as usize;
        blocks.push((at, len));
        at += len;
        if flags & 0x40 != 0 {
            break;
        }
    }
    blocks
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn a_wrong_stored_crc_is_found_after_every_byte_streamed_out() {
    let mut bytes = archive_bytes();
    let Some(Checksum::Crc32(crc)) = open(Cursor::new(bytes.clone())).entries()[0].checksum else {
        panic!("the fixture stores a CRC32");
    };
    let (start, header_end, _) = file_block(&bytes);
    let header = &mut bytes[start..header_end];
    let at = header
        .windows(4)
        .position(|w| w == crc.to_le_bytes())
        .unwrap();
    header[at..at + 4].copy_from_slice(&(crc ^ 1).to_le_bytes());
    let header_crc = crc32fast::hash(&header[4..]);
    header[..4].copy_from_slice(&header_crc.to_le_bytes());

    let mut archive = open(Cursor::new(bytes));
    let mut out = Vec::new();
    let result = archive.extract(0, &mut out);
    assert!(
        matches!(result, Err(RarError::ChecksumMismatch { entry: 0 })),
        "{result:?}"
    );
    assert_eq!(out.len() as u64, archive.entries()[0].unpacked_size);
    assert_eq!(
        sha256_hex(&out),
        expected_sha256(),
        "the data itself was right"
    );
}

/// A volume that cannot be read from `from` on, and says whether anything tried.
struct Unreadable {
    inner: Cursor<Vec<u8>>,
    from: u64,
    to: u64,
    tried: Arc<AtomicBool>,
}

impl Read for Unreadable {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let at = self.inner.position();
        if at < self.to && at + buf.len() as u64 > self.from {
            self.tried.store(true, Ordering::SeqCst);
            return Err(io::Error::other("the disk went away"));
        }
        self.inner.read(buf)
    }
}

impl Seek for Unreadable {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn a_damaged_block_is_reported_even_when_reading_ahead_failed_after_it() {
    let mut bytes = archive_bytes();
    let (_, data_start, data_end) = file_block(&bytes);
    let blocks = compressed_blocks(&bytes[data_start..data_end]);
    // Wreck the second half of block 1's codes. Its tables are untouched, so the damage is a
    // decode error, not a refused header.
    let (offset, len) = blocks[1];
    let wreck = data_start + offset + len / 2..data_start + offset + len;
    bytes[wreck].fill(0xFF);

    let mut archive = open(Cursor::new(bytes.clone()));
    let damaged = archive.extract(0, &mut io::sink()).unwrap_err();
    // All ones read as the longest codes until they run past the block's end.
    assert!(
        matches!(
            damaged,
            RarError::Corrupt {
                volume: 0,
                reason: CorruptReason::BlockTruncated
            }
        ),
        "{damaged:?}"
    );

    // The packed data is read in pieces of 64 KiB. Blocks 0 and 1 are in the first; the
    // read-ahead reaches into the second, which cannot be read.
    let unreadable_from = 64 * 1024;
    assert!(blocks[1].0 + blocks[1].1 <= unreadable_from);
    assert!(blocks[3].0 + blocks[3].1 > unreadable_from);
    let tried = Arc::new(AtomicBool::new(false));
    let mut archive = open(Unreadable {
        inner: Cursor::new(bytes),
        from: (data_start + unreadable_from) as u64,
        to: data_end as u64,
        tried: Arc::clone(&tried),
    });
    let error = archive.extract(0, &mut io::sink()).unwrap_err();
    assert!(
        tried.load(Ordering::SeqCst),
        "the read-ahead reached the bad part"
    );
    assert_eq!(format!("{error:?}"), format!("{damaged:?}"));
}
