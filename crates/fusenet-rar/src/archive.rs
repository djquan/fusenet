use std::io::{Read, Seek, SeekFrom, Write};

use crate::blake2sp::Blake2sp;
use crate::crypto::{Decryptor, KeyCache, Password, convert_blake2sp, convert_crc32};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::{Checksum, Entry, EntryKind, Format, Method};
use crate::volume::{Encryption, Fail, FileCrypto, ParsedVolume, RawFile, read_exact_at};
use crate::{rar4, rar5};

/// Bytes read from a volume at a time while extracting.
const CHUNK: usize = 64 * 1024;

/// An open RAR archive: every header of every volume has been read and checked, and entries
/// that continue across volumes are merged. Data is only read by [`extract`](Self::extract).
pub struct Archive<R> {
    format: Format,
    volumes: Vec<R>,
    entries: Vec<Entry>,
    records: Vec<Record>,
    password: Option<Password>,
    keys: KeyCache,
}

/// Where an entry's data lives and how to decrypt and check it.
struct Record {
    parts: Vec<Part>,
    crypto: Option<FileCrypto>,
}

struct Part {
    /// Index into `Archive::volumes`, which is the caller's order.
    volume: usize,
    data_offset: u64,
    packed_size: u64,
}

impl<R: Read + Seek> Archive<R> {
    /// Reads the headers of a set of volumes.
    ///
    /// The volumes may come in any order: the order comes from the volume numbers in the
    /// headers, never from file names, which posters obfuscate. A single archive is a set of
    /// one. Entries that continue across volumes are merged into one [`Entry`].
    ///
    /// `password` is used for encrypted headers, which must be opened to be read at all, and
    /// later for encrypted data.
    ///
    /// # Errors
    ///
    /// Fails before any extraction when a volume is not RAR, is truncated or corrupt, when a
    /// volume of the set is missing, when an entry name would escape the output directory, when
    /// the headers are encrypted and the password is absent or wrong, and when the archive uses
    /// an unsupported feature. [`RarError::Truncated`], [`RarError::Corrupt`] and
    /// [`RarError::Io`] carry the index of the volume in `volumes` where they were found.
    pub fn open(mut volumes: Vec<R>, password: Option<&str>) -> Result<Self, RarError> {
        let password = password.map(Password::new);
        let mut keys = KeyCache::default();
        let mut format = None;
        let mut parsed = Vec::with_capacity(volumes.len());
        for (index, reader) in volumes.iter_mut().enumerate() {
            let (volume_format, volume) =
                open_volume(reader, password.as_ref(), &mut keys).map_err(|f| f.at(index))?;
            match format {
                None => format = Some(volume_format),
                Some(first) if first != volume_format => {
                    return Err(RarError::Corrupt {
                        volume: index,
                        reason: CorruptReason::MixedFormats,
                    });
                }
                Some(_) => {}
            }
            parsed.push(volume);
        }
        let Some(format) = format else {
            return Err(RarError::MissingVolume { index: 0 });
        };
        let order = volume_order(&parsed)?;
        let (entries, records) = merge(parsed, &order)?;
        Ok(Self {
            format,
            volumes,
            entries,
            records,
            password,
            keys,
        })
    }

    /// The archive generation.
    #[must_use]
    pub fn format(&self) -> Format {
        self.format
    }

    /// The entries in archive order.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Streams the data of entry `index` to `out`, decrypting it if needed, and checks its
    /// checksum before returning `Ok`. Never writes more than the entry's `unpacked_size`.
    ///
    /// On [`RarError::ChecksumMismatch`] the bytes already written are wrong and must be
    /// discarded. A directory writes nothing.
    ///
    /// # Errors
    ///
    /// [`RarError::UnsupportedArchive`] for compressed or RAR 4 encrypted entries,
    /// [`RarError::PasswordRequired`] and [`RarError::WrongPassword`] for encrypted data,
    /// [`RarError::Truncated`] when a volume is shorter than its headers said, and
    /// [`RarError::Io`] for read and write failures.
    pub fn extract(&mut self, index: usize, out: &mut impl Write) -> Result<(), RarError> {
        let entry = self
            .entries
            .get(index)
            .ok_or(RarError::NoSuchEntry { index })?;
        if entry.kind == EntryKind::Directory {
            return Ok(());
        }
        if entry.method != Method::Stored {
            return Err(RarError::UnsupportedArchive {
                reason: Unsupported::Compressed,
            });
        }
        let record = &self.records[index];
        let (decryptor, hash_key) = match record.crypto {
            None if entry.encrypted => {
                return Err(RarError::UnsupportedArchive {
                    reason: Unsupported::Rar4Encryption,
                });
            }
            None => (None, None),
            Some(crypto) => {
                let password = self.password.as_ref().ok_or(RarError::PasswordRequired)?;
                if let Some(check) = &crypto.check
                    && self
                        .keys
                        .check_value(password, &crypto.salt, crypto.kdf_log2, check)
                        == Some(false)
                {
                    return Err(RarError::WrongPassword);
                }
                let key = self.keys.aes_key(password, &crypto.salt, crypto.kdf_log2);
                let hash_key = crypto
                    .tweaked
                    .then(|| self.keys.hash_key(password, &crypto.salt, crypto.kdf_log2));
                (Some(Decryptor::new(&key, &crypto.iv)), hash_key)
            }
        };

        let mut hasher = Hasher::new(entry.checksum);
        let mut sink = Sink {
            out,
            hasher: &mut hasher,
            remaining: entry.unpacked_size,
        };
        stream_parts(&mut self.volumes, &record.parts, decryptor, &mut sink)?;
        if sink.remaining != 0 {
            return Err(RarError::Corrupt {
                volume: record.parts.first().map_or(0, |p| p.volume),
                reason: CorruptReason::SizeMismatch,
            });
        }
        if hasher.matches(entry.checksum, hash_key.as_ref()) {
            Ok(())
        } else {
            Err(RarError::ChecksumMismatch { entry: index })
        }
    }
}

fn open_volume<R: Read + Seek>(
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

/// Volume indexes (into the caller's list) in volume-number order, after checking that the
/// numbers run 0, 1, 2, ... with none missing and none repeated.
fn volume_order(parsed: &[ParsedVolume]) -> Result<Vec<usize>, RarError> {
    let mut numbered = Vec::with_capacity(parsed.len());
    for (index, volume) in parsed.iter().enumerate() {
        let number = volume.number.ok_or(RarError::UnsupportedArchive {
            reason: Unsupported::Rar4VolumeNumberMissing,
        })?;
        numbered.push((number, index));
    }
    numbered.sort_unstable();
    for pair in numbered.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(RarError::Corrupt {
                volume: pair[1].1,
                reason: CorruptReason::DuplicateVolume,
            });
        }
    }
    for (expected, &(number, _)) in (0u32..).zip(&numbered) {
        if number != expected {
            return Err(RarError::MissingVolume { index: expected });
        }
    }
    let order: Vec<usize> = numbered.iter().map(|&(_, index)| index).collect();
    if let Some(&last) = order.last()
        && parsed[last].has_next
    {
        return Err(RarError::MissingVolume {
            index: u32::try_from(order.len()).unwrap_or(u32::MAX),
        });
    }
    Ok(order)
}

/// An entry being assembled from its parts.
struct Builder {
    first: RawFile,
    parts: Vec<Part>,
    crypto: Option<FileCrypto>,
    checksum: Checksum,
    tweaked: bool,
}

fn merge(
    mut parsed: Vec<ParsedVolume>,
    order: &[usize],
) -> Result<(Vec<Entry>, Vec<Record>), RarError> {
    let mut done: Vec<Builder> = Vec::new();
    let mut open: Option<Builder> = None;
    for &volume in order {
        let bad_split = || RarError::Corrupt {
            volume,
            reason: CorruptReason::BadSplit,
        };
        for file in std::mem::take(&mut parsed[volume].files) {
            let part = Part {
                volume,
                data_offset: file.data_offset,
                packed_size: file.packed_size,
            };
            let builder = match (file.split_before, open.take()) {
                (true, Some(mut builder)) => {
                    if !continues(&builder, &file) {
                        return Err(bad_split());
                    }
                    builder.parts.push(part);
                    builder.checksum = file.checksum;
                    builder.tweaked = tweaked(&file);
                    builder
                }
                (false, None) => Builder {
                    checksum: file.checksum,
                    tweaked: tweaked(&file),
                    crypto: match file.encryption {
                        Encryption::Rar5(crypto) => Some(crypto),
                        Encryption::None | Encryption::Rar4 => None,
                    },
                    parts: vec![part],
                    first: file.clone(),
                },
                (true, None) | (false, Some(_)) => return Err(bad_split()),
            };
            if file.split_after {
                open = Some(builder);
            } else {
                done.push(builder);
            }
        }
    }
    if open.is_some() {
        let last = order.last().copied().unwrap_or(0);
        return Err(RarError::Corrupt {
            volume: last,
            reason: CorruptReason::BadSplit,
        });
    }

    let mut entries = Vec::with_capacity(done.len());
    let mut records = Vec::with_capacity(done.len());
    for builder in done {
        let first_volume = builder.parts.first().map_or(0, |p| p.volume);
        check_sizes(&builder).map_err(|reason| RarError::Corrupt {
            volume: first_volume,
            reason,
        })?;
        let first = builder.first;
        entries.push(Entry {
            path: first.path,
            kind: first.kind,
            unpacked_size: first.unpacked_size,
            method: first.method,
            solid: first.solid,
            encrypted: first.encryption != Encryption::None,
            checksum: if first.kind == EntryKind::Directory {
                Checksum::None
            } else {
                builder.checksum
            },
        });
        records.push(Record {
            parts: builder.parts,
            crypto: builder.crypto.map(|c| FileCrypto {
                tweaked: builder.tweaked,
                ..c
            }),
        });
    }
    Ok((entries, records))
}

fn tweaked(file: &RawFile) -> bool {
    matches!(file.encryption, Encryption::Rar5(c) if c.tweaked)
}

/// Whether `file`, a part that begins with the continuation flag, continues `builder`.
fn continues(builder: &Builder, file: &RawFile) -> bool {
    let first = &builder.first;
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
fn check_sizes(builder: &Builder) -> Result<(), CorruptReason> {
    let first = &builder.first;
    if first.kind == EntryKind::Directory || first.method != Method::Stored {
        return Ok(());
    }
    let packed = builder
        .parts
        .iter()
        .try_fold(0u64, |sum, part| sum.checked_add(part.packed_size))
        .ok_or(CorruptReason::FieldOutOfRange)?;
    match first.encryption {
        Encryption::None => {
            if packed != first.unpacked_size {
                return Err(CorruptReason::SizeMismatch);
            }
        }
        Encryption::Rar5(_) => {
            if !packed.is_multiple_of(16) {
                return Err(CorruptReason::EncryptedBlockSize);
            }
            if packed < first.unpacked_size || packed - first.unpacked_size >= 16 {
                return Err(CorruptReason::SizeMismatch);
            }
        }
        Encryption::Rar4 => {}
    }
    Ok(())
}

/// Running checksum of the extracted bytes.
enum Hasher {
    None,
    Crc32(crc32fast::Hasher),
    Blake2sp(Box<Blake2sp>),
}

impl Hasher {
    fn new(expected: Checksum) -> Self {
        match expected {
            Checksum::None => Self::None,
            Checksum::Crc32(_) => Self::Crc32(crc32fast::Hasher::new()),
            Checksum::Blake2sp(_) => Self::Blake2sp(Box::default()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::None => {}
            Self::Crc32(h) => h.update(data),
            Self::Blake2sp(h) => h.update(data),
        }
    }

    /// Compares with the stored checksum. `hash_key` is set when the archive stores
    /// key-dependent checksums, in which case the computed value is converted first.
    fn matches(self, expected: Checksum, hash_key: Option<&[u8; 32]>) -> bool {
        match (self, expected) {
            (Self::Crc32(h), Checksum::Crc32(stored)) => {
                let crc = h.finalize();
                stored == hash_key.map_or(crc, |key| convert_crc32(key, crc))
            }
            (Self::Blake2sp(h), Checksum::Blake2sp(stored)) => {
                let digest = h.finalize();
                stored == hash_key.map_or(digest, |key| convert_blake2sp(key, &digest))
            }
            (Self::None, Checksum::None) => true,
            _ => false,
        }
    }
}

/// Takes plaintext, trims it to the declared size, checksums it and writes it.
struct Sink<'a, W: Write> {
    out: &'a mut W,
    hasher: &'a mut Hasher,
    remaining: u64,
}

impl<W: Write> Sink<'_, W> {
    fn write(&mut self, plain: &[u8]) -> Result<(), RarError> {
        let take = usize::try_from(self.remaining).map_or(plain.len(), |r| r.min(plain.len()));
        let plain = &plain[..take];
        self.hasher.update(plain);
        self.out.write_all(plain)?;
        self.remaining -= take as u64;
        Ok(())
    }
}

/// Reads each part's data in order and feeds it to `sink`. Encrypted data is one CBC stream
/// across all parts, and a part can end in the middle of an AES block, so up to 15 bytes carry
/// from one read to the next.
fn stream_parts<R: Read + Seek, W: Write>(
    volumes: &mut [R],
    parts: &[Part],
    mut decryptor: Option<Decryptor>,
    sink: &mut Sink<'_, W>,
) -> Result<(), RarError> {
    let mut buf = vec![0u8; CHUNK + 16];
    let mut carry = 0usize;
    for part in parts {
        let reader = &mut volumes[part.volume];
        reader.seek(SeekFrom::Start(part.data_offset))?;
        let mut left = part.packed_size;
        while left > 0 && sink.remaining > 0 {
            let want = usize::try_from(left).map_or(CHUNK, |l| l.min(CHUNK));
            read_part(reader, &mut buf[carry..carry + want], part.volume)?;
            left -= want as u64;
            let have = carry + want;
            match &mut decryptor {
                None => {
                    sink.write(&buf[..have])?;
                    carry = 0;
                }
                Some(decryptor) => {
                    let whole = have - have % 16;
                    if !decryptor.decrypt(&mut buf[..whole]) {
                        return Err(RarError::Corrupt {
                            volume: part.volume,
                            reason: CorruptReason::EncryptedBlockSize,
                        });
                    }
                    sink.write(&buf[..whole])?;
                    buf.copy_within(whole..have, 0);
                    carry = have - whole;
                }
            }
        }
    }
    Ok(())
}

fn read_part<R: Read>(reader: &mut R, buf: &mut [u8], volume: usize) -> Result<(), RarError> {
    reader.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            RarError::Truncated { volume }
        } else {
            RarError::Io(e)
        }
    })
}
