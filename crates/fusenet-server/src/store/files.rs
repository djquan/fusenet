//! File and directory creation with the modes HP21 of `docs/web-server/plan.md` asks for: files
//! 0600, the directories the server owns 0700.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use fusenet::JobId;

/// Creates `path` and the missing directories above it, each 0700. A directory that exists is
/// left as it is.
pub(crate) fn create_dir_private(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Create or secure a directory the store owns. Refuse a link before changing its
/// permissions or cleaning up anything inside it.
pub(crate) fn prepare_private_dir(path: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags, open};
    use std::os::unix::fs::PermissionsExt;

    create_dir_private(path)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory = File::from(open(path, flags, Mode::empty())?);
    directory.set_permissions(fs::Permissions::from_mode(0o700))
}

/// A settings link may point to a regular file. A pipe or device must neither
/// stall a backup nor silently produce an empty configuration.
pub(crate) fn backup_settings(path: &Path) -> io::Result<Vec<u8>> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > fusenet_config::MAX_SETTINGS_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(meta.len().saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

/// Only an absent secrets file is optional. A dangling link means its target
/// could not be backed up, even though reading it also returns NotFound.
pub(crate) fn backup_secrets(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(_) => backup_settings(path).map(Some),
    }
}

/// `options` as they are, with mode 0600 for a file they create.
pub(super) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// Sets `path` to `mode`.
pub(crate) fn restrict(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Sets `path` to `mode` when it exists.
pub(super) fn restrict_existing(path: &Path, mode: u32) -> io::Result<()> {
    match restrict(path, mode) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// An empty file at `path`, mode 0600, unless one is there already.
pub(super) fn touch_private(path: &Path) -> io::Result<()> {
    private(OpenOptions::new().write(true).create(true).truncate(false))
        .open(path)
        .map(drop)
}

/// A new, empty file at `path`, mode 0600. Fails when the path exists.
pub(crate) fn create_new_private(path: &Path) -> io::Result<File> {
    private(OpenOptions::new().write(true).create_new(true)).open(path)
}

/// Flushes the directory entries of `path` to disk: a file created, renamed into or removed from
/// it, or its own creation if `path` is a directory just made.
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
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

    /// The database and the two files SQLite keeps beside it in WAL mode.
    pub(super) fn db_files(&self) -> [PathBuf; 3] {
        ["fusenet.db", "fusenet.db-wal", "fusenet.db-shm"].map(|name| self.data_dir.join(name))
    }

    pub(super) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The published NZB files, one per content.
    pub(super) fn nzb_dir(&self) -> PathBuf {
        self.data_dir.join("nzb")
    }

    /// Where an NZB waits, synced, until the writer publishes it.
    pub(super) fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join("nzb").join("tmp")
    }

    /// Where the NZB of `content` is published.
    pub(super) fn nzb_file(&self, content: &JobId) -> PathBuf {
        self.nzb_dir().join(format!("{content}.nzb"))
    }

    pub(super) fn backups(&self) -> PathBuf {
        self.data_dir.join("backups")
    }
}
