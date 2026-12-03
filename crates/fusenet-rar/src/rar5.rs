//! RAR 5.0 header parsing, from the RARLAB RAR 5.0 technote.

use std::io::{Read, Seek};

use crate::crypto::{Decryptor, KeyCache, MAX_KDF_LOG2, Password};
use crate::cursor::{Cursor, parse_vint};
use crate::error::{CorruptReason, Unsupported};
use crate::model::{Checksum, EntryKind, Method};
use crate::path::MAX_NAME_BYTES;
use crate::volume::{
    Encryption, Fail, FileCrypto, Header, RawFile, entry_path, read_exact_at, read_vec_at,
};

pub(crate) const SIGNATURE: [u8; 8] = *b"Rar!\x1A\x07\x01\x00";

/// The technote caps a header at a 3-byte size, which is 2 MiB.
const MAX_SIZE_VINT_BYTES: usize = 3;

const HEAD_MAIN: u64 = 1;
const HEAD_FILE: u64 = 2;
const HEAD_SERVICE: u64 = 3;
const HEAD_CRYPT: u64 = 4;
const HEAD_END: u64 = 5;

const FLAG_EXTRA: u64 = 0x0001;
const FLAG_DATA: u64 = 0x0002;
const FLAG_SPLIT_BEFORE: u64 = 0x0008;
const FLAG_SPLIT_AFTER: u64 = 0x0010;

const MAIN_VOLUME: u64 = 0x0001;
const MAIN_VOLUME_NUMBER: u64 = 0x0002;

const FILE_DIRECTORY: u64 = 0x0001;
const FILE_MTIME: u64 = 0x0002;
const FILE_CRC: u64 = 0x0004;
const FILE_UNKNOWN_SIZE: u64 = 0x0008;

const EXTRA_CRYPT: u64 = 0x01;
const EXTRA_HASH: u64 = 0x02;
const EXTRA_REDIRECT: u64 = 0x05;

const CRYPT_CHECK_VALUE: u64 = 0x0001;
const CRYPT_TWEAKED: u64 = 0x0002;

const HASH_BLAKE2SP: u64 = 0;

const END_NEXT_VOLUME: u64 = 0x0001;

/// One header with its checksum verified. `body` starts at the header type.
struct Block {
    body: Vec<u8>,
    /// Offset of the byte after the header, which is where the data area starts.
    end: u64,
}

struct Common<'a> {
    kind: u64,
    flags: u64,
    data_size: u64,
    /// The fields specific to the block type.
    fields: &'a [u8],
    extra: &'a [u8],
}

/// The headers of one volume, read one at a time as the archive reaches them, so the data that
/// follows a header can be read before the rest of the volume is there.
pub(crate) struct Headers {
    len: u64,
    pos: u64,
    header_key: Option<[u8; 32]>,
    first_encrypted: bool,
    number: Option<u32>,
    /// The main header says the archive is a volume of a set.
    volume: bool,
    seen_main: bool,
}

impl Headers {
    /// The headers of a volume of `len` bytes, after its signature.
    pub(crate) fn new(len: u64) -> Self {
        Self {
            len,
            pos: SIGNATURE.len() as u64,
            header_key: None,
            first_encrypted: false,
            number: None,
            volume: false,
            seen_main: false,
        }
    }

    /// The next file header, or the end of the volume.
    pub(crate) fn next<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        password: Option<&Password>,
        keys: &mut KeyCache,
    ) -> Result<Header, Fail> {
        let len = self.len;
        while self.pos < len {
            let pos = self.pos;
            let block = match &self.header_key {
                Some(key) => read_encrypted_header(reader, len, pos, key, self.first_encrypted),
                None => read_plain_header(reader, len, pos),
            }?;
            let first_in_volume = pos == SIGNATURE.len() as u64;
            self.first_encrypted = false;

            let common = parse_common(&block.body)?;
            let data_end = block
                .end
                .checked_add(common.data_size)
                .ok_or(CorruptReason::FieldOutOfRange)?;
            if data_end > len {
                return Err(Fail::Truncated);
            }
            self.pos = data_end;

            match common.kind {
                HEAD_CRYPT => {
                    if !first_in_volume || self.header_key.is_some() {
                        return Err(CorruptReason::UnexpectedBlock.into());
                    }
                    let (key, has_check_value) =
                        parse_header_encryption(common.fields, password, keys)?;
                    self.header_key = Some(key);
                    self.first_encrypted = !has_check_value;
                }
                HEAD_MAIN => {
                    if self.seen_main {
                        return Err(CorruptReason::UnexpectedBlock.into());
                    }
                    self.seen_main = true;
                    (self.volume, self.number) = parse_main(common.fields)?;
                    return Ok(Header::Number(self.number.unwrap_or(0)));
                }
                HEAD_FILE => {
                    if !self.seen_main {
                        return Err(CorruptReason::MissingMainHeader.into());
                    }
                    return Ok(Header::File(parse_file(&common, block.end)?));
                }
                HEAD_SERVICE => {
                    if !self.seen_main {
                        return Err(CorruptReason::MissingMainHeader.into());
                    }
                }
                HEAD_END => {
                    if !self.seen_main {
                        return Err(CorruptReason::MissingMainHeader.into());
                    }
                    let has_next = Cursor::new(common.fields).vint()? & END_NEXT_VOLUME != 0;
                    return Ok(self.end(has_next));
                }
                _ => {}
            }
        }
        if !self.seen_main {
            return Err(CorruptReason::MissingMainHeader.into());
        }
        // Only the end header says whether another volume follows, so a volume of a set that
        // ends without one was cut short.
        if self.volume {
            return Err(Fail::Truncated);
        }
        Ok(self.end(false))
    }

    fn end(&mut self, has_next: bool) -> Header {
        self.pos = self.len;
        Header::End {
            number: Some(self.number.unwrap_or(0)),
            has_next,
        }
    }
}

/// Reads the size prefix and body of an unencrypted header and checks its CRC32.
fn read_plain_header<R: Read + Seek>(reader: &mut R, len: u64, pos: u64) -> Result<Block, Fail> {
    let avail = usize::try_from(len - pos).unwrap_or(usize::MAX);
    let mut prefix = [0u8; 4 + MAX_SIZE_VINT_BYTES];
    let prefix = &mut prefix[..avail.min(4 + MAX_SIZE_VINT_BYTES)];
    read_exact_at(reader, len, pos, prefix)?;
    let (stored_crc, size, size_len) = split_prefix(prefix)?;
    let total = 4 + size_len + size;
    let buf = read_vec_at(reader, len, pos, total)?;
    check_crc(&buf, stored_crc)?;
    Ok(Block {
        body: buf[4 + size_len..].to_vec(),
        end: pos + total as u64,
    })
}

/// Reads an encrypted header: a 16-byte IV, then the header padded to a whole number of AES
/// blocks. The size sits in the first block, so that block is decrypted on its own first.
fn read_encrypted_header<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    pos: u64,
    key: &[u8; 32],
    first: bool,
) -> Result<Block, Fail> {
    let mut read = || -> Result<Block, Fail> {
        let mut head = [0u8; 32];
        read_exact_at(reader, len, pos, &mut head)?;
        let iv: [u8; 16] = head[..16].try_into().map_err(|_| Fail::Truncated)?;
        let mut first_block = [0u8; 16];
        first_block.copy_from_slice(&head[16..]);
        if !Decryptor::new(key, &iv).decrypt(&mut first_block) {
            return Err(Fail::Truncated);
        }
        let (stored_crc, size, size_len) = split_prefix(&first_block)?;
        let total = 4 + size_len + size;
        let padded = total.next_multiple_of(16);
        let mut buf = read_vec_at(reader, len, pos + 16, padded)?;
        if !Decryptor::new(key, &iv).decrypt(&mut buf) {
            return Err(CorruptReason::EncryptedBlockSize.into());
        }
        check_crc(&buf[..total], stored_crc)?;
        Ok(Block {
            body: buf[4 + size_len..total].to_vec(),
            end: pos + 16 + padded as u64,
        })
    };
    // `first` is set only when the encryption header has no check value: then a wrong password
    // shows up as garbage in the first header, and that is where it is reported.
    read().map_err(|e| match e {
        Fail::Corrupt(_) | Fail::Truncated if first => Fail::WrongPassword,
        other => other,
    })
}

/// Splits `CRC32 | size vint | ...` into the stored CRC, the header size and the size vint's
/// length.
fn split_prefix(prefix: &[u8]) -> Result<(u32, usize, usize), Fail> {
    let crc = prefix
        .get(..4)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes)
        .ok_or(Fail::Truncated)?;
    let vint_bytes = prefix.get(4..).ok_or(Fail::Truncated)?;
    let limited = &vint_bytes[..vint_bytes.len().min(MAX_SIZE_VINT_BYTES)];
    let (size, size_len) = match parse_vint(limited) {
        Ok(parsed) => parsed,
        Err(CorruptReason::HeaderTooShort) if vint_bytes.len() >= MAX_SIZE_VINT_BYTES => {
            return Err(CorruptReason::HeaderTooLarge.into());
        }
        Err(CorruptReason::HeaderTooShort) => return Err(Fail::Truncated),
        Err(other) => return Err(other.into()),
    };
    // Type and flags take at least two bytes.
    if size < 2 {
        return Err(CorruptReason::HeaderTooShort.into());
    }
    let size = usize::try_from(size).map_err(|_| CorruptReason::HeaderTooLarge)?;
    Ok((crc, size, size_len))
}

/// The CRC32 covers everything after the four CRC bytes.
fn check_crc(buf: &[u8], stored: u32) -> Result<(), Fail> {
    if crc32fast::hash(&buf[4..]) == stored {
        Ok(())
    } else {
        Err(CorruptReason::HeaderCrc.into())
    }
}

fn parse_common(body: &[u8]) -> Result<Common<'_>, Fail> {
    let mut c = Cursor::new(body);
    let kind = c.vint()?;
    let flags = c.vint()?;
    let extra_size = if flags & FLAG_EXTRA != 0 {
        c.vint()?
    } else {
        0
    };
    let data_size = if flags & FLAG_DATA != 0 { c.vint()? } else { 0 };
    let extra_size = usize::try_from(extra_size)
        .ok()
        .filter(|&n| n <= c.remaining())
        .ok_or(CorruptReason::HeaderTooShort)?;
    let rest = c.bytes(c.remaining())?;
    let (fields, extra) = rest.split_at(rest.len() - extra_size);
    Ok(Common {
        kind,
        flags,
        data_size,
        fields,
        extra,
    })
}

fn parse_header_encryption(
    fields: &[u8],
    password: Option<&Password>,
    keys: &mut KeyCache,
) -> Result<([u8; 32], bool), Fail> {
    let mut c = Cursor::new(fields);
    let version = c.vint()?;
    if version != 0 {
        return Err(Unsupported::EncryptionVersion(version).into());
    }
    let flags = c.vint()?;
    let kdf_log2 = c.u8()?;
    let salt: [u8; 16] = c.array()?;
    let check: Option<[u8; 12]> = if flags & CRYPT_CHECK_VALUE != 0 {
        Some(c.array()?)
    } else {
        None
    };
    let password = password.ok_or(Fail::PasswordRequired)?;
    if kdf_log2 > MAX_KDF_LOG2 {
        return Err(Unsupported::KdfCount(kdf_log2).into());
    }
    let verdict = match check {
        Some(check) => keys.check_value(password, &salt, kdf_log2, &check)?,
        None => None,
    };
    if verdict == Some(false) {
        return Err(Fail::WrongPassword);
    }
    Ok((keys.aes_key(password, &salt, kdf_log2)?, verdict.is_some()))
}

/// Whether the archive is a volume of a set, and its volume number, which every volume but the
/// first carries.
fn parse_main(fields: &[u8]) -> Result<(bool, Option<u32>), Fail> {
    let mut c = Cursor::new(fields);
    let flags = c.vint()?;
    let volume = flags & (MAIN_VOLUME | MAIN_VOLUME_NUMBER) != 0;
    if flags & MAIN_VOLUME_NUMBER == 0 {
        return Ok((volume, None));
    }
    let number = u32::try_from(c.vint()?).map_err(|_| CorruptReason::FieldOutOfRange)?;
    Ok((volume, Some(number)))
}

fn parse_file(common: &Common<'_>, data_offset: u64) -> Result<RawFile, Fail> {
    let mut c = Cursor::new(common.fields);
    let file_flags = c.vint()?;
    let unpacked_size = c.vint()?;
    let _attributes = c.vint()?;
    if file_flags & FILE_MTIME != 0 {
        c.skip(4)?;
    }
    let crc = if file_flags & FILE_CRC != 0 {
        Some(c.u32()?)
    } else {
        None
    };
    let compression = c.vint()?;
    let _host_os = c.vint()?;
    let name_len = usize::try_from(c.vint()?)
        .ok()
        .filter(|&n| n <= MAX_NAME_BYTES)
        .ok_or(CorruptReason::NameTooLong)?;
    let name = std::str::from_utf8(c.bytes(name_len)?).map_err(|_| CorruptReason::InvalidName)?;
    let path = entry_path(name)?;
    let kind = if file_flags & FILE_DIRECTORY != 0 {
        EntryKind::Directory
    } else {
        EntryKind::File
    };
    if kind == EntryKind::File && file_flags & FILE_UNKNOWN_SIZE != 0 {
        return Err(Unsupported::UnknownSize.into());
    }

    let (crypto, blake2sp) = parse_extra(common.extra)?;
    let checksum = match (blake2sp, crc) {
        (Some(digest), _) => Checksum::Blake2sp(digest),
        (None, Some(crc)) => Checksum::Crc32(crc),
        (None, None) => Checksum::None,
    };
    Ok(RawFile {
        path,
        kind,
        unpacked_size,
        method: method(compression),
        solid: compression & 0x40 != 0,
        checksum,
        encryption: crypto.map_or(Encryption::None, Encryption::Rar5),
        data_offset,
        packed_size: common.data_size,
        split_before: common.flags & FLAG_SPLIT_BEFORE != 0,
        split_after: common.flags & FLAG_SPLIT_AFTER != 0,
    })
}

/// Decodes the compression information field.
fn method(compression: u64) -> Method {
    if (compression >> 7) & 7 == 0 {
        return Method::Stored;
    }
    let version = compression & 0x3F;
    let dictionary_bits = (compression >> 10) & 0x1F;
    let mut dictionary = (128 * 1024u64) << dictionary_bits;
    if version == 1 {
        let fraction = (compression >> 15) & 0x1F;
        dictionary += dictionary / 32 * fraction;
    }
    // Bit 21 marks a version 1 dictionary field in front of version 0 compressed data.
    let effective = if version == 1 && compression & 0x10_0000 != 0 {
        0
    } else {
        version
    };
    Method::Compressed {
        version: effective as u8,
        dictionary,
    }
}

fn parse_extra(extra: &[u8]) -> Result<(Option<FileCrypto>, Option<[u8; 32]>), Fail> {
    let mut x = Cursor::new(extra);
    let mut crypto = None;
    let mut blake2sp = None;
    while x.remaining() > 0 {
        let size = usize::try_from(x.vint()?)
            .ok()
            .filter(|&n| n <= x.remaining())
            .ok_or(CorruptReason::HeaderTooShort)?;
        let mut record = Cursor::new(x.bytes(size)?);
        match record.vint()? {
            EXTRA_CRYPT => crypto = Some(parse_file_encryption(&mut record)?),
            EXTRA_HASH => {
                let hash_type = record.vint()?;
                if hash_type != HASH_BLAKE2SP {
                    return Err(Unsupported::HashType(hash_type).into());
                }
                blake2sp = Some(record.array::<32>()?);
            }
            EXTRA_REDIRECT => {
                return Err(match record.vint()? {
                    1..=3 => Unsupported::Symlink,
                    4 => Unsupported::Hardlink,
                    5 => Unsupported::FileCopy,
                    other => Unsupported::UnknownRedirection(other),
                }
                .into());
            }
            _ => {}
        }
    }
    Ok((crypto, blake2sp))
}

fn parse_file_encryption(r: &mut Cursor<'_>) -> Result<FileCrypto, Fail> {
    let version = r.vint()?;
    if version != 0 {
        return Err(Unsupported::EncryptionVersion(version).into());
    }
    let flags = r.vint()?;
    let kdf_log2 = r.u8()?;
    if kdf_log2 > MAX_KDF_LOG2 {
        return Err(Unsupported::KdfCount(kdf_log2).into());
    }
    let salt = r.array()?;
    let iv = r.array()?;
    let check = if flags & CRYPT_CHECK_VALUE != 0 {
        Some(r.array()?)
    } else {
        None
    };
    Ok(FileCrypto {
        kdf_log2,
        salt,
        iv,
        check,
        tweaked: flags & CRYPT_TWEAKED != 0,
    })
}
