//! What becomes of the file an episode or a movie has when a release of it is imported, and the name
//! the new one gets beside it (the Upgrades and Replace section of `docs/features/plan.md`).
//!
//! The import touches no file that is in the library. It judges the file as it is on the disk, puts
//! the new one at a name no file has, and says which one gives way. [`super::replaced`] moves that
//! one once the store names the new one.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::upgrade::{Held, Picture, Wish};

use super::files::{Seen, Video, look, place};
use super::step::{Reach, Stopped};
use crate::domain::Timestamp;
use crate::store::{GaveWay, Store};

/// How many names are tried for a file that replaces another.
const NAMES_TRIED: u32 = 50;

/// The file an episode or a movie has when a job of it is imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Has {
    /// Where it is, below the library.
    pub path: PathBuf,
    /// Its size as it was recorded.
    pub size: u64,
    /// Whether the job's release replaces it.
    pub beaten: bool,
    /// Whether a person asked for another in its place.
    pub replace: bool,
}

impl Has {
    /// The file at `path` of `size` bytes, which `held` tells of, beside the release `offer` that
    /// was grabbed at `grabbed` by `wish`. Whether the release beats it is judged as of the grab: a
    /// window that closed while the release was fetched does not waste it.
    pub fn beside(
        path: PathBuf,
        size: u64,
        held: &Held,
        wish: Wish,
        offer: Picture,
        grabbed: Timestamp,
    ) -> Self {
        Self {
            path,
            size,
            beaten: wish.beats(offer, held, grabbed.secs()),
            replace: held.replace,
        }
    }
}

/// What becomes of the file, as it is on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stand {
    /// There is none, or none where it was: the new one is filed.
    Open,
    /// The new one is filed, and this one gives way.
    GivesWay(GaveWay),
    /// It stays, and the new one is not filed.
    Keeps,
    /// What a person put in its place stays: a file of this size, or no file.
    Changed(Option<u64>),
}

impl Stand {
    /// What becomes of `has` in `library`.
    pub fn of(has: Option<&Has>, library: &Path) -> io::Result<Self> {
        let Some(has) = has else {
            return Ok(Self::Open);
        };
        Ok(match look(&library.join(&has.path))? {
            Seen::Nothing => Self::Open,
            Seen::File(size) if size != has.size => Self::Changed(Some(size)),
            Seen::File(size) if has.beaten => Self::GivesWay(GaveWay {
                library: library.to_owned(),
                path: has.path.clone(),
                size,
            }),
            Seen::File(_) => Self::Keeps,
            // A link was there when the person asked, and it stays beside the new file.
            Seen::NoFile if has.replace => Self::Open,
            Seen::NoFile => Self::Changed(None),
        })
    }
}

/// The files below `library` that gave way and have not left yet: no new one is put at their names,
/// nor is one of them taken for it.
pub async fn leaving(store: &Store, library: &Path) -> Result<Option<BTreeSet<PathBuf>>, Stopped> {
    let files = store.replaced_files().await;
    Ok(files.reached("read the files that gave way")?.map(|files| {
        files
            .into_iter()
            .filter(|old| old.moved.is_none() && old.file.library == library)
            .map(|old| old.file.path)
            .collect()
    }))
}

/// What the name of the `copy`th file of one name has before its quality: nothing for the first,
/// ` (2)` for the second.
pub fn copy_mark(copy: u32) -> String {
    if copy > 1 {
        format!(" ({copy})")
    } else {
        String::new()
    }
}

/// `name` without the [`copy_mark`] at its end, if it has one.
pub fn without_mark(name: &str) -> &str {
    name.strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" ("))
        .filter(|(_, copy)| {
            let copy = copy.parse::<u32>();
            copy.is_ok_and(|copy| (2..=NAMES_TRIED).contains(&copy))
        })
        .map_or(name, |(name, _)| name)
}

/// Puts `video` in `library` at the first name `name` gives, by its number from 1, that is not one
/// of `taken` and that no other file has, and says which. `None` when each of [`NAMES_TRIED`] is.
pub fn place_beside(
    video: &Video,
    library: &Path,
    taken: &BTreeSet<PathBuf>,
    name: impl Fn(u32) -> PathBuf,
) -> io::Result<Option<PathBuf>> {
    for copy in 1..=NAMES_TRIED {
        let path = name(copy);
        if taken.contains(&path) {
            continue;
        }
        match place(&video.path, &library.join(&path), video.size) {
            Ok(()) => return Ok(Some(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_of_a_copy_comes_off_and_a_year_does_not() {
        for (name, bare) in [
            ("Film (2020) (2)", "Film (2020)"),
            ("Film (2)", "Film"),
            ("Film (2020)", "Film (2020)"),
            ("Film (1)", "Film (1)"),
            ("Film (II)", "Film (II)"),
            ("Film", "Film"),
            (")", ")"),
        ] {
            assert_eq!(without_mark(name), bare, "{name}");
        }
        assert_eq!(copy_mark(1), "");
        assert_eq!(without_mark(&format!("Film{}", copy_mark(50))), "Film");
    }
}
