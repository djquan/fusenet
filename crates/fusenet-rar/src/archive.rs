use std::fmt;
use std::io::{self, Write};

use crate::blake2sp::Blake2sp;
use crate::crypto::{Decryptor, KeyCache, convert_blake2sp, convert_crc32};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::{Checksum, Entry, EntryKind, Format, Method};
use crate::packed::{PackedReader, read_failure};
use crate::set::Set;
use crate::source::VolumeSource;
use crate::unpack3::{self, Unpack3};
use crate::unpack5::Unpack5;

/// The newest RAR 5.0 compression algorithm version this crate decodes. Version 1 is RAR 7.0's.
const MAX_RAR5_VERSION: u8 = 1;

/// The dictionary size above which [`OpenOptions::default`] refuses to open an archive: 1 GiB.
pub const DEFAULT_DICTIONARY_CAP: u64 = 1 << 30;

/// How [`Archive::open`] opens an archive.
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

/// An open RAR archive. Its volumes are read as they are reached: [`open`](Self::open) reads
/// the headers of volume 0, and the headers of each later volume are read when the entry that
/// asks for them is looked up or extracted. Entries that continue across volumes are merged.
/// Data is only read by [`extract`](Self::extract).
pub struct Archive<S: VolumeSource> {
    set: Set<S>,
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
    /// How many times an entry was looked at to find its place in a solid chain.
    #[cfg(test)]
    looked_at: std::cell::Cell<usize>,
}

/// The decompressor of the archive's format, with the history of the entries decoded so far.
struct Unpacker {
    decoder: Decoder,
    /// The dictionary and algorithm version it was made for. A solid entry that needs more
    /// than this needs a new decoder, which decodes the entries before it again.
    dictionary: u64,
    version: u8,
}

enum Decoder {
    Rar4(Box<Unpack3>),
    Rar5(Box<Unpack5>),
}

impl Unpacker {
    fn new(format: Format, dictionary: u64, version: u8, ppmd_limit: usize) -> Self {
        let decoder = match format {
            Format::Rar4 => Decoder::Rar4(Box::new(
                Unpack3::new(dictionary).with_ppmd_limit(ppmd_limit),
            )),
            Format::Rar5 => Decoder::Rar5(Box::new(Unpack5::new(dictionary, version))),
        };
        Self {
            decoder,
            dictionary,
            version,
        }
    }

    fn unpack(
        &mut self,
        packed: &mut dyn io::Read,
        unpacked_size: u64,
        solid: bool,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        match &mut self.decoder {
            Decoder::Rar4(unpack) => unpack.unpack(packed, unpacked_size, solid, out),
            Decoder::Rar5(unpack) => unpack.unpack(packed, unpacked_size, solid, out),
        }
    }
}

impl<S: VolumeSource> Archive<S> {
    /// Reads the headers of volume 0 of the set that `source` holds as far as its first entry.
    /// The headers after it are read when they are needed: see [`entry`](Self::entry),
    /// [`list_all`](Self::list_all) and [`extract`](Self::extract).
    ///
    /// The password is used for encrypted headers, which must be opened to be read at all, and
    /// later for encrypted data.
    ///
    /// # Errors
    ///
    /// Fails when the headers it reads say the volume is not RAR, is truncated or corrupt, is not
    /// the first volume (a RAR 4 volume says its number only in its last header), when an entry
    /// name would escape the output directory, when the headers are encrypted and the password
    /// is absent or wrong, when an entry declares a dictionary above
    /// [`OpenOptions::dictionary_cap`], and when the archive uses an unsupported feature. The
    /// headers read later fail the same ways, from the call that reads them.
    /// [`RarError::Truncated`], [`RarError::Corrupt`] and [`RarError::Io`] carry the number of
    /// the volume where they were found.
    pub fn open(mut source: S, options: &OpenOptions) -> Result<Self, RarError> {
        let keys = source.keys();
        Self::open_with_keys(source, options, keys)
    }

    pub(crate) fn open_with_keys(
        source: S,
        options: &OpenOptions,
        keys: KeyCache,
    ) -> Result<Self, RarError> {
        let set = Set::open(source, options, keys)?;
        Ok(Self {
            set,
            unpacker: None,
            ppmd_limit: usize::try_from(options.dictionary_cap).unwrap_or(usize::MAX),
            decoded: None,
            #[cfg(test)]
            coverage: crate::unpack5::Coverage::default(),
            #[cfg(test)]
            looked_at: std::cell::Cell::default(),
        })
    }

    /// The archive generation.
    #[must_use]
    pub fn format(&self) -> Format {
        self.set.format
    }

    /// The entries listed so far, in archive order: those whose first part is in a volume that
    /// has been read. An entry that goes on in a volume that has not been read yet has no
    /// checksum until it has been.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.set.entries
    }

    /// How many volumes have had their headers read to the end.
    #[must_use]
    pub fn volumes_read(&self) -> u32 {
        self.set.volumes_read()
    }

    /// Entry `index`, reading further headers until it is listed. `None` when
    /// the archive ends before it.
    ///
    /// # Errors
    ///
    /// The failures of [`open`](Self::open) for the volumes it reads, and
    /// [`RarError::MissingVolume`] when the source has no volume that the archive says follows.
    pub fn entry(&mut self, index: usize) -> Result<Option<&Entry>, RarError> {
        self.set.entry(index)
    }

    /// Reads the headers of every volume not read yet, so that [`entries`](Self::entries) lists
    /// the whole archive and every entry has its checksum.
    ///
    /// # Errors
    ///
    /// As [`entry`](Self::entry). A volume of the set that is missing is
    /// [`RarError::MissingVolume`], and a split entry that nothing continues is
    /// [`CorruptReason::BadSplit`].
    pub fn list_all(&mut self) -> Result<(), RarError> {
        self.set.read_all()
    }

    /// Streams the data of entry `index` to `out`, decrypting and decompressing it if needed,
    /// and checks its checksum before returning `Ok`. Never writes more than the entry's
    /// `unpacked_size`.
    ///
    /// An entry that continues across volumes is streamed as its volumes are reached; the
    /// source decides how long that takes. The checksum of the whole entry is in the header of
    /// its last part, so that header is read before this returns.
    ///
    /// On [`RarError::ChecksumMismatch`] the bytes already written are wrong and must be
    /// discarded. A directory writes nothing.
    ///
    /// Entries of a solid archive depend on the entries before them. Extracting them in
    /// archive order decodes each once; extracting one out of order first decodes, and
    /// discards, every earlier entry its dictionary depends on. That decode writes nothing to
    /// `out` but calls its `write` with no bytes for each piece it discards, so a writer that
    /// refuses writes, as one told to stop does, stops it.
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
    /// `volume` is the one the packed data ran out in), [`RarError::NoSuchEntry`] when the
    /// archive ends before `index`, [`RarError::ChainOutgrown`] for a solid entry that needs a
    /// larger window than the entries listed before it, and [`RarError::Io`] for read and write
    /// failures.
    pub fn extract(&mut self, index: usize, out: &mut impl Write) -> Result<(), RarError> {
        let entry = self
            .set
            .entry(index)?
            .ok_or(RarError::NoSuchEntry { index })?;
        if entry.kind == EntryKind::Directory {
            return Ok(());
        }
        let (method, unpacked_size) = (entry.method, entry.unpacked_size);
        let compressed = method != Method::Stored;
        if compressed {
            self.prepare_unpacker(index, out)?;
        }
        let decryptor = self.decryptor(index)?;

        let mut hasher = Hasher::new(self.set.checksum(index)?);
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
        self.set.finish_entry(index)?;
        let hash_key = self.hash_key(index)?;
        if hasher.matches(self.set.checksum(index)?, hash_key.as_ref()) {
            Ok(())
        } else {
            Err(RarError::ChecksumMismatch { entry: index })
        }
    }

    fn first_volume(&self, index: usize) -> usize {
        self.set.records[index]
            .parts
            .first()
            .map_or(0, |p| p.volume as usize)
    }

    /// The cipher for entry `index`.
    fn decryptor(&mut self, index: usize) -> Result<Option<Decryptor>, RarError> {
        match self.set.records[index].crypto.as_deref().copied() {
            None if self.set.entries[index].encrypted => Err(RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Encryption,
            }),
            None => Ok(None),
            Some(crypto) => {
                let password = self
                    .set
                    .password
                    .as_ref()
                    .ok_or(RarError::PasswordRequired)?;
                let keys = &mut self.set.keys;
                if let Some(check) = &crypto.check
                    && keys
                        .check_value(password, &crypto.salt, crypto.kdf_log2, check)
                        .map_err(unsupported)?
                        == Some(false)
                {
                    return Err(RarError::WrongPassword);
                }
                let key = keys
                    .aes_key(password, &crypto.salt, crypto.kdf_log2)
                    .map_err(unsupported)?;
                Ok(Some(Decryptor::new(&key, &crypto.iv)))
            }
        }
    }

    /// The key the stored checksums of entry `index` are converted under, once its last part
    /// is read.
    fn hash_key(&mut self, index: usize) -> Result<Option<[u8; 32]>, RarError> {
        let crypto = self.set.records[index]
            .crypto
            .as_deref()
            .copied()
            .filter(|crypto| crypto.tweaked);
        let (Some(crypto), Some(password)) = (crypto, self.set.password.as_ref()) else {
            return Ok(None);
        };
        self.set
            .keys
            .hash_key(password, &crypto.salt, crypto.kdf_log2)
            .map(Some)
            .map_err(unsupported)
    }

    fn stream_stored(
        &mut self,
        index: usize,
        decryptor: Option<Decryptor>,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        let unpacked_size = self.set.entries[index].unpacked_size;
        let mut packed = PackedReader::new(&mut self.set, index, decryptor);
        copy_stored(&mut packed, unpacked_size, out).map_err(read_failure)
    }

    fn stream_compressed(
        &mut self,
        index: usize,
        decryptor: Option<Decryptor>,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        let entry = &self.set.entries[index];
        let (unpacked_size, solid) = (entry.unpacked_size, entry.solid);
        let (version, dictionary) = match entry.method {
            Method::Compressed {
                version,
                dictionary,
            } => (version, dictionary),
            Method::Stored => (0, 0),
        };
        let first_volume = self.first_volume(index);
        match self.set.format {
            Format::Rar4 => unpack3::check_version(version)?,
            Format::Rar5 if version > MAX_RAR5_VERSION => {
                return Err(RarError::UnsupportedArchive {
                    reason: Unsupported::CompressionVersion(version),
                });
            }
            Format::Rar5 => {}
        }
        let (format, ppmd_limit) = (self.set.format, self.ppmd_limit);
        let unpacker = self
            .unpacker
            .get_or_insert_with(|| Unpacker::new(format, dictionary, version, ppmd_limit));
        let mut packed = PackedReader::new(&mut self.set, index, decryptor);
        let result = unpacker.unpack(&mut packed, unpacked_size, solid, out);
        #[cfg(test)]
        if let Decoder::Rar5(unpack) = &mut unpacker.decoder {
            self.coverage.add(unpack.take_coverage());
        }
        // A decoder reads one byte stream and cannot say which volume of a split entry a bad or
        // missing byte was in. Corrupt data is reported against the volume the entry starts in,
        // and a stream that ends early against the volume where its packed data ran out. A
        // failed read already says where.
        result.map_err(|e| match e {
            RarError::Io(e) => read_failure(RarError::Io(e)),
            RarError::Corrupt { volume: 0, reason } => RarError::Corrupt {
                volume: first_volume,
                reason,
            },
            RarError::Truncated { volume: 0 } => RarError::Truncated {
                volume: self.set.records[index]
                    .parts
                    .last()
                    .map_or(0, |p| p.volume as usize),
            },
            other => other,
        })
    }

    #[cfg(test)]
    fn window_allocated(&self) -> usize {
        match &self.unpacker {
            Some(Unpacker {
                decoder: Decoder::Rar5(unpack),
                ..
            }) => unpack.window_allocated(),
            _ => 0,
        }
    }

    /// Whether entry `index` is a file whose data goes through the dictionary.
    fn feeds_dictionary(&self, index: usize) -> bool {
        #[cfg(test)]
        self.looked_at.set(self.looked_at.get() + 1);
        let entry = &self.set.entries[index];
        entry.kind == EntryKind::File && entry.method != Method::Stored
    }

    fn previous_member(&self, index: usize) -> Option<usize> {
        (0..index).rev().find(|&i| self.feeds_dictionary(i))
    }

    fn next_member(&self, index: usize) -> Option<usize> {
        (index + 1..self.set.entries.len()).find(|&i| self.feeds_dictionary(i))
    }

    /// The first entry of the solid chain that entry `index` belongs to: the one whose data
    /// does not depend on an earlier entry.
    fn chain_head(&self, index: usize) -> usize {
        let mut head = index;
        while self.set.entries[head].solid {
            match self.previous_member(head) {
                Some(previous) => head = previous,
                None => break,
            }
        }
        head
    }

    /// What entry `index` needs of a decoder: its dictionary and its algorithm version.
    fn needs(&self, index: usize) -> (u64, u8) {
        match self.set.entries[index].method {
            Method::Compressed {
                version,
                dictionary,
            } if self.set.format == Format::Rar5 => (dictionary, version.min(MAX_RAR5_VERSION)),
            Method::Compressed { dictionary, .. } => (dictionary, 0),
            Method::Stored => (0, 0),
        }
    }

    /// The largest dictionary and the newest algorithm version of the entries listed so far in
    /// the chain that starts at `head`. One window and one set of tables serves the whole
    /// chain. An archive that has been listed whole gives the chain's real maximum; one that is
    /// being read as it arrives gives what is known, and an entry that turns out to need more
    /// fails ([`prepare_unpacker`](Self::prepare_unpacker)).
    fn chain_parameters(&self, head: usize) -> (u64, u8) {
        let (mut dictionary, mut version) = (0, 0);
        let mut member = Some(head);
        while let Some(index) = member {
            let (d, v) = self.needs(index);
            dictionary = dictionary.max(d);
            version = version.max(v);
            member = self
                .next_member(index)
                .filter(|&next| self.set.entries[next].solid);
        }
        (dictionary, version)
    }

    fn start_chain(&mut self, head: usize) {
        let (dictionary, version) = self.chain_parameters(head);
        self.unpacker = Some(Unpacker::new(
            self.set.format,
            dictionary,
            version,
            self.ppmd_limit,
        ));
        self.decoded = None;
    }

    /// Whether the live unpacker is too small for entry `index`.
    fn outgrown_by(&self, index: usize) -> bool {
        let (dictionary, version) = self.needs(index);
        self.unpacker
            .as_ref()
            .is_some_and(|live| live.dictionary < dictionary || live.version < version)
    }

    /// Brings the unpacker to the state entry `index` starts from. An entry that does not
    /// continue a chain starts a fresh one; a solid entry needs every earlier entry of its
    /// chain decoded, which this does, telling `out` of each piece it discards, unless the
    /// unpacker is already there.
    fn prepare_unpacker(&mut self, index: usize, out: &mut dyn Write) -> Result<(), RarError> {
        let previous = self.previous_member(index);
        if !self.set.entries[index].solid || previous.is_none() {
            self.start_chain(index);
            return Ok(());
        }
        // Extracting in archive order ends here, before the walk back over the chain: a chain can
        // hold a million entries.
        if self.unpacker.is_some() && self.decoded == previous {
            return if self.outgrown_by(index) {
                Err(RarError::ChainOutgrown { entry: index })
            } else {
                Ok(())
            };
        }
        let head = self.chain_head(index);
        let reached = self
            .decoded
            .filter(|&done| done >= head && done < index && self.unpacker.is_some());
        if reached.is_some() && self.outgrown_by(index) {
            return Err(RarError::ChainOutgrown { entry: index });
        }
        let mut next = match reached {
            Some(done) => self.next_member(done),
            None => {
                self.start_chain(head);
                Some(head)
            }
        };
        while let Some(earlier) = next.filter(|&earlier| earlier < index) {
            let decryptor = self.decryptor(earlier)?;
            self.decoded = None;
            self.stream_compressed(earlier, decryptor, &mut Discard(out))?;
            self.decoded = Some(earlier);
            next = self.next_member(earlier);
        }
        Ok(())
    }
}

/// Discards what it is given, and tells the writer it holds of each piece with a write of no
/// bytes, so a writer that refuses writes stops the decode that feeds it.
struct Discard<'a>(&'a mut dyn Write);

impl Write for Discard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(&[])?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn unsupported(reason: Unsupported) -> RarError {
    RarError::UnsupportedArchive { reason }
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

/// Bytes of a stored entry copied at a time: the packed data is read straight into a buffer
/// this large, and a writer that buffers less passes it on whole.
const STORED_CHUNK: usize = 256 * 1024;

/// Copies up to `size` bytes of a stored entry. A short entry is the caller's to detect.
fn copy_stored(packed: &mut impl io::Read, size: u64, out: &mut dyn Write) -> Result<(), RarError> {
    let mut buf = vec![0u8; STORED_CHUNK];
    let mut left = size;
    while left > 0 {
        let want = usize::try_from(left).map_or(STORED_CHUNK, |l| l.min(STORED_CHUNK));
        let n = packed.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        left -= n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::Path;

    use super::*;
    use crate::source::{LabelReader, VolumeSet};
    use crate::unpack5::Coverage;

    /// The volumes of `case`, in volume order, which the fixtures' names give.
    fn case_volumes(case: &str) -> Vec<File> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar")
            .join(case);
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap() != "expected.sha256")
            .collect();
        paths.sort();
        paths.iter().map(|p| File::open(p).unwrap()).collect()
    }

    /// Volumes already in order, as a caller that ordered them by their labels holds them.
    struct InOrder(Vec<File>);

    impl VolumeSource for InOrder {
        type Reader = File;

        fn volume(&mut self, number: u32) -> io::Result<Option<&mut File>> {
            Ok(self.0.get_mut(number as usize))
        }
    }

    fn open_case(case: &str, options: &OpenOptions) -> Archive<VolumeSet<File>> {
        let set = VolumeSet::new(case_volumes(case), options.password.as_deref()).unwrap();
        let mut archive = Archive::open(set, options).unwrap();
        archive.list_all().unwrap();
        archive
    }

    fn coverage_of(case: &str, password: Option<&str>) -> Coverage {
        let options = OpenOptions {
            password: password.map(str::to_owned),
            dictionary_cap: u64::MAX,
        };
        let mut archive = open_case(case, &options);
        for index in 0..archive.entries().len() {
            archive.extract(index, &mut io::sink()).unwrap();
        }
        archive.coverage
    }

    fn extract_all_to_sink(case: &str) -> Archive<VolumeSet<File>> {
        let options = OpenOptions {
            dictionary_cap: u64::MAX,
            ..OpenOptions::default()
        };
        let mut archive = open_case(case, &options);
        for index in 0..archive.entries().len() {
            archive.extract(index, &mut io::sink()).unwrap();
        }
        archive
    }

    /// The PBKDF2 iterations that opening `case`, listing it and extracting every entry runs.
    fn derivation_work(case: &str, password: &str) -> u64 {
        let options = OpenOptions {
            password: Some(password.to_owned()),
            dictionary_cap: u64::MAX,
        };
        let before = crate::crypto::iterations_run();
        let mut archive = open_case(case, &options);
        for index in 0..archive.entries().len() {
            archive.extract(index, &mut io::sink()).unwrap();
        }
        crate::crypto::iterations_run() - before
    }

    /// rar writes one salt for every entry of an archive, at a KDF count of 2^15, and checks
    /// each entry's password, decrypts it and converts its checksums with keys from that salt.
    /// With encrypted headers every volume's headers use it too, and the volumes are read once
    /// to be put in order and again by the archive.
    #[test]
    fn an_encrypted_archive_derives_its_salt_once() {
        let chain = (1 << 15) + 32;
        for case in [
            "rar5-encrypted-data",
            "rar5-encrypted-blake2sp",
            "rar5-encrypted-multivolume",
            "rar5-solid-encrypted",
            "rar5-encrypted-headers",
            "rar5-encrypted-headers-blake2sp",
            "rar5-encrypted-headers-multivolume",
            "rar5-compressed-encrypted-headers",
        ] {
            assert_eq!(derivation_work(case, "secret"), chain, "{case}");
        }
    }

    /// A caller that orders the volumes itself reads their labels through a LabelReader, then
    /// opens the set through it to list it, and again to extract it, as the engine does: all of
    /// them go on with the one set of keys the labels derived.
    #[test]
    fn labels_and_the_archives_opened_through_them_derive_a_salt_once() {
        let chain = (1 << 15) + 32;
        let options = OpenOptions {
            password: Some("secret".to_owned()),
            dictionary_cap: u64::MAX,
        };
        for case in [
            "rar5-encrypted-headers-multivolume",
            "rar5-encrypted-multivolume",
            "rar5-compressed-encrypted-headers",
        ] {
            let before = crate::crypto::iterations_run();
            let mut labels = LabelReader::new(Some("secret"));
            for volume in &mut case_volumes(case) {
                labels.read(volume).unwrap();
            }
            let mut listed = labels.open(InOrder(case_volumes(case)), &options).unwrap();
            listed.list_all().unwrap();
            drop(listed);
            let mut archive = labels.open(InOrder(case_volumes(case)), &options).unwrap();
            archive.list_all().unwrap();
            for index in 0..archive.entries().len() {
                archive.extract(index, &mut io::sink()).unwrap();
            }
            assert_eq!(crate::crypto::iterations_run() - before, chain, "{case}");
        }
    }

    /// A RAR 5 block of `body`, its type byte first: `CRC32 | size | body`.
    fn block(body: &[u8]) -> Vec<u8> {
        let mut sized = vec![body.len() as u8];
        sized.extend_from_slice(body);
        let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
        out.extend(sized);
        out
    }

    /// An archive can list a million entries in a few bytes each, all of one solid chain, so
    /// extracting it in order must not walk back over the chain for every entry.
    #[test]
    fn extracting_a_solid_chain_in_order_looks_at_each_entry_a_few_times() {
        const ENTRIES: usize = 2000;
        let mut bytes = b"Rar!\x1A\x07\x01\x00".to_vec();
        bytes.extend(block(&[1, 0, 0]));
        for index in 0..ENTRIES {
            // Type, flags, file flags, unpacked size, attributes, then the compression field:
            // method 1, and solid after the first entry.
            let solid = if index == 0 { 0 } else { 0x40 };
            let mut file = vec![2, 0, 0, 0, 0, 0x80 | solid, 1, 1, 4];
            file.extend(format!("{index:04}").bytes());
            bytes.extend(block(&file));
        }
        bytes.extend(block(&[5, 0, 0]));
        let set = VolumeSet::new(vec![io::Cursor::new(bytes)], None).unwrap();
        let mut archive = Archive::open(set, &OpenOptions::default()).unwrap();
        archive.list_all().unwrap();
        assert_eq!(archive.entries().len(), ENTRIES);
        assert!(archive.entries()[1..].iter().all(|entry| entry.solid));
        for index in 0..ENTRIES {
            archive.extract(index, &mut io::sink()).unwrap();
        }
        let looked_at = archive.looked_at.get();
        assert!(
            looked_at <= 4 * ENTRIES,
            "{looked_at} looks at {ENTRIES} entries"
        );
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

    /// Every block of an entry but the first is decoded on a helper thread, and the corpus
    /// sends long, filtered, solid, split, encrypted and ring-wrapping entries that way. Their
    /// output is checked against unrar's by the fixture tests, so this is what makes those
    /// tests evidence for the helpers.
    #[test]
    fn the_corpus_decodes_blocks_on_helper_threads() {
        for (case, password) in [
            ("rar5-bench-64m", None),
            ("rar5-filter-delta-audio", None),
            ("rar5-filter-x86", None),
            ("rar5-filter-x86-calls", None),
            ("rar5-solid-mixed", None),
            ("rar5-solid-multivolume", None),
            ("rar5-solid-dict128k", None),
            ("rar5-compressed-multivolume", None),
            ("rar5-compressed-encrypted", Some("secret")),
            ("rar5-crafted-filters", None),
            ("rar5-crafted-tables", None),
        ] {
            let counts = coverage_of(case, password);
            assert!(counts.blocks_on_helpers > 0, "{case}: {counts:?}");
        }
        // One block per entry stays on the calling thread: no threads for small files.
        let tiny = coverage_of("rar5-data-tiny-solid", None);
        assert_eq!(tiny.blocks_on_helpers, 0, "{tiny:?}");
    }
}
