//! The files of an import: the videos of a finished job, and putting one in a library without ever
//! replacing another. Everything here is blocking file work, and none of it reads the database.

pub(crate) mod entry;
pub use super::subtitles::Incoming;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use fusenet_tv::Quality;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, RenameFlags, openat, unlinkat};
use rustix::io::Errno;

use super::{INCOMING, REPLACED};
use crate::unfollowed::FOLDER;

/// The extensions of a video, in lower case.
pub const VIDEO_EXTENSIONS: [&str; 6] = ["mkv", "mp4", "m4v", "avi", "ts", "wmv"];

/// A video whose name has the word `sample` is a sample, and is left out, when it is smaller.
const SAMPLE_BELOW_BYTES: u64 = 300 * 1_000_000;

/// How deep below the job's folder a video is looked for.
pub(crate) const MAX_DEPTH: usize = 8;

/// How many directory entries of a job's folder are looked at.
pub(crate) const MAX_ENTRIES: usize = 10_000;

/// The longest name a file gets, in bytes.
pub const MAX_NAME_BYTES: usize = 255;

/// How much of two files is compared at a time.
const COMPARED_BYTES: usize = 1 << 20;

/// What the listing of a job's folder found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// The videos, by path.
    pub videos: Vec<Video>,
    /// Whether every entry of the folder was looked at: none was below [`MAX_DEPTH`] folders,
    /// and there were no more than [`MAX_ENTRIES`].
    pub complete: bool,
}

/// A video file of the job's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Video {
    /// Where it is.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
    /// The extension a library file of it gets, from [`VIDEO_EXTENSIONS`].
    pub extension: &'static str,
    /// Matching subtitles from a complete, unambiguous listing.
    pub subtitles: Option<Incoming>,
}

/// The videos below `root`: regular files with a video extension, up to [`MAX_DEPTH`] folders
/// down and [`MAX_ENTRIES`] entries looked at, by path, and whether that was every entry. A link
/// is not followed and is no video. A sample is left out. A missing job folder has no videos.
/// A link in its place is an error so the import waits for the real folder.
pub fn list_videos(root: &Path) -> io::Result<Listing> {
    match rustix::fs::open(root, FOLDER, Mode::empty()) {
        Ok(folder) => list_open(root, &folder),
        Err(Errno::NOENT) => Ok(Listing {
            videos: Vec::new(),
            complete: true,
        }),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn list_open(root: &Path, folder: &OwnedFd) -> io::Result<Listing> {
    let mut listing = Listing {
        videos: Vec::new(),
        complete: true,
    };
    let mut looked = 0;
    let mut subtitles = Vec::new();
    visit(
        folder,
        root,
        root,
        0,
        &mut looked,
        &mut listing,
        &mut subtitles,
    )?;
    if listing.complete {
        subtitles.sort();
        super::subtitles::attach(folder, root, &mut listing.videos, subtitles);
    }
    listing.videos.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(listing)
}

/// Open each child through its parent. Recursion holds at most MAX_DEPTH + 1 folders.
fn visit(
    folder: &OwnedFd,
    root: &Path,
    dir: &Path,
    depth: usize,
    looked: &mut usize,
    listing: &mut Listing,
    subtitles: &mut Vec<PathBuf>,
) -> io::Result<()> {
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        *looked += 1;
        if *looked > MAX_ENTRIES {
            tracing::warn!(folder = %root.display(), "a finished folder has more entries than are looked at");
            listing.complete = false;
            break;
        }
        let extension = video_extension(Path::new(name));
        let subtitle = super::subtitles::recognized(Path::new(name));
        if extension.is_none() && !subtitle && entry.file_type() == FileType::RegularFile {
            continue;
        }
        let info = rustix::fs::statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let path = dir.join(name);
        match FileType::from_raw_mode(info.st_mode) {
            FileType::Directory if depth < MAX_DEPTH => {
                let below = openat(folder, name, FOLDER, Mode::empty())?;
                visit(&below, root, &path, depth + 1, looked, listing, subtitles)?;
                if *looked > MAX_ENTRIES {
                    break;
                }
            }
            FileType::Directory => listing.complete = false,
            FileType::RegularFile if subtitle && info.st_nlink == 1 => subtitles.push(path),
            FileType::RegularFile => {
                let Some(extension) = extension else { continue };
                let size = u64::try_from(info.st_size).map_err(io::Error::other)?;
                if !is_sample(path.strip_prefix(root).unwrap_or(&path), size) {
                    listing.videos.push(Video {
                        path,
                        size,
                        extension,
                        subtitles: None,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The extension of `path` if it is one of [`VIDEO_EXTENSIONS`], in the spelling of the list.
pub fn video_extension(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    VIDEO_EXTENSIONS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(extension))
}

/// Whether a file at `relative`, below the job's folder, is a sample: a name on its way, the
/// file's or a folder's, has the word `sample`, and the file is small.
pub(super) fn is_sample(relative: &Path, size: u64) -> bool {
    size < SAMPLE_BELOW_BYTES
        && relative.components().any(|component| match component {
            Component::Normal(name) => name
                .to_string_lossy()
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.eq_ignore_ascii_case("sample")),
            _ => false,
        })
}

/// `text` made a safe name of at most `max` bytes, or nothing if none is left.
pub fn cut(text: &str, max: usize) -> String {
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

/// Puts the file `from` at `to`, which holds nothing but the same file, byte for byte: that is the
/// same import made before, and `from`, if it is still there, is taken away. A rename, or across
/// filesystems a copy to a name of its own, an fsync, a rename and the removal of `from`, so that
/// `to` is never half a file. Neither rename replaces anything: `ErrorKind::AlreadyExists` when
/// something else is at `to`, or took the name meanwhile, and when `to` is `from` itself by another
/// name. Whether the same bytes at `to` are an earlier run's is for the caller to know.
pub fn place(from: &Path, to: &Path, size: u64) -> io::Result<()> {
    place_with_copy(from, to, size).map(drop)
}

/// A rename preserves the original identity. A copy supplies the identity
/// of the file we published so its subtitles can follow it across disks.
pub(crate) fn place_with_copy(from: &Path, to: &Path, size: u64) -> io::Result<Option<String>> {
    match fs::symlink_metadata(to) {
        Ok(have)
            if have.is_file()
                && have.len() == size
                && !one_file(from, to)?
                && same_or_gone(from, to)? =>
        {
            return match fs::remove_file(from) {
                Ok(()) => Ok(Some(entry::identity(&have))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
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
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            copy_over(from, to).map(Some)
        }
        other => other.map(|()| None),
    }
}

/// Whether `from` is the file at `to`, by its bytes, or is not there any more. It is read only when
/// the two have one size, which is when a crash came between a copy and the removal of `from`.
fn same_or_gone(from: &Path, to: &Path) -> io::Result<bool> {
    let from = match File::open(from) {
        Ok(from) => from,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    let to = File::open(to)?;
    let ids = [from.metadata()?, to.metadata()?].map(|file| (file.dev(), file.ino()));
    if ids[0] == ids[1] {
        return Ok(true);
    }
    let mut from = BufReader::with_capacity(COMPARED_BYTES, from);
    let mut to = BufReader::with_capacity(COMPARED_BYTES, to);
    loop {
        let (a, b) = (from.fill_buf()?, to.fill_buf()?);
        let len = a.len().min(b.len());
        if len == 0 {
            return Ok(a.len() == b.len());
        }
        if a[..len] != b[..len] {
            return Ok(false);
        }
        from.consume(len);
        to.consume(len);
    }
}

/// Whether `a` and `b` are two names of one file, so that moving or removing the one takes the other
/// away: a folder on the way is a link, or the filesystem knows no case. A hard link has a name of its
/// own, which stays when another goes, and is no such file.
///
/// Names that differ in case only are looked up in the listing of their folder, which has both when
/// they are two files. The numbers of the files do not decide there: a network share and Unraid's
/// user shares may make them up, and give one file two.
pub fn one_file(a: &Path, b: &Path) -> io::Result<bool> {
    let there = |path: &Path| match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error)
            if [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory].contains(&error.kind()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    };
    let (Some(found_a), Some(found_b)) = (there(a)?, there(b)?) else {
        return Ok(false);
    };
    let (a, b) = (resolved(a)?, resolved(b)?);
    if a == b {
        return Ok(true);
    }
    if let Some((folder, names)) = parts_by_case(&a, &b) {
        let mut listed = [false; 2];
        for entry in fs::read_dir(folder)? {
            let name = entry?.file_name();
            for (listed, one) in listed.iter_mut().zip(names) {
                *listed |= name == one;
            }
        }
        return Ok(listed != [true; 2]);
    }
    let id = |found: &fs::Metadata| (found.dev(), found.ino());
    Ok(id(&found_a) == id(&found_b) && found_a.nlink() == 1)
}

/// `path` with every link in its folder followed, and its own name as it is.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    let folder = fs::canonicalize(path.parent().unwrap_or(path))?;
    Ok(path
        .file_name()
        .map_or_else(|| folder.clone(), |name| folder.join(name)))
}

/// Where two paths that differ in case only part: the folder, and the name each has in it. `None` for
/// paths that differ in more, or in nothing.
fn parts_by_case<'a>(a: &'a Path, b: &'a Path) -> Option<(PathBuf, [&'a OsStr; 2])> {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    if lower(a) != lower(b) {
        return None;
    }
    let mut folder = PathBuf::new();
    for (one, other) in a.components().zip(b.components()) {
        if one != other {
            return Some((folder, [one.as_os_str(), other.as_os_str()]));
        }
        folder.push(one);
    }
    None
}

/// The size of the regular file at `path`, itself and not where a link leads, or why there is none.
pub fn look(path: &Path) -> io::Result<Seen> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_file() => Ok(Seen::File(found.len())),
        Ok(_) => Ok(Seen::NoFile),
        Err(error)
            if [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory].contains(&error.kind()) =>
        {
            Ok(Seen::Nothing)
        }
        Err(error) => Err(error),
    }
}

/// What [`look`] sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// A regular file of this size.
    File(u64),
    /// Something that is no regular file: a link, a folder.
    NoFile,
    /// Nothing has the name.
    Nothing,
}

/// Makes sure that the file at `path`, of `size` bytes, is whole and on the disk, with its name,
/// before the one it replaces goes.
pub fn make_sure_of(path: &Path, size: u64) -> io::Result<()> {
    if look(path)? != Seen::File(size) {
        return Err(io::Error::other(format!(
            "it is not a file of {size} bytes"
        )));
    }
    File::open(path)?.sync_all()?;
    path.parent().map_or(Ok(()), sync_folder)
}

/// Puts the names in `folder` on the disk. Some network shares have no such sync and refuse it, and
/// then the names are as safe as they get: a file that waited for it would wait for ever.
fn sync_folder(folder: &Path) -> io::Result<()> {
    match File::open(folder)?.sync_all() {
        Err(error) if has_no(&error) => Ok(()),
        other => other,
    }
}

/// Whether the filesystem says that it does not have what was asked of it.
pub(super) fn has_no(error: &io::Error) -> bool {
    let errors = [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP];
    Errno::from_io_error(error).is_some_and(|error| errors.contains(&error))
}

/// The copy of [`place`] across filesystems. It is not begun when the target's filesystem has
/// less room than the file needs: `ErrorKind::StorageFull`, and nothing is written.
fn copy_over(from: &Path, to: &Path) -> io::Result<String> {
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
    let placed = fs::copy(from, &part).and_then(|_| {
        let staged = File::open(&part)?;
        staged.sync_all()?;
        let stamp = entry::identity(&staged.metadata()?);
        crash_point!("mid_library_copy");
        rename_new(&part, to)?;
        Ok(stamp)
    });
    if placed.is_err() {
        let _ = fs::remove_file(&part);
    }
    let stamp = placed?;
    if let Some(parent) = to.parent() {
        sync_folder(parent)?;
    }
    crash_point!("after_library_copy");
    fs::remove_file(from)?;
    Ok(stamp)
}

/// Renames `from` to `to` in one step unless something is at `to`, and fails with
/// `ErrorKind::AlreadyExists` then. On a filesystem whose rename cannot refuse, a hard link,
/// which refuses the same way, puts the file at `to` and `from` is removed after.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let renamed = rustix::fs::renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE);
    match renamed.map_err(io::Error::from) {
        Err(error) if has_no(&error) => {
            fs::hard_link(from, to)?;
            fs::remove_file(from)
        }
        other => other,
    }
}

/// Whether `path` is a folder itself, and not a link to one.
pub fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

/// Refuse a link or an ordinary file where a library import needs a directory.
pub fn check_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => Ok(()),
        Ok(_) => Err(io::ErrorKind::NotADirectory.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The quality in the brackets that end a name an import gave: `720p HDTV` of
/// `Show - S01E01 - Pilot [720p HDTV]`.
pub fn named_quality(stem: &str) -> Option<Quality> {
    let (_, quality) = stem.strip_suffix(']')?.rsplit_once(" [")?;
    quality.parse().ok()
}

/// Removes the finished folder of a job whose videos are in the library. It does so
/// only for a folder that sits directly in an [`INCOMING`] folder, whatever the row of the job says:
/// that of the library, or of the one it was before the category's folder changed. The folder of
/// the files that gave way is no job's.
pub fn remove_finished(storage: &Path) -> io::Result<()> {
    if storage.parent().and_then(Path::file_name) != Some(OsStr::new(INCOMING))
        || storage.file_name() == Some(OsStr::new(REPLACED))
    {
        return Ok(());
    }
    // A collision or an ambiguous match can leave a subtitle even after
    // every video has gone. Keep the original folder in that case.
    let mut left = MAX_ENTRIES;
    let mut subtitle = false;
    match super::inventory::walk(storage, &mut left, |name, _| {
        subtitle |= super::subtitles::recognized(name);
        !subtitle
    }) {
        Ok(true) if !subtitle => {
            // The listing is a snapshot. Recheck each name while emptying
            // so a late-arriving subtitle cannot go with the job's metadata.
            let parent =
                super::inventory::directory(storage.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let name = storage.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            let job = openat(&parent, name, FOLDER, Mode::empty())?;
            empty_except(&job, super::subtitles::recognized, MAX_DEPTH + 1);
            unlinkat(&parent, name, AtFlags::REMOVEDIR)?;
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes `folder` with all that is in it, or as much of that as goes, and then says what the first
/// error was. On Unraid's user shares, as on any FUSE filesystem, a file that is open as it is removed
/// stays under a hidden name until it is closed, and so does its folder. One that is not there is
/// removed. A link goes, and what it leads to stays, also where the link cannot go.
pub(crate) fn remove_folder(folder: &Path) -> io::Result<()> {
    let first = match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => error,
        _ => return Ok(()),
    };
    if let Ok(open) = rustix::fs::open(folder, FOLDER, Mode::empty()) {
        empty(&open);
    }
    fs::remove_dir(folder).map_err(|_| first)
}

/// Removes what goes of all that is in the open folder. Each name is reached from the folder that is
/// open, so one on the way that is swapped for a link meanwhile leads nowhere else.
fn empty(folder: &OwnedFd) {
    empty_except(folder, |_| false, usize::MAX);
}

fn empty_except(folder: &OwnedFd, keep: fn(&Path) -> bool, depth: usize) {
    let Ok(entries) = Dir::read_from(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if [c".", c".."].contains(&name)
            || keep(Path::new(OsStr::from_bytes(name.to_bytes())))
            || unlinkat(folder, name, AtFlags::empty()).is_ok()
        {
            continue;
        }
        if depth > 0
            && let Ok(below) = openat(folder, name, FOLDER, Mode::empty())
        {
            empty_except(&below, keep, depth - 1);
            let _ = unlinkat(folder, name, AtFlags::REMOVEDIR);
        }
    }
}

#[cfg(test)]
mod tests;
