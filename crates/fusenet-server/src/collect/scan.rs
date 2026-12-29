//! A snapshot of one page of an existing library. Only names returned by the local
//! directory walk are used for paths, even when matching an external catalogue.

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use fusenet_tv::release::{Numbering, parse};
use sha2::{Digest, Sha256};

use super::files::{is_folder, list_videos, named_quality};
use crate::store::{EpisodeFile, MovieFile};

pub(crate) const PAGE: usize = 8;

#[derive(Debug)]
pub(crate) struct Folder {
    pub name: String,
    pub videos: Vec<EpisodeFile>,
    root: PathBuf,
    movies: bool,
    stamp: [u8; 32],
}

/// A folder may change while the catalogue answers, or while earlier rows are imported.
pub(crate) struct Review {
    pub root_id: Option<i64>,
    root: PathBuf,
    name: String,
    movies: bool,
    stamp: [u8; 32],
}

impl Review {
    pub async fn unchanged(self, default: &Path) -> bool {
        if self.root_id.is_none() && default != self.root {
            return false;
        }
        tokio::task::spawn_blocking(move || {
            let ready = if self.root_id.is_some() {
                super::Library::valid_root(&self.root)
            } else {
                is_folder(&self.root)
            };
            ready
                && read(&self.root, self.name, self.movies)
                    .is_ok_and(|folder| folder.stamp == self.stamp)
        })
        .await
        .unwrap_or(false)
    }
}

impl Folder {
    pub fn reviewed(&self, root_id: Option<i64>) -> Review {
        Review {
            root_id,
            root: self.root.clone(),
            name: self.name.clone(),
            movies: self.movies,
            stamp: self.stamp,
        }
    }

    pub fn episodes(&self) -> HashMap<(u16, u16), EpisodeFile> {
        let mut files = HashMap::new();
        let mut ambiguous = std::collections::HashSet::new();
        for video in &self.videos {
            let Some(stem) = video.path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Some(Numbering::Episodes { season, episodes }) = parse(stem).map(|v| v.numbering)
            {
                for number in episodes {
                    let key = (season, number);
                    if files.insert(key, video.clone()).is_some() {
                        ambiguous.insert(key);
                    }
                }
            }
        }
        files.retain(|key, _| !ambiguous.contains(key));
        files
    }

    pub fn movie(&self, index: usize) -> Option<MovieFile> {
        let v = self.videos.get(index)?;
        Some(MovieFile {
            path: v.path.clone(),
            size: v.size,
            quality: v.quality,
        })
    }
}

pub(crate) struct Scan {
    pub folders: Vec<Folder>,
    pub total: usize,
    pub stamp: String,
}

pub(super) fn importable(name: &str) -> bool {
    !name.starts_with('.') && fusenet::folder_name(name).as_deref() == Some(name)
}

pub(crate) fn folders(root: &Path) -> io::Result<Vec<String>> {
    if !is_folder(root) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut names = vec![];
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !entry.file_type()?.is_dir() || !importable(&name) {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

pub(super) fn quality(relative: &Path, movies: bool) -> fusenet_tv::Quality {
    let stem = relative
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    named_quality(stem)
        .or_else(|| {
            if movies {
                fusenet_tv::movie::parse(stem).map(|r| r.quality)
            } else {
                parse(stem).map(|r| r.quality)
            }
        })
        .unwrap_or_default()
}

// An empty folder can be the entire basis for forgetting a missing file.
// App migrations also preview titles that have no local folder yet.
fn directory_id(path: &Path) -> io::Result<Option<(u64, u64)>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(Some((meta.dev(), meta.ino()))),
        Ok(_) => Err(io::ErrorKind::NotADirectory.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn read(root: &Path, name: String, movies: bool) -> io::Result<Folder> {
    if !importable(&name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let folder = root.join(&name);
    let location = || -> io::Result<_> {
        let library = directory_id(root)?.ok_or(io::ErrorKind::NotFound)?;
        Ok((library, directory_id(&folder)?))
    };
    let before = location()?;
    let listing = list_videos(&folder)?;
    if !listing.complete {
        return Err(io::Error::other("Too many entries"));
    }
    let mut videos = Vec::new();
    for video in listing.videos {
        let relative = video.path.strip_prefix(root).map_err(io::Error::other)?;
        if video.size == 0
            || relative.to_str().is_none()
            || relative
                .iter()
                .any(|part| part.as_encoded_bytes().starts_with(b"."))
        {
            continue;
        }
        let quality = quality(relative, movies);
        videos.push(EpisodeFile {
            path: relative.to_owned(),
            size: video.size,
            quality,
        });
    }
    let mut digest = Sha256::new();
    for (dev, ino) in [Some(before.0), before.1].into_iter().flatten() {
        digest.update(dev.to_le_bytes());
        digest.update(ino.to_le_bytes());
    }
    digest.update(name.as_bytes());
    digest.update([0]);
    for file in &videos {
        digest.update(file.path.as_os_str().as_encoded_bytes());
        digest.update([0]);
        digest.update(file.size.to_le_bytes());
        let meta = std::fs::symlink_metadata(root.join(&file.path))?;
        if !meta.is_file() || meta.len() != file.size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for n in [
            meta.dev(),
            meta.ino(),
            meta.mtime() as u64,
            meta.mtime_nsec() as u64,
        ] {
            digest.update(n.to_le_bytes())
        }
    }
    if location()? != before {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Folder {
        name,
        videos,
        root: root.to_owned(),
        movies,
        stamp: digest.finalize().into(),
    })
}

pub(crate) fn page(
    root: PathBuf,
    movies: bool,
    start: usize,
    focus: Option<String>,
) -> io::Result<Scan> {
    if focus.is_some() && !super::Library::valid_root(&root) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut names = folders(&root)?;
    if let Some(focus) = focus {
        // Only a local entry may become a path, even if the form came from a previous check.
        let index = names
            .binary_search(&focus)
            .map_err(|_| io::ErrorKind::NotFound)?;
        return selected(root, movies, vec![names.swap_remove(index)], 0);
    }
    selected(root, movies, names, start)
}

pub(crate) fn selected(
    root: PathBuf,
    movies: bool,
    names: Vec<String>,
    start: usize,
) -> io::Result<Scan> {
    if !is_folder(&root) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let total = names.len();
    let mut digest = Sha256::new();
    digest.update(root.as_os_str().as_encoded_bytes());
    digest.update([0, u8::from(movies)]);
    let mut folders = Vec::new();
    for name in names.into_iter().skip(start).take(PAGE) {
        let folder = read(&root, name, movies)?;
        digest.update(folder.stamp);
        folders.push(folder);
    }
    Ok(Scan {
        folders,
        total,
        stamp: digest
            .finalize()
            .iter()
            .map(|n| format!("{n:02x}"))
            .collect(),
    })
}
