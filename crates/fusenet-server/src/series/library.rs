//! The library: the folder of the series category, where a watched show's episodes are filed.
//!
//! ```text
//!   <library>/                        the series category's folder, as any job's is resolved
//!   ├── .fusenet/<job name>/          where a series grab's job is published, which media
//!   │                                 servers skip for its dot
//!   └── <Show (Year)>/Season NN/      where the import renames each video to
//! ```

use std::path::{Path, PathBuf};

use crate::add::choice::{category, output_dir};
use crate::settings::Snapshot;

/// The folder of the library that a series grab's job is published in.
pub const INCOMING: &str = ".fusenet";

/// Where the episodes of the watched shows go, as the settings are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    root: PathBuf,
    /// The category's folder is a full path, which only the operator writes: it may be a disk
    /// that is not mounted, and fusenet never makes it.
    full_path: bool,
}

impl Library {
    /// The folder of `[series] category`: `complete_dir` below the category's `dir`, or the
    /// category's full path.
    pub fn of(snapshot: &Snapshot) -> Self {
        let settings = &snapshot.settings;
        let (_, entry) = category(settings, Some(&settings.series.category));
        Self {
            root: output_dir(&snapshot.dirs.complete, entry),
            full_path: entry.is_some_and(|entry| entry.dir.is_absolute()),
        }
    }

    /// The folder the shows' folders are in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a series grab's job is published: [`INCOMING`] in the library.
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
