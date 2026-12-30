//! What becomes of the file an episode or a movie has when a release of it is imported, and the name
//! the new one gets beside it (the Upgrades and Replace section of `docs/features/plan.md`).
//!
//! The import touches no file that is in the library. It judges the file as it is on the disk, puts
//! the new one at a name no file has, and says which one gives way. [`super::replaced`] moves that
//! one once the store names the new one.
//!
//! A file in the library is fusenet's own only when a record says so, and never by its name:
//!
//! ```text
//!   a free name ─► claim: the grab's row names it, in a commit ─► place ─► settle: the movie has it
//!                          └── a run after a crash: finish ─► the file the row names is its own
//!   anything else that is there ─► a person's: found, and no upgrade takes its place
//! ```
//!
//! A release a person grabbed on the Search page is always filed: a file of fusenet's own gives way to
//! it, and a person's stays beside it. Only Replace on the episode or the movie asks for that one to go.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::upgrade::{Held, Picture, Wish};

use super::files::{Seen, VIDEO_EXTENSIONS, Video, look, place_with_copy};
use super::step::{Reach, Stopped};
use crate::domain::Timestamp;
use crate::store::{GaveWay, Placing, Store};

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
    /// Whether fusenet placed it.
    pub placed: bool,
}

impl Has {
    /// The file at `path` of `size` bytes, which `held` tells of and fusenet `placed` or not, beside the release `offer` that
    /// was grabbed at `grabbed` by `wish`. Whether the release beats it is judged as of the grab: a
    /// window that closed while the release was fetched does not waste it.
    pub fn beside(
        path: PathBuf,
        size: u64,
        held: &Held,
        placed: bool,
        wish: &Wish,
        offer: (Picture, &str),
        grabbed: Timestamp,
    ) -> Self {
        Self {
            path,
            size,
            beaten: wish.beats_scored(
                offer.0,
                wish.resolution.rules().replacement_score(offer.1),
                held,
                grabbed.secs(),
            ),
            replace: held.replace,
            placed,
        }
    }
}

/// What becomes of the file, as it is on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stand {
    /// The new one is filed, and nothing gives way: there is no file, or what is there stays beside it.
    Open,
    /// The new one is filed, and this one gives way.
    GivesWay(GaveWay),
    /// It stays, and the new one is not filed.
    Keeps,
    /// What a person put in its place stays: a file of this size, or no file.
    Changed(Option<u64>),
}

impl Stand {
    /// What becomes of `has` in `library`, for a release that a person picked or not. An error when neither the file nor its folder is there: the
    /// disk it is on may not be mounted, and what is written then is below its mount point. The import
    /// waits, also when a person deleted the folder.
    pub fn of(has: Option<&Has>, library: &Path, is_picked: bool) -> io::Result<Self> {
        let Some(has) = has else {
            return Ok(Self::Open);
        };
        let at = library.join(&has.path);
        Ok(match look(&at)? {
            Seen::Nothing => match at.parent().filter(|folder| !folder.is_dir()) {
                Some(folder) => return Err(away(folder)),
                None => Self::Open,
            },
            Seen::File(size) if size == has.size && (has.beaten || (is_picked && has.placed)) => {
                Self::GivesWay(GaveWay::new(library.to_owned(), has.path.clone(), size))
            }
            Seen::File(_) | Seen::NoFile if is_picked => Self::Open,
            Seen::File(size) if size != has.size => Self::Changed(Some(size)),
            Seen::File(_) => Self::Keeps,
            // A link was there when the person asked, and it stays beside the new file.
            Seen::NoFile if has.replace => Self::Open,
            Seen::NoFile => Self::Changed(None),
        })
    }
}

fn away(folder: &Path) -> io::Error {
    let text = format!(
        "the folder of the file it has, {}, is not there; the disk it is on may not be mounted",
        folder.display()
    );
    io::Error::new(io::ErrorKind::NotFound, text)
}

/// Writes on the grab where a video goes, in a commit of its own, before it goes there. An error stops
/// the import: nothing is placed that no row names.
pub type Claim<'a> = dyn Fn(&Placing) -> io::Result<()> + 'a;

/// A published video and the identity of a copy if it crossed disks.
pub(crate) struct Placed {
    pub claim: Placing,
    pub copied: Option<String>,
}

/// Finish a previously claimed move. Where the source still exists, verify
/// both the original identity and the bytes before letting subtitles follow.
pub(crate) fn finish(
    library: &Path,
    storage: &Path,
    placing: &Placing,
    videos: &[Video],
) -> io::Result<Option<Placed>> {
    let to = library.join(&placing.path);
    if look(&to)? != Seen::File(placing.size) {
        return Ok(None);
    }
    let mut copied = None;
    if let Some(video) = videos.iter().find(|video| video.size == placing.size) {
        let known = placing
            .subtitles
            .as_ref()
            .is_some_and(|s| s.matches_source(storage, &video.path));
        match place_with_copy(&video.path, &to, video.size) {
            Ok(stamp) => copied = stamp.filter(|_| known),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(Placed {
        claim: placing.clone(),
        copied,
    }))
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

/// Two versions with different video extensions would share a subtitle path.
pub(crate) fn reserved(path: &Path, taken: &BTreeSet<PathBuf>) -> bool {
    VIDEO_EXTENSIONS
        .iter()
        .any(|ext| taken.contains(&path.with_extension(ext)))
}

/// Puts `video` in `library` at the first name `name` gives, by its number from 1, that is not one
/// of `taken` and that nothing has, whatever its bytes, and says which. The name is claimed first.
/// Returns that name and the identity of a cross-disk copy, or `None`
/// when each of [`NAMES_TRIED`] is taken.
pub(crate) fn place_beside(
    video: &Video,
    library: &Path,
    taken: &BTreeSet<PathBuf>,
    name: impl Fn(u32) -> PathBuf,
    claim: &Claim<'_>,
) -> io::Result<Option<Placed>> {
    for copy in 1..=NAMES_TRIED {
        let path = name(copy);
        let to = library.join(&path);
        if reserved(&path, taken) || look(&to)? != Seen::Nothing {
            continue;
        }
        let placing = Placing {
            path,
            size: video.size,
            subtitles: video.subtitles.clone(),
        };
        claim(&placing)?;
        crash_point!("after_library_claim");
        match place_with_copy(&video.path, &to, video.size) {
            Ok(copied) => {
                return Ok(Some(Placed {
                    claim: placing,
                    copied,
                }));
            }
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
