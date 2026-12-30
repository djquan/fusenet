//! The files that gave way to another (the Upgrades and Replace section of
//! `docs/features/plan.md`), of episodes and movies alike.
//!
//! ```text
//!   an import: the new file is whole in the library ──► one commit: the episode has it, and
//!                                                       a row says the old one gave way
//!   retire:    <library>/<path> ──► <library>/.fusenet/replaced/<row>/<name> ──► a week ──► removed
//! ```
//!
//! What holds at every instant, a crash included: the new file or the old one is whole in the
//! library or in `replaced/`, and nothing is moved or removed but a regular file that has the path
//! and the size fusenet recorded. Each part finds what an earlier run of it did and goes on from
//! there. A file that is not as it was recorded is a person's now: it stays, and its row goes. So does
//! one that is, by another name, the file an episode or a movie has.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::files::{Seen, look, one_file, place};
use super::step::{Reach, Stopped};
use super::subtitles::Set;
use super::{INCOMING, REPLACED};
use crate::domain::{Said, Timestamp};
use crate::store::{GaveWay, ReplacedFile, Stamps, Store};

mod undo;
pub(crate) use undo::undo;

/// How long a file that gave way is kept, in seconds: a week.
pub const KEPT_SECS: i64 = 7 * 86_400;

/// Read both identities on the import thread before the store changes the owner.
pub(crate) fn identify(old: &mut GaveWay, new: &Path, size: u64) {
    if let (Ok(previous), Ok(current)) = (
        undo::stamp(&old.library.join(&old.path), old.size),
        undo::stamp(&old.library.join(new), size),
    ) {
        old.stamps = Some(Stamps {
            old: previous,
            current,
        });
    }
}

/// What became of a file that is to leave the library.
#[derive(Debug, PartialEq, Eq)]
enum Left {
    /// It is in `replaced/`, moved now or before.
    Moved(String, Option<Set>),
    /// It is not there, or not as it was recorded.
    NotOurs,
    /// The folder it was in is not there, as when its disk is not mounted.
    Away,
}

/// Moves each file that gave way out of the library, and removes those that left it a week before
/// `now` or more. Says what could not be done, each once, which the next call tries again. Two calls
/// take turns. A clock that went back keeps a file longer.
pub async fn retire(store: &Store, now: Timestamp) -> Result<Vec<String>, Stopped> {
    let mut said = store.retiring().await;
    retire_locked(store, now, &mut said, None).await
}

async fn retire_locked(
    store: &Store,
    now: Timestamp,
    said: &mut Said,
    only: Option<i64>,
) -> Result<Vec<String>, Stopped> {
    let mut trouble = Vec::new();
    let Some(files) = store
        .replaced_files()
        .await
        .reached("read the files that gave way")?
    else {
        return Ok(trouble);
    };
    for row in files
        .into_iter()
        .filter(|row| only.is_none_or(|id| id == row.id))
    {
        let over = |since: Timestamp| now.secs() >= since.secs().saturating_add(KEPT_SECS);
        let (id, file) = (row.id, row.file.clone());
        if row.restoring {
            undo::resume(store, id, now)
                .await
                .reached("finish an interrupted undo")?;
            continue;
        }
        let done = match row.moved {
            None if row.named => Ok(true),
            None => match leaves(store, row.clone()).await? {
                Ok(Left::Moved(identity, subtitles)) => {
                    crash_point!("after_replaced_move");
                    let moved = store
                        .replaced_file_moved(id, now, identity, subtitles)
                        .await;
                    moved.reached("note that a file gave way")?;
                    Ok(false)
                }
                Ok(Left::NotOurs) => Ok(true),
                Ok(Left::Away) => Ok(over(row.at)),
                Err(error) => Err(("moved", error)),
            },
            Some(moved) if over(moved) => {
                match off_thread(move || {
                    remove(&file, id, row.identity.as_deref(), row.subtitles.as_ref())
                })
                .await
                {
                    Ok(done) => {
                        crash_point!("after_replaced_removal");
                        Ok(done)
                    }
                    Err(error) => Err(("removed", error)),
                }
            }
            Some(_) => Ok(false),
        };
        match done {
            Ok(true) => {
                let forgotten = store.forget_replaced_file(id).await;
                forgotten.reached("forget a file that gave way")?;
            }
            Ok(false) => {}
            Err((what, error)) => {
                let text = format!(
                    "The replaced file {} could not be {what}: {error}",
                    row.file.path.display()
                );
                if said.is_news(&text, now) {
                    trouble.push(text);
                }
            }
        }
    }
    Ok(trouble)
}

/// Has the file `file` of the row `id` leave the library.
async fn leaves(store: &Store, row: ReplacedFile) -> Result<io::Result<Left>, Stopped> {
    let had = store.files_had(row.file.size).await;
    let Some(had) = had.reached("read the files of the library")? else {
        return Ok(Err(io::Error::other("the store could not be read")));
    };
    Ok(off_thread(move || leave(&row, &had)).await)
}

/// Runs file work off the async runtime.
async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

/// The folder of the row `id`, and where in it the file `path` is kept. `None` for a path that is
/// not one below the library, which no import records.
fn kept(library: &Path, path: &Path, id: i64) -> Option<(PathBuf, PathBuf)> {
    let below = path
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    let name: &OsStr = path.file_name().filter(|_| below)?;
    let folder = library.join(INCOMING).join(REPLACED).join(id.to_string());
    let file = folder.join(name);
    Some((folder, file))
}

/// Moves the file out of the library, if it is as it was recorded and none of those that are `had`.
fn leave(row: &ReplacedFile, had: &[PathBuf]) -> io::Result<Left> {
    let file = &row.file;
    let Some((folder, to)) = kept(&file.library, &file.path, row.id) else {
        return Ok(Left::NotOurs);
    };
    let from = file.library.join(&file.path);
    let moved_with_subtitles = |identity: String| {
        let subtitles = row.subtitles.as_ref().and_then(|set| {
            if !set.belongs_to(row.identity.as_deref()?) {
                return None;
            }
            let path = to.strip_prefix(&file.library).ok()?;
            set.transfer(&file.library, &file.path, &file.library, path, &identity)
        });
        Left::Moved(identity, subtitles)
    };
    let recorded = || {
        let identity = undo::stamp(&to, file.size)?;
        if let Some(expected) = &row.identity
            && !undo::same_after_move(expected, &identity)
        {
            return Ok(Left::NotOurs);
        }
        Ok(moved_with_subtitles(identity))
    };
    let moved = look(&to)? == Seen::File(file.size);
    match look(&from)? {
        Seen::File(size) if size == file.size => {}
        Seen::Nothing if moved => return recorded(),
        Seen::Nothing if !from.parent().is_some_and(Path::is_dir) => return Ok(Left::Away),
        _ if moved => return recorded(),
        _ => return Ok(Left::NotOurs),
    }
    if let Some(expected) = &row.identity
        && &undo::stamp(if moved { &to } else { &from }, file.size)? != expected
    {
        return Ok(Left::NotOurs);
    }
    for had in had {
        if one_file(&file.library.join(had), &from)? {
            tracing::warn!(file = %from.display(), had = %had.display(), "a replaced file is the new one by another name, so it stays");
            return Ok(Left::NotOurs);
        }
    }
    let result = if row.after_undo {
        let Some(expected) = &row.identity else {
            return Ok(Left::NotOurs);
        };
        undo::displace(file, row.id, expected)
    } else {
        fs::create_dir_all(&folder)?;
        place(&from, &to, file.size)
    };
    match result {
        Ok(()) if row.after_undo => recorded(),
        // A regular import may have copied across filesystems.
        Ok(()) => Ok(moved_with_subtitles(undo::stamp(&to, file.size)?)),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                || (row.after_undo && undo::conflict(&error)) =>
        {
            tracing::warn!(file = %from.display(), kept = %to.display(), "another file is where a replaced one is kept, so it stays in the library");
            Ok(Left::NotOurs)
        }
        Err(error) => Err(error),
    }
}

/// Removes the file that left the library, if it is as it was moved, and its folder once nothing is
/// in it. What a person put there or changed stays. `false` while the folder of all of them is not
/// there, as when its disk is not mounted, and while a player still has the file open.
fn remove(
    file: &GaveWay,
    id: i64,
    identity: Option<&str>,
    subtitles: Option<&Set>,
) -> io::Result<bool> {
    let Some((folder, kept)) = kept(&file.library, &file.path, id) else {
        return Ok(true);
    };
    if !folder.parent().is_some_and(Path::is_dir) {
        return Ok(false);
    }
    if look(&kept)? == Seen::File(file.size)
        && (identity.is_none() || identity == Some(&undo::stamp(&kept, file.size)?))
    {
        if let Some(subtitles) = subtitles
            && identity.is_some_and(|stamp| subtitles.belongs_to(stamp))
            && let Ok(relative) = kept.strip_prefix(&file.library)
        {
            subtitles.expire(&file.library, relative)?;
        }
        fs::remove_file(&kept)?;
    }
    match fs::remove_dir(&folder) {
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(!is_held(&folder)?),
        Err(error)
            if ![io::ErrorKind::NotFound, io::ErrorKind::NotADirectory].contains(&error.kind()) =>
        {
            Err(error)
        }
        _ => Ok(true),
    }
}

/// Whether `folder` has a file that was removed while it was open. A FUSE filesystem, as Unraid's user
/// shares, keeps it under such a name until it is closed.
fn is_held(folder: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(folder)? {
        if entry?
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".fuse_hidden")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
