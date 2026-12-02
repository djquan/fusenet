#![no_main]

//! Feeds arbitrary bytes to the RAR 5.0 decompressor as the packed data of an entry.
//!
//! The input is a few parameter bytes and then the packed bytes. The target wraps them in a
//! valid archive, with correct header CRCs and no data checksum, so every input reaches the
//! decoder instead of dying at a header check, and extracts through the public API, which is
//! how the decoder is reached in production. The first parameter bytes pick a dictionary from
//! 128 KiB to 1 MiB (the decoder widens it to its minimum window), the algorithm version, the
//! unpacked size, and whether the packed bytes are split into two entries of one solid chain.
//! Both entries are extracted in order, and then a fresh archive extracts only the second, which
//! decodes the first into a sink.
//!
//! The writer stops accepting bytes after 32 MiB, so a tiny stream of long matches cannot run
//! for minutes.

use std::io::{Cursor, Write};

use fusenet_rar::{Archive, OpenOptions, VolumeSet};
use libfuzzer_sys::fuzz_target;

const OUTPUT_LIMIT: u64 = 32 << 20;

struct Limited(u64);

impl Write for Limited {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len() as u64;
        if self.0 > OUTPUT_LIMIT {
            return Err(std::io::Error::other("output limit"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

fn block(kind: u64, flags: u64, fields: &[u8], data_size: u64) -> Vec<u8> {
    let mut body = vint(kind);
    let flags = if data_size > 0 { flags | 0x02 } else { flags };
    body.extend(vint(flags));
    if data_size > 0 {
        body.extend(vint(data_size));
    }
    body.extend_from_slice(fields);
    let mut sized = vint(body.len() as u64);
    sized.extend(body);
    let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
    out.extend(sized);
    out
}

fn entry(name: &str, unpacked: u64, compression: u64, packed: &[u8]) -> Vec<u8> {
    let mut fields = vint(0);
    fields.extend(vint(unpacked));
    fields.extend(vint(0o644));
    fields.extend(vint(compression));
    fields.extend(vint(1));
    fields.extend(vint(name.len() as u64));
    fields.extend_from_slice(name.as_bytes());
    let mut out = block(2, 0, &fields, packed.len() as u64);
    out.extend_from_slice(packed);
    out
}

fn archive(entries: &[(&str, u64, u64, &[u8])]) -> Vec<u8> {
    let mut out = b"Rar!\x1A\x07\x01\x00".to_vec();
    out.extend(block(1, 0, &vint(0), 0));
    for &(name, unpacked, compression, packed) in entries {
        out.extend(entry(name, unpacked, compression, packed));
    }
    out.extend(block(5, 0, &vint(0), 0));
    out
}

fn extract(bytes: &[u8], only_last: bool) {
    let options = OpenOptions {
        dictionary_cap: u64::MAX,
        ..OpenOptions::default()
    };
    let Ok(set) = VolumeSet::new(vec![Cursor::new(bytes.to_vec())], None) else {
        return;
    };
    let Ok(mut archive) = Archive::open(set, &options) else {
        return;
    };
    if archive.list_all().is_err() {
        return;
    }
    let count = archive.entries().len();
    let from = if only_last { count - 1 } else { 0 };
    for index in from..count {
        let _ = archive.extract(index, &mut Limited(0));
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((params, packed)) = data.split_first_chunk::<6>() else {
        return;
    };
    let dictionary_shift = u64::from(params[0] & 3);
    let version = u64::from((params[0] >> 2) & 1);
    let split = params[0] & 0x08 != 0;
    let method = 1 + u64::from(params[0] >> 4) % 5;
    let unpacked = u64::from(u32::from_le_bytes([params[1], params[2], params[3], 0]));
    let compression = version | (method << 7) | (dictionary_shift << 10);

    if split {
        let cut = usize::from(params[4]) * 256 % (packed.len() + 1);
        let (first, second) = packed.split_at(cut);
        let bytes = archive(&[
            ("a", unpacked, compression, first),
            ("b", unpacked, compression | 0x40, second),
        ]);
        extract(&bytes, false);
        extract(&bytes, true);
    } else {
        let bytes = archive(&[("a", unpacked, compression, packed)]);
        extract(&bytes, false);
    }
});
