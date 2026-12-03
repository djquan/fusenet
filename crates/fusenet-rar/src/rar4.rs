//! RAR 1.5 to 4.x header parsing, from the RARLAB technote shipped with RAR 3.93 and, for the
//! end-of-archive block and the Unicode file name encoding, libarchive's BSD-licensed reader.

use std::io::{Read, Seek};

use crate::cursor::Cursor;
use crate::error::{CorruptReason, Unsupported};
use crate::model::{Checksum, EntryKind, Method};
use crate::path::MAX_NAME_BYTES;
use crate::volume::{Encryption, Fail, Header, RawFile, entry_path, lossless_name, read_vec_at};

pub(crate) const SIGNATURE: [u8; 7] = *b"Rar!\x1A\x07\x00";

const HEAD_MAIN: u8 = 0x73;
const HEAD_FILE: u8 = 0x74;
const HEAD_NEWSUB: u8 = 0x7A;
const HEAD_END: u8 = 0x7B;

const ADD_SIZE_PRESENT: u16 = 0x8000;

const MAIN_VOLUME: u16 = 0x0001;
const MAIN_HEADERS_ENCRYPTED: u16 = 0x0080;
const MAIN_FIRST_VOLUME: u16 = 0x0100;

const FILE_SPLIT_BEFORE: u16 = 0x0001;
const FILE_SPLIT_AFTER: u16 = 0x0002;
const FILE_ENCRYPTED: u16 = 0x0004;
const FILE_SOLID: u16 = 0x0010;
const FILE_DICTIONARY_MASK: u16 = 0x00E0;
const FILE_IS_DIRECTORY: u16 = 0x00E0;
const FILE_LARGE: u16 = 0x0100;
const FILE_UNICODE: u16 = 0x0200;

const END_NEXT_VOLUME: u16 = 0x0001;
const END_DATA_CRC: u16 = 0x0002;
const END_VOLUME_NUMBER: u16 = 0x0008;

const METHOD_STORE: u8 = 0x30;

/// Size of the fields every block starts with: CRC16, type, flags, size.
const BASE: usize = 7;
/// Size of a file header up to and including the attributes.
const FILE_FIXED: usize = BASE + 25;

const HOST_UNIX: u8 = 3;
const UNIX_TYPE_MASK: u32 = 0xF000;
const UNIX_SYMLINK: u32 = 0xA000;

/// The headers of one volume, read one at a time as the archive reaches them, so the data that
/// follows a header can be read before the rest of the volume is there. A RAR 4 volume says its
/// number in its last header, so that is only known at the end.
pub(crate) struct Headers {
    len: u64,
    pos: u64,
    seen_main: bool,
    volume_flag: bool,
    first_volume: bool,
}

impl Headers {
    /// The headers of a volume of `len` bytes, after its signature.
    pub(crate) fn new(len: u64) -> Self {
        Self {
            len,
            pos: SIGNATURE.len() as u64,
            seen_main: false,
            volume_flag: false,
            first_volume: false,
        }
    }

    /// The next file header, or the end of the volume.
    pub(crate) fn next<R: Read + Seek>(&mut self, reader: &mut R) -> Result<Header, Fail> {
        let len = self.len;
        while self.pos < len {
            let pos = self.pos;
            let base = read_vec_at(reader, len, pos, BASE)?;
            let stored_crc = u16::from_le_bytes([base[0], base[1]]);
            let kind = base[2];
            let flags = u16::from_le_bytes([base[3], base[4]]);
            let head_size = usize::from(u16::from_le_bytes([base[5], base[6]]));
            if head_size < BASE {
                return Err(CorruptReason::HeaderTooShort.into());
            }
            let header = read_vec_at(reader, len, pos, head_size)?;
            let header_end = pos + head_size as u64;

            let mut data_size = 0u64;
            let mut file = None;
            match kind {
                HEAD_MAIN => {
                    if self.seen_main {
                        return Err(CorruptReason::UnexpectedBlock.into());
                    }
                    check_crc(&header, stored_crc)?;
                    self.seen_main = true;
                    if flags & MAIN_HEADERS_ENCRYPTED != 0 {
                        return Err(Unsupported::Rar4Encryption.into());
                    }
                    if head_size < BASE + 6 {
                        return Err(CorruptReason::HeaderTooShort.into());
                    }
                    self.volume_flag = flags & MAIN_VOLUME != 0;
                    self.first_volume = flags & MAIN_FIRST_VOLUME != 0;
                }
                HEAD_FILE | HEAD_NEWSUB => {
                    if !self.seen_main {
                        return Err(CorruptReason::MissingMainHeader.into());
                    }
                    check_crc(&header, stored_crc)?;
                    let fixed = parse_file_fixed(&header, flags)?;
                    data_size = fixed.packed_size;
                    if kind == HEAD_FILE {
                        file = Some(parse_file(&header, flags, &fixed, header_end)?);
                    }
                }
                HEAD_END => {
                    if !self.seen_main {
                        return Err(CorruptReason::MissingMainHeader.into());
                    }
                    check_crc(&header, stored_crc)?;
                    let mut c = Cursor::new(&header[BASE..]);
                    if flags & END_DATA_CRC != 0 {
                        c.skip(4)?;
                    }
                    let number = if flags & END_VOLUME_NUMBER != 0 {
                        Some(u32::from(c.u16()?))
                    } else {
                        None
                    };
                    return self.end(number, flags & END_NEXT_VOLUME != 0);
                }
                _ => {
                    if !self.seen_main {
                        return Err(CorruptReason::MissingMainHeader.into());
                    }
                    if flags & ADD_SIZE_PRESENT != 0 {
                        let mut c = Cursor::new(&header[BASE..]);
                        data_size = u64::from(c.u32()?);
                    }
                }
            }
            let data_end = header_end
                .checked_add(data_size)
                .ok_or(CorruptReason::FieldOutOfRange)?;
            if data_end > len {
                return Err(Fail::Truncated);
            }
            self.pos = data_end;
            if let Some(file) = file {
                return Ok(Header::File(file));
            }
        }
        if !self.seen_main {
            return Err(CorruptReason::MissingMainHeader.into());
        }
        // RAR 3.0 and later, which mark the first volume, end every volume with an end header,
        // and only it says whether another volume follows: a first volume without one was cut
        // short. A later volume without one has no number, which fails on its own.
        if self.volume_flag && self.first_volume {
            return Err(Fail::Truncated);
        }
        self.end(None, false)
    }

    fn end(&mut self, number: Option<u32>, has_next: bool) -> Result<Header, Fail> {
        self.pos = self.len;
        let number = match number {
            Some(n) if self.first_volume && n != 0 => {
                return Err(CorruptReason::FieldOutOfRange.into());
            }
            Some(n) => Some(n),
            None if self.first_volume || !self.volume_flag => Some(0),
            None => None,
        };
        Ok(Header::End { number, has_next })
    }
}

/// The CRC16 is the low half of the CRC32 of everything after the first two bytes.
fn check_crc(header: &[u8], stored: u16) -> Result<(), Fail> {
    if crc32fast::hash(&header[2..]) as u16 == stored {
        Ok(())
    } else {
        Err(CorruptReason::HeaderCrc.into())
    }
}

struct FileFixed {
    packed_size: u64,
    unpacked_size: u64,
    host_os: u8,
    crc: u32,
    unpack_version: u8,
    method: u8,
    name_size: usize,
    attributes: u32,
    /// Offset of the file name within the header.
    name_offset: usize,
}

fn parse_file_fixed(header: &[u8], flags: u16) -> Result<FileFixed, Fail> {
    if header.len() < FILE_FIXED {
        return Err(CorruptReason::HeaderTooShort.into());
    }
    let mut c = Cursor::new(&header[BASE..]);
    let mut packed_size = u64::from(c.u32()?);
    let mut unpacked_size = u64::from(c.u32()?);
    let host_os = c.u8()?;
    let crc = c.u32()?;
    let _time = c.u32()?;
    let unpack_version = c.u8()?;
    let method = c.u8()?;
    let name_size = usize::from(c.u16()?);
    let attributes = c.u32()?;
    if flags & FILE_LARGE != 0 {
        packed_size |= u64::from(c.u32()?) << 32;
        unpacked_size |= u64::from(c.u32()?) << 32;
    }
    Ok(FileFixed {
        packed_size,
        unpacked_size,
        host_os,
        crc,
        unpack_version,
        method,
        name_size,
        attributes,
        name_offset: BASE + c.position(),
    })
}

fn parse_file(
    header: &[u8],
    flags: u16,
    fixed: &FileFixed,
    data_offset: u64,
) -> Result<RawFile, Fail> {
    if fixed.name_size > MAX_NAME_BYTES {
        return Err(CorruptReason::NameTooLong.into());
    }
    let name_bytes = header
        .get(fixed.name_offset..fixed.name_offset + fixed.name_size)
        .ok_or(CorruptReason::HeaderTooShort)?;
    let name = decode_name(name_bytes, flags & FILE_UNICODE != 0)?;
    let path = entry_path(&name)?;

    let is_symlink =
        fixed.host_os == HOST_UNIX && fixed.attributes & UNIX_TYPE_MASK == UNIX_SYMLINK;
    if is_symlink {
        return Err(Unsupported::Symlink.into());
    }
    let kind = if flags & FILE_DICTIONARY_MASK == FILE_IS_DIRECTORY {
        EntryKind::Directory
    } else {
        EntryKind::File
    };
    let method = if fixed.method == METHOD_STORE {
        Method::Stored
    } else {
        Method::Compressed {
            version: fixed.unpack_version,
            dictionary: (64 * 1024) << ((flags & FILE_DICTIONARY_MASK) >> 5).min(6),
        }
    };
    Ok(RawFile {
        path,
        kind,
        unpacked_size: fixed.unpacked_size,
        method,
        solid: flags & FILE_SOLID != 0,
        checksum: Checksum::Crc32(fixed.crc),
        encryption: if flags & FILE_ENCRYPTED != 0 {
            Encryption::Rar4
        } else {
            Encryption::None
        },
        data_offset,
        packed_size: fixed.packed_size,
        split_before: flags & FILE_SPLIT_BEFORE != 0,
        split_after: flags & FILE_SPLIT_AFTER != 0,
    })
}

/// Decodes a file name field. With the Unicode flag the field holds the plain name, a zero
/// byte, and a compressed UTF-16 form of the same name; without a zero byte it is UTF-8.
fn decode_name(bytes: &[u8], unicode: bool) -> Result<String, Fail> {
    if !unicode {
        return Ok(lossless_name(bytes));
    }
    let Some(zero) = bytes.iter().position(|&b| b == 0) else {
        return Ok(lossless_name(bytes));
    };
    let plain = &bytes[..zero];
    let encoded = &bytes[zero + 1..];
    let units = decode_unicode_units(plain, encoded)?;
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    char::decode_utf16(units[..end].iter().copied())
        .collect::<Result<String, _>>()
        .map_err(|_| CorruptReason::InvalidName.into())
}

/// Expands the compressed UTF-16 name. A stream of 2-bit opcodes, four to a flag byte, chooses
/// how each unit is made: a byte below 256, a byte under the shared high byte, a full
/// little-endian unit, or a run copied from the plain name with an optional offset added.
fn decode_unicode_units(plain: &[u8], encoded: &[u8]) -> Result<Vec<u16>, Fail> {
    let mut c = Cursor::new(encoded);
    let high_byte = c.u8().unwrap_or(0);
    let mut units: Vec<u16> = Vec::new();
    let limit = MAX_NAME_BYTES;
    let mut flag_byte = 0u8;
    let mut flag_bits = 0u8;
    while c.remaining() > 0 && units.len() < limit {
        if flag_bits == 0 {
            flag_byte = c.u8()?;
            flag_bits = 8;
            if c.remaining() == 0 {
                break;
            }
        }
        flag_bits -= 2;
        // A stream that ends in the middle of an operation just ends the name.
        match (flag_byte >> flag_bits) & 3 {
            0 => {
                let Ok(low) = c.u8() else { break };
                units.push(u16::from(low));
            }
            1 => {
                let Ok(low) = c.u8() else { break };
                units.push(u16::from(high_byte) << 8 | u16::from(low));
            }
            2 => {
                let Ok(unit) = c.u16() else { break };
                units.push(unit);
            }
            _ => {
                let Ok(length) = c.u8() else { break };
                let (extra, high) = if length & 0x80 != 0 {
                    let Ok(extra) = c.u8() else { break };
                    (extra, u16::from(high_byte))
                } else {
                    (0, 0)
                };
                for _ in 0..usize::from(length & 0x7F) + 2 {
                    let source = *plain.get(units.len()).ok_or(CorruptReason::InvalidName)?;
                    units.push(high << 8 | u16::from(source.wrapping_add(extra)));
                    if units.len() >= limit {
                        break;
                    }
                }
            }
        }
    }
    Ok(units)
}
