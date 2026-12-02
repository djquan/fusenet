//! 7z and zip archives built byte by byte, so a test needs no archiver and no fixture file.
//!
//! Both hold one file, stored without compression, and are whole archives that `7z` and
//! `unzip` accept. The password variants set the flag a real archiver sets for encryption, and
//! their entry is noise, which is all fusenet may assume about it: it never opens either.

/// The CRC-32 zip and 7z use.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A zip with one stored entry. With `encrypted`, the entry's general purpose flag says it is
/// encrypted (bit 0) and its data is whatever `content` holds.
pub fn zip(entry: &str, content: &[u8], encrypted: bool) -> Vec<u8> {
    let name = entry.as_bytes();
    let flags: u16 = u16::from(encrypted);
    let crc = crc32(content);
    let size = u32::try_from(content.len()).unwrap();
    let mut out = Vec::new();
    let record = |out: &mut Vec<u8>, central: bool| {
        out.extend(if central {
            &b"PK\x01\x02"[..]
        } else {
            &b"PK\x03\x04"[..]
        });
        if central {
            out.extend(20u16.to_le_bytes());
        }
        out.extend(20u16.to_le_bytes());
        out.extend(flags.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0x21u16.to_le_bytes());
        out.extend(crc.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(u16::try_from(name.len()).unwrap().to_le_bytes());
        out.extend(0u16.to_le_bytes());
        if central {
            out.extend([0u8; 6]);
            out.extend(0u32.to_le_bytes());
            out.extend(0u32.to_le_bytes());
        }
        out.extend(name);
    };
    record(&mut out, false);
    out.extend(content);
    let central_at = u32::try_from(out.len()).unwrap();
    record(&mut out, true);
    let central_size = u32::try_from(out.len()).unwrap() - central_at;
    out.extend(b"PK\x05\x06");
    out.extend([0u8; 4]);
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(central_size.to_le_bytes());
    out.extend(central_at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// A 7z number: the count of leading one bits in the first byte is the count of bytes after it.
fn number(value: u64) -> Vec<u8> {
    let extra = (0..8)
        .find(|extra| value < 1 << (7 * (extra + 1)))
        .unwrap_or(8);
    let mut out = Vec::new();
    if extra == 8 {
        out.push(0xFF);
    } else {
        let marker = !(0xFFu8 >> extra);
        out.push(marker | (value >> (8 * extra)) as u8);
    }
    out.extend(&value.to_le_bytes()[..extra as usize]);
    out
}

/// A 7z with one file stored with the Copy coder. With `encrypted`, the folder instead names
/// the 7zAES coder, so the archive is one `7z` asks a password for.
pub fn seven_zip(entry: &str, content: &[u8], encrypted: bool) -> Vec<u8> {
    let size = number(content.len() as u64);
    let mut header = vec![0x01, 0x04];
    header.extend([0x06, 0x00, 0x01, 0x09]);
    header.extend(&size);
    header.push(0x00);
    header.extend([0x07, 0x0B, 0x01, 0x00]);
    if encrypted {
        header.extend([0x01, 0x24, 0x06, 0xF1, 0x07, 0x01, 0x01, 0x00]);
    } else {
        header.extend([0x01, 0x01, 0x00]);
    }
    header.push(0x0C);
    header.extend(&size);
    header.extend([0x0A, 0x01]);
    header.extend(crc32(content).to_le_bytes());
    header.extend([0x00, 0x00]);
    let names: Vec<u8> = entry
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    header.extend([0x05, 0x01, 0x11]);
    header.extend(number(names.len() as u64 + 1));
    header.push(0x00);
    header.extend(names);
    header.extend([0x00, 0x00]);

    let mut start = Vec::new();
    start.extend((content.len() as u64).to_le_bytes());
    start.extend((header.len() as u64).to_le_bytes());
    start.extend(crc32(&header).to_le_bytes());
    let mut out = b"7z\xbc\xaf\x27\x1c\0\x04".to_vec();
    out.extend(crc32(&start).to_le_bytes());
    out.extend(start);
    out.extend(content);
    out.extend(header);
    out
}
