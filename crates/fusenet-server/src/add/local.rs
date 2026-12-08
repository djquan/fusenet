//! `addlocalfile`: a path the caller chose, opened only when it is a regular file under one of
//! the `[downloads] local_roots` (plan HP12, S-B15).
//!
//! The path is hostile. It is turned into a real path first, so that a link or a `..` is judged
//! by where it ends. Any folder on the way may be swapped for a link after that judgement, so the
//! file is not opened by that path: it is reached from the root it is under, one name at a time,
//! each opened in the folder before it and none through a link.
//!
//! ```text
//!   requested ─► absolute? ─► canonicalize ─► under a root? ─► open the root
//!                                                                  │
//!   regular file? ◄─ open the last name, no link, ◄─ open each folder on the way in the one
//!                    no wait on a FIFO                before it, no link
//! ```
//!
//! Every step that says no says the same [`Refused`], which carries nothing: not the step, not
//! the error of the system, not the path.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

use rustix::fs::Mode;

use crate::unfollowed::{FOLDER, READ, open_regular, regular};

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

/// Whether `path` is a root or lies below one. Only a real path can say it: a `..` below a root
/// might leave it, so no path that has one is under it.
pub fn is_under(path: &Path, roots: &[PathBuf]) -> bool {
    below(path, roots).is_some()
}

/// The first root `path` is under, and the names that lead from it to `path`.
fn below<'a>(path: &'a Path, roots: &'a [PathBuf]) -> Option<(&'a Path, Vec<&'a OsStr>)> {
    roots.iter().find_map(|root| {
        let names = path
            .strip_prefix(root)
            .ok()?
            .components()
            .map(|component| match component {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some((root.as_path(), names))
    })
}

/// The roots that exist, as real paths.
fn real_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter(|root| root.is_absolute())
        .filter_map(|root| root.canonicalize().ok())
        .collect()
}

/// Opens `requested` if it is a regular file under one of `roots`.
pub fn open(roots: &[PathBuf], requested: &Path) -> Result<LocalNzb, Refused> {
    let roots = real_roots(roots);
    if roots.is_empty() || !requested.is_absolute() {
        return Err(Refused);
    }
    let real = requested.canonicalize().map_err(|_| Refused)?;
    let (root, names) = below(&real, &roots).ok_or(Refused)?;
    let file = walk(root, &names).map_err(|_| Refused)?;
    Ok(LocalNzb { file, shown: real })
}

/// Opens the regular file that `names` lead to from `root`, each folder in the one before it,
/// and none of them, nor the file, through a link: what opens is below `root`, whatever is
/// renamed meanwhile.
fn walk(root: &Path, names: &[&OsStr]) -> io::Result<File> {
    let Some((last, folders)) = names.split_last() else {
        return open_regular(root);
    };
    let mut at = rustix::fs::open(root, FOLDER, Mode::empty())?;
    for name in folders {
        at = rustix::fs::openat(&at, *name, FOLDER, Mode::empty())?;
    }
    regular(rustix::fs::openat(&at, *last, READ, Mode::empty())?)
}
