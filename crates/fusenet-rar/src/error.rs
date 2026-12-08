use std::io;

/// Why a RAR archive could not be opened or extracted.
///
/// Callers match on the variant; none of the messages are meant to be parsed.
#[derive(Debug, thiserror::Error)]
pub enum RarError {
    /// The input does not start with a RAR 4.x or RAR 5.0 signature.
    #[error("not a RAR archive")]
    NotRar,
    /// The volume ends inside a header or inside a data area, or, for a volume of a
    /// multi-volume set, before the end header that says whether another volume follows.
    #[error("volume {volume} is truncated")]
    Truncated {
        /// The volume's number, where the first volume is 0. For a failure found by
        /// [`VolumeSet::new`](crate::VolumeSet::new), the index of the reader in its `volumes`.
        volume: usize,
    },
    /// The volume holds structurally invalid data.
    #[error("volume {volume} is corrupt: {reason}")]
    Corrupt {
        /// The volume's number, where the first volume is 0. For a failure found by
        /// [`VolumeSet::new`](crate::VolumeSet::new), the index of the reader in its `volumes`.
        volume: usize,
        /// What was wrong.
        reason: CorruptReason,
    },
    /// A volume of the set was not supplied: the source has none, or the headers number the
    /// volumes with a gap. `index` is the volume number from the headers, so the first volume
    /// is 0.
    #[error("volume {index} is missing")]
    MissingVolume {
        /// Volume number from the archive headers.
        index: u32,
    },
    /// The archive is encrypted and no password was supplied.
    #[error("a password is required")]
    PasswordRequired,
    /// The supplied password failed the archive's password check.
    #[error("wrong password")]
    WrongPassword,
    /// The archive uses a feature this crate does not implement.
    #[error("unsupported archive: {reason}")]
    UnsupportedArchive {
        /// The missing feature.
        reason: Unsupported,
    },
    /// An entry name is absolute, escapes its directory, or is otherwise unsafe to extract.
    #[error("unsafe entry name {name:?}")]
    PathTraversal {
        /// The offending name, as stored in the archive after `\` was turned into `/`.
        name: String,
    },
    /// The extracted bytes do not match the checksum stored in the archive. The bytes already
    /// written to the output must be discarded.
    #[error("checksum mismatch in entry {entry}")]
    ChecksumMismatch {
        /// Index into [`Archive::entries`](crate::Archive::entries).
        entry: usize,
    },
    /// [`Archive::extract`](crate::Archive::extract) was called with an index past the last
    /// entry.
    #[error("no entry {index}")]
    NoSuchEntry {
        /// The index that was asked for.
        index: usize,
    },
    /// A solid entry needs a larger dictionary or a newer algorithm than the entries listed
    /// before it, which its chain was started with, so decoding it would decode the chain again
    /// from its first entry. An archive listed whole
    /// ([`Archive::list_all`](crate::Archive::list_all)) before it is extracted never fails so.
    #[error("entry {entry} needs a larger window than its solid chain was started with")]
    ChainOutgrown {
        /// Index into [`Archive::entries`](crate::Archive::entries).
        entry: usize,
    },
    /// Reading a volume or writing the output failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A structural defect in a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CorruptReason {
    /// A header's CRC does not match its bytes.
    #[error("header checksum mismatch")]
    HeaderCrc,
    /// A variable-length integer is longer than 10 bytes or does not fit in 64 bits.
    #[error("variable-length integer overflow")]
    VintOverflow,
    /// A header declares a size above what the format allows.
    #[error("header too large")]
    HeaderTooLarge,
    /// A header is shorter than the fields it must contain.
    #[error("header too short")]
    HeaderTooShort,
    /// A field holds a value outside its legal range, or two sizes overflow when added.
    #[error("field out of range")]
    FieldOutOfRange,
    /// A file name is longer than the supported maximum.
    #[error("file name too long")]
    NameTooLong,
    /// A file name cannot be decoded.
    #[error("invalid file name encoding")]
    InvalidName,
    /// The volume has no main archive header where one is required.
    #[error("missing main archive header")]
    MissingMainHeader,
    /// A block that may only appear once, or only at the start, appears elsewhere.
    #[error("unexpected block")]
    UnexpectedBlock,
    /// Two volumes carry the same volume number.
    #[error("duplicate volume number")]
    DuplicateVolume,
    /// The volumes of one set are not all RAR 4.x or all RAR 5.0.
    #[error("volumes mix RAR 4 and RAR 5")]
    MixedFormats,
    /// A file part does not continue the entry that the previous volume left open, or an open
    /// entry is not continued.
    #[error("file parts do not line up across volumes")]
    BadSplit,
    /// The packed and unpacked sizes of a stored entry disagree.
    #[error("packed and unpacked sizes disagree")]
    SizeMismatch,
    /// A compressed block header is malformed or fails its checksum byte.
    #[error("invalid compressed block header")]
    BlockHeader,
    /// The compressed data ends inside a block, or a code runs past the end of its block.
    #[error("compressed data ends inside a block")]
    BlockTruncated,
    /// A block that has no Huffman tables follows no block that did.
    #[error("compressed block without Huffman tables")]
    MissingTables,
    /// A Huffman table describes an over-subscribed code, or its definition is malformed.
    #[error("invalid Huffman table")]
    HuffmanTable,
    /// A bit pattern that no code of the current Huffman table starts with.
    #[error("invalid Huffman code")]
    HuffmanCode,
    /// A match points before the start of the data or beyond the dictionary.
    #[error("back-reference outside the dictionary")]
    BackReference,
    /// A filter declaration is invalid: unknown type, bad range, or too many pending.
    #[error("invalid filter")]
    BadFilter,
    /// Decoded data would exceed the declared unpacked size.
    #[error("decoded data exceeds the declared size")]
    OutputOverrun,
    /// The compressed data ends before the declared unpacked size is reached.
    #[error("decoded data ends before the declared size")]
    OutputShort,
    /// A RAR 4 block declares Huffman code lengths that cannot form a prefix code.
    #[error("invalid Huffman table in RAR 4 data")]
    Rar4HuffmanTable,
    /// A RAR 4 bit stream holds a bit pattern that no code of the current table uses.
    #[error("invalid code in RAR 4 data")]
    Rar4PrefixCode,
    /// A RAR 4 match reaches back before the start of the window.
    #[error("match distance outside the window in RAR 4 data")]
    Rar4Distance,
    /// A RAR 4 filter definition or block is malformed.
    #[error("invalid filter in RAR 4 data")]
    Rar4Filter,
    /// A RAR 4 PPMd block has invalid parameters, or its model decoded an impossible symbol.
    #[error("invalid PPMd data in RAR 4 data")]
    Rar4Ppmd,
    /// RAR 4 compressed data marks its end before the declared unpacked size is reached.
    #[error("RAR 4 data ends before the declared size")]
    Rar4EarlyEnd,
    /// A solid RAR 4 entry follows one whose decoding failed, so the shared state is gone.
    #[error("solid RAR 4 entry after a failed entry")]
    Rar4SolidState,
    /// An encrypted data area is not a whole number of AES blocks.
    #[error("encrypted data is not block aligned")]
    EncryptedBlockSize,
    /// An encryption record is malformed.
    #[error("malformed encryption record")]
    BadEncryptionRecord,
}

/// A RAR feature that this crate does not implement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unsupported {
    /// A compressed entry uses a compression algorithm version newer than this crate knows.
    #[error("compression algorithm version {0}")]
    CompressionVersion(u8),
    /// A compressed entry declares a dictionary larger than
    /// [`OpenOptions::dictionary_cap`](crate::OpenOptions::dictionary_cap).
    #[error("dictionary larger than the configured cap")]
    DictionaryTooLarge,
    /// RAR 4.x encryption (headers or data).
    #[error("RAR 4 encryption")]
    Rar4Encryption,
    /// A RAR 4 filter program other than the delta, E8, E8E9, RGB and audio filters, which
    /// would need the general RarVM interpreter.
    #[error("unknown RAR 4 filter program")]
    Rar4Filter,
    /// RAR 1.5 or 2.0 compression (unpack versions 15, 20 and 26), including the 2.0 audio
    /// mode.
    #[error("RAR 1.5 or 2.0 compression method")]
    LegacyMethod,
    /// A RAR 4 entry whose unpack version is newer than any this crate knows.
    #[error("RAR 4 unpack version {0}")]
    Rar4Version(u8),
    /// A symbolic link, junction, or other link to a path.
    #[error("symbolic link")]
    Symlink,
    /// A hard link.
    #[error("hard link")]
    Hardlink,
    /// A file copy record.
    #[error("file copy record")]
    FileCopy,
    /// A file-system redirection of a kind this crate does not know.
    #[error("unknown redirection type {0}")]
    UnknownRedirection(u64),
    /// A RAR5 encryption version other than 0 (AES-256).
    #[error("encryption version {0}")]
    EncryptionVersion(u64),
    /// A PBKDF2 iteration count above the supported maximum.
    #[error("key derivation count 2^{0}")]
    KdfCount(u8),
    /// The encryption records of a set ask for more key derivation than one set may run:
    /// 2^26 PBKDF2 iterations, which is 2045 salts at RAR's KDF count of 2^15, or three at the
    /// largest count, 2^24. rar writes one salt per archive.
    #[error("more key derivation than the limit of 2^26 PBKDF2 iterations")]
    KdfBudget,
    /// A RAR5 file hash of a type other than BLAKE2sp.
    #[error("hash type {0}")]
    HashType(u64),
    /// The unpacked size is marked unknown, which only stdin-created archives do.
    #[error("unknown unpacked size")]
    UnknownSize,
    /// A multi-volume RAR 4 volume that records no volume number.
    #[error("RAR 4 volume without a volume number")]
    Rar4VolumeNumberMissing,
    /// The archive has more than 2^20 entries, far more than any post holds. Listing keeps
    /// every entry in memory, so it stops there.
    #[error("more than 1048576 entries")]
    TooManyEntries,
}
