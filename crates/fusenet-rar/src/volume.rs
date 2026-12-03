//! What the per-format header parsers hand to the archive.

use std::io::{self, Read, Seek, SeekFrom};

use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::{Checksum, EntryKind, Method};
use crate::path::EntryPath;

/// A failure inside one volume, before it is tagged with the volume's index.
#[derive(Debug)]
pub(crate) enum Fail {
    NotRar,
    Corrupt(CorruptReason),
    Truncated,
    Unsupported(Unsupported),
    PasswordRequired,
    WrongPassword,
    PathTraversal(String),
    Io(io::Error),
}

impl Fail {
    pub(crate) fn at(self, volume: usize) -> RarError {
        match self {
            Self::NotRar => RarError::NotRar,
            Self::Corrupt(reason) => RarError::Corrupt { volume, reason },
            Self::Truncated => RarError::Truncated { volume },
            Self::Unsupported(reason) => RarError::UnsupportedArchive { reason },
            Self::PasswordRequired => RarError::PasswordRequired,
            Self::WrongPassword => RarError::WrongPassword,
            Self::PathTraversal(name) => RarError::PathTraversal { name },
            Self::Io(e) => RarError::Io(e),
        }
    }
}

impl From<CorruptReason> for Fail {
    fn from(reason: CorruptReason) -> Self {
        Self::Corrupt(reason)
    }
}

impl From<Unsupported> for Fail {
    fn from(reason: Unsupported) -> Self {
        Self::Unsupported(reason)
    }
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            Self::Truncated
        } else {
            Self::Io(e)
        }
    }
}

/// Everything RAR 5.0 records about how a file's data is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileCrypto {
    pub(crate) kdf_log2: u8,
    pub(crate) salt: [u8; 16],
    pub(crate) iv: [u8; 16],
    pub(crate) check: Option<[u8; 12]>,
    /// The stored checksums are HMAC-converted under the password-derived checksum key.
    pub(crate) tweaked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encryption {
    None,
    Rar5(FileCrypto),
    /// RAR 4.x encryption, which is recognised but not implemented.
    Rar4,
}

/// One file header with the data area that follows it.
#[derive(Debug, Clone)]
pub(crate) struct RawFile {
    pub(crate) path: EntryPath,
    pub(crate) kind: EntryKind,
    pub(crate) unpacked_size: u64,
    pub(crate) method: Method,
    pub(crate) solid: bool,
    pub(crate) checksum: Checksum,
    pub(crate) encryption: Encryption,
    pub(crate) data_offset: u64,
    pub(crate) packed_size: u64,
    pub(crate) split_before: bool,
    pub(crate) split_after: bool,
}

/// What the next header of a volume says.
pub(crate) enum Header {
    /// The volume's number, which RAR 5 says in the main header, before the files.
    Number(u32),
    File(RawFile),
    /// The volume ends here.
    End {
        /// The volume number from the headers. `None` when the format can omit it and this
        /// volume did.
        number: Option<u32>,
        /// The end-of-archive header says another volume follows.
        has_next: bool,
    },
}

/// Reads `buf.len()` bytes at `pos`, failing with [`Fail::Truncated`] when the volume is too
/// short. `len` is the volume's length, so a hostile size field is rejected before anything is
/// allocated for it.
pub(crate) fn read_exact_at<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    pos: u64,
    buf: &mut [u8],
) -> Result<(), Fail> {
    let end = pos.checked_add(buf.len() as u64).ok_or(Fail::Truncated)?;
    if end > len {
        return Err(Fail::Truncated);
    }
    reader.seek(SeekFrom::Start(pos))?;
    reader.read_exact(buf)?;
    Ok(())
}

/// Like [`read_exact_at`], into a fresh vector.
pub(crate) fn read_vec_at<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    pos: u64,
    n: usize,
) -> Result<Vec<u8>, Fail> {
    let end = pos.checked_add(n as u64).ok_or(Fail::Truncated)?;
    if end > len {
        return Err(Fail::Truncated);
    }
    let mut buf = vec![0u8; n];
    read_exact_at(reader, len, pos, &mut buf)?;
    Ok(buf)
}

/// Decodes a stored name. Valid UTF-8 is taken as is; anything else is read as Latin-1, which
/// keeps every byte and never fails.
pub(crate) fn lossless_name(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Checks a decoded name and builds the entry path, or reports it as a traversal.
pub(crate) fn entry_path(name: &str) -> Result<EntryPath, Fail> {
    EntryPath::new(name).ok_or_else(|| Fail::PathTraversal(name.replace('\\', "/")))
}
