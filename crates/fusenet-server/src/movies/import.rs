//! Moving the video of a finished job into the library, as `Title (Year)/Title (Year) [quality].ext`.
//!
//! Everything here is blocking file work, and none of it reads the database. A step that runs
//! again after a crash converges: a file already at its target is the same import, and when the
//! job's folder has no video left, the one in the library under the name this module gives is it.
//!
//! A movie that has a file keeps it unless the release beats it, and the file is as it was recorded
//! (`collect::stand`). The new one then gets a name no file has: ` (2)` before its quality when the
//! first is taken.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::{Quality, movie};

use crate::collect::files::{
    MAX_NAME_BYTES, Video, cut, is_folder, list_videos, make_sure_of, named_quality, place,
    video_extension,
};
use crate::collect::stand::{Has, Stand, copy_mark, place_beside, without_mark};
use crate::store::{MovieEnd, MovieFile};

/// What an import is asked to do.
pub(super) struct Plan {
    /// The library: the folder of the movies category.
    pub library: PathBuf,
    /// The movie's folder in the library.
    pub folder: String,
    /// The job's finished folder.
    pub storage: PathBuf,
    /// What the release said of the picture.
    pub quality: Quality,
    /// The file the movie has.
    pub has: Option<Has>,
    /// The files below the library that one which replaces another is never put at nor taken for:
    /// the movie's own, and those that gave way and have not left yet.
    pub taken: BTreeSet<PathBuf>,
}

/// What an import did.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Imported {
    /// How the grab ends. `None` when the job brought no video.
    pub end: Option<MovieEnd>,
    /// Whether the job's folder goes once the grab is settled: it was looked at whole, and holds
    /// no other video.
    pub folder_goes: bool,
}

/// Why an import could not be made, so that a later step makes it again.
#[derive(Debug, thiserror::Error)]
pub(super) enum ImportError {
    /// The movie's folder is not a folder name.
    #[error("the movie's folder {0:?} is not a folder name")]
    Folder(String),
    /// The library is not a folder that is there: the disk it is on may not be mounted.
    #[error("the library {} is not a folder that is there", .0.display())]
    Library(PathBuf),
    /// Every name the file could get is another's.
    #[error("no name is free for the file in {}", .0.display())]
    Names(PathBuf),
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

/// Moves the largest video of `plan.storage` into the library, which must be a folder that is
/// there: the import makes the movie's folder in it, never the library. A file that is in the way
/// is never replaced. For a movie that has none it is the movie's file, and the job keeps its own;
/// one that replaces a file gets another name.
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
    let kept = |end| {
        Ok(Imported {
            end: Some(end),
            folder_goes: false,
        })
    };
    let gives_way = match Stand::of(plan.has.as_ref(), &plan.library)
        .map_err(io_error("cannot read the library", &plan.library))?
    {
        Stand::Open => None,
        Stand::GivesWay(old) => Some(old),
        Stand::Keeps => return kept(MovieEnd::Kept),
        Stand::Changed(size) => return kept(MovieEnd::Changed(size)),
    };
    let listing = list_videos(&plan.storage)
        .map_err(io_error("cannot read the finished folder", &plan.storage))?;
    let videos = listing.videos.iter().filter(|video| video.size > 0);
    let largest = videos.max_by(|a, b| a.size.cmp(&b.size).then_with(|| b.path.cmp(&a.path)));
    let dir = plan.library.join(&folder);
    let adopted = || adopt(plan, &folder).map_err(io_error("cannot read the folder", &dir));
    let file = match largest {
        Some(video) => {
            fs::create_dir_all(&dir).map_err(io_error("cannot make the folder", &dir))?;
            match file_alone(plan, &folder, video)? {
                Some(file) => file,
                None => match adopted()?.filter(|_| plan.has.is_none()) {
                    Some(there) => return kept(MovieEnd::Found(there)),
                    None => file_beside(plan, &folder, video)?,
                },
            }
        }
        None => match adopted()? {
            Some(file) => file,
            None => {
                return Ok(Imported {
                    end: None,
                    folder_goes: listing.complete,
                });
            }
        },
    };
    if gives_way.is_some() {
        let path = plan.library.join(&file.path);
        make_sure_of(&path, file.size).map_err(io_error("cannot be sure of", &path))?;
    }
    Ok(Imported {
        end: Some(MovieEnd::Filed {
            file,
            replaced: gives_way,
        }),
        folder_goes: listing.complete && listing.videos.len() <= 1,
    })
}

/// Puts `video` in the movie's folder under the first of its names, when no file has it.
fn file_alone(plan: &Plan, folder: &str, video: &Video) -> Result<Option<MovieFile>, ImportError> {
    let path = target(plan, folder, video, 1);
    if plan.taken.contains(&path) {
        return Ok(None);
    }
    let to = plan.library.join(&path);
    match place(&video.path, &to, video.size) {
        Ok(()) => Ok(Some(filed(plan, path, video))),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            tracing::warn!(target = %to.display(), "a different file is where a movie goes");
            Ok(None)
        }
        Err(error) => Err(io_error("cannot move into the library", &to)(error)),
    }
}

/// Puts `video` in the movie's folder under a name no file has.
fn file_beside(plan: &Plan, folder: &str, video: &Video) -> Result<MovieFile, ImportError> {
    let dir = plan.library.join(folder);
    let name = |copy| target(plan, folder, video, copy);
    let placed = place_beside(video, &plan.library, &plan.taken, name)
        .map_err(io_error("cannot move into the library", &dir))?;
    let path = placed.ok_or(ImportError::Names(dir))?;
    Ok(filed(plan, path, video))
}

fn filed(plan: &Plan, path: PathBuf, video: &Video) -> MovieFile {
    MovieFile {
        path,
        size: video.size,
        quality: plan.quality,
    }
}

/// The file an earlier import put in the movie's folder: the largest whose name is one this module
/// gives and that is not `taken`. For a movie that has a file it is one of the release's quality.
fn adopt(plan: &Plan, folder: &str) -> io::Result<Option<MovieFile>> {
    let ours = |stem: &str| {
        named_quality(stem)
            .filter(|quality| plan.has.is_none() || *quality == plan.quality)
            .filter(|_| after_folder(stem, folder))
    };
    largest_in(&plan.library.join(folder), folder, &plan.taken, ours)
}

/// The video that is in the library for the movie whose folder is `folder`, whatever its name: the
/// largest one directly in it. It changes nothing. A link is not followed, and what cannot be read
/// is said in the log.
pub(super) fn on_disk(library: &Path, folder: &str) -> Option<MovieFile> {
    let dir = library.join(folder);
    if !is_folder(&dir) {
        return None;
    }
    let of_name = |stem: &str| {
        let read = || movie::parse(stem).map(|release| release.quality);
        Some(named_quality(stem).or_else(read).unwrap_or_default())
    };
    largest_in(&dir, folder, &BTreeSet::new(), of_name).unwrap_or_else(|error| {
        tracing::warn!(folder = %dir.display(), %error, "a movie's folder could not be read, so its file is not taken");
        None
    })
}

/// The largest video directly in `dir`, which is `folder` of the library, that `quality` reads the
/// name of and that is not `taken`. An empty file is none, and neither is a link or a sample.
fn largest_in(
    dir: &Path,
    folder: &str,
    taken: &BTreeSet<PathBuf>,
    quality: impl Fn(&str) -> Option<Quality>,
) -> io::Result<Option<MovieFile>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut best: Option<MovieFile> = None;
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = Path::new(&name);
        if !entry.file_type()?.is_file() || video_extension(path).is_none() {
            continue;
        }
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        let is_sample = |stem: &str| {
            let mut words = stem.split(|c: char| !c.is_alphanumeric());
            words.any(|word| word.eq_ignore_ascii_case("sample"))
        };
        let Some(quality) = stem.filter(|stem| !is_sample(stem)).and_then(&quality) else {
            continue;
        };
        let below = Path::new(folder).join(path);
        if taken.contains(&below) {
            continue;
        }
        let size = entry.metadata()?.len();
        let is_better = best.as_ref().is_none_or(|best| size > best.size);
        if size > 0 && is_better {
            best = Some(MovieFile {
                path: below,
                size,
                quality,
            });
        }
    }
    Ok(best)
}

/// Where `video` goes, below the library: `Dune (2021)/Dune (2021) [1080p WEB-DL].mkv`, and ` (2)`
/// before the quality for the second `copy`. The folder's name is cut when the whole is too long for
/// one.
fn target(plan: &Plan, folder: &str, video: &Video, copy: u32) -> PathBuf {
    let tail = format!("{} [{}].{}", copy_mark(copy), plan.quality, video.extension);
    let name = format!("{}{tail}", cut(folder, MAX_NAME_BYTES - tail.len()));
    Path::new(folder).join(name)
}

/// Whether `stem` is the name of a file of the movie whose folder is `folder`: the folder's name,
/// or its start when the name was too long for all of it, before the mark of a copy and the quality.
fn after_folder(stem: &str, folder: &str) -> bool {
    let is_start = |name: &str| !name.is_empty() && folder.starts_with(name);
    stem.rsplit_once(" [")
        .is_some_and(|(name, _)| is_start(name) || is_start(without_mark(name)))
}

#[cfg(test)]
mod tests;
