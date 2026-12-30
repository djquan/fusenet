//! Undo puts the retained file back at its free name before the database
//! names it. A crash can leave both videos in the library. The watcher
//! resumes only a recorded request and checks both files again.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{AtFlags, Mode, mkdirat, unlinkat};
use rustix::io::Errno;

use super::{KEPT_SECS, kept, off_thread};
use crate::collect::Library;
pub(super) use crate::collect::files::entry::same_after_move;
use crate::collect::files::entry::{Entry, identity};
use crate::domain::Timestamp;
use crate::indexers::Clock;
use crate::store::{GaveWay, Owner, Store, StoreError, Upgrade};

pub(super) fn stamp(path: &Path, size: u64) -> io::Result<String> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(identity(&info))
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
    let subtitles = match off_thread(move || {
        if !put_back(&copy)? {
            return Ok(None);
        }
        let root = &copy.old.library;
        let restored = copy.subtitles.as_ref().and_then(|set| {
            if !set.belongs_to(&copy.identity) {
                return None;
            }
            let (_, retained) = kept(Path::new(""), &copy.old.path, copy.id)?;
            let stamp = identity(&Entry::below(root, &copy.old.path).ok()?.info().ok()?);
            set.transfer(root, &retained, root, &copy.old.path, &stamp)
        });
        Ok(Some(restored))
    })
    .await
    {
        Ok(Some(subtitles)) => subtitles,
        Ok(None) => {
            store.cancel_undo(pair.id).await?;
            return Ok(None);
        }
        Err(error) if conflict(&error) || error.kind() == io::ErrorKind::NotFound => {
            store.cancel_undo(pair.id).await?;
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let root = pair.old.library.clone();
    let folder = kept(Path::new(""), &pair.old.path, pair.id);
    let restored = store.finish_undo(pair, now, subtitles).await?;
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
