//! Moving the videos of a finished job into the library (the Import section of
//! `docs/series/plan.md`).
//!
//! ```text
//!   storage ──► list_videos ──► assign to the grab's episodes ──► place ──► Imported
//!   (<library>/   mkv mp4 ...     the file name's SxxEyy, else       rename, or copy +
//!    .fusenet/    no samples      the one video of a one-episode      fsync + remove,
//!    <job>)                       grab                                into <folder>/Season NN/
//! ```
//!
//! Everything here is blocking file work, and none of it reads the database: the caller says
//! which episodes the job holds and where the library is, and writes what comes back. A step
//! that runs again after a crash converges: a file already at its target is the same import, and
//! an episode whose video is gone from the job's folder is looked for in the library under the
//! name this module gives it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

use fusenet_tv::Quality;
use fusenet_tv::release::{Numbering, parse};
use rustix::fs::{CWD, RenameFlags};
use rustix::io::Errno;

use super::INCOMING;
use crate::domain::EpisodeId;
use crate::store::EpisodeFile;

/// The extensions of a video, in lower case.
pub(super) const VIDEO_EXTENSIONS: [&str; 6] = ["mkv", "mp4", "m4v", "avi", "ts", "wmv"];

/// A video whose name has the word `sample` is a sample, and is left out, when it is smaller.
const SAMPLE_BELOW_BYTES: u64 = 300 * 1_000_000;

/// How deep below the job's folder a video is looked for.
const MAX_DEPTH: usize = 8;

/// How many directory entries of a job's folder are looked at.
const MAX_ENTRIES: usize = 10_000;

/// The longest name a file gets, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// An episode a job holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub id: EpisodeId,
    pub season: u16,
    pub number: u16,
    pub title: String,
}

/// What the listing of a job's folder found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Listing {
    /// The videos, by path.
    pub videos: Vec<Video>,
    /// Whether every entry of the folder was looked at: none was below [`MAX_DEPTH`] folders,
    /// and there were no more than [`MAX_ENTRIES`].
    pub complete: bool,
}

/// A video file of the job's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Video {
    pub path: PathBuf,
    pub size: u64,
    /// The extension a library file of it gets, from [`VIDEO_EXTENSIONS`].
    pub extension: &'static str,
}

/// What an import is asked to do.
pub(super) struct Plan {
    /// The library: the folder of the series category.
    pub library: PathBuf,
    /// The show's folder in the library.
    pub folder: String,
    /// The job's finished folder.
    pub storage: PathBuf,
    /// What the release said of the picture, which is every file's quality.
    pub quality: Quality,
    /// The episodes the job holds.
    pub parts: Vec<Part>,
}

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Imported {
    /// The file each imported episode has, in the order of the episodes. A file that holds two
    /// episodes is on both.
    pub files: Vec<(EpisodeId, EpisodeFile)>,
    /// The episodes of the job that have no file.
    pub missing: Vec<(u16, u16)>,
    /// Whether the job's folder may hold a video that was not imported: an episode nobody
    /// wanted, a video no episode could be told from, one a file in the library is in the way
    /// of, or a part of the folder the listing did not look at.
    pub leftover: bool,
    /// How many videos this import placed in the library.
    pub placed: usize,
    /// Whether the listing looked at every entry of the job's folder.
    pub complete: bool,
}

impl Imported {
    /// Whether the job's folder goes once the grab is settled. It goes when the listing looked at
    /// all of it and either every video it lists is in the library (placed now, or by the run
    /// that a crash cut short before its grab was settled) and an episode has a file, or nothing
    /// was placed and an episode got no video, which blocks a release whose folder holds nothing
    /// the library takes: a release with nothing in it is not kept to fill the disk.
    pub(super) fn folder_goes(&self) -> bool {
        let all_in = !self.leftover && !self.files.is_empty();
        let worthless = self.complete && self.placed == 0 && !self.missing.is_empty();
        all_in || worthless
    }
}

/// Why an import could not be made, so that the next step makes it again.
#[derive(Debug, thiserror::Error)]
pub(super) enum ImportError {
    /// The show's folder is not a folder name.
    #[error("the show's folder {0:?} is not a folder name")]
    Folder(String),
    /// The library is not a folder that is there: the disk it is on may not be mounted.
    #[error("the library {} is not a folder that is there", .0.display())]
    Library(PathBuf),
    /// A file or a folder could not be read, made or moved.
    #[error("{what} {}: {source}", .path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

fn io_error(what: &'static str, path: &Path) -> impl FnOnce(io::Error) -> ImportError {
    move |source| ImportError::Io {
        what,
        path: path.to_owned(),
        source,
    }
}

/// Moves the videos of `plan.storage` that are episodes of the job into the library, which must
/// be a folder that is there: the import makes the show's folders in it, never the library.
pub(super) fn import(plan: &Plan) -> Result<Imported, ImportError> {
    let folder = fusenet::folder_name(&plan.folder)
        .ok_or_else(|| ImportError::Folder(plan.folder.clone()))?;
    match fs::metadata(&plan.library) {
        Ok(library) if library.is_dir() => {}
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(io_error("cannot read the library", &plan.library)(error));
        }
        _ => return Err(ImportError::Library(plan.library.clone())),
    }
    let Listing { videos, complete } = list_videos(&plan.storage)
        .map_err(io_error("cannot read the finished folder", &plan.storage))?;
    let mut imported = Imported::default();
    let mut placed: HashSet<&Path> = HashSet::new();
    for (video, parts) in assign(&videos, &plan.parts) {
        let Some(&first) = parts.first() else {
            continue;
        };
        let numbers: Vec<u16> = parts.iter().map(|part| part.number).collect();
        let titles: Vec<&str> = parts.iter().map(|part| part.title.as_str()).collect();
        let season_dir = plan.library.join(&folder).join(season_folder(first.season));
        let name = target_name(
            &folder,
            first.season,
            &numbers,
            &titles,
            plan.quality,
            video.extension,
        );
        let target = season_dir.join(&name);
        fs::create_dir_all(&season_dir).map_err(io_error("cannot make the folder", &season_dir))?;
        match place(&video.path, &target, video.size) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                tracing::warn!(target = %target.display(), "a different file is where an episode goes");
                continue;
            }
            Err(error) => return Err(io_error("cannot move into the library", &target)(error)),
        }
        placed.insert(&video.path);
        let file = EpisodeFile {
            path: Path::new(&folder)
                .join(season_folder(first.season))
                .join(&name),
            size: video.size,
            quality: plan.quality,
        };
        imported
            .files
            .extend(parts.iter().map(|part| (part.id, file.clone())));
    }
    imported.leftover = !complete || videos.iter().any(|video| !placed.contains(&*video.path));
    imported.placed = placed.len();
    imported.complete = complete;
    for part in &plan.parts {
        if imported.files.iter().any(|(id, _)| *id == part.id) {
            continue;
        }
        let season_dir = plan.library.join(&folder).join(season_folder(part.season));
        match adopt(&season_dir, &folder, part.season, part.number)
            .map_err(io_error("cannot read the folder", &season_dir))?
        {
            Some((name, size, quality)) => imported.files.push((
                part.id,
                EpisodeFile {
                    path: Path::new(&folder)
                        .join(season_folder(part.season))
                        .join(name),
                    size,
                    quality,
                },
            )),
            None => imported.missing.push((part.season, part.number)),
        }
    }
    imported.files.sort_by_key(|(id, _)| *id);
    Ok(imported)
}

/// The videos below `root`: regular files with a video extension, up to [`MAX_DEPTH`] folders
/// down and [`MAX_ENTRIES`] entries looked at, by path, and whether that was every entry. A link
/// is not followed and is no video. A sample is left out. A folder that is not there has none.
pub(super) fn list_videos(root: &Path) -> io::Result<Listing> {
    let mut videos = Vec::new();
    let mut complete = true;
    let mut looked = 0;
    let mut stack = vec![(root.to_owned(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound && dir == root => {
                return Ok(Listing { videos, complete });
            }
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            looked += 1;
            if looked > MAX_ENTRIES {
                tracing::warn!(folder = %root.display(), "a finished folder has more entries than are looked at");
                return Ok(Listing {
                    videos: sorted(videos),
                    complete: false,
                });
            }
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                } else {
                    complete = false;
                }
            } else if kind.is_file()
                && let Some(extension) = video_extension(&path)
            {
                let size = entry.metadata()?.len();
                if is_sample(path.strip_prefix(root).unwrap_or(&path), size) {
                    continue;
                }
                videos.push(Video {
                    path,
                    size,
                    extension,
                });
            }
        }
    }
    Ok(Listing {
        videos: sorted(videos),
        complete,
    })
}

fn sorted(mut videos: Vec<Video>) -> Vec<Video> {
    videos.sort_by(|a, b| a.path.cmp(&b.path));
    videos
}

/// The extension of `path` if it is one of [`VIDEO_EXTENSIONS`], in the spelling of the list.
fn video_extension(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    VIDEO_EXTENSIONS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(extension))
}

/// Whether a file at `relative`, below the job's folder, is a sample: a name on its way, the
/// file's or a folder's, has the word `sample`, and the file is small.
fn is_sample(relative: &Path, size: u64) -> bool {
    size < SAMPLE_BELOW_BYTES
        && relative.components().any(|component| match component {
            Component::Normal(name) => name
                .to_string_lossy()
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.eq_ignore_ascii_case("sample")),
            _ => false,
        })
}

/// Which videos are which of the job's episodes: each video with the episodes its file name
/// names that the job holds, in the order of their numbers. A video whose name has no episode
/// numbering is the one episode of a job that holds one, if it is the only video. Two videos of
/// one episode: the larger is it.
fn assign<'a>(videos: &'a [Video], parts: &'a [Part]) -> Vec<(&'a Video, Vec<&'a Part>)> {
    let mut found: Vec<(&Video, Vec<&Part>)> = videos
        .iter()
        .filter_map(|video| {
            let covered = match numbering(video) {
                Some(Numbering::Episodes { season, episodes }) => covers(season, &episodes, parts),
                _ if parts.len() == 1 && videos.len() == 1 => Some(vec![&parts[0]]),
                _ => None,
            }?;
            Some((video, covered))
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    let mut claimed: BTreeSet<EpisodeId> = BTreeSet::new();
    found.retain(|(_, covered)| {
        if covered.iter().any(|part| claimed.contains(&part.id)) {
            return false;
        }
        claimed.extend(covered.iter().map(|part| part.id));
        true
    });
    found.sort_by_key(|(_, covered)| (covered[0].season, covered[0].number));
    found
}

/// What the file name of `video` numbers, if it numbers anything.
fn numbering(video: &Video) -> Option<Numbering> {
    let stem = video.path.file_stem()?.to_str()?;
    parse(stem).map(|release| release.numbering)
}

/// The episodes of `parts` in `season` that `episodes` numbers, if there are any.
fn covers<'a>(season: u16, episodes: &[u16], parts: &'a [Part]) -> Option<Vec<&'a Part>> {
    let mut covered: Vec<&Part> = parts
        .iter()
        .filter(|part| part.season == season && episodes.contains(&part.number))
        .collect();
    covered.sort_by_key(|part| part.number);
    (!covered.is_empty()).then_some(covered)
}

/// `Season 01`.
pub(super) fn season_folder(season: u16) -> String {
    format!("Season {season:02}")
}

/// The name of an episode's file: `Show (2005) - S01E02 - Diversity Day [1080p WEB-DL].mkv`. A
/// file of several episodes has them all in its number, `S01E01-E02` when they follow one
/// another and `S01E01E03` when they do not, and all their titles. The show, each title and so
/// the whole name are made safe and short enough as a folder's name is (`fusenet::folder_name`):
/// the show is cut before the title when the name is too long, and a title that has no room is
/// left out.
pub(super) fn target_name(
    folder: &str,
    season: u16,
    numbers: &[u16],
    titles: &[&str],
    quality: Quality,
    extension: &str,
) -> String {
    let code = episode_code(season, numbers);
    let tail = format!(" [{quality}].{extension}");
    let room = MAX_NAME_BYTES.saturating_sub(tail.len() + " - ".len() + code.len());
    let show = cut(folder, room);
    let room = room.saturating_sub(show.len());
    let title = titles
        .iter()
        .filter_map(|title| fusenet::folder_name(title))
        .collect::<Vec<_>>()
        .join(" + ");
    let title = match room.checked_sub(" - ".len()) {
        Some(room) if !title.is_empty() => cut(&title, room),
        _ => String::new(),
    };
    if title.is_empty() {
        format!("{show} - {code}{tail}")
    } else {
        format!("{show} - {code} - {title}{tail}")
    }
}

/// `S01E02`, `S01E02-E03`, `S01E02E04`.
fn episode_code(season: u16, numbers: &[u16]) -> String {
    let mut code = format!("S{season:02}");
    let run = numbers.len() > 1
        && numbers
            .windows(2)
            .all(|pair| pair[0].checked_add(1) == Some(pair[1]));
    match (numbers, run) {
        ([first, .., last], true) => code.push_str(&format!("E{first:02}-E{last:02}")),
        _ => {
            for number in numbers {
                code.push_str(&format!("E{number:02}"));
            }
        }
    }
    code
}

/// `text` made a safe name of at most `max` bytes, or nothing if none is left.
fn cut(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = &text[..end];
    fusenet::folder_name(cut).unwrap_or_default()
}

/// The name a copy is written under, in the season's folder, until it is whole. It is short, so
/// that the longest name an episode gets still has room beside it, and fixed, so that the next
/// copy replaces what a crash cut short. The one watcher imports one file at a time.
const PART_NAME: &str = ".fusenet-import.part";

/// Puts the file `from` at `to`, which holds nothing but a file of the same size: that is the
/// same import made before, and `from`, if it is still there, is taken away. A rename, or across
/// filesystems a copy to a name of its own, an fsync, a rename and the removal of `from`, so that
/// `to` is never half a file. Neither rename replaces anything: `ErrorKind::AlreadyExists` when
/// something else is at `to`, or took the name meanwhile.
fn place(from: &Path, to: &Path, size: u64) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(have) if have.is_file() && have.len() == size => {
            return match fs::remove_file(from) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "another file is at the target",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    match rename_new(from, to) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => copy_over(from, to),
        other => other,
    }
}

/// The copy of [`place`] across filesystems. It is not begun when the target's filesystem has
/// less room than the file needs: `ErrorKind::StorageFull`, and nothing is written.
fn copy_over(from: &Path, to: &Path) -> io::Result<()> {
    let part = to.with_file_name(PART_NAME);
    match fs::remove_file(&part) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let size = fs::metadata(from)?.len();
    let room = fs4::available_space(to.parent().unwrap_or(to))?;
    if room < size {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!("{size} bytes do not fit in the {room} bytes free there"),
        ));
    }
    let placed = fs::copy(from, &part)
        .and_then(|_| File::open(&part)?.sync_all())
        .and_then(|()| rename_new(&part, to));
    if placed.is_err() {
        let _ = fs::remove_file(&part);
    }
    placed?;
    if let Some(parent) = to.parent() {
        File::open(parent)?.sync_all()?;
    }
    fs::remove_file(from)
}

/// Renames `from` to `to` in one step unless something is at `to`, and fails with
/// `ErrorKind::AlreadyExists` then. On a filesystem whose rename cannot refuse, a hard link,
/// which refuses the same way, puts the file at `to` and `from` is removed after.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match rustix::fs::renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(error)
            if [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP].contains(&error) =>
        {
            fs::hard_link(from, to)?;
            fs::remove_file(from)
        }
        Err(error) => Err(error.into()),
    }
}

/// A video in a season's folder that has a name [`target_name`] gives.
struct Filed {
    name: String,
    size: u64,
    /// The quality its name says.
    quality: Quality,
    /// The episodes of the season its number includes.
    episodes: Vec<u16>,
}

/// The videos in `season_dir` that have this show's name and a number of the season, by name.
/// A link is no video, and neither is an empty file, nor a name that is not UTF-8, which no import
/// gives.
fn filed(season_dir: &Path, folder: &str, season: u16) -> io::Result<Vec<Filed>> {
    let entries = match fs::read_dir(season_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(rest) = after_show(&name, folder) else {
            continue;
        };
        let Some(stem) = Path::new(rest).file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if video_extension(Path::new(&name)).is_none() {
            continue;
        }
        let Some(read) = parse(stem) else {
            continue;
        };
        let Numbering::Episodes {
            season: of,
            episodes,
        } = read.numbering
        else {
            continue;
        };
        let size = entry.metadata()?.len();
        if of == season && size > 0 {
            let quality = named_quality(stem).unwrap_or(read.quality);
            found.push(Filed {
                name,
                size,
                quality,
                episodes,
            });
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// The file an earlier import of this episode put in `season_dir`, if one is there: a file of
/// this show's name whose number includes the episode, with its size and the quality its name
/// says. That is what an import finds when it ran again after the move and before the grab was
/// settled, or after another release of the episode was imported.
fn adopt(
    season_dir: &Path,
    folder: &str,
    season: u16,
    number: u16,
) -> io::Result<Option<(String, u64, Quality)>> {
    Ok(filed(season_dir, folder, season)?
        .into_iter()
        .find(|file| file.episodes.contains(&number))
        .map(|file| (file.name, file.size, file.quality)))
}

/// The files that are in the library for the `episodes` (season and number) of the show whose
/// folder is `folder`, by the names an import gives, as [`adopt`] finds one. It reads the
/// folders and changes nothing. The show's folder and each season's must be folders of the
/// library itself: a link is not followed, wherever it leads. What cannot be read is left out,
/// and said in the log.
pub(super) fn on_disk(
    library: &Path,
    folder: &str,
    episodes: &BTreeSet<(u16, u16)>,
) -> HashMap<(u16, u16), EpisodeFile> {
    let mut found = HashMap::new();
    let show_dir = library.join(folder);
    if !is_folder(&show_dir) {
        return found;
    }
    let seasons: BTreeSet<u16> = episodes.iter().map(|(season, _)| *season).collect();
    for season in seasons {
        let season_dir = show_dir.join(season_folder(season));
        if !is_folder(&season_dir) {
            continue;
        }
        let files = match filed(&season_dir, folder, season) {
            Ok(files) => files,
            Err(error) => {
                tracing::warn!(folder = %season_dir.display(), %error, "a season's folder could not be read, so its files are not taken");
                continue;
            }
        };
        for file in files {
            let on_episode = EpisodeFile {
                path: Path::new(folder)
                    .join(season_folder(season))
                    .join(&file.name),
                size: file.size,
                quality: file.quality,
            };
            for number in file.episodes {
                let key = (season, number);
                if episodes.contains(&key) {
                    found.entry(key).or_insert_with(|| on_episode.clone());
                }
            }
        }
    }
    found
}

/// Whether `path` is a folder itself, and not a link to one.
fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

/// What follows the show and ` - ` in a name [`target_name`] gave in the show's folder. The show
/// is `folder`, or the start of it when the name was too long for all of it.
fn after_show<'a>(name: &'a str, folder: &str) -> Option<&'a str> {
    name.rmatch_indices(" - ")
        .find(|(at, _)| folder.starts_with(&name[..*at]))
        .map(|(at, separator)| &name[at + separator.len()..])
}

/// The quality in the brackets that end a name [`target_name`] gave: `720p HDTV` of
/// `Show - S01E01 - Pilot [720p HDTV]`.
fn named_quality(stem: &str) -> Option<Quality> {
    let (_, quality) = stem.strip_suffix(']')?.rsplit_once(" [")?;
    quality.parse().ok()
}

/// Removes the finished folder of a job, which [`Imported::folder_goes`] says may go. It does so
/// only for a folder that sits directly in an [`INCOMING`] folder, whatever the row of the job says:
/// that of the library, or of the one it was before the category's folder changed.
pub(super) fn remove_finished(storage: &Path) -> io::Result<()> {
    if storage.parent().and_then(Path::file_name) != Some(OsStr::new(INCOMING)) {
        return Ok(());
    }
    match fs::remove_dir_all(storage) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
