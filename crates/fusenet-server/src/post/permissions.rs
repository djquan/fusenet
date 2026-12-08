//! `[downloads] permissions`, set on a finished job's folder and everything in it (HP4). In
//! Docker the apps that import a job often run as another user, and a download that is 0600 is a
//! file they cannot read.

use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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
/// link at any moment. So each entry is opened once as a [`Named`], through the one of the folder
/// it was listed in, judged by it, and changed or listed through it, never again by its path
/// (where [`Named`] is a descriptor; elsewhere it is the path):
///
/// ```text
///   folder fd ──► open "<fd>/name", no link ──► fstat: file? chmod "<fd'>"
///                                                       folder? chmod "<fd'>", list "<fd'>" ──► …
/// ```
///
/// A folder is changed before it is read, so one that nobody could read is opened first. The walk
/// keeps its own list of entries to visit, because the depth of an unpacked archive is the
/// archive's to choose; a folder's descriptor stays open while its entries wait, one per level,
/// as `std`'s `remove_dir_all` holds them.
pub fn apply(folder: &Path, mode: FileMode) -> Refused {
    let mut refused = Refused::default();
    let mut entries = vec![Entry {
        shown: folder.to_owned(),
        listed_in: None,
    }];
    while let Some(entry) = entries.pop() {
        let opened = match &entry.listed_in {
            Some((parent, name)) => parent.child(name),
            None => Named::open(&entry.shown),
        };
        let (kind, file) = match opened.and_then(|named| Ok((named.metadata()?.file_type(), named)))
        {
            Ok(judged) => judged,
            Err(error) => {
                refused.note(&entry.shown, &error);
                continue;
            }
        };
        if kind.is_file() {
            set(&file, &entry.shown, mode.bits() & 0o666, &mut refused);
        } else if kind.is_dir() {
            set(&file, &entry.shown, mode.bits(), &mut refused);
            let folder = Rc::new(file);
            match fs::read_dir(folder.path()) {
                Ok(listing) => {
                    for listed in listing {
                        match listed {
                            Ok(listed) => entries.push(Entry {
                                shown: entry.shown.join(listed.file_name()),
                                listed_in: Some((Rc::clone(&folder), listed.file_name())),
                            }),
                            Err(error) => refused.note(&entry.shown, &error),
                        }
                    }
                }
                Err(error) => refused.note(&entry.shown, &error),
            }
        }
    }
    refused
}

/// An entry the walk has yet to visit: its path, for a refusal, and the open folder it was listed
/// in with its name there. The first has no folder: it is the job's own, opened by its path.
struct Entry {
    shown: PathBuf,
    listed_in: Option<(Rc<Named>, OsString)>,
}

fn set(named: &Named, shown: &Path, bits: u32, refused: &mut Refused) {
    if let Err(error) = fs::set_permissions(named.path(), Permissions::from_mode(bits)) {
        refused.note(shown, &error);
    }
}
