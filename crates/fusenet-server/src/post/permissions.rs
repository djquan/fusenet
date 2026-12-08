//! `[downloads] permissions`, set on a finished job's folder and everything in it (HP4). In
//! Docker the apps that import a job often run as another user, and a download that is 0600 is a
//! file they cannot read.

use std::fs::{self, FileType, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use fusenet_config::FileMode;

use crate::add::local::Named;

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
/// link at any moment. So every entry is opened as a [`Named`] through the folder it is in, judged
/// by it, and changed or listed through it, never again by its path (where [`Named`] is a
/// descriptor; elsewhere it is the path).
///
/// The depth of an unpacked archive is the archive's to choose, so the walk keeps its own list of
/// the folders still to visit, each as its path below `folder`, and holds no folder open while it
/// waits. A folder is opened again when its turn comes, one name at a time from `folder` down,
/// each a folder and none a link, so the walk holds four descriptors however deep the tree:
///
/// ```text
///   folder ──► "a" ──► "b" ──► "c"      reopen a/b/c, each opened through the one before
///                               │
///                               ├─ chmod, then list
///                               ├─ a file:   open through "c", chmod
///                               └─ a folder: wait as a/b/c/<name>
/// ```
///
/// A folder is changed before it is read, so one that nobody could read is opened first.
pub fn apply(folder: &Path, mode: FileMode) -> Refused {
    let mut refused = Refused::default();
    let root = match judged(Named::open(folder)) {
        Ok((kind, root)) if kind.is_dir() => root,
        Ok((kind, file)) => {
            if kind.is_file() {
                set(&file, folder, mode.bits() & 0o666, &mut refused);
            }
            return refused;
        }
        Err(error) => {
            refused.note(folder, &error);
            return refused;
        }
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

/// Changes the open `folder`, then each file in it, and adds each folder in it to `waiting`.
fn visit(
    folder: &Named,
    shown: &Path,
    below: &Path,
    mode: FileMode,
    waiting: &mut Vec<PathBuf>,
    refused: &mut Refused,
) {
    set(folder, shown, mode.bits(), refused);
    let listing = match fs::read_dir(folder.path()) {
        Ok(listing) => listing,
        Err(error) => {
            refused.note(shown, &error);
            return;
        }
    };
    for listed in listing {
        let name = match listed {
            Ok(listed) => listed.file_name(),
            Err(error) => {
                refused.note(shown, &error);
                continue;
            }
        };
        let path = shown.join(&name);
        match judged(folder.child(&name)) {
            Ok((kind, file)) if kind.is_file() => {
                set(&file, &path, mode.bits() & 0o666, refused);
            }
            Ok((kind, _)) if kind.is_dir() => waiting.push(below.join(&name)),
            Ok(_) => {}
            Err(error) => refused.note(&path, &error),
        }
    }
}

/// The folder at `below` under `root`, opened one name at a time, each through the one before and
/// each a folder, so that a link anywhere on the way is not followed.
fn reopen(root: &Named, below: &Path) -> io::Result<Named> {
    let mut at: Option<Named> = None;
    for name in below {
        let (kind, next) = judged(at.as_ref().unwrap_or(root).child(name))?;
        if !kind.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "it is no longer a folder",
            ));
        }
        at = Some(next);
    }
    at.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no folder below"))
}

fn judged(opened: io::Result<Named>) -> io::Result<(FileType, Named)> {
    let named = opened?;
    Ok((named.metadata()?.file_type(), named))
}

fn set(named: &Named, shown: &Path, bits: u32, refused: &mut Refused) {
    if let Err(error) = fs::set_permissions(named.path(), Permissions::from_mode(bits)) {
        refused.note(shown, &error);
    }
}
