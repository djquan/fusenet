//! Only siblings of a single video can follow it. The import claim holds
//! the source names and identities. After publication the catalogue keeps
//! the identities at the new names, so retirement never adopts a user's file.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Dir, unlinkat};
use serde::{Deserialize, Serialize};

use super::files::entry::{Entry, identity, same_after_move};
use super::files::{MAX_ENTRIES, MAX_NAME_BYTES, Video, video_extension};
use super::inventory::directory;

const EXTENSIONS: [&str; 7] = ["srt", "ass", "ssa", "vtt", "sub", "idx", "sup"];
const MAX_TRACKS: usize = 32;
const MAX_BYTES: u64 = 128 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Track {
    suffix: String,
    stamp: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Set {
    video: String,
    tracks: Vec<Track>,
}

/// A video and its subtitle files as seen in the finished job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incoming {
    path: PathBuf,
    set: Set,
}

pub(crate) fn recognized(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

// A release suffix such as .trailer.srt must not attach to a shorter video name.
fn valid(suffix: &str) -> bool {
    let mut parts = suffix.rsplit('.');
    let Some(ext) = parts.next() else {
        return false;
    };
    if !EXTENSIONS.iter().any(|s| ext.eq_ignore_ascii_case(s)) {
        return false;
    }
    let mut language = false;
    for (i, tag) in parts.enumerate() {
        if i >= 4 {
            return false;
        }
        if ["forced", "default", "sdh", "cc", "hi", "foreign"]
            .iter()
            .any(|flag| tag.eq_ignore_ascii_case(flag))
        {
            continue;
        }
        let mut subtags = tag.split(['-', '_']);
        let code = subtags.next().unwrap_or_default();
        if language
            || !(2..=3).contains(&code.len())
            || !code.bytes().all(|c| c.is_ascii_alphabetic())
            || !subtags.all(|tag| {
                (2..=4).contains(&tag.len()) && tag.bytes().all(|c| c.is_ascii_alphanumeric())
            })
        {
            return false;
        }
        language = true;
    }
    true
}

/// Index once per download. Multiple video extensions with one stem, or
/// overlapping stems like "Film" and "Film.en", make a match ambiguous.
pub(super) fn attach(folder: &OwnedFd, root: &Path, videos: &mut [Video], names: Vec<PathBuf>) {
    if names.is_empty() {
        return;
    }
    let mut owners = HashMap::new();
    for (index, video) in videos.iter().enumerate() {
        owners
            .entry(video.path.with_extension(""))
            .and_modify(|owner| *owner = None)
            .or_insert(Some(index));
    }
    for name in names {
        let Some((index, suffix)) = owner(&owners, &name) else {
            continue;
        };
        let video = &mut videos[index];
        let Ok(relative) = video.path.strip_prefix(root) else {
            continue;
        };
        if relative.to_str().is_none()
            || video
                .subtitles
                .as_ref()
                .is_some_and(|s| s.count() >= MAX_TRACKS)
        {
            continue;
        }
        let read = |path: &Path| {
            let entry = Entry::at(folder.try_clone().ok()?, path, false).ok()?;
            let info = entry.info().ok()?;
            (info.nlink() == 1).then_some(info)
        };
        let Some(info) = name.strip_prefix(root).ok().and_then(read) else {
            continue;
        };
        if !(1..=MAX_BYTES).contains(&info.len()) {
            continue;
        }
        if video.subtitles.is_none() {
            let Some(video_info) = read(relative) else {
                continue;
            };
            if video_info.len() != video.size {
                continue;
            }
            video.subtitles = Some(Incoming {
                path: relative.to_owned(),
                set: Set {
                    video: identity(&video_info),
                    tracks: Vec::new(),
                },
            });
        }
        if let Some(subtitles) = &mut video.subtitles {
            subtitles.set.tracks.push(Track {
                suffix: suffix.to_owned(),
                stamp: identity(&info),
            });
        }
    }
}

fn owner<'a>(owners: &HashMap<PathBuf, Option<usize>>, path: &'a Path) -> Option<(usize, &'a str)> {
    let name = path.file_name()?.to_str()?;
    let mut found = None;
    for (pos, _) in name.rmatch_indices('.').take(5) {
        let suffix = &name[pos + 1..];
        if !valid(suffix) {
            continue;
        }
        let key = path.with_file_name(&name[..pos]);
        if let Some(owner) = owners.get(&key) {
            if found.is_some() {
                return None;
            }
            found = Some(((*owner)?, suffix));
        }
    }
    found
}

fn checked<'a>(root: &Path, path: &'a Path) -> io::Result<Entry<'a>> {
    Entry::at(directory(root)?, path, false)
}

// The destination can already contain another edition, including a video
// outside the catalogue. Check the same owner rule against this directory.
fn destination_owners(video: &Entry<'_>) -> io::Result<HashMap<PathBuf, Option<usize>>> {
    let mut owners = HashMap::new();
    for (i, entry) in Dir::read_from(&video.folder)?.enumerate() {
        if i >= MAX_ENTRIES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        let path = Path::new(name);
        if video_extension(path).is_some() {
            owners
                .entry(path.with_extension(""))
                .and_modify(|owner| *owner = None)
                .or_insert((name == video.name).then_some(0));
        }
    }
    Ok(owners)
}

impl Incoming {
    pub(crate) fn count(&self) -> usize {
        self.set.count()
    }

    pub(crate) fn matches_source(&self, storage: &Path, path: &Path) -> bool {
        path.strip_prefix(storage)
            .is_ok_and(|relative| relative == self.path)
            && checked(storage, &self.path)
                .and_then(|entry| entry.info())
                .is_ok_and(|info| info.nlink() == 1 && identity(&info) == self.set.video)
    }

    pub(crate) fn transfer(
        &self,
        storage: &Path,
        library: &Path,
        to: &Path,
        copied: Option<&str>,
    ) -> Option<Set> {
        let dest = checked(library, to).ok()?;
        let stamp = identity(&dest.info().ok()?);
        if !same_after_move(copied.unwrap_or(&self.set.video), &stamp) {
            return None;
        }
        self.set.transfer(storage, &self.path, library, to, &stamp)
    }
}

impl Set {
    pub(crate) fn count(&self) -> usize {
        self.tracks.len()
    }

    pub(crate) fn belongs_to(&self, stamp: &str) -> bool {
        self.video == stamp
    }

    pub(crate) fn transfer(
        &self,
        from_root: &Path,
        old: &Path,
        to_root: &Path,
        new: &Path,
        stamp: &str,
    ) -> Option<Self> {
        // Hold the destination directory alongside the video. A swapped
        // season directory cannot redirect a later subtitle to another video.
        let video = checked(to_root, new).ok()?;
        let info = video.info().ok()?;
        if info.nlink() != 1 || identity(&info) != stamp {
            return None;
        }
        let owners = destination_owners(&video).ok()?;
        let route = |track: &Track| {
            if !valid(&track.suffix) {
                return None;
            }
            let target = new.with_extension(&track.suffix);
            let name = Path::new(target.file_name()?);
            if name.as_os_str().len() > MAX_NAME_BYTES || owner(&owners, name).is_none() {
                return None;
            }
            Some((old.with_extension(&track.suffix), target))
        };
        // A VobSub index and its data file refer to one another. Check both
        // names before moving either, including on replay of a partial move.
        let candidates = self.tracks.iter().take(MAX_TRACKS);
        let mut blocked = HashSet::new();
        for track in candidates.clone() {
            if let Some(pair) = track.vobsub()
                && !route(track).is_some_and(|(source, target)| {
                    track.ready(from_root, &source, &video, &target)
                })
            {
                blocked.insert(pair);
            }
        }
        let mut tracks = Vec::new();
        for track in candidates {
            if track.vobsub().is_some_and(|pair| blocked.contains(pair)) {
                continue;
            }
            let Some((source, target)) = route(track) else {
                continue;
            };
            match track.move_to(from_root, &source, &video, &target) {
                Ok(stamp) => tracks.push(Track {
                    suffix: track.suffix.clone(),
                    stamp,
                }),
                Err(error) => {
                    if let Some(pair) = track.vobsub() {
                        blocked.insert(pair);
                    }
                    tracing::warn!(%error, file = %source.display(), "subtitle left in place")
                }
            }
        }
        (!tracks.is_empty()).then(|| Self {
            video: stamp.to_owned(),
            tracks,
        })
    }

    pub(crate) fn expire(&self, root: &Path, path: &Path) -> io::Result<()> {
        for track in self.tracks.iter().take(MAX_TRACKS) {
            if !valid(&track.suffix) {
                continue;
            }
            let file = path.with_extension(&track.suffix);
            let entry = checked(root, &file)?;
            if let Ok(info) = entry.info()
                && info.nlink() == 1
                && identity(&info) == track.stamp
            {
                unlinkat(&entry.folder, entry.name, AtFlags::empty())?;
            }
        }
        Ok(())
    }
}

fn sibling<'a>(video: &Entry<'_>, target: &'a Path) -> io::Result<Entry<'a>> {
    Ok(Entry {
        folder: video.folder.try_clone()?,
        name: target.file_name().ok_or(io::ErrorKind::InvalidInput)?,
    })
}

impl Track {
    fn vobsub(&self) -> Option<&str> {
        let (tags, ext) = self.suffix.rsplit_once('.').unwrap_or(("", &self.suffix));
        (ext.eq_ignore_ascii_case("idx") || ext.eq_ignore_ascii_case("sub")).then_some(tags)
    }

    fn ready(&self, root: &Path, source: &Path, video: &Entry<'_>, target: &Path) -> bool {
        match sibling(video, target).and_then(|to| to.info()) {
            Ok(info) => info.nlink() == 1 && same_after_move(&self.stamp, &identity(&info)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => checked(root, source)
                .and_then(|from| from.info())
                .is_ok_and(|info| info.nlink() == 1 && identity(&info) == self.stamp),
            Err(_) => false,
        }
    }

    fn move_to(
        &self,
        from_root: &Path,
        source: &Path,
        video: &Entry<'_>,
        target: &Path,
    ) -> io::Result<String> {
        let to = sibling(video, target)?;
        if !to.moved_here(&self.stamp) {
            let from = checked(from_root, source)?;
            let info = from.info()?;
            if info.nlink() != 1 || identity(&info) != self.stamp || info.len() > MAX_BYTES {
                return Err(io::ErrorKind::InvalidData.into());
            }
            match from.publish(&to) {
                #[cfg(target_os = "linux")]
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                    use super::files::entry::{publish_copy, stage};
                    let file = stage(&from, &to, &self.stamp, info.len())?;
                    publish_copy(&file, &to)?;
                    to.sync_folder()?;
                    let stamp = identity(&file.metadata()?);
                    if identity(&to.info()?) != stamp || identity(&from.info()?) != self.stamp {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    unlinkat(&from.folder, from.name, AtFlags::empty())?;
                    return Ok(stamp);
                }
                result => result?,
            }
        }
        to.sync_folder()?;
        let info = to.info()?;
        let stamp = identity(&info);
        if info.nlink() != 1 || !same_after_move(&self.stamp, &stamp) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(stamp)
    }
}
