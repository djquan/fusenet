//! File and directory creation with the modes HP21 of `docs/web-server/plan.md` asks for: files
//! 0600, the directories the server owns 0700.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Creates `path` and the missing directories above it, each 0700. A directory that exists is
/// left as it is.
pub(super) fn create_dir_private(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// `options` as they are, with mode 0600 for a file they create.
pub(super) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// A new, empty file at `path`, mode 0600. Fails when the path exists.
pub(super) fn create_new_private(path: &Path) -> io::Result<File> {
    private(OpenOptions::new().write(true).create_new(true)).open(path)
}

/// Where everything the store owns sits under the data directory.
#[derive(Clone, Debug)]
pub(super) struct Layout {
    data_dir: PathBuf,
}

impl Layout {
    pub(super) fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
        }
    }

    pub(super) fn db(&self) -> PathBuf {
        self.data_dir.join("fusenet.db")
    }

    pub(super) fn backups(&self) -> PathBuf {
        self.data_dir.join("backups")
    }
}
