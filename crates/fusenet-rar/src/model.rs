use crate::path::EntryPath;

/// Which RAR generation an archive uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// RAR 1.5 to 4.x, signature `Rar!\x1A\x07\x00`.
    Rar4,
    /// RAR 5.0 and later, signature `Rar!\x1A\x07\x01\x00`.
    Rar5,
}

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory. It has no data.
    Directory,
}

/// How an entry's data is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Method 0: the data is stored as is.
    Stored,
    /// Any other method.
    Compressed {
        /// The compression algorithm version: 0 or 1 for RAR 5.0 (1 is RAR 7.0 and newer), the
        /// "version needed to extract" for RAR 4.x (15, 20, 26, 29, 36).
        version: u8,
        /// Dictionary size in bytes.
        dictionary: u64,
    },
}

/// The checksum of an entry's unpacked data, as stored in the archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    /// The archive stores none.
    None,
    /// CRC-32 (IEEE), as an integer.
    Crc32(u32),
    /// BLAKE2sp, 32 bytes.
    Blake2sp([u8; 32]),
}

/// One file or directory of an archive. An entry that continues across volumes is listed once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The validated, relative path.
    pub path: EntryPath,
    /// File or directory.
    pub kind: EntryKind,
    /// Size of the data after decompression and decryption.
    pub unpacked_size: u64,
    /// How the data is stored.
    pub method: Method,
    /// Whether the entry depends on the dictionary left by the entries before it.
    pub solid: bool,
    /// Whether the data is encrypted.
    pub encrypted: bool,
    /// The checksum of the unpacked data, from the header of the entry's last part, so `None`
    /// until the volume that holds that part has been read. For an entry with key-dependent
    /// checksums this is the stored (converted) value.
    pub checksum: Option<Checksum>,
}
