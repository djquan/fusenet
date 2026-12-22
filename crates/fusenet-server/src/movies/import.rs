//! Moving the video of a finished job into the library, as `Title (Year)/Title (Year) [quality].ext`.
//!
//! Everything here is blocking file work, and none of it reads the database. A step that runs
//! again after a crash converges: a file already at its target is the same import, and when the
//! job's folder has no video left, the one in the library under the name this module gives is it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::{Quality, movie};

use crate::collect::files::{
    MAX_NAME_BYTES, Video, cut, is_folder, list_videos, named_quality, place, video_extension,
};
use crate::store::MovieFile;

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
}

/// What an import did.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Imported {
    /// The file the movie has. `None` when the job brought no video.
    pub file: Option<MovieFile>,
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
/// is never replaced; it is the movie's file, and the job keeps its own.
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
    let listing = list_videos(&plan.storage)
        .map_err(io_error("cannot read the finished folder", &plan.storage))?;
    let dir = plan.library.join(&folder);
    let largest = listing
        .videos
        .iter()
        .max_by(|a, b| a.size.cmp(&b.size).then_with(|| b.path.cmp(&a.path)));
    if let Some(video) = largest.filter(|video| video.size > 0) {
        let name = target_name(&folder, plan.quality, video);
        let target = dir.join(&name);
        fs::create_dir_all(&dir).map_err(io_error("cannot make the folder", &dir))?;
        match place(&video.path, &target, video.size) {
            Ok(()) => {
                return Ok(Imported {
                    file: Some(MovieFile {
                        path: Path::new(&folder).join(name),
                        size: video.size,
                        quality: plan.quality,
                    }),
                    folder_goes: listing.complete && listing.videos.len() == 1,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                tracing::warn!(target = %target.display(), "a different file is where a movie goes");
            }
            Err(error) => return Err(io_error("cannot move into the library", &target)(error)),
        }
    }
    let ours = |stem: &str| named_quality(stem).filter(|_| after_folder(stem, &folder));
    let file = largest_in(&dir, &folder, ours).map_err(io_error("cannot read the folder", &dir))?;
    Ok(Imported {
        file,
        folder_goes: listing.complete && largest.is_none_or(|video| video.size == 0),
    })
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
    largest_in(&dir, folder, of_name).unwrap_or_else(|error| {
        tracing::warn!(folder = %dir.display(), %error, "a movie's folder could not be read, so its file is not taken");
        None
    })
}

/// The largest video directly in `dir`, which is `folder` of the library, that `quality` reads the
/// name of. An empty file is none, and neither is a link or a sample.
fn largest_in(
    dir: &Path,
    folder: &str,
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
        let size = entry.metadata()?.len();
        let is_better = best.as_ref().is_none_or(|best| size > best.size);
        if size > 0 && is_better {
            best = Some(MovieFile {
                path: Path::new(folder).join(path),
                size,
                quality,
            });
        }
    }
    Ok(best)
}

/// `Dune (2021) [1080p WEB-DL].mkv`. The folder's name is cut when the whole is too long for one.
fn target_name(folder: &str, quality: Quality, video: &Video) -> String {
    let tail = format!(" [{quality}].{}", video.extension);
    format!("{}{tail}", cut(folder, MAX_NAME_BYTES - tail.len()))
}

/// Whether `stem` is the name of a file of the movie whose folder is `folder`: the folder's name,
/// or its start when the name was too long for all of it, before the quality.
fn after_folder(stem: &str, folder: &str) -> bool {
    stem.rsplit_once(" [")
        .is_some_and(|(name, _)| !name.is_empty() && folder.starts_with(name))
}

#[cfg(test)]
mod tests;
