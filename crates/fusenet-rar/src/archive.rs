use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::blake2sp::Blake2sp;
use crate::crypto::{Decryptor, KeyCache, Password, convert_blake2sp, convert_crc32};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::{Checksum, Entry, EntryKind, Format, Method};
use crate::unpack3::{self, Unpack3};
use crate::unpack5::Unpack5;
use crate::volume::{Encryption, Fail, FileCrypto, ParsedVolume, RawFile, read_exact_at};
use crate::{rar4, rar5};

/// Bytes read from a volume at a time while extracting.
const CHUNK: usize = 64 * 1024;

/// The newest RAR 5.0 compression algorithm version this crate decodes. Version 1 is RAR 7.0's.
const MAX_RAR5_VERSION: u8 = 1;

/// The dictionary size above which [`OpenOptions::default`] refuses to open an archive: 1 GiB.
pub const DEFAULT_DICTIONARY_CAP: u64 = 1 << 30;

/// How [`Archive::open_with`] opens an archive.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenOptions {
    /// Password for encrypted headers and data.
    pub password: Option<String>,
    /// The largest dictionary, in bytes, that a compressed entry may declare. The decoder
    /// holds a window up to that size in memory, so an archive that asks for more is refused
    /// with [`Unsupported::DictionaryTooLarge`] before anything is allocated.
    pub dictionary_cap: u64,
}

impl Default for OpenOptions {
    /// No password and a cap of [`DEFAULT_DICTIONARY_CAP`].
    fn default() -> Self {
        Self {
            password: None,
            dictionary_cap: DEFAULT_DICTIONARY_CAP,
        }
    }
}

impl fmt::Debug for OpenOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenOptions")
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("dictionary_cap", &self.dictionary_cap)
            .finish()
    }
}

/// An open RAR archive: every header of every volume has been read and checked, and entries
/// that continue across volumes are merged. Data is only read by [`extract`](Self::extract).
pub struct Archive<R> {
    format: Format,
    volumes: Vec<R>,
    entries: Vec<Entry>,
    records: Vec<Record>,
    password: Option<Password>,
    keys: KeyCache,
    unpacker: Option<Unpacker>,
    /// The most memory a RAR 4.x PPMd model may take, which is the dictionary cap: a PPMd block
    /// declares its own memory, up to 256 MiB, apart from the dictionary.
    ppmd_limit: usize,
    /// The entry the live unpacker last decoded to the end, which is the state a solid entry
    /// that follows it continues from. `None` when there is none or a decode failed.
    decoded: Option<usize>,
    /// What every unpacker this archive has used has met, for the corpus coverage test.
    #[cfg(test)]
    coverage: crate::unpack5::Coverage,
}

/// The decompressor of the archive's format, with the history of the entries decoded so far.
enum Unpacker {
    Rar4(Box<Unpack3>),
    Rar5(Box<Unpack5>),
}

impl Unpacker {
    fn new(format: Format, dictionary: u64, version: u8, ppmd_limit: usize) -> Self {
        match format {
            Format::Rar4 => Self::Rar4(Box::new(
                Unpack3::new(dictionary).with_ppmd_limit(ppmd_limit),
            )),
            Format::Rar5 => Self::Rar5(Box::new(Unpack5::new(dictionary, version))),
        }
    }

    fn unpack(
        &mut self,
        packed: &mut dyn Read,
        unpacked_size: u64,
        solid: bool,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        match self {
            Self::Rar4(unpack) => unpack.unpack(packed, unpacked_size, solid, out),
            Self::Rar5(unpack) => unpack.unpack(packed, unpacked_size, solid, out),
        }
    }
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
    /// Reads the headers of a set of volumes with the default [`OpenOptions`] and `password`.
    ///
    /// See [`open_with`](Self::open_with).
    ///
    /// # Errors
    ///
    /// The same as [`open_with`](Self::open_with).
    pub fn open(volumes: Vec<R>, password: Option<&str>) -> Result<Self, RarError> {
        Self::open_with(
            volumes,
            &OpenOptions {
                password: password.map(str::to_owned),
                ..OpenOptions::default()
            },
        )
    }

    /// Reads the headers of a set of volumes.
    ///
    /// The volumes may come in any order: the order comes from the volume numbers in the
    /// headers, never from file names, which posters obfuscate. A single archive is a set of
    /// one. Entries that continue across volumes are merged into one [`Entry`].
    ///
    /// The password is used for encrypted headers, which must be opened to be read at all, and
    /// later for encrypted data.
    ///
    /// # Errors
    ///
    /// Fails before any extraction when a volume is not RAR, is truncated or corrupt, when a
    /// volume of the set is missing, when an entry name would escape the output directory, when
    /// the headers are encrypted and the password is absent or wrong, when an entry declares a
    /// dictionary above [`OpenOptions::dictionary_cap`], and when the archive uses an
    /// unsupported feature. [`RarError::Truncated`], [`RarError::Corrupt`] and
    /// [`RarError::Io`] carry the index of the volume in `volumes` where they were found.
    pub fn open_with(mut volumes: Vec<R>, options: &OpenOptions) -> Result<Self, RarError> {
        let password = options.password.as_deref().map(Password::new);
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
        let too_large = entries.iter().any(|entry| {
            matches!(entry.method, Method::Compressed { dictionary, .. } if dictionary > options.dictionary_cap)
        });
        if too_large {
            return Err(RarError::UnsupportedArchive {
                reason: Unsupported::DictionaryTooLarge,
            });
        }
        Ok(Self {
            format,
            volumes,
            entries,
            records,
            password,
            keys,
            unpacker: None,
            ppmd_limit: usize::try_from(options.dictionary_cap).unwrap_or(usize::MAX),
            decoded: None,
            #[cfg(test)]
            coverage: crate::unpack5::Coverage::default(),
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

    /// Streams the data of entry `index` to `out`, decrypting and decompressing it if needed,
    /// and checks its checksum before returning `Ok`. Never writes more than the entry's
    /// `unpacked_size`.
    ///
    /// On [`RarError::ChecksumMismatch`] the bytes already written are wrong and must be
    /// discarded. A directory writes nothing.
    ///
    /// Entries of a solid archive depend on the entries before them. Extracting them in
    /// archive order decodes each once; extracting one out of order first decodes, and
    /// discards, every earlier entry its dictionary depends on.
    ///
    /// # Errors
    ///
    /// [`RarError::UnsupportedArchive`] for RAR 4 encrypted entries, for compressed entries
    /// that need the RAR 1.5 or 2.0 methods or a newer algorithm version, and for RAR 4 filters
    /// this crate does not recognise, [`RarError::PasswordRequired`] and [`RarError::WrongPassword`] for encrypted
    /// data, [`RarError::Truncated`] when a volume is shorter than its headers said,
    /// [`RarError::Corrupt`] when compressed data is invalid (its `volume` is the one the entry
    /// starts in, because a decoder cannot tell where in a split entry the bad bytes were),
    /// [`RarError::Truncated`] also when the compressed data ends before the entry does (its
    /// `volume` is the one the packed data ran out in), and [`RarError::Io`] for read and write
    /// failures.
    pub fn extract(&mut self, index: usize, out: &mut impl Write) -> Result<(), RarError> {
        let entry = self
            .entries
            .get(index)
            .ok_or(RarError::NoSuchEntry { index })?;
        if entry.kind == EntryKind::Directory {
            return Ok(());
        }
        let (method, unpacked_size, checksum) = (entry.method, entry.unpacked_size, entry.checksum);
        let compressed = method != Method::Stored;
        if compressed {
            self.prepare_unpacker(index)?;
        }
        let (decryptor, hash_key) = self.open_stream(index)?;

        let mut hasher = Hasher::new(checksum);
        let mut sink = Sink {
            out,
            hasher: &mut hasher,
            remaining: unpacked_size,
        };
        let streamed = if compressed {
            self.decoded = None;
            let result = self.stream_compressed(index, decryptor, &mut sink);
            self.decoded = result.is_ok().then_some(index);
            result
        } else {
            self.stream_stored(index, decryptor, &mut sink)
        };
        streamed?;
        if sink.remaining != 0 {
            return Err(RarError::Corrupt {
                volume: self.first_volume(index),
                reason: CorruptReason::SizeMismatch,
            });
        }
        if hasher.matches(checksum, hash_key.as_ref()) {
            Ok(())
        } else {
            Err(RarError::ChecksumMismatch { entry: index })
        }
    }

    fn first_volume(&self, index: usize) -> usize {
        self.records[index].parts.first().map_or(0, |p| p.volume)
    }

    /// The cipher for entry `index`, and the key its stored checksums are converted under.
    fn open_stream(
        &mut self,
        index: usize,
    ) -> Result<(Option<Decryptor>, Option<[u8; 32]>), RarError> {
        let record = &self.records[index];
        match record.crypto {
            None if self.entries[index].encrypted => Err(RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Encryption,
            }),
            None => Ok((None, None)),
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
                Ok((Some(Decryptor::new(&key, &crypto.iv)), hash_key))
            }
        }
    }

    fn stream_stored(
        &mut self,
        index: usize,
        decryptor: Option<Decryptor>,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        let record = &self.records[index];
        let mut packed = PackedReader::new(&mut self.volumes, &record.parts, decryptor);
        let result = copy_stored(&mut packed, self.entries[index].unpacked_size, out);
        result.map_err(|e| packed.failure.take().unwrap_or(e))
    }

    fn stream_compressed(
        &mut self,
        index: usize,
        decryptor: Option<Decryptor>,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        let entry = &self.entries[index];
        let record = &self.records[index];
        let first_volume = record.parts.first().map_or(0, |p| p.volume);
        let last_volume = record.parts.last().map_or(0, |p| p.volume);
        let (version, dictionary) = match entry.method {
            Method::Compressed {
                version,
                dictionary,
            } => (version, dictionary),
            Method::Stored => (0, 0),
        };
        match self.format {
            Format::Rar4 => unpack3::check_version(version)?,
            Format::Rar5 if version > MAX_RAR5_VERSION => {
                return Err(RarError::UnsupportedArchive {
                    reason: Unsupported::CompressionVersion(version),
                });
            }
            Format::Rar5 => {}
        }
        let (format, ppmd_limit) = (self.format, self.ppmd_limit);
        let unpacker = self
            .unpacker
            .get_or_insert_with(|| Unpacker::new(format, dictionary, version, ppmd_limit));
        let mut packed = PackedReader::new(&mut self.volumes, &record.parts, decryptor);
        let result = unpacker.unpack(&mut packed, entry.unpacked_size, entry.solid, out);
        #[cfg(test)]
        if let Unpacker::Rar5(unpack) = unpacker {
            self.coverage.add(unpack.take_coverage());
        }
        // A decoder reads one byte stream and cannot say which volume of a split entry a bad or
        // missing byte was in. Corrupt data is reported against the volume the entry starts in,
        // and a stream that ends early against the volume where its packed data ran out.
        result.map_err(|e| {
            packed.failure.take().unwrap_or(match e {
                RarError::Corrupt { volume: 0, reason } => RarError::Corrupt {
                    volume: first_volume,
                    reason,
                },
                RarError::Truncated { volume: 0 } => RarError::Truncated {
                    volume: last_volume,
                },
                other => other,
            })
        })
    }

    #[cfg(test)]
    fn window_allocated(&self) -> usize {
        match &self.unpacker {
            Some(Unpacker::Rar5(unpack)) => unpack.window_allocated(),
            _ => 0,
        }
    }

    /// Whether entry `index` is a file whose data goes through the dictionary.
    fn feeds_dictionary(&self, index: usize) -> bool {
        let entry = &self.entries[index];
        entry.kind == EntryKind::File && entry.method != Method::Stored
    }

    fn previous_member(&self, index: usize) -> Option<usize> {
        (0..index).rev().find(|&i| self.feeds_dictionary(i))
    }

    fn next_member(&self, index: usize) -> Option<usize> {
        (index + 1..self.entries.len()).find(|&i| self.feeds_dictionary(i))
    }

    /// The first entry of the solid chain that entry `index` belongs to: the one whose data
    /// does not depend on an earlier entry.
    fn chain_head(&self, index: usize) -> usize {
        let mut head = index;
        while self.entries[head].solid {
            match self.previous_member(head) {
                Some(previous) => head = previous,
                None => break,
            }
        }
        head
    }

    /// The largest dictionary and the newest algorithm version of the entries in the chain
    /// that starts at `head`. One window and one set of tables serves the whole chain.
    fn chain_parameters(&self, head: usize) -> (u64, u8) {
        let (mut dictionary, mut version) = (0, 0);
        let mut member = Some(head);
        while let Some(index) = member {
            if let Method::Compressed {
                version: v,
                dictionary: d,
            } = self.entries[index].method
            {
                dictionary = dictionary.max(d);
                if self.format == Format::Rar5 {
                    version = version.max(v.min(MAX_RAR5_VERSION));
                }
            }
            member = self
                .next_member(index)
                .filter(|&next| self.entries[next].solid);
        }
        (dictionary, version)
    }

    fn start_chain(&mut self, head: usize) {
        let (dictionary, version) = self.chain_parameters(head);
        self.unpacker = Some(Unpacker::new(
            self.format,
            dictionary,
            version,
            self.ppmd_limit,
        ));
        self.decoded = None;
    }

    /// Brings the unpacker to the state entry `index` starts from. An entry that does not
    /// continue a chain starts a fresh one; a solid entry needs every earlier entry of its
    /// chain decoded, which this does into a sink unless the unpacker is already there.
    fn prepare_unpacker(&mut self, index: usize) -> Result<(), RarError> {
        let previous = self.previous_member(index);
        if !self.entries[index].solid || previous.is_none() {
            self.start_chain(index);
            return Ok(());
        }
        if self.decoded == previous && self.unpacker.is_some() {
            return Ok(());
        }
        let head = self.chain_head(index);
        let mut next = match self.decoded {
            Some(done) if done >= head && done < index && self.unpacker.is_some() => {
                self.next_member(done)
            }
            _ => {
                self.start_chain(head);
                Some(head)
            }
        };
        while let Some(earlier) = next.filter(|&earlier| earlier < index) {
            let (decryptor, _) = self.open_stream(earlier)?;
            self.decoded = None;
            self.stream_compressed(earlier, decryptor, &mut io::sink())?;
            self.decoded = Some(earlier);
            next = self.next_member(earlier);
        }
        Ok(())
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
    if first.kind == EntryKind::Directory {
        return Ok(());
    }
    let packed = builder
        .parts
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

/// Checksums what it is given and passes it on, refusing to pass on more than the entry's
/// declared size.
struct Sink<'a> {
    out: &'a mut dyn Write,
    hasher: &'a mut Hasher,
    remaining: u64,
}

impl Write for Sink<'_> {
    fn write(&mut self, plain: &[u8]) -> io::Result<usize> {
        if plain.len() as u64 > self.remaining {
            return Err(io::Error::other("output past the entry's declared size"));
        }
        self.hasher.update(plain);
        self.out.write_all(plain)?;
        self.remaining -= plain.len() as u64;
        Ok(plain.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Copies up to `size` bytes of a stored entry. A short entry is the caller's to detect.
fn copy_stored(packed: &mut impl Read, size: u64, out: &mut dyn Write) -> Result<(), RarError> {
    let mut buf = vec![0u8; CHUNK];
    let mut left = size;
    while left > 0 {
        let want = usize::try_from(left).map_or(CHUNK, |l| l.min(CHUNK));
        let n = packed.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        left -= n as u64;
    }
    Ok(())
}

/// The packed bytes of one entry as a single stream: every part of every volume in order,
/// decrypted if the entry is encrypted.
///
/// Encrypted data is one CBC stream across all parts, and a part can end in the middle of an
/// AES block, so up to 15 bytes carry from one read to the next.
struct PackedReader<'a, R> {
    volumes: &'a mut [R],
    parts: &'a [Part],
    next_part: usize,
    /// Volume of the part being read, and the bytes of it that are still unread.
    volume: usize,
    left: u64,
    decryptor: Option<Decryptor>,
    buf: Vec<u8>,
    /// `buf[ready..end]` is plaintext not yet handed out; `buf[end..end + carry]` is
    /// ciphertext waiting for the rest of its AES block.
    ready: usize,
    end: usize,
    carry: usize,
    /// Why a read failed, in the terms of [`RarError`]. The `io::Error` a failed read returns
    /// cannot say that.
    failure: Option<RarError>,
}

impl<'a, R: Read + Seek> PackedReader<'a, R> {
    fn new(volumes: &'a mut [R], parts: &'a [Part], decryptor: Option<Decryptor>) -> Self {
        Self {
            volumes,
            parts,
            next_part: 0,
            volume: 0,
            left: 0,
            decryptor,
            buf: vec![0u8; CHUNK + 16],
            ready: 0,
            end: 0,
            carry: 0,
            failure: None,
        }
    }

    /// Loads and decrypts the next run of bytes. False when every part has been read.
    fn refill(&mut self) -> Result<bool, RarError> {
        self.buf.copy_within(self.end..self.end + self.carry, 0);
        let mut have = self.carry;
        self.carry = 0;
        self.ready = 0;
        self.end = 0;
        loop {
            if self.left == 0 {
                let Some(part) = self.parts.get(self.next_part) else {
                    return Ok(false);
                };
                self.next_part += 1;
                self.volume = part.volume;
                self.left = part.packed_size;
                self.volumes[part.volume].seek(SeekFrom::Start(part.data_offset))?;
                continue;
            }
            let want = usize::try_from(self.left).map_or(CHUNK, |l| l.min(CHUNK));
            read_part(
                &mut self.volumes[self.volume],
                &mut self.buf[have..have + want],
                self.volume,
            )?;
            self.left -= want as u64;
            have += want;
            let Some(decryptor) = &mut self.decryptor else {
                self.end = have;
                return Ok(true);
            };
            let whole = have - have % 16;
            if whole == 0 {
                continue;
            }
            if !decryptor.decrypt(&mut self.buf[..whole]) {
                return Err(RarError::Corrupt {
                    volume: self.volume,
                    reason: CorruptReason::EncryptedBlockSize,
                });
            }
            self.end = whole;
            self.carry = have - whole;
            return Ok(true);
        }
    }
}

impl<R: Read + Seek> Read for PackedReader<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.ready == self.end {
            match self.refill() {
                Ok(true) => {}
                Ok(false) => return Ok(0),
                Err(e) => {
                    self.failure = Some(e);
                    return Err(io::Error::other("a volume could not be read"));
                }
            }
        }
        let n = out.len().min(self.end - self.ready);
        out[..n].copy_from_slice(&self.buf[self.ready..self.ready + n]);
        self.ready += n;
        Ok(n)
    }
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

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::Path;

    use super::*;
    use crate::unpack5::Coverage;

    fn coverage_of(case: &str, password: Option<&str>) -> Coverage {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar")
            .join(case);
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap() != "expected.sha256")
            .collect();
        paths.sort();
        let volumes = paths.iter().map(|p| File::open(p).unwrap()).collect();
        let options = OpenOptions {
            password: password.map(str::to_owned),
            dictionary_cap: u64::MAX,
        };
        let mut archive = Archive::open_with(volumes, &options).unwrap();
        for index in 0..archive.entries().len() {
            archive.extract(index, &mut io::sink()).unwrap();
        }
        archive.coverage
    }

    fn extract_all_to_sink(case: &str) -> Archive<File> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar")
            .join(case);
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap() != "expected.sha256")
            .collect();
        paths.sort();
        let volumes = paths.iter().map(|p| File::open(p).unwrap()).collect();
        let options = OpenOptions {
            dictionary_cap: u64::MAX,
            ..OpenOptions::default()
        };
        let mut archive = Archive::open_with(volumes, &options).unwrap();
        for index in 0..archive.entries().len() {
            archive.extract(index, &mut io::sink()).unwrap();
        }
        archive
    }

    /// The window grows with the data it holds, not with the dictionary an entry declares.
    #[test]
    fn the_window_is_allocated_for_the_data_not_the_dictionary() {
        // A 1.25 GiB dictionary over 3.9 KB of data.
        let version1 = extract_all_to_sink("rar5-crafted-version1");
        assert!(
            version1.window_allocated() <= 8 * 1024,
            "{}",
            version1.window_allocated()
        );
        // A 256 MiB dictionary over 136 MB of data holds exactly that data.
        let far = extract_all_to_sink("rar5-dict-256m");
        assert_eq!(far.window_allocated(), 136_321_380);
        // A dictionary smaller than the data caps the window at the dictionary plus the slack,
        // and 128 KiB is widened to the decoder's 256 KiB minimum.
        let wrapped = extract_all_to_sink("rar5-solid-dict128k");
        assert_eq!(wrapped.window_allocated(), 256 * 1024 + 8 * 1024);
    }

    /// A solid entry may open with a block that has no tables, using those the entry before it
    /// left; `rar` writes such archives and a decoder that stops when the output is complete
    /// reads the wrong tables.
    #[test]
    fn the_corpus_has_blocks_that_reuse_tables() {
        let counts = coverage_of("rar5-solid-reused-tables", None);
        assert!(counts.blocks_without_tables > 0, "{counts:?}");
    }

    /// The corpus is only evidence for a filter if the filter actually ran. This fails if a
    /// regenerated fixture stops triggering the filter its name promises.
    #[test]
    fn the_corpus_runs_every_filter() {
        let x86 = coverage_of("rar5-filter-x86", None);
        assert!(x86.x86_with_jumps > 0, "{x86:?}");
        let calls = coverage_of("rar5-filter-x86-calls", None);
        assert!(calls.x86 > 0, "{calls:?}");
        for case in [
            "rar5-filter-delta-audio",
            "rar5-filter-delta-bitmap",
            "rar5-filter-delta-2ch",
            "rar5-filter-delta-3ch",
            "rar5-filter-delta-4ch",
        ] {
            let delta = coverage_of(case, None);
            assert!(delta.delta > 0, "{case}: {delta:?}");
        }
        // rar never writes the ARM filter; the hand-written stream is the only way to run it.
        let crafted = coverage_of("rar5-crafted-filters", None);
        assert!(
            crafted.arm > 0 && crafted.delta > 0 && crafted.x86 > 0 && crafted.x86_with_jumps > 0,
            "{crafted:?}"
        );
        // Filters inside a solid chain and inside encrypted, split and ring-wrapping archives.
        for case in ["rar5-solid-mixed", "rar5-dict-128k", "rar5-solid-dict128k"] {
            let counts = coverage_of(case, None);
            assert!(
                counts.delta + counts.x86_with_jumps > 0,
                "{case}: {counts:?}"
            );
        }
        let encrypted = coverage_of("rar5-compressed-encrypted", Some("secret"));
        assert!(encrypted.x86_with_jumps > 0, "{encrypted:?}");
    }
}
