//! A library: the folder of the category that watched shows, or watched movies, are filed in.
//!
//! ```text
//!   <library>/                        the category's folder, as any job's is resolved
//!   ├── .fusenet/<job name>/          where a job of the library is published, which media
//!   │                                 servers skip for its dot
//!   ├── .fusenet/replaced/<n>/        where a file that gave way to a better one is kept a week
//!   ├── <Show (Year)>/Season NN/      where the import of a show renames each video to
//!   └── <Title (Year)>/               the same of a movie
//! ```

use std::path::{Path, PathBuf};

use crate::add::choice::{category, output_dir};
use crate::settings::Snapshot;

/// The folder of a library that a job grabbed for it is published in.
pub const INCOMING: &str = ".fusenet";

/// The folder in [`INCOMING`] where the files that gave way to another are kept, each in a folder of
/// its own.
pub const REPLACED: &str = "replaced";

/// Where what a watcher collects goes, as the settings are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    root: PathBuf,
    /// The category's folder is a full path, which only the operator writes: it may be a disk
    /// that is not mounted, and fusenet never makes it.
    full_path: bool,
}

impl Library {
    /// The folder of the category `name`: its `dir` below `complete_dir`, or its full path.
    pub fn of(snapshot: &Snapshot, name: &str) -> Self {
        let (_, entry) = category(&snapshot.settings, Some(name));
        Self {
            root: output_dir(&snapshot.dirs.complete, entry),
            full_path: entry.is_some_and(|entry| entry.dir.is_absolute()),
        }
    }

    /// The folder the folders of the shows or the movies are in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a job grabbed for the library is published: [`INCOMING`] in the library.
    pub fn incoming(&self) -> PathBuf {
        self.root.join(INCOMING)
    }

    /// Whether a release may be grabbed into the library. A job's publish makes the folders it
    /// goes in, so a library on a disk that is not mounted would be made on the disk below it:
    /// a full path has to be a folder that is there.
    pub fn is_there(&self) -> bool {
        !self.full_path || self.root.is_dir()
    }
}
