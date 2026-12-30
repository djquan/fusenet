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
//!
//! An episode that has a file keeps it unless the release beats it, and the file is as it was
//! recorded, or a person picked the release (`collect::stand`). The new one then gets a name no file has: ` (2)` before its quality when the first is
//! taken. The import touches no file that is in the library. It says which ones gave way, and
//! `collect::replaced` moves them once the episodes have the new ones.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::release::{Numbering, Release, parse, parse_as};
use fusenet_tv::title::key;
use fusenet_tv::upgrade::Picture;
use fusenet_tv::{Numbers, Quality, Scheme};

use super::model::{held_file, mapped_numbers, wish};
use super::titles;

use crate::collect::files::{
    Listing, MAX_NAME_BYTES, Video, cut, is_folder, list_videos, make_sure_of, named_quality,
    place_with_copy, video_extension,
};
use crate::collect::stand::{Has, Stand, copy_mark, reserved};
use crate::domain::EpisodeId;
use crate::store::{EpisodeFile, GaveWay, Placing, SeriesEpisodes, SeriesGrab, StoreError};

/// How many names are tried for a file that replaces another.
const NAMES_TRIED: u32 = 50;

/// An episode a job holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub id: EpisodeId,
    pub season: u16,
    pub number: u16,
    pub title: String,
    /// The file it has.
    pub has: Option<Has>,
}

/// The episodes of the show that `grab` holds, each with the file it has now. Whether the release
/// beats that file is judged as of the grab: a window that closed while the release was fetched
/// does not waste it.
pub(super) fn parts(rows: &SeriesEpisodes, grab: &SeriesGrab) -> Vec<Part> {
    let wish = wish(&rows.series);
    let picture = Picture {
        quality: grab.quality,
        revision: grab.revision,
    };
    let held = rows
        .episodes
        .iter()
        .filter(|episode| grab.episodes.contains(&episode.id));
    held.map(|episode| Part {
        id: episode.id,
        season: episode.season,
        number: episode.number,
        title: episode.title.clone(),
        has: (episode.file.as_ref().zip(held_file(episode))).map(|(file, held)| {
            Has::beside(
                file.path.clone(),
                file.size,
                &held,
                episode.age.placed,
                &wish,
                (picture, &grab.title),
                grab.grabbed,
            )
        }),
    })
    .collect()
}

/// How the names of the videos of `grab` number their episodes: as the title of its release does,
/// which is as the show was numbered when the release was chosen. A person may have changed that
/// since.
pub(super) fn naming(rows: &SeriesEpisodes, grab: &SeriesGrab) -> Naming {
    let held: BTreeSet<(u16, u16)> = (rows.episodes.iter())
        .filter(|episode| grab.episodes.contains(&episode.id))
        .map(|episode| (episode.season, episode.number))
        .collect();
    let of_grab = |numbers: &Numbers| {
        parse_as(&grab.title, numbers.scheme()).is_some_and(|release| match release.numbering {
            Numbering::Season { season } => held.iter().all(|&key| {
                numbers
                    .scene()
                    .source(key)
                    .is_some_and(|(of, _)| of == season)
            }),
            _ => (numbers.episodes(&release, None))
                .is_some_and(|named| named.into_iter().collect::<BTreeSet<_>>() == held),
        })
    };
    let numbers = |scheme| mapped_numbers(rows, scheme, &grab.scene);
    let own = rows.series.numbering;
    let others = Scheme::ALL.into_iter().filter(|scheme| *scheme != own);
    let numbers = [own]
        .into_iter()
        .chain(others)
        .map(numbers)
        .find(of_grab)
        .unwrap_or_else(|| numbers(own));
    Naming {
        titles: titles::of_files(&rows.series, &rows.titles),
        numbers,
    }
}

/// How the names of a job's videos are read.
#[derive(Debug, Default)]
pub(super) struct Naming {
    /// The keys of the show's titles.
    pub titles: Vec<String>,
    /// Which episodes their numbers are.
    pub numbers: Numbers,
}

/// What an import is asked to do.
pub(super) struct Plan {
    /// The naming rule in effect for new placements.
    pub format: Option<fusenet::NamePattern>,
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
    /// Whether a person picked the release: then it is filed, beside a file that is not fusenet's.
    pub is_picked: bool,
    /// How the names of the videos number their episodes.
    pub naming: Naming,
    /// What an earlier run of this import was about to put in the library: the files that are the
    /// job's own when they are found there.
    pub placing: Vec<Placing>,
    /// The files below the library that a file which replaces another is never put at nor taken for:
    /// those the show's episodes have, and those that gave way and have not left yet.
    pub taken: BTreeSet<PathBuf>,
}

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Imported {
    /// The file each imported episode has, in the order of the episodes. A file that holds two
    /// episodes is on both.
    pub files: Vec<(EpisodeId, EpisodeFile)>,
    pub subtitles: HashMap<PathBuf, crate::collect::subtitles::Set>,
    /// The episodes that have the file that was in the library where the job's would go. It is a
    /// person's, so no release takes its place by itself.
    pub found: Vec<(EpisodeId, EpisodeFile)>,
    /// The episodes of the job that it was to bring a file for and did not.
    pub missing: Vec<(u16, u16)>,
    /// The files in the library that gave way to those of `files`.
    pub replaced: Vec<GaveWay>,
    /// The episodes that keep what a person put in the place of their file, and its size.
    pub changed: Vec<(EpisodeId, Option<u64>)>,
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
    /// An unmatched video may be the right episode under the wrong name.
    /// Keep it for manual import. An empty or metadata-only release can go.
    pub(super) fn folder_goes(&self) -> bool {
        !self.leftover
            && (!self.files.is_empty() || !self.found.is_empty() || !self.missing.is_empty())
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
    /// The grab is over, so nothing is put in the library for it.
    #[error("the grab is settled")]
    Settled,
    /// Where the files go could not be noted.
    #[error(transparent)]
    Store(#[from] StoreError),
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
/// be a folder that is there: the import makes the show's folders in it, never the library. `note`
/// keeps where each goes before the first is moved, with what [`Plan::placing`] had, so that a run
/// after a crash tells its own files from a person's.
pub(super) fn import(
    plan: &Plan,
    note: impl FnOnce(&[Placing]) -> Result<(), ImportError>,
) -> Result<Imported, ImportError> {
    let folder = fusenet::folder_name(&plan.folder)
        .ok_or_else(|| ImportError::Folder(plan.folder.clone()))?;
    match fs::metadata(&plan.library) {
        Ok(library) if library.is_dir() => {}
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(io_error("cannot read the library", &plan.library)(error));
        }
        _ => return Err(ImportError::Library(plan.library.clone())),
    }
    // The original naming mode supports libraries split across disks with directory links.
    if plan.format.is_some() {
        let show = plan.library.join(&folder);
        crate::collect::files::check_directory(&show)
            .map_err(io_error("cannot use the show folder", &show))?;
        for season in plan
            .parts
            .iter()
            .map(|part| part.season)
            .collect::<BTreeSet<_>>()
        {
            let dir = show.join(season_folder(season));
            crate::collect::files::check_directory(&dir)
                .map_err(io_error("cannot use the season folder", &dir))?;
        }
    }
    let Listing { videos, complete } = list_videos(&plan.storage)
        .map_err(io_error("cannot read the finished folder", &plan.storage))?;
    let stands: HashMap<EpisodeId, Stand> = plan
        .parts
        .iter()
        .map(|part| {
            let stand = Stand::of(part.has.as_ref(), &plan.library, plan.is_picked)
                .map_err(io_error("cannot read the library", &plan.library))?;
            Ok((part.id, stand))
        })
        .collect::<Result<_, ImportError>>()?;
    let takes = |part: &Part| {
        let stand = stands.get(&part.id);
        stand.is_some_and(|stand| matches!(stand, Stand::Open | Stand::GivesWay(_)))
    };
    let mut kept_out: HashSet<EpisodeId> = HashSet::new();
    let mut going: Vec<(&Video, Vec<&Part>, PathBuf)> = Vec::new();
    let mut placing = plan.placing.clone();
    for (video, parts) in assign(&videos, &plan.parts, &plan.naming) {
        if !parts.iter().any(|part| takes(part)) {
            continue;
        }
        match target(plan, &folder, video, &parts, &going)? {
            Some(path) => {
                if let Some(prior) = placing
                    .iter_mut()
                    .find(|p| p.path == path && p.size == video.size)
                {
                    if prior
                        .subtitles
                        .as_ref()
                        .is_some_and(|s| !s.matches_source(&plan.storage, &video.path))
                    {
                        prior.subtitles = None;
                    }
                } else {
                    placing.push(Placing {
                        path: path.clone(),
                        size: video.size,
                        subtitles: video.subtitles.clone(),
                    });
                }
                going.push((video, parts, path));
            }
            None => kept_out.extend(parts.iter().map(|part| part.id)),
        }
    }
    if placing != plan.placing {
        note(&placing)?;
        crash_point!("after_library_claim");
    }
    let mut imported = Imported::default();
    let mut placed: HashSet<&Path> = HashSet::new();
    let mut copies = HashMap::new();
    for (video, parts, path) in going {
        let to = plan.library.join(&path);
        if let Some(season_dir) = to.parent() {
            fs::create_dir_all(season_dir)
                .map_err(io_error("cannot make the folder", season_dir))?;
        }
        match place_with_copy(&video.path, &to, video.size) {
            Ok(Some(stamp)) => {
                copies.insert(path.clone(), stamp);
            }
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                kept_out.extend(parts.iter().map(|part| part.id));
                continue;
            }
            Err(error) => return Err(io_error("cannot move into the library", &to)(error)),
        }
        crash_point!("mid_library_place");
        placed.insert(&video.path);
        let file = EpisodeFile {
            path,
            size: video.size,
            quality: plan.quality,
        };
        let taking = parts.iter().filter(|part| takes(part));
        imported
            .files
            .extend(taking.map(|part| (part.id, file.clone())));
    }
    imported.leftover = !complete || videos.iter().any(|video| !placed.contains(&*video.path));
    imported.placed = placed.len();
    imported.complete = complete;
    for part in plan.parts.iter().filter(|part| takes(part)) {
        if imported.files.iter().any(|(id, _)| *id == part.id) {
            continue;
        }
        let season_dir = plan.library.join(&folder).join(season_folder(part.season));
        let there = there(plan, &folder, part, kept_out.contains(&part.id));
        match there.map_err(io_error("cannot read the folder", &season_dir))? {
            Some(There::Placed(file)) => imported.files.push((part.id, file)),
            Some(There::Found(file)) => imported.found.push((part.id, file)),
            None => imported.missing.push((part.season, part.number)),
        }
    }
    imported.files.sort_by_key(|(id, _)| *id);
    for claim in placing {
        if let Some(subtitles) = claim.subtitles
            && imported
                .files
                .iter()
                .any(|(_, file)| file.path == claim.path && file.size == claim.size)
            && let Some(set) = subtitles.transfer(
                &plan.storage,
                &plan.library,
                &claim.path,
                copies.get(&claim.path).map(String::as_str),
            )
        {
            imported.subtitles.insert(claim.path, set);
        }
    }
    for part in &plan.parts {
        match stands.get(&part.id) {
            Some(Stand::GivesWay(old))
                if !imported.replaced.iter().any(|file| file.path == old.path)
                    && let Some((_, new)) =
                        imported.files.iter().find(|(id, _)| *id == part.id) =>
            {
                let mut old = old.clone();
                crate::collect::replaced::identify(&mut old, &new.path, new.size);
                imported.replaced.push(old);
            }
            Some(Stand::Changed(size)) => imported.changed.push((part.id, *size)),
            _ => {}
        }
    }
    if !imported.replaced.is_empty() {
        for (_, file) in &imported.files {
            let path = plan.library.join(&file.path);
            make_sure_of(&path, file.size).map_err(io_error("cannot be sure of", &path))?;
        }
    }
    Ok(imported)
}

/// Where the video of `parts` goes, below the library: the place an earlier run noted for it, else the
/// first of its names that no file has and none of `going` gets. `None` when another file has the name
/// it would get. One that replaces a file, or that a person picked, gets another name then.
fn target(
    plan: &Plan,
    folder: &str,
    video: &Video,
    parts: &[&Part],
    going: &[(&Video, Vec<&Part>, PathBuf)],
) -> Result<Option<PathBuf>, ImportError> {
    let Some(&first) = parts.first() else {
        return Ok(None);
    };
    let numbers: Vec<u16> = parts.iter().map(|part| part.number).collect();
    let titles: Vec<&str> = parts.iter().map(|part| part.title.as_str()).collect();
    let season = Path::new(folder).join(season_folder(first.season));
    let is_beside = plan.is_picked || parts.iter().any(|part| part.has.is_some());
    let code = episode_code(first.season, &numbers);
    // A claim precedes the copy. The operator may have changed the naming rule since then.
    for placed in &plan.placing {
        let path = &placed.path;
        if placed.size == video.size
            && path.parent() == Some(&season)
            && video_extension(path) == Some(video.extension)
            && !plan.taken.contains(path)
            && !going.iter().any(|(_, _, to)| to == path)
            && path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| {
                    numbered_part(stem, folder)
                        .strip_prefix(&code)
                        .is_some_and(|tail| {
                            tail.is_empty() || tail.starts_with([' ', '.', '-', '_', '[', '('])
                        })
                })
        {
            return Ok(Some(path.clone()));
        }
    }
    let custom = custom_stem(
        plan.format.as_ref(),
        folder,
        &titles,
        first.season,
        &code,
        plan.quality,
    );
    for copy in 1..=if is_beside { NAMES_TRIED } else { 1 } {
        let name = if let Some(stem) = &custom {
            format!("{stem}{}.{}", copy_mark(copy), video.extension)
        } else {
            target_name(
                folder,
                first.season,
                &numbers,
                &titles,
                plan.quality,
                video.extension,
                copy,
            )
        };
        let path = season.join(name);
        if (is_beside && reserved(&path, &plan.taken)) || going.iter().any(|(_, _, to)| *to == path)
        {
            continue;
        }
        if plan
            .placing
            .iter()
            .any(|p| p.path == path && p.size == video.size)
        {
            return Ok(Some(path));
        }
        let target = plan.library.join(&path);
        match fs::symlink_metadata(&target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Some(path)),
            Ok(_) => {
                tracing::warn!(target = %target.display(), "a different file is where an episode goes");
            }
            Err(error) => return Err(io_error("cannot read", &target)(error)),
        }
    }
    Ok(None)
}

/// Which videos are which of the job's episodes: each video with the episodes its file name
/// names that the job holds, in the order of their numbers. A video whose name has no episode
/// numbering is the one episode of a job that holds one, if it is the only video. Two videos of
/// one episode: the larger is it.
fn assign<'a>(
    videos: &'a [Video],
    parts: &'a [Part],
    naming: &Naming,
) -> Vec<(&'a Video, Vec<&'a Part>)> {
    let covered =
        if naming.numbers.scheme() == Scheme::Seasons && !naming.numbers.scene().maps_seasons() {
            videos.iter().map(|video| by_season(video, parts)).collect()
        } else {
            by_numbers(videos, parts, naming)
        };
    let mut found: Vec<(&Video, Vec<&Part>)> = videos
        .iter()
        .zip(covered)
        .filter_map(|(video, covered)| {
            let covered = match covered {
                Named::As(covered) => covered,
                Named::Nothing if parts.len() == 1 && videos.len() == 1 => vec![&parts[0]],
                Named::Nothing | Named::Other => return None,
            };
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

/// What the name of a video says it is.
enum Named<'a> {
    /// These episodes of the job, which are some.
    As(Vec<&'a Part>),
    /// Other episodes than the job's, or what may be two of them.
    Other,
    /// Nothing.
    Nothing,
}

impl<'a> Named<'a> {
    fn of(covered: Option<Vec<&'a Part>>) -> Self {
        covered.map_or(Self::Other, Self::As)
    }
}

fn stem(video: &Video) -> Option<&str> {
    video.path.file_stem()?.to_str()
}

/// What a video of a show that is numbered by seasons is.
fn by_season<'a>(video: &Video, parts: &'a [Part]) -> Named<'a> {
    match stem(video).and_then(parse).map(|release| release.numbering) {
        Some(Numbering::Episodes { season, episodes }) => {
            Named::of(covers(season, &episodes, parts))
        }
        _ => Named::Nothing,
    }
}

/// What each video of a daily show or an anime is.
///
/// The files of an anime are told by the count over the seasons. When that makes none of them an
/// episode of the job, whose episodes are all of one season, they count in that season: the files of
/// `Show S2 (01-12)` may be `Show - 01` to `Show - 12`. A file with another title than the rest
/// (`Show OVA - 01`) is no episode, and neither is one of two files that have the same number and
/// the same version, which may be of two seasons.
fn by_numbers<'a>(videos: &[Video], parts: &'a [Part], naming: &Naming) -> Vec<Named<'a>> {
    let numbers = &naming.numbers;
    let read: Vec<Option<Release>> = videos
        .iter()
        .map(|video| parse_as(stem(video)?, numbers.scheme()))
        .collect();
    let counted = |release: &Release| matches!(release.numbering, Numbering::Absolute(_));
    let titles: BTreeSet<String> = (read.iter().flatten())
        .filter(|release| counted(release))
        .map(|release| key(&release.show))
        .collect();
    let titled = |release: &Release| {
        let title = key(&release.show);
        titles.len() == 1 || title.is_empty() || naming.titles.contains(&title)
    };
    let twice = |at: usize, release: &Release| {
        let mut others = read.iter().enumerate().filter(|(other, _)| *other != at);
        others.any(|(_, other)| {
            other.as_ref().is_some_and(|other| {
                (&other.numbering, other.revision) == (&release.numbering, release.revision)
                    && titled(other)
            })
        })
    };
    // A file goes in one season's folder, under a name that has one season.
    let part_of = |keys: &[(u16, u16)]| {
        let [(season, _), ..] = keys else { return None };
        let own: Vec<u16> = keys.iter().map(|(_, number)| *number).collect();
        let one_season = keys.iter().all(|(of, _)| of == season);
        covers(*season, &own, parts).filter(|_| one_season)
    };
    let say = |in_season: Option<u16>| -> Vec<Named<'a>> {
        let one = |(at, release): (usize, &Option<Release>)| {
            let Some(release) = release else {
                return Named::Nothing;
            };
            if counted(release) && (!titled(release) || twice(at, release)) {
                return Named::Other;
            }
            let named = match (&release.numbering, in_season) {
                (Numbering::Absolute(own), Some(season)) => {
                    Some(own.iter().map(|&number| (season, number)).collect())
                }
                (Numbering::Season { .. }, _) => return Named::Nothing,
                _ => numbers.episodes(release, None),
            };
            Named::of(named.and_then(|named| part_of(&named)))
        };
        read.iter().enumerate().map(one).collect()
    };
    let by_count = say(None);
    let none = !by_count.iter().any(|named| matches!(named, Named::As(_)));
    match parts {
        [first, rest @ ..] if none && rest.iter().all(|part| part.season == first.season) => {
            say(Some(first.season))
        }
        _ => by_count,
    }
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

pub(crate) fn custom_stem(
    format: Option<&fusenet::NamePattern>,
    folder: &str,
    titles: &[&str],
    season: u16,
    code: &str,
    quality: Quality,
) -> Option<String> {
    let pattern = format?;
    let title = titles
        .iter()
        .filter_map(|title| fusenet::folder_name(title))
        .collect::<Vec<_>>()
        .join(" + ");
    pattern
        .render(&[
            ("series", folder),
            ("title", &title),
            ("episode", code),
            ("season", &format!("{season:02}")),
            ("quality", &quality.to_string()),
        ])
        .filter(|stem| numbered_part(stem, folder).starts_with(code))
}

/// `Season 01`.
pub(crate) fn season_folder(season: u16) -> String {
    format!("Season {season:02}")
}

/// The name of an episode's file: `Show (2005) - S01E02 - Diversity Day [1080p WEB-DL].mkv`. A
/// file of several episodes has them all in its number, `S01E01-E02` when they follow one
/// another and `S01E01E03` when they do not, and all their titles. The show, each title and so
/// the whole name are made safe and short enough as a folder's name is (`fusenet::folder_name`):
/// the show is cut before the title when the name is too long, and a title that has no room is
/// left out. The second `copy` of a name has ` (2)` before its quality.
pub(crate) fn target_name(
    folder: &str,
    season: u16,
    numbers: &[u16],
    titles: &[&str],
    quality: Quality,
    extension: &str,
    copy: u32,
) -> String {
    let code = episode_code(season, numbers);
    let tail = format!("{} [{quality}].{extension}", copy_mark(copy));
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
fn filed(
    season_dir: &Path,
    folder: &str,
    season: u16,
    custom: impl Fn(&str) -> bool,
) -> io::Result<Vec<Filed>> {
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
        let Some(rest) = after_show(&name, folder).or_else(|| {
            let numbered = numbered_part(&name, folder);
            (custom(&name) && numbered.starts_with(&format!("S{season:02}E"))).then_some(numbered)
        }) else {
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

/// A file that is in the library for an episode the job brought no video of.
enum There {
    /// An earlier run of this import put it there, and its grab was not settled then.
    Placed(EpisodeFile),
    /// Somebody else did.
    Found(EpisodeFile),
}

/// The file in its season's folder of this show's name whose number includes the episode, with its
/// size and the quality its name says. It is the import's own when [`Plan::placing`] names it, unless
/// it `kept_out` the video that was to go there. For an episode that has a file only the import's own
/// counts.
fn there(plan: &Plan, folder: &str, part: &Part, kept_out: bool) -> io::Result<Option<There>> {
    let season = Path::new(folder).join(season_folder(part.season));
    let mut files: Vec<EpisodeFile> =
        filed(&plan.library.join(&season), folder, part.season, |name| {
            plan.format.is_some()
                || plan
                    .placing
                    .iter()
                    .any(|claim| claim.path == season.join(name))
        })?
        .into_iter()
        .filter(|file| file.episodes.contains(&part.number))
        .map(|file| EpisodeFile {
            path: season.join(file.name),
            size: file.size,
            quality: file.quality,
        })
        .collect();
    let is_own = |file: &EpisodeFile| {
        !kept_out
            && !(part.has.is_some() && plan.taken.contains(&file.path))
            && plan
                .placing
                .iter()
                .any(|p| p.path == file.path && p.size == file.size)
    };
    if let Some(own) = files.iter().position(is_own) {
        let mut placed = files.swap_remove(own);
        placed.quality = plan.quality;
        return Ok(Some(There::Placed(placed)));
    }
    let found = files.into_iter().next().filter(|_| part.has.is_none());
    Ok(found.map(There::Found))
}

/// The files that are in the library for the `episodes` (season and number) of the show whose
/// folder is `folder`, by the names an import gives, as an import that runs again finds one. It reads the
/// folders and changes nothing. The show's folder and each season's must be folders of the
/// library itself: a link is not followed, wherever it leads. What cannot be read is left out,
/// and said in the log.
pub(super) fn on_disk(
    library: &Path,
    folder: &str,
    episodes: &BTreeSet<(u16, u16)>,
    custom: bool,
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
        let files = match filed(&season_dir, folder, season, |_| custom) {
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

fn numbered_part<'a>(name: &'a str, folder: &str) -> &'a str {
    after_show(name, folder).unwrap_or_else(|| {
        name.strip_prefix(folder)
            .unwrap_or(name)
            .trim_start_matches([' ', '.', '-', '_'])
    })
}

/// What follows the show and ` - ` in a name [`target_name`] gave in the show's folder. The show
/// is `folder`, or the start of it when the name was too long for all of it.
fn after_show<'a>(name: &'a str, folder: &str) -> Option<&'a str> {
    name.rmatch_indices(" - ")
        .find(|(at, _)| folder.starts_with(&name[..*at]))
        .map(|(at, separator)| &name[at + separator.len()..])
}

#[cfg(test)]
mod tests;
