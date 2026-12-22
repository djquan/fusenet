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
//! An entry is listed as soon as the header of its first part is read, so a caller can start on
//! it while the rest of its volume, and the volumes that hold the rest of it, are still to come.
//! Headers are read one at a time, when the archive reaches them, and a volume is read to its end
//! before the next is begun. What belongs to the whole entry and sits in its last part, the
//! checksum, is filled in when that part's header is read. A RAR 4 volume says its number in its
//! last header, so that is checked at the end of the volume, after its entries are listed: a
//! caller that reads the archive to its end sees the error.

use std::io::{Read, Seek, SeekFrom};

use crate::archive::OpenOptions;
use crate::crypto::{KeyCache, Password};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::{Checksum, Entry, EntryKind, Format, Method};
use crate::source::{VolumeLabel, VolumeSource};
use crate::volume::{Encryption, Fail, FileCrypto, Header, RawFile, read_exact_at};
use crate::{rar4, rar5};

/// The most entries an archive lists. Listing keeps about 180 bytes for an entry, from a header
/// that can be 16 bytes, so a volume of empty files would otherwise make listing take 11 times
/// its size. Real posts hold thousands of files at most; 2^20 entries is about 180 MiB.
const MAX_ENTRIES: usize = 1 << 20;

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
    pub(crate) crypto: Option<Box<FileCrypto>>,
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
    /// How many volumes have been read to their end: the number of the one being read.
    read: u32,
    /// Where reading the headers of volume `read` has got to, once it has begun.
    reading: Option<Headers>,
    /// No volume follows the last one read.
    ended: bool,
    /// Reading a volume failed. The set reads no further: what was listed before stays.
    failed: bool,
    open: Option<Open>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) records: Vec<Record>,
}

impl<S: VolumeSource> Set<S> {
    /// Reads the headers of volume 0 as far as its first entry, going on with `keys`.
    pub(crate) fn open(
        mut source: S,
        options: &OpenOptions,
        keys: KeyCache,
    ) -> Result<Self, RarError> {
        let (format, headers) = {
            let reader = source
                .volume(0)?
                .ok_or(RarError::MissingVolume { index: 0 })?;
            start_volume(reader).map_err(|f| f.at(0))?
        };
        let mut set = Self {
            source,
            password: options.password.as_deref().map(Password::new),
            keys,
            dictionary_cap: options.dictionary_cap,
            format,
            read: 0,
            reading: Some(headers),
            ended: false,
            failed: false,
            open: None,
            entries: Vec::new(),
            records: Vec::new(),
        };
        while set.entries.is_empty() && set.reading.is_some() {
            set.step()?;
        }
        Ok(set)
    }

    /// Reads the next header, beginning the next volume when the last one read has ended. Once
    /// a read has failed, the volumes after it are missing as far as this set is concerned.
    pub(crate) fn step(&mut self) -> Result<(), RarError> {
        let number = self.read;
        if self.ended || self.failed {
            return Err(RarError::MissingVolume { index: number });
        }
        let result = self.next_header(number);
        self.failed = result.is_err();
        result
    }

    fn next_header(&mut self, number: u32) -> Result<(), RarError> {
        let at = |f: Fail| f.at(number as usize);
        let reader = self
            .source
            .volume(number)?
            .ok_or(RarError::MissingVolume { index: number })?;
        let headers = match &mut self.reading {
            Some(headers) => headers,
            None => {
                let (format, headers) = start_volume(reader).map_err(at)?;
                if format != self.format {
                    return Err(RarError::Corrupt {
                        volume: number as usize,
                        reason: CorruptReason::MixedFormats,
                    });
                }
                self.reading.insert(headers)
            }
        };
        match headers
            .next(reader, self.password.as_ref(), &mut self.keys)
            .map_err(at)?
        {
            Header::Number(said) => self.check_number(Some(said)),
            Header::File(file) => self.merge(number, file),
            Header::End {
                number: said,
                has_next,
            } => {
                self.check_number(said)?;
                self.reading = None;
                self.read += 1;
                if !has_next {
                    self.ended = true;
                    if self.open.is_some() {
                        return Err(RarError::Corrupt {
                            volume: number as usize,
                            reason: CorruptReason::BadSplit,
                        });
                    }
                }
                Ok(())
            }
        }
    }

    /// Checks that the volume being read says it is the one that was asked for.
    fn check_number(&self, said: Option<u32>) -> Result<(), RarError> {
        let number = self.read;
        match said {
            Some(n) if n == number => Ok(()),
            Some(n) if n < number => Err(RarError::Corrupt {
                volume: number as usize,
                reason: CorruptReason::DuplicateVolume,
            }),
            Some(_) => Err(RarError::MissingVolume { index: number }),
            None => Err(RarError::UnsupportedArchive {
                reason: Unsupported::Rar4VolumeNumberMissing,
            }),
        }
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
                if index == MAX_ENTRIES {
                    return Err(RarError::UnsupportedArchive {
                        reason: Unsupported::TooManyEntries,
                    });
                }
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
                        Encryption::Rar5(crypto) => Some(Box::new(crypto)),
                        Encryption::None | Encryption::Rar4 => None,
                    },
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
        if let Some(crypto) = &mut record.crypto {
            crypto.tweaked = tweaked(last);
        }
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
            self.step()?;
        }
        Ok(self.entries.get(index))
    }

    /// Reads volumes until every part of entry `index` is known.
    pub(crate) fn finish_entry(&mut self, index: usize) -> Result<(), RarError> {
        while self.is_open(index) {
            self.step()?;
        }
        Ok(())
    }

    /// Reads every volume that is left.
    pub(crate) fn read_all(&mut self) -> Result<(), RarError> {
        while !self.ended {
            self.step()?;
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

    /// The kind of checksum entry `index` has, and its value once its last part is read. Each part's
    /// header carries one of the same kind, of that part's packed data, so until then it is the
    /// first part's, which says what kind to compute and nothing more. An entry that lost the parts
    /// after its first has none.
    pub(crate) fn checksum(&self, index: usize) -> Result<Checksum, RarError> {
        let open = self.open.as_ref().filter(|open| open.index == index);
        self.entries[index]
            .checksum
            .or(open.map(|open| open.first.checksum))
            .ok_or(RarError::Corrupt {
                volume: self.read as usize,
                reason: CorruptReason::BadSplit,
            })
    }

    /// The reader of volume `number`, which must have been read.
    pub(crate) fn reader(&mut self, number: u32) -> Result<&mut S::Reader, RarError> {
        self.source
            .volume(number)?
            .ok_or(RarError::MissingVolume { index: number })
    }

    /// How many volumes have been read to their end.
    pub(crate) fn volumes_read(&self) -> u32 {
        self.read
    }
}

/// Where reading the headers of one volume has got to.
pub(crate) enum Headers {
    Rar4(rar4::Headers),
    Rar5(rar5::Headers),
}

impl Headers {
    /// The next header that says something to the set.
    fn next<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        password: Option<&Password>,
        keys: &mut KeyCache,
    ) -> Result<Header, Fail> {
        match self {
            Self::Rar4(headers) => headers.next(reader),
            Self::Rar5(headers) => headers.next(reader, password, keys),
        }
    }
}

/// Reads the signature of a volume: its format, and its headers ready to be read.
fn start_volume<R: Read + Seek>(reader: &mut R) -> Result<(Format, Headers), Fail> {
    let len = reader.seek(SeekFrom::End(0))?;
    let mut signature = [0u8; 8];
    let n = usize::try_from(len.min(8)).unwrap_or(8);
    read_exact_at(reader, len, 0, &mut signature[..n])?;
    let signature = &signature[..n];
    if signature == rar5::SIGNATURE {
        Ok((Format::Rar5, Headers::Rar5(rar5::Headers::new(len))))
    } else if signature.starts_with(&rar4::SIGNATURE) {
        Ok((Format::Rar4, Headers::Rar4(rar4::Headers::new(len))))
    } else {
        Err(Fail::NotRar)
    }
}

/// Reads every header of a volume to its end header.
pub(crate) fn volume_label<R: Read + Seek>(
    reader: &mut R,
    password: Option<&Password>,
    keys: &mut KeyCache,
) -> Result<VolumeLabel, Fail> {
    let (format, mut headers) = start_volume(reader)?;
    loop {
        if let Header::End { number, has_next } = headers.next(reader, password, keys)? {
            return Ok(VolumeLabel {
                format,
                number,
                has_next,
            });
        }
    }
}

/// Holds [`MAX_ENTRIES`] to the memory it promises.
const _: () = assert!(size_of::<Entry>() + size_of::<Record>() <= 112);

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
