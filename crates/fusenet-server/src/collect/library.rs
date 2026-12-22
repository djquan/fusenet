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
use crate::download_dirs::held;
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
    /// The settings have no category of the name, so nobody says where the library is.
    unnamed: bool,
}

impl Library {
    /// The folder of the category `name`: its `dir` below `complete_dir`, or its full path. One
    /// that the settings do not have, or have no more, is where the first add makes it, and is not
    /// there: the default category's folder, where a job of such a name goes, is no library.
    pub fn of(snapshot: &Snapshot, name: &str) -> Self {
        let complete = &snapshot.dirs.complete;
        let (found, entry) = category(&snapshot.settings, Some(name));
        let unnamed = found.is_none() && name != found.as_str();
        Self {
            root: if unnamed {
                complete.join(name)
            } else {
                output_dir(complete, entry)
            },
            full_path: !unnamed && entry.is_some_and(|entry| entry.dir.is_absolute()),
            unnamed,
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
    /// a full path has to be a folder that is there. One of a category the settings do not have is
    /// not there. The look is made off the async runtime: a share whose machine does not answer holds
    /// up who asks, and nobody else.
    pub async fn is_there(&self) -> bool {
        if self.unnamed || !self.full_path {
            return !self.unnamed;
        }
        let root = self.root.clone();
        let look = move || {
            held::at(&root);
            root.is_dir()
        };
        tokio::task::spawn_blocking(look).await.unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::download_dirs::held::Hold;
    use crate::store::testing::TempDir;

    /// On the one thread of this test, a look that held it would hold the test too.
    #[tokio::test]
    async fn a_library_on_a_disk_that_does_not_answer_holds_up_nobody_else() {
        let dir = TempDir::new("library-held");
        let library = Library {
            root: dir.path().to_owned(),
            full_path: true,
            unnamed: false,
        };
        let hold = Hold::new(dir.path());
        let looking = tokio::spawn(async move { library.is_there().await });
        let reached = tokio::time::timeout(Duration::from_secs(60), hold.reached());
        reached.await.expect("nobody looked at the folder");
        assert!(!looking.is_finished());
        drop(hold);
        assert!(looking.await.unwrap());
    }
}
