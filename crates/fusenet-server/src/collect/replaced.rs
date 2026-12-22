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
use super::{INCOMING, REPLACED};
use crate::domain::Timestamp;
use crate::store::{GaveWay, Store};

/// How long a file that gave way is kept, in seconds: a week.
pub const KEPT_SECS: i64 = 7 * 86_400;

/// What became of a file that is to leave the library.
#[derive(Debug, PartialEq, Eq)]
enum Left {
    /// It is in `replaced/`, moved now or before.
    Moved,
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
    let mut trouble = Vec::new();
    let Some(files) = store
        .replaced_files()
        .await
        .reached("read the files that gave way")?
    else {
        return Ok(trouble);
    };
    for row in files {
        let over = |since: Timestamp| now.secs() >= since.secs().saturating_add(KEPT_SECS);
        let (id, file) = (row.id, row.file.clone());
        let done = match row.moved {
            None if row.named => Ok(true),
            None => match leaves(store, file, id).await? {
                Ok(Left::Moved) => {
                    crash_point!("after_replaced_move");
                    let moved = store.replaced_file_moved(id, now).await;
                    moved.reached("note that a file gave way")?;
                    Ok(false)
                }
                Ok(Left::NotOurs) => Ok(true),
                Ok(Left::Away) => Ok(over(row.at)),
                Err(error) => Err(("moved", error)),
            },
            Some(moved) if over(moved) => match off_thread(move || remove(&file, id)).await {
                Ok(done) => {
                    crash_point!("after_replaced_removal");
                    Ok(done)
                }
                Err(error) => Err(("removed", error)),
            },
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
                if said.insert(text.clone()) {
                    trouble.push(text);
                }
            }
        }
    }
    Ok(trouble)
}

/// Has the file `file` of the row `id` leave the library.
async fn leaves(store: &Store, file: GaveWay, id: i64) -> Result<io::Result<Left>, Stopped> {
    let had = store.files_had(file.size).await;
    let Some(had) = had.reached("read the files of the library")? else {
        return Ok(Err(io::Error::other("the store could not be read")));
    };
    Ok(off_thread(move || leave(&file, id, &had)).await)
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
fn leave(file: &GaveWay, id: i64, had: &[PathBuf]) -> io::Result<Left> {
    let Some((folder, to)) = kept(&file.library, &file.path, id) else {
        return Ok(Left::NotOurs);
    };
    let from = file.library.join(&file.path);
    let moved = look(&to)? == Seen::File(file.size);
    match look(&from)? {
        Seen::File(size) if size == file.size => {}
        Seen::Nothing if moved => return Ok(Left::Moved),
        Seen::Nothing if !from.parent().is_some_and(Path::is_dir) => return Ok(Left::Away),
        _ if moved => return Ok(Left::Moved),
        _ => return Ok(Left::NotOurs),
    }
    for had in had {
        if one_file(&file.library.join(had), &from)? {
            tracing::warn!(file = %from.display(), had = %had.display(), "a replaced file is the new one by another name, so it stays");
            return Ok(Left::NotOurs);
        }
    }
    fs::create_dir_all(&folder)?;
    match place(&from, &to, file.size) {
        Ok(()) => Ok(Left::Moved),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            tracing::warn!(file = %from.display(), kept = %to.display(), "another file is where a replaced one is kept, so it stays in the library");
            Ok(Left::NotOurs)
        }
        Err(error) => Err(error),
    }
}

/// Removes the file that left the library, if it is as it was moved, and its folder once nothing is
/// in it. What a person put there or changed stays. `false` while the folder of all of them is not
/// there, as when its disk is not mounted, and while a player still has the file open.
fn remove(file: &GaveWay, id: i64) -> io::Result<bool> {
    let Some((folder, kept)) = kept(&file.library, &file.path, id) else {
        return Ok(true);
    };
    if !folder.parent().is_some_and(Path::is_dir) {
        return Ok(false);
    }
    if look(&kept)? == Seen::File(file.size) {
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
