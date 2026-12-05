//! `[downloads] permissions`, set on a finished job's folder and everything in it (HP4). In
//! Docker the apps that import a job often run as another user, and a download that is 0600 is a
//! file they cannot read.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use fusenet_config::FileMode;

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
/// A folder is changed before it is read, so one that nobody could read is opened first. The walk
/// keeps its own list of folders to visit, because the depth of an unpacked archive is the
/// archive's to choose.
pub fn apply(folder: &Path, mode: FileMode) -> Refused {
    let mut refused = Refused::default();
    let mut folders: Vec<PathBuf> = vec![folder.to_owned()];
    while let Some(path) = folders.pop() {
        let kind = match fs::symlink_metadata(&path) {
            Ok(meta) => meta.file_type(),
            Err(error) => {
                refused.note(&path, &error);
                continue;
            }
        };
        if kind.is_file() {
            set(&path, mode.bits() & 0o666, &mut refused);
        } else if kind.is_dir() {
            set(&path, mode.bits(), &mut refused);
            match fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => folders.push(entry.path()),
                            Err(error) => refused.note(&path, &error),
                        }
                    }
                }
                Err(error) => refused.note(&path, &error),
            }
        }
    }
    refused
}

fn set(path: &Path, bits: u32, refused: &mut Refused) {
    if let Err(error) = fs::set_permissions(path, Permissions::from_mode(bits)) {
        refused.note(path, &error);
    }
}
