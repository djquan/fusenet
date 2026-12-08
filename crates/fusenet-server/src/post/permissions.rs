//! `[downloads] permissions`, set on a finished job's folder and everything in it (HP4). In
//! Docker the apps that import a job often run as another user, and a download that is 0600 is a
//! file they cannot read.

use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use fusenet_config::FileMode;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, RawMode, Stat};
use rustix::io::Errno;

use crate::unfollowed::{FOLDER, READ, only_owners_replace};

/// What setting the permissions could not do. A refusal does not fail the job: a share that does
/// not take `chmod` is no reason to lose a download, so the count and the first path are for a
/// warning.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refused {
    /// How many files and folders kept their permissions.
    pub count: usize,
    /// The first one, with what the system said.
    pub first: Option<String>,
}

impl Refused {
    fn note(&mut self, path: &Path, error: &io::Error) {
        self.count += 1;
        self.first
            .get_or_insert_with(|| format!("{}: {error}", path.display()));
    }
}

/// Gives `folder` and every folder under it `mode`, and every file in them `mode` without its
/// execute bits (a movie is not a program). A symbolic link is left as it is and never followed,
/// and so is anything that is neither a file nor a folder. Running it again changes nothing.
///
/// The folder may be writable by others while it is walked, and an entry may be swapped for a
/// link at any moment. So every entry is judged with `lstat` through the descriptor of the folder
/// it is in, opened through that descriptor without following a link, judged again by what
/// opened, and changed with `fchmod` on its own descriptor, never by its path.
///
/// The depth of an unpacked archive is the archive's to choose, so the walk keeps its own list of
/// the folders still to visit, each as its path below `folder`, and holds no folder open while it
/// waits. A folder is opened again when its turn comes, one name at a time from `folder` down,
/// each a folder and none a link, so the walk holds a few descriptors however deep the tree:
///
/// ```text
///   folder ──► "a" ──► "b" ──► "c"      reopen a/b/c, each opened in the one before
///                               │
///                               └─ list, and for each name in it:
///                                    a file:   open in "c", fchmod
///                                    a folder: open in "c", fchmod, wait as a/b/c/<name>
/// ```
///
/// A folder is changed when it is found, before it is read, so one that nobody could read is
/// changed first. An entry that cannot be opened at all, such as a folder of mode 000, is changed
/// by its name in its folder, and only when [`only_owners_replace`] says no one but its owner may
/// swap it there; otherwise it keeps its mode, and that is a refusal.
pub fn apply(folder: &Path, mode: FileMode) -> Refused {
    let mut refused = Refused::default();
    let Some(name) = folder.file_name() else {
        refused.note(folder, &io::ErrorKind::InvalidInput.into());
        return refused;
    };
    let parent = folder
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let root = match rustix::fs::open(parent, PARENT, Mode::empty()) {
        Ok(parent) => change(&parent, name, folder, mode, &mut refused),
        Err(error) => {
            refused.note(folder, &error.into());
            return refused;
        }
    };
    let Some(root) = root else {
        return refused;
    };
    let mut waiting = Vec::new();
    visit(
        &root,
        folder,
        Path::new(""),
        mode,
        &mut waiting,
        &mut refused,
    );
    while let Some(below) = waiting.pop() {
        let shown = folder.join(&below);
        match reopen(&root, &below) {
            Ok(inner) => visit(&inner, &shown, &below, mode, &mut waiting, &mut refused),
            Err(error) => refused.note(&shown, &error),
        }
    }
    refused
}

/// How the folder the job's folder is in is opened: the operator's folder, not one the job made.
const PARENT: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// Changes each entry of the open, changed `folder`, and adds each folder in it to `waiting`.
fn visit(
    folder: &OwnedFd,
    shown: &Path,
    below: &Path,
    mode: FileMode,
    waiting: &mut Vec<PathBuf>,
    refused: &mut Refused,
) {
    let listing = match Dir::read_from(folder) {
        Ok(listing) => listing,
        Err(error) => {
            refused.note(shown, &error.into());
            return;
        }
    };
    for listed in listing {
        let listed = match listed {
            Ok(listed) => listed,
            Err(error) => {
                refused.note(shown, &error.into());
                break;
            }
        };
        let name = OsStr::from_bytes(listed.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        if change(folder, name, &shown.join(name), mode, refused).is_some() {
            waiting.push(below.join(name));
        }
    }
}

/// Changes the entry `name` of `folder`: a file gets `mode` without its execute bits, a folder
/// `mode`, and is given back open; anything else, a link included, is left alone.
fn change(
    folder: &OwnedFd,
    name: &OsStr,
    shown: &Path,
    mode: FileMode,
    refused: &mut Refused,
) -> Option<OwnedFd> {
    let found = match rustix::fs::statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(found) => found,
        Err(error) => {
            refused.note(shown, &error.into());
            return None;
        }
    };
    let kind = FileType::from_raw_mode(found.st_mode);
    let (flags, bits) = match kind {
        FileType::Directory => (FOLDER, mode.bits()),
        FileType::RegularFile => (READ, mode.bits() & 0o666),
        _ => return None,
    };
    let opened = match rustix::fs::openat(folder, name, flags, Mode::empty()) {
        Err(Errno::ACCESS) => {
            if let Err(error) = by_name(folder, name, &found, bits) {
                refused.note(shown, &error);
                return None;
            }
            if kind != FileType::Directory {
                return None;
            }
            rustix::fs::openat(folder, name, FOLDER, Mode::empty())
        }
        opened => opened,
    };
    let entry = match opened {
        Ok(entry) => entry,
        Err(Errno::LOOP | Errno::MLINK | Errno::NOTDIR) => return None,
        Err(error) => {
            refused.note(shown, &error.into());
            return None;
        }
    };
    match rustix::fs::fstat(&entry) {
        Ok(opened) if FileType::from_raw_mode(opened.st_mode) == kind => {}
        Ok(_) => return None,
        Err(error) => {
            refused.note(shown, &error.into());
            return None;
        }
    }
    if let Err(error) = rustix::fs::fchmod(&entry, raw(bits)) {
        refused.note(shown, &error.into());
    }
    (kind == FileType::Directory).then_some(entry)
}

/// Changes the entry `name` of `folder`, which `found` describes and which cannot be opened, by
/// its name: only when no one but its owner may swap it in `folder`, so what the name holds now
/// is what was found.
fn by_name(folder: &OwnedFd, name: &OsStr, found: &Stat, bits: u32) -> io::Result<()> {
    if !only_owners_replace(found.st_uid, &rustix::fs::fstat(folder)?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "it cannot be opened, and someone other than its owner may replace it",
        ));
    }
    Ok(rustix::fs::chmodat(
        folder,
        name,
        raw(bits),
        AtFlags::empty(),
    )?)
}

fn raw(bits: u32) -> Mode {
    Mode::from_raw_mode(bits as RawMode)
}

/// The folder at `below` under `root`, opened one name at a time, each in the one before it and
/// each a folder, so that a link anywhere on the way is not followed.
fn reopen(root: &OwnedFd, below: &Path) -> io::Result<OwnedFd> {
    let mut at: Option<OwnedFd> = None;
    for name in below {
        let next = rustix::fs::openat(at.as_ref().unwrap_or(root), name, FOLDER, Mode::empty())?;
        at = Some(next);
    }
    at.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no folder below"))
}
