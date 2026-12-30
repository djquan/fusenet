//! Moving the video of a finished job into the library, as `Title (Year)/Title (Year) [quality].ext`.
//!
//! Everything here is blocking file work. Its one call of the database is the claim: before the video
//! goes to a name, the grab's row says so. A step that runs again after a crash converges: the file the
//! row names is the same import. Any other file is a person's, whatever its name and its bytes.
//!
//! A movie that has a file keeps it unless the release beats it, and the file is as it was recorded, or
//! a person picked the release (`collect::stand`). The new one then gets a name no file has: ` (2)` before its quality when the
//! first is taken.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::{Quality, movie};

use crate::collect::files::{
    MAX_NAME_BYTES, Seen, Video, cut, is_folder, list_videos, look, make_sure_of, named_quality,
    video_extension,
};
use crate::collect::stand::{
    Claim, Has, Placed, Stand, copy_mark, finish, place_beside, without_mark,
};
use crate::store::{MovieEnd, MovieFile, Placing};

/// What an import is asked to do.
pub(super) struct Plan {
    /// The custom file stem, if one was configured and rendered successfully.
    pub stem: Option<String>,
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
    /// Whether a person picked the release: then it is filed, beside a file that is not fusenet's.
    pub is_picked: bool,
    /// The files below the library that one which replaces another is never put at nor taken for:
    /// the movie's own, and those that gave way and have not left yet.
    pub taken: BTreeSet<PathBuf>,
    /// Where an earlier run of this import was putting the video.
    pub placing: Option<Placing>,
}

/// What an import did.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Imported {
    /// How the grab ends. `None` when the job brought no video.
    pub end: Option<MovieEnd>,
    pub subtitles: Option<crate::collect::subtitles::Set>,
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
/// there: the import makes the movie's folder in it, never the library. Where the video goes is
/// claimed first, and only a file an earlier run claimed is taken for this import's own. Any other that
/// is in the way of a movie with no file, or there when the job has no video, is the movie's as a
/// person's, and the job keeps its own. One that replaces a file, or that a person picked, gets another
/// name.
pub(super) fn import(plan: &Plan, claim: &Claim<'_>) -> Result<Imported, ImportError> {
    let folder = fusenet::folder_name(&plan.folder)
        .ok_or_else(|| ImportError::Folder(plan.folder.clone()))?;
    match fs::metadata(&plan.library) {
        Ok(library) if library.is_dir() => {}
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(io_error("cannot read the library", &plan.library)(error));
        }
        _ => return Err(ImportError::Library(plan.library.clone())),
    }
    let ends = |end, folder_goes| {
        Ok(Imported {
            end,
            folder_goes,
            subtitles: None,
        })
    };
    let mut gives_way = match Stand::of(plan.has.as_ref(), &plan.library, plan.is_picked)
        .map_err(io_error("cannot use the library", &plan.library))?
    {
        Stand::Open => None,
        Stand::GivesWay(old) => Some(old),
        Stand::Keeps => return ends(Some(MovieEnd::Kept), false),
        Stand::Changed(size) => return ends(Some(MovieEnd::Changed(size)), false),
    };
    let listing = list_videos(&plan.storage)
        .map_err(io_error("cannot read the finished folder", &plan.storage))?;
    let dir = plan.library.join(&folder);
    // The original naming mode supports libraries split across disks with directory links.
    if plan.stem.is_some() {
        crate::collect::files::check_directory(&dir)
            .map_err(io_error("cannot use the library folder", &dir))?;
    }
    let found = || match plan.has {
        Some(_) => Ok(None),
        None => adopt(plan, &folder).map_err(io_error("cannot read the folder", &dir)),
    };
    let Placed { claim, copied } = match finished(plan, &listing.videos)? {
        Some(placed) => placed,
        None => {
            let videos = listing.videos.iter().filter(|video| video.size > 0);
            let largest =
                videos.max_by(|a, b| a.size.cmp(&b.size).then_with(|| b.path.cmp(&a.path)));
            let Some(video) = largest else {
                return ends(found()?.map(MovieEnd::Found), listing.complete);
            };
            // A retry must not adopt a replacement subtitle that arrived
            // after the original claim. Legacy claims have no such authority.
            let mut selected = video.clone();
            if let Some(previous) = &plan.placing {
                selected.subtitles = previous
                    .subtitles
                    .as_ref()
                    .filter(|s| s.matches_source(&plan.storage, &video.path))
                    .cloned();
            }
            let video = &selected;
            let first = plan.library.join(target(plan, &folder, video, 1));
            let in_the_way = look(&first).map_err(io_error("cannot read the library", &first))?;
            if in_the_way != Seen::Nothing
                && !plan.is_picked
                && let Some(there) = found()?
            {
                tracing::warn!(target = %first.display(), "a file that is not fusenet's is where a movie goes");
                return ends(Some(MovieEnd::Found(there)), false);
            }
            fs::create_dir_all(&dir).map_err(io_error("cannot make the folder", &dir))?;
            let name = |copy| target(plan, &folder, video, copy);
            let placed = place_beside(video, &plan.library, &plan.taken, name, claim)
                .map_err(io_error("cannot move into the library", &dir))?;
            placed.ok_or(ImportError::Names(dir))?
        }
    };
    let file = MovieFile {
        path: claim.path,
        size: claim.size,
        quality: plan.quality,
    };
    if let Some(old) = &mut gives_way {
        let path = plan.library.join(&file.path);
        make_sure_of(&path, file.size).map_err(io_error("cannot be sure of", &path))?;
        crate::collect::replaced::identify(old, &file.path, file.size);
    }
    let gone = |video: &Video| matches!(look(&video.path), Ok(Seen::Nothing));
    let subtitles = claim
        .subtitles
        .and_then(|s| s.transfer(&plan.storage, &plan.library, &file.path, copied.as_deref()));
    Ok(Imported {
        end: Some(MovieEnd::Filed {
            file,
            replaced: gives_way,
        }),
        folder_goes: listing.complete && listing.videos.iter().all(gone),
        subtitles,
    })
}

/// The file an earlier run of this import put in the library, by what the grab's row says of it.
fn finished(plan: &Plan, videos: &[Video]) -> Result<Option<Placed>, ImportError> {
    let Some(placing) = &plan.placing else {
        return Ok(None);
    };
    finish(&plan.library, &plan.storage, placing, videos).map_err(io_error(
        "cannot read the library",
        &plan.library.join(&placing.path),
    ))
}

/// The file that is in the movie's folder under a name this module gives, the largest that is not
/// `taken`. No row says that fusenet put it there, so it is a person's.
fn adopt(plan: &Plan, folder: &str) -> io::Result<Option<MovieFile>> {
    let of_name = |stem: &str| named_quality(stem).filter(|_| after_folder(stem, folder));
    largest_in(&plan.library.join(folder), folder, &plan.taken, of_name)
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

pub(crate) fn custom_stem(
    format: Option<&fusenet::NamePattern>,
    folder: &str,
    title: &str,
    year: Option<u16>,
    tmdb: u32,
    quality: Quality,
) -> Option<String> {
    format?.render(&[
        ("movie", folder),
        ("title", title),
        (
            "year",
            &year.map_or_else(|| "unknown".to_owned(), |year| year.to_string()),
        ),
        ("tmdb", &tmdb.to_string()),
        ("quality", &quality.to_string()),
    ])
}

fn target(plan: &Plan, folder: &str, video: &Video, copy: u32) -> PathBuf {
    movie_path(
        plan.stem.as_deref(),
        folder,
        plan.quality,
        video.extension,
        copy,
    )
}

/// Where a video goes, below the library: `Dune (2021)/Dune (2021) [1080p WEB-DL].mkv`, and ` (2)`
/// before the quality for the second `copy`. The folder's name is cut when the whole is too long for
/// one.
pub(crate) fn movie_path(
    stem: Option<&str>,
    folder: &str,
    quality: Quality,
    extension: &str,
    copy: u32,
) -> PathBuf {
    if let Some(stem) = stem.and_then(fusenet::folder_name) {
        let tail = format!("{}.{}", copy_mark(copy), extension);
        return Path::new(folder)
            .join(format!("{}{tail}", cut(&stem, MAX_NAME_BYTES - tail.len())));
    }
    let tail = format!("{} [{}].{}", copy_mark(copy), quality, extension);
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
