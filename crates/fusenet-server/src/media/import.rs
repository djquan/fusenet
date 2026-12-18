//! Publish one unambiguous video under the configured series root. A retry after a
//! crash between publication and the database commit checks every byte before adoption.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use fusenet_config::FileMode;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RawMode};
use rustix::io::Errno;

use crate::domain::{
    NzoId,
    media::{Episode, NewEpisodeFile},
};
use crate::store::Store;
use crate::unfollowed::{FOLDER, READ, regular};

pub(crate) fn season_folder(episode: &Episode) -> String {
    format!("Season {:02}", episode.season_number)
}

fn video_name(episode: &Episode, extension: &str) -> String {
    format!(
        "S{:02}E{:02}.{extension}",
        episode.season_number, episode.episode_number
    )
}

pub(crate) async fn retry_available(store: &Store, id: i64) -> bool {
    let Ok(plan) = store.placement(id).await else {
        return false;
    };
    if plan.imported {
        return false;
    }
    tokio::task::spawn_blocking(move || {
        let (source, extension) = video(&fs::open(&plan.source, FOLDER, Mode::empty())?, 0)?;
        if source.metadata()?.len() == 0 {
            return Ok(false);
        }
        let relative = Path::new(&plan.series).join(season_folder(&plan.episode));
        fs::open(&plan.root, FOLDER, Mode::empty())?;
        let dir = match descend(&plan.root, &relative, None) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e),
        };
        let name = video_name(&plan.episode, &extension);
        Ok(matches!(
            fs::statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        ))
    })
    .await
    .is_ok_and(|outcome| outcome.unwrap_or(false))
}

pub async fn run(
    store: &Store,
    episode_id: i64,
    permissions: Option<FileMode>,
) -> Result<(), String> {
    let plan = store
        .placement(episode_id)
        .await
        .map_err(|e| e.to_string())?;
    if plan.imported {
        return Ok(());
    }
    let grab = plan.grab;
    let result = tokio::task::spawn_blocking(move || {
        let season = season_folder(&plan.episode);
        let (mut source, extension) = video(&fs::open(&plan.source, FOLDER, Mode::empty())?, 0)?;
        let name = video_name(&plan.episode, &extension);
        let dir = descend(
            &plan.root,
            &Path::new(&plan.series).join(&season),
            Some(permissions.map_or(0o700, FileMode::bits)),
        )?;
        let size = publish(
            &mut source,
            &dir,
            &name,
            permissions.map_or(0o600, FileMode::bits) & 0o666,
        )?;
        Ok::<_, io::Error>(NewEpisodeFile {
            series_id: plan.episode.series_id,
            episode_id,
            relative_path: format!("{season}/{name}"),
            quality: plan.quality,
            size,
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string());
    let status = result.as_ref().map(|_| ()).map_err(Clone::clone);
    store
        .record_import(grab, result)
        .await
        .map_err(|e| e.to_string())?;
    status
}

pub async fn missing_files(store: &Store) -> Result<Vec<(i64, String)>, String> {
    let paths = store.library_paths().await.map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .filter_map(|(id, root, path, size)| {
                let valid = path
                    .parent()
                    .and_then(|p| descend(&root, p, None).ok())
                    .and_then(|dir| {
                        regular(fs::openat(&dir, path.file_name()?, READ, Mode::empty()).ok()?).ok()
                    })
                    .and_then(|file| file.metadata().ok())
                    .is_some_and(|m| m.len() == size);
                (!valid).then(|| (id, root.join(path).display().to_string()))
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

fn descend(root: &Path, relative: &Path, create: Option<u32>) -> io::Result<OwnedFd> {
    let mut dir = fs::open(root, FOLDER, Mode::empty())?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let mut created = false;
        if create.is_some() {
            match fs::mkdirat(&dir, name, Mode::RWXU) {
                Ok(()) => created = true,
                Err(Errno::EXIST) => (),
                Err(e) => return Err(e.into()),
            }
        }
        dir = fs::openat(&dir, name, FOLDER, Mode::empty())?;
        if created && let Some(bits) = create {
            fs::fchmod(&dir, Mode::from_raw_mode(bits as RawMode))?;
        }
    }
    Ok(dir)
}

fn video(dir: &OwnedFd, depth: u8) -> io::Result<(File, String)> {
    let mut selected = None;
    find_video(dir, depth, &mut selected)?;
    selected.ok_or_else(|| io::Error::other("No video was found in the completed download."))
}

fn find_video(dir: &OwnedFd, depth: u8, selected: &mut Option<(File, String)>) -> io::Result<()> {
    if depth > 32 {
        return Err(io::Error::other("The video folder is too deeply nested."));
    }
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        let stat = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => find_video(
                &fs::openat(dir, name, FOLDER, Mode::empty())?,
                depth + 1,
                selected,
            )?,
            FileType::RegularFile => {
                let Some(ext) = Path::new(name).extension().and_then(OsStr::to_str) else {
                    continue;
                };
                let Some(known) = [
                    "mkv", "mp4", "m4v", "avi", "mov", "ts", "webm", "mpg", "mpeg",
                ]
                .into_iter()
                .find(|s| ext.eq_ignore_ascii_case(s)) else {
                    continue;
                };
                if selected.is_some() {
                    return Err(io::Error::other(
                        "More than one video was found. Leave one video and retry.",
                    ));
                }
                *selected = Some((
                    regular(fs::openat(dir, name, READ, Mode::empty())?)?,
                    known.to_owned(),
                ));
            }
            _ => (),
        }
    }
    Ok(())
}

fn publish(source: &mut File, dir: &OwnedFd, name: &str, bits: u32) -> io::Result<u64> {
    let size = source.metadata()?.len();
    if size == 0 {
        return Err(io::Error::other("The video is empty."));
    }
    match fs::openat(dir, name, READ, Mode::empty()) {
        Ok(file) => {
            let mut file = regular(file)?;
            if file.metadata()?.len() == size && same_bytes(source, &mut file, size)? {
                return Ok(size);
            }
            return Err(io::Error::other(
                "A different file already exists at the destination.",
            ));
        }
        Err(Errno::NOENT) => (),
        Err(e) => return Err(e.into()),
    }
    let temp = format!(
        ".{}.part",
        NzoId::generate().map_err(|_| io::Error::other("Cannot name the temporary file."))?
    );
    let mut file = File::from(fs::openat(
        dir,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let result = (|| {
        if io::copy(source, &mut file)? != size {
            return Err(io::Error::other("The video changed while copying."));
        }
        fs::fchmod(&file, Mode::from_raw_mode(bits as RawMode))?;
        file.sync_all()?;
        fs::linkat(dir, temp.as_str(), dir, name, AtFlags::empty())?;
        fs::fsync(dir)?;
        Ok(size)
    })();
    let _ = fs::unlinkat(dir, temp.as_str(), AtFlags::empty());
    result
}

fn same_bytes(left: &mut File, right: &mut File, mut remaining: u64) -> io::Result<bool> {
    let mut a = [0u8; 16384];
    let mut b = [0u8; 16384];
    while remaining > 0 {
        let n = remaining.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..n])?;
        right.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TempDir;
    use std::os::unix::fs::symlink;

    #[test]
    fn placement_rejects_links_and_ambiguous_sources_and_adopts_only_identical_bytes() {
        let temp = TempDir::new("import-paths");
        let root = temp.path();
        let dir = fs::open(root, FOLDER, Mode::empty()).unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        symlink("real", root.join("fake")).unwrap();
        assert!(descend(root, Path::new("fake/Season 01"), Some(0o700)).is_err());
        assert!(!root.join("real/Season 01").exists());
        assert!(descend(root, Path::new("../escape"), None).is_err());
        std::fs::write(root.join("other.txt"), b"test").unwrap();
        symlink("other.txt", root.join("fake.mkv")).unwrap();
        assert!(video(&dir, 0).is_err());
        std::fs::write(root.join("real/video.MKV"), b"test").unwrap();
        let (mut source, ext) = video(&dir, 0).unwrap();
        assert_eq!(ext, "mkv");
        assert!(publish(&mut source, &dir, "fake.mkv", 0o600).is_err());
        std::fs::write(root.join("different.mp4"), b"fail").unwrap();
        assert!(video(&dir, 0).is_err());
        assert!(publish(&mut source, &dir, "different.mp4", 0o600).is_err());
        assert_eq!(std::fs::read(root.join("different.mp4")).unwrap(), b"fail");
        let mut src = File::open(root.join("real/video.MKV")).unwrap();
        assert_eq!(publish(&mut src, &dir, "other.txt", 0o600).unwrap(), 4);
    }
}
