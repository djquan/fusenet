#![no_main]

use std::io::{Cursor, Read, Seek, SeekFrom, Write};

use fusenet_rar::{Archive, OpenOptions, VolumeSet};
use libfuzzer_sys::fuzz_target;

/// A compressed entry can claim any size, and a few bytes of long matches can fill it, so
/// extraction stops being fed after this much.
const OUTPUT_LIMIT: u64 = 16 << 20;

/// Counts what extraction writes and checks it against the declared size as it goes.
struct Bounded {
    limit: u64,
    written: u64,
    crc: crc32fast::Hasher,
}

impl Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written += buf.len() as u64;
        assert!(self.written <= self.limit, "wrote past unpacked_size");
        if self.written > OUTPUT_LIMIT {
            return Err(std::io::Error::other("output limit"));
        }
        self.crc.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A volume that hands out its bytes a few at a time, as one still being downloaded does.
struct Trickle {
    bytes: Cursor<Vec<u8>>,
    seed: u64,
}

impl Read for Trickle {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let piece = 1 + (self.bytes.position().wrapping_mul(31) ^ self.seed) % 37;
        let n = out.len().min(usize::try_from(piece).unwrap_or(1));
        self.bytes.read(&mut out[..n])
    }
}

impl Seek for Trickle {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.bytes.seek(to)
    }
}

/// What extracting each entry gave: whether it ended well, and how many bytes it wrote with
/// their CRC32. `None` when the archive did not open.
fn exercise<R: Read + Seek>(volume: R, password: Option<&str>) -> Option<Vec<(bool, u64, u32)>> {
    let options = OpenOptions {
        password: password.map(str::to_owned),
        ..OpenOptions::default()
    };
    let set = VolumeSet::new(vec![volume], password).ok()?;
    let mut archive = Archive::open(set, &options).ok()?;
    archive.list_all().ok()?;
    let mut extracted = Vec::new();
    for index in 0..archive.entries().len() {
        let limit = archive.entries()[index].unpacked_size;
        let mut sink = Bounded {
            limit,
            written: 0,
            crc: crc32fast::Hasher::new(),
        };
        let ok = archive.extract(index, &mut sink).is_ok();
        extracted.push((ok, sink.written, sink.crc.finalize()));
    }
    Some(extracted)
}

/// Reading the volume all at once and a few bytes at a time give the same entries.
fn exercise_both(data: &[u8], password: Option<&str>) {
    let whole = exercise(Cursor::new(data.to_vec()), password);
    let trickle = Trickle {
        bytes: Cursor::new(data.to_vec()),
        seed: data.first().copied().map_or(0, u64::from),
    };
    assert_eq!(
        exercise(trickle, password),
        whole,
        "short reads changed the result"
    );
}

fn vint(buf: &[u8], mut pos: usize, max: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for i in 0..max {
        let byte = *buf.get(pos)?;
        pos += 1;
        value |= u64::from(byte & 0x7F).checked_shl(7 * i as u32)?;
        if byte & 0x80 == 0 {
            return Some((value, pos));
        }
    }
    None
}

/// Rewrites the CRC of every header that is framed well enough to find, so mutated inputs get
/// past the checksum and reach the field parsers. Never panics on bad framing: it stops.
fn repair_rar5(buf: &mut [u8]) {
    let mut pos: usize = 8;
    while let Some((size, body)) = pos.checked_add(4).and_then(|at| vint(buf, at, 3)) {
        let Some(end) = usize::try_from(size).ok().and_then(|s| body.checked_add(s)) else {
            return;
        };
        if end > buf.len() {
            return;
        }
        let crc = crc32fast::hash(&buf[pos + 4..end]);
        buf[pos..pos + 4].copy_from_slice(&crc.to_le_bytes());
        let Some((kind, p)) = vint(buf, body, 10) else {
            return;
        };
        let Some((flags, mut p)) = vint(buf, p, 10) else {
            return;
        };
        if flags & 1 != 0 {
            let Some((_, next)) = vint(buf, p, 10) else {
                return;
            };
            p = next;
        }
        let mut data = 0u64;
        if flags & 2 != 0 {
            let Some((d, _)) = vint(buf, p, 10) else {
                return;
            };
            data = d;
        }
        if kind == 5 {
            return;
        }
        let Some(next) = usize::try_from(data).ok().and_then(|d| end.checked_add(d)) else {
            return;
        };
        pos = next;
    }
}

fn repair_rar4(buf: &mut [u8]) {
    let mut pos = 7;
    while pos + 7 <= buf.len() {
        let kind = buf[pos + 2];
        let flags = u16::from_le_bytes([buf[pos + 3], buf[pos + 4]]);
        let size = usize::from(u16::from_le_bytes([buf[pos + 5], buf[pos + 6]]));
        let end = pos + size;
        if size < 7 || end > buf.len() {
            return;
        }
        let crc = crc32fast::hash(&buf[pos + 2..end]) as u16;
        buf[pos..pos + 2].copy_from_slice(&crc.to_le_bytes());
        let mut data = 0usize;
        if (kind == 0x74 || kind == 0x7A || flags & 0x8000 != 0) && size >= 11 {
            data = u32::from_le_bytes([buf[pos + 7], buf[pos + 8], buf[pos + 9], buf[pos + 10]])
                as usize;
        }
        if kind == 0x7B {
            return;
        }
        pos = end.saturating_add(data);
    }
}

fuzz_target!(|data: &[u8]| {
    // An even length also supplies a password, so encrypted headers and data are reachable.
    let password = data.len().is_multiple_of(2).then_some("fuzz");
    exercise_both(data, password);

    let mut repaired = data.to_vec();
    if repaired.starts_with(b"Rar!\x1A\x07\x01\x00") {
        repair_rar5(&mut repaired);
    } else if repaired.starts_with(b"Rar!\x1A\x07\x00") {
        repair_rar4(&mut repaired);
    }
    if repaired != data {
        exercise_both(&repaired, password);
    }
});
