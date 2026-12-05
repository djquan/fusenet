//! `addlocalfile`: a path the caller chose, opened only when it is a regular file under one of
//! the `[downloads] local_roots`.

use std::fs::File;
use std::path::{Path, PathBuf};

/// A path that may not be read. It says nothing of why, and nothing of the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the file may not be read")]
pub struct Refused;

/// A regular file under a root, open for reading.
#[derive(Debug)]
pub struct LocalNzb {
    file: File,
    shown: PathBuf,
}

impl LocalNzb {
    /// The open file and the real path it was found at.
    pub fn into_parts(self) -> (File, PathBuf) {
        (self.file, self.shown)
    }
}

/// Whether `path` is a root or lies below one.
pub fn is_under(_path: &Path, _roots: &[PathBuf]) -> bool {
    false
}

/// Opens `requested` if it is a regular file under one of `roots`.
pub fn open(_roots: &[PathBuf], _requested: &Path) -> Result<LocalNzb, Refused> {
    Err(Refused)
}

/// Whether the open `file` is a regular file whose real path is under one of `roots`, which must
/// be real paths themselves. The file is the caller's again if it is.
pub fn check(_file: File, _roots: &[PathBuf]) -> Result<File, Refused> {
    Err(Refused)
}
