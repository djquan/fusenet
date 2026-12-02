//! The volumes of an archive that have been read so far, and the entries they list.
//!
//! ```text
//! volume 0          volume 1              volume 2
//! [a][b ........]   [.. b][c ....]        [... c][d]
//!     split_after   split_before          split_before
//!                   split_after           (last: no next volume)
//!
//! read 0:  entries [a, b*]      b* is open: its data goes on in the next volume
//! read 1:  entries [a, b, c*]   b is complete: its last part and checksum are known
//! read 2:  entries [a, b, c, d] the set has ended
//! ```
//!
//! An entry is listed as soon as its first part is read, so a caller can start on it while the
//! volumes that hold the rest of it are still to come. What belongs to the whole entry and sits in
//! its last part, the checksum, is filled in when that part is read.

use std::io::{Read, Seek, SeekFrom};

use crate::archive::OpenOptions;
use crate::crypto::{KeyCache, Password};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::{Checksum, Entry, EntryKind, Format, Method};
use crate::source::VolumeSource;
use crate::volume::{Encryption, Fail, FileCrypto, ParsedVolume, RawFile, read_exact_at};
use crate::{rar4, rar5};

/// Where a piece of an entry's data lives.
#[derive(Clone, Copy)]
pub(crate) struct Part {
    /// The number of the volume it is in.
    pub(crate) volume: u32,
    pub(crate) data_offset: u64,
    pub(crate) packed_size: u64,
}

/// Where an entry's data lives and how to decrypt it.
pub(crate) struct Record {
    pub(crate) parts: Vec<Part>,
    pub(crate) crypto: Option<FileCrypto>,
    /// The checksum of the entry's first part. Each part's header carries one of the same kind,
    /// of that part's packed data, and only the last one's is the whole entry's: so until the
    /// last part is read this says what kind of checksum to compute, and nothing more.
    pub(crate) first_checksum: Checksum,
}

/// The entry whose data goes on in the next volume.
struct Open {
    index: usize,
    first: RawFile,
}

pub(crate) struct Set<S: VolumeSource> {
    source: S,
    pub(crate) password: Option<Password>,
    pub(crate) keys: KeyCache,
    dictionary_cap: u64,
    pub(crate) format: Format,
    /// How many volumes have been read: the number of the next one.
    read: u32,
    /// No volume follows the last one read.
    ended: bool,
    /// Reading a volume failed. The set reads no further: what was listed before stays.
    failed: bool,
    open: Option<Open>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) records: Vec<Record>,
}

impl<S: VolumeSource> Set<S> {
    /// Reads volume 0.
    pub(crate) fn open(mut source: S, options: &OpenOptions) -> Result<Self, RarError> {
        let password = options.password.as_deref().map(Password::new);
        let mut keys = KeyCache::default();
        let (format, parsed) = {
            let reader = source
                .volume(0)?
                .ok_or(RarError::MissingVolume { index: 0 })?;
            open_volume(reader, password.as_ref(), &mut keys).map_err(|f| f.at(0))?
        };
        let mut set = Self {
            source,
            password,
            keys,
            dictionary_cap: options.dictionary_cap,
            format,
            read: 0,
            ended: false,
            failed: false,
            open: None,
            entries: Vec::new(),
            records: Vec::new(),
        };
        set.take(parsed)?;
        Ok(set)
    }

    /// Reads the next volume. Once one has failed, the others are missing as far as this set
    /// is concerned.
    pub(crate) fn read_volume(&mut self) -> Result<(), RarError> {
        let number = self.read;
        if self.ended || self.failed {
            return Err(RarError::MissingVolume { index: number });
        }
        let result = self.next_volume(number);
        self.failed = result.is_err();
        result
    }

    fn next_volume(&mut self, number: u32) -> Result<(), RarError> {
        let reader = self
            .source
            .volume(number)?
            .ok_or(RarError::MissingVolume { index: number })?;
        let (format, parsed) = open_volume(reader, self.password.as_ref(), &mut self.keys)
            .map_err(|f| f.at(number as usize))?;
        if format != self.format {
            return Err(RarError::Corrupt {
                volume: number as usize,
                reason: CorruptReason::MixedFormats,
            });
        }
        self.take(parsed)
    }

    /// Checks that `parsed` is the volume that was asked for and lists what it holds.
    fn take(&mut self, parsed: ParsedVolume) -> Result<(), RarError> {
        let number = self.read;
        let volume = number as usize;
        match parsed.number {
            Some(n) if n == number => {}
            Some(n) if n < number => {
                return Err(RarError::Corrupt {
                    volume,
                    reason: CorruptReason::DuplicateVolume,
                });
            }
            Some(_) => return Err(RarError::MissingVolume { index: number }),
            None => {
                return Err(RarError::UnsupportedArchive {
                    reason: Unsupported::Rar4VolumeNumberMissing,
                });
            }
        }
        for file in parsed.files {
            self.merge(number, file)?;
        }
        self.read += 1;
        if !parsed.has_next {
            self.ended = true;
            if self.open.is_some() {
                return Err(RarError::Corrupt {
                    volume,
                    reason: CorruptReason::BadSplit,
                });
            }
        }
        Ok(())
    }

    fn merge(&mut self, volume: u32, file: RawFile) -> Result<(), RarError> {
        let bad_split = || RarError::Corrupt {
            volume: volume as usize,
            reason: CorruptReason::BadSplit,
        };
        let part = Part {
            volume,
            data_offset: file.data_offset,
            packed_size: file.packed_size,
        };
        match (file.split_before, self.open.take()) {
            (true, Some(open)) => {
                if !continues(&open.first, &file) {
                    return Err(bad_split());
                }
                self.records[open.index].parts.push(part);
                if file.split_after {
                    self.open = Some(open);
                } else {
                    self.complete(open.index, &open.first, &file)?;
                }
            }
            (false, None) => {
                if matches!(file.method, Method::Compressed { dictionary, .. } if dictionary > self.dictionary_cap)
                {
                    return Err(RarError::UnsupportedArchive {
                        reason: Unsupported::DictionaryTooLarge,
                    });
                }
                let index = self.entries.len();
                self.entries.push(Entry {
                    path: file.path.clone(),
                    kind: file.kind,
                    unpacked_size: file.unpacked_size,
                    method: file.method,
                    solid: file.solid,
                    encrypted: file.encryption != Encryption::None,
                    checksum: None,
                });
                self.records.push(Record {
                    parts: vec![part],
                    crypto: match file.encryption {
                        Encryption::Rar5(crypto) => Some(crypto),
                        Encryption::None | Encryption::Rar4 => None,
                    },
                    first_checksum: file.checksum,
                });
                if file.split_after {
                    self.open = Some(Open { index, first: file });
                } else {
                    self.complete(index, &file, &file)?;
                }
            }
            (true, None) | (false, Some(_)) => return Err(bad_split()),
        }
        Ok(())
    }

    /// The last part of entry `index` has been read, which is `last`.
    fn complete(&mut self, index: usize, first: &RawFile, last: &RawFile) -> Result<(), RarError> {
        let record = &mut self.records[index];
        check_sizes(first, &record.parts).map_err(|reason| RarError::Corrupt {
            volume: record.parts.first().map_or(0, |p| p.volume as usize),
            reason,
        })?;
        record.crypto = record.crypto.map(|crypto| FileCrypto {
            tweaked: tweaked(last),
            ..crypto
        });
        self.entries[index].checksum = Some(if first.kind == EntryKind::Directory {
            Checksum::None
        } else {
            last.checksum
        });
        Ok(())
    }

    /// Entry `index`, reading volumes until it is listed. `None` when the set ends before it.
    pub(crate) fn entry(&mut self, index: usize) -> Result<Option<&Entry>, RarError> {
        while self.entries.len() <= index {
            if self.ended {
                return Ok(None);
            }
            self.read_volume()?;
        }
        Ok(self.entries.get(index))
    }

    /// Reads volumes until every part of entry `index` is known.
    pub(crate) fn finish_entry(&mut self, index: usize) -> Result<(), RarError> {
        while self.is_open(index) {
            self.read_volume()?;
        }
        Ok(())
    }

    /// Reads every volume that is left.
    pub(crate) fn read_all(&mut self) -> Result<(), RarError> {
        while !self.ended {
            self.read_volume()?;
        }
        Ok(())
    }

    /// Whether the data of entry `index` goes on in a volume that has not been read.
    pub(crate) fn is_open(&self, index: usize) -> bool {
        self.open.as_ref().is_some_and(|open| open.index == index)
    }

    pub(crate) fn part(&self, index: usize, part: usize) -> Option<Part> {
        self.records.get(index)?.parts.get(part).copied()
    }

    /// The kind of checksum entry `index` has, and its value once its last part is read.
    pub(crate) fn checksum(&self, index: usize) -> Checksum {
        self.entries[index]
            .checksum
            .unwrap_or(self.records[index].first_checksum)
    }

    /// The reader of volume `number`, which must have been read.
    pub(crate) fn reader(&mut self, number: u32) -> Result<&mut S::Reader, RarError> {
        self.source
            .volume(number)?
            .ok_or(RarError::MissingVolume { index: number })
    }

    /// How many volumes have been read.
    pub(crate) fn volumes_read(&self) -> u32 {
        self.read
    }
}

pub(crate) fn open_volume<R: Read + Seek>(
    reader: &mut R,
    password: Option<&Password>,
    keys: &mut KeyCache,
) -> Result<(Format, ParsedVolume), Fail> {
    let len = reader.seek(SeekFrom::End(0))?;
    let mut signature = [0u8; 8];
    let n = usize::try_from(len.min(8)).unwrap_or(8);
    read_exact_at(reader, len, 0, &mut signature[..n])?;
    let signature = &signature[..n];
    if signature == rar5::SIGNATURE {
        let volume = rar5::parse_volume(reader, len, password, keys)?;
        Ok((Format::Rar5, volume))
    } else if signature.starts_with(&rar4::SIGNATURE) {
        let volume = rar4::parse_volume(reader, len)?;
        Ok((Format::Rar4, volume))
    } else {
        Err(Fail::NotRar)
    }
}

fn tweaked(file: &RawFile) -> bool {
    matches!(file.encryption, Encryption::Rar5(c) if c.tweaked)
}

/// Whether `file`, a part that begins with the continuation flag, continues the entry that
/// `first` begins.
fn continues(first: &RawFile, file: &RawFile) -> bool {
    let same_encryption = match (first.encryption, file.encryption) {
        (Encryption::None, Encryption::None) | (Encryption::Rar4, Encryption::Rar4) => true,
        (Encryption::Rar5(a), Encryption::Rar5(b)) => {
            a.salt == b.salt && a.iv == b.iv && a.kdf_log2 == b.kdf_log2
        }
        _ => false,
    };
    first.path == file.path
        && first.kind == file.kind
        && first.unpacked_size == file.unpacked_size
        && first.method == file.method
        && first.solid == file.solid
        && same_encryption
}

/// Stored data must account for exactly the declared size. Encrypted data is padded to AES
/// blocks as one stream across all parts.
fn check_sizes(first: &RawFile, parts: &[Part]) -> Result<(), CorruptReason> {
    if first.kind == EntryKind::Directory {
        return Ok(());
    }
    let packed = parts
        .iter()
        .try_fold(0u64, |sum, part| sum.checked_add(part.packed_size))
        .ok_or(CorruptReason::FieldOutOfRange)?;
    match (first.method, first.encryption) {
        (Method::Stored, Encryption::None) => {
            if packed != first.unpacked_size {
                return Err(CorruptReason::SizeMismatch);
            }
        }
        (Method::Stored, Encryption::Rar5(_)) => {
            if !packed.is_multiple_of(16) {
                return Err(CorruptReason::EncryptedBlockSize);
            }
            if packed < first.unpacked_size || packed - first.unpacked_size >= 16 {
                return Err(CorruptReason::SizeMismatch);
            }
        }
        (Method::Compressed { .. }, Encryption::Rar5(_)) if !packed.is_multiple_of(16) => {
            return Err(CorruptReason::EncryptedBlockSize);
        }
        _ => {}
    }
    Ok(())
}
