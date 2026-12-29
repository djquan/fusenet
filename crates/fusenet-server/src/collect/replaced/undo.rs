//! Undo puts the retained file back at its free name before the database
//! names it. A crash can leave both videos in the library. The watcher
//! resumes only a recorded request and checks both files again.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use rustix::fs::{
    AtFlags, Mode, RenameFlags, linkat, mkdirat, open, openat, renameat_with, unlinkat,
};
use rustix::io::Errno;

use super::{KEPT_SECS, kept, off_thread};
use crate::collect::Library;
use crate::domain::Timestamp;
use crate::indexers::Clock;
use crate::store::{GaveWay, Owner, Store, StoreError, Upgrade};
use crate::unfollowed::{FOLDER, READ, regular};

/// A rename changes ctime. Check it too except when identifying the same
/// file immediately after a move or resuming an interrupted move.
fn identity(info: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}/{}:{}",
        info.dev(),
        info.ino(),
        info.len(),
        info.mtime(),
        info.mtime_nsec(),
        info.ctime(),
        info.ctime_nsec(),
    )
}

pub(super) fn stamp(path: &Path, size: u64) -> io::Result<String> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(identity(&info))
}

pub(super) fn same_after_move(before: &str, after: &str) -> bool {
    before
        .split_once('/')
        .zip(after.split_once('/'))
        .is_some_and(|(a, b)| a.0 == b.0)
}

pub(super) fn conflict(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::AlreadyExists
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::CrossesDevices
            | io::ErrorKind::Unsupported
    ) || error.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}

/// Hold the parent descriptor through the move. A swapped season folder
/// or retention folder cannot redirect either end through a symlink.
struct Entry<'a> {
    folder: File,
    name: &'a OsStr,
}

impl<'a> Entry<'a> {
    fn below(root: &Path, path: &'a Path) -> io::Result<Self> {
        let invalid = io::ErrorKind::InvalidInput;
        let mut folder = open(root, FOLDER, Mode::empty())?;
        for part in path.parent().ok_or(invalid)?.components() {
            let Component::Normal(name) = part else {
                return Err(invalid.into());
            };
            folder = openat(&folder, name, FOLDER, Mode::empty())?;
        }
        Ok(Self {
            folder: File::from(folder),
            name: path.file_name().ok_or(invalid)?,
        })
    }

    fn info(&self) -> io::Result<Metadata> {
        regular(openat(&self.folder, self.name, READ, Mode::empty())?)?.metadata()
    }

    fn moved_here(&self, before: &str) -> bool {
        self.info()
            .is_ok_and(|info| same_after_move(before, &identity(&info)))
    }

    fn sync_folder(&self) -> io::Result<()> {
        match self.folder.sync_all() {
            Err(error) if crate::collect::files::has_no(&error) => Ok(()),
            other => other,
        }
    }

    fn publish(&self, to: &Entry<'_>) -> io::Result<()> {
        match renameat_with(
            &self.folder,
            self.name,
            &to.folder,
            to.name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {}
            Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
                linkat(
                    &self.folder,
                    self.name,
                    &to.folder,
                    to.name,
                    AtFlags::empty(),
                )?;
                unlinkat(&self.folder, self.name, AtFlags::empty())?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }
}

/// This is a fresh move, never the completion of a copy. A preexisting
/// video in the next retention directory belongs to someone else.
pub(super) fn displace(file: &GaveWay, id: i64, expected: &str) -> io::Result<()> {
    let root = &file.library;
    let (folder, path) = kept(Path::new(""), &file.path, id).ok_or(io::ErrorKind::InvalidInput)?;
    let directory = Entry::below(root, &folder)?;
    match mkdirat(&directory.folder, directory.name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let to = Entry::below(root, &path)?;
    let from = Entry::below(root, &file.path)?;
    if identity(&from.info()?) != expected {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    from.publish(&to)?;
    to.sync_folder()
}

fn put_back(pair: &Upgrade) -> io::Result<bool> {
    let root = &pair.old.library;
    let (_, file) =
        kept(Path::new(""), &pair.old.path, pair.id).ok_or(io::ErrorKind::InvalidInput)?;
    let from = Entry::below(root, &file)?;
    let to = Entry::below(root, &pair.old.path)?;
    let current = Entry::below(root, &pair.current.path)?;
    if identity(&current.info()?) != pair.current_identity {
        return Ok(false);
    }
    if pair.restoring && to.moved_here(&pair.identity) {
        // On a filesystem without no-replace rename a crash can leave both links.
        match from.info() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(info) if info.nlink() > 1 && from.moved_here(&pair.identity) => {
                unlinkat(&from.folder, from.name, AtFlags::empty())?;
            }
            _ => return Ok(false),
        }
    } else {
        if identity(&from.info()?) != pair.identity {
            return Ok(false);
        }
        from.publish(&to)?;
        crash_point!("after_undo_move");
    }
    to.sync_folder()?;
    // A parent may have changed names while the descriptors were open.
    // Commit only the paths still reachable from the library.
    let restored = Entry::below(root, &pair.old.path)?;
    let active = Entry::below(root, &pair.current.path)?;
    Ok(restored.moved_here(&pair.identity) && identity(&active.info()?) == pair.current_identity)
}

pub(crate) async fn undo(
    store: &Store,
    library: Library,
    owner: Owner,
    id: i64,
    clock: Clock,
) -> Result<bool, StoreError> {
    let store = store.clone();
    // A disconnected browser must not release the retirement guard while
    // the filesystem call is still running.
    tokio::spawn(async move {
        let mut said = store.retiring().await;
        let library = library.for_title(&store, owner.title()).await?;
        if !library.is_there(&store).await? {
            return Ok(false);
        }
        let now = clock.now();
        let since = now.secs().saturating_sub(KEPT_SECS);
        let Some(pair) = store
            .begin_undo(owner, id, library.root().to_owned(), since)
            .await?
        else {
            return Ok(false);
        };
        crash_point!("after_undo_claim");
        let Some(displaced) = restore(&store, pair, now).await? else {
            return Ok(false);
        };
        crash_point!("after_undo_commit");
        if let Ok(trouble) = super::retire_locked(&store, now, &mut said, Some(displaced)).await {
            for problem in trouble {
                tracing::warn!("{problem}");
            }
        }
        Ok(true)
    })
    .await
    .map_err(io::Error::other)?
}

pub(super) async fn resume(store: &Store, id: i64, now: Timestamp) -> Result<(), StoreError> {
    match store.pending_undo(id).await? {
        Some(pair) => {
            restore(store, pair, now).await?;
        }
        None => store.cancel_undo(id).await?,
    }
    Ok(())
}

async fn restore(store: &Store, pair: Upgrade, now: Timestamp) -> Result<Option<i64>, StoreError> {
    let copy = pair.clone();
    match off_thread(move || put_back(&copy)).await {
        Ok(true) => {}
        Ok(false) => {
            store.cancel_undo(pair.id).await?;
            return Ok(None);
        }
        Err(error) if conflict(&error) || error.kind() == io::ErrorKind::NotFound => {
            store.cancel_undo(pair.id).await?;
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    }
    let root = pair.old.library.clone();
    let folder = kept(Path::new(""), &pair.old.path, pair.id);
    let restored = store.finish_undo(pair, now).await?;
    if restored.is_some()
        && let Some((folder, _)) = folder
    {
        let _ = off_thread(move || {
            let dir = Entry::below(&root, &folder)?;
            unlinkat(&dir.folder, dir.name, AtFlags::REMOVEDIR).map_err(Into::into)
        })
        .await;
    }
    Ok(restored)
}
