//! A backup of the data (`config&name=create_backup`, HP21 of `docs/web-server/plan.md`): one
//! directory under `<data_dir>/backups/` named `fusenet-<version>-<YYYY.MM.DD_HH.MM.SS>` (UTC),
//! holding a consistent copy of the database, queued NZBs, optional `secrets.toml`, and the settings
//! file. It holds every secret there is, so the `backups/` directory and each backup are 0700 and
//! each file 0600, whatever the mode of the file it copies.
//!
//! ```text
//!   backups/                       0700
//!     fusenet-0.1.0-2027.01.15_08.00.00/      0700, made by mkdir, so a name taken is a name taken
//!       fusenet.db                 0600, VACUUM INTO a file made empty (`Store::copy_database`)
//!       nzb/<content>.nzb          0600, once per queued NZB, in a 0700 directory if needed
//!       secrets.toml               0600, if the data directory has one
//!       SHA256SUMS                 0600, database, settings and any local secrets
//!       config.toml                0600, renamed from unfinished last, once all files are synced
//! ```
//!
//! To restore, see `docs/library-and-automation.md`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use fusenet_newznab::civil_from_days;

use crate::domain::Timestamp;
use crate::store::files::{
    backup_secrets, backup_settings, create_new_private, prepare_private_dir, restrict, sync_dir,
};
use crate::store::{Store, StoreError, stream_nzb};

mod checksums;
pub mod restore;
mod retention;
mod verify;
pub(crate) use retention::prune;
pub use verify::{Verified, VerifyError, verify};

/// How many backups of one second there may be. A server that makes this many in a second is not
/// one a person asked.
const SAME_SECOND: u32 = 1000;

/// Why a backup was not made.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// A directory or a file could not be made, read or written.
    #[error("cannot {action} {}: {source}", .path.display())]
    Io {
        /// What was being done.
        action: &'static str,
        /// The directory or file.
        path: PathBuf,
        /// What the OS said.
        source: io::Error,
    },
    /// The database or one of its queued inputs could not be copied or verified.
    #[error("cannot back up the database and queue: {0}")]
    Store(#[from] StoreError),
    /// The saved settings or secrets cannot be parsed. Never log their contents.
    #[error("the saved settings or secrets are invalid")]
    InvalidSettings,
    /// The task that makes the directory stopped.
    #[error("the backup task stopped")]
    Stopped,
}

fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> BackupError {
    let path = path.to_owned();
    move |source| BackupError::Io {
        action,
        path,
        source,
    }
}

/// Makes a backup of the store in `data_dir` and the settings file `config`, named for the second
/// `now` is, and returns the directory it made, as an absolute path. Two backups of one second are
/// two directories (`-1`, `-2` after the name).
pub async fn create(
    store: &Store,
    data_dir: &Path,
    config: &Path,
    now: Timestamp,
) -> Result<PathBuf, BackupError> {
    snapshot(store, data_dir, config, now, false).await
}

pub(crate) async fn scheduled(
    store: &Store,
    data_dir: &Path,
    config: &Path,
    now: Timestamp,
) -> Result<PathBuf, BackupError> {
    snapshot(store, data_dir, config, now, true).await
}

async fn snapshot(
    store: &Store,
    data_dir: &Path,
    config: &Path,
    now: Timestamp,
    daily: bool,
) -> Result<PathBuf, BackupError> {
    let (made, reported) = {
        let data_dir = data_dir.to_owned();
        blocking(move || make_directory(&data_dir, now)).await?
    };
    match fill(store, &made, data_dir, config, daily.then_some(now)).await {
        Ok(()) => Ok(reported),
        Err(error) => {
            let unfinished = made.clone();
            let _ = blocking(move || {
                fs::remove_dir_all(&unfinished).map_err(io_error("remove", &unfinished))
            })
            .await;
            Err(error)
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BackupError> + Send + 'static,
) -> Result<T, BackupError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| BackupError::Stopped)?
}

/// The files of a backup, in the order they are written.
async fn fill(
    store: &Store,
    dir: &Path,
    data_dir: &Path,
    config: &Path,
    daily: Option<Timestamp>,
) -> Result<(), BackupError> {
    store.copy_database(&dir.join("fusenet.db")).await?;
    let (dir, data_dir, config) = (dir.to_owned(), data_dir.to_owned(), config.to_owned());
    blocking(move || complete(&dir, &data_dir, &config, daily)).await
}

/// Read the queue from the independent snapshot. The live queue can already have
/// moved on by the time VACUUM finishes. Visit one content id at a time.
fn backup_queue(
    database: &Path,
    visit: impl FnMut(fusenet::JobId) -> io::Result<()>,
) -> Result<(), StoreError> {
    let db = verify::database(database)?;
    crate::store::inspect_queue(&db, visit)
}

fn complete(
    dir: &Path,
    data_dir: &Path,
    config: &Path,
    daily: Option<Timestamp>,
) -> Result<(), BackupError> {
    let nzb = dir.join("nzb");
    let mut created = false;
    backup_queue(&dir.join("fusenet.db"), |content| {
        if !created {
            make_private_directory(&nzb)?;
            created = true;
        }
        let name = format!("{content}.nzb");
        let target = nzb.join(&name);
        let mut copy = create_new_private(&target)?;
        stream_nzb(&data_dir.join("nzb").join(name), content, &mut copy)?;
        copy.sync_all()?;
        drop(copy);
        stream_nzb(&target, content, io::sink())?;
        Ok(())
    })?;
    if created {
        sync_dir(&nzb).map_err(io_error("sync", &nzb))?;
    }
    let secrets = data_dir.join("secrets.toml");
    let local = backup_secrets(&secrets).map_err(io_error("read", &secrets))?;
    let saved_secrets = local
        .map(|bytes| {
            let path = dir.join("secrets.toml");
            write_private(&path, &bytes)?;
            fs::read_to_string(&path).map_err(io_error("read", &path))
        })
        .transpose()?;
    let bytes = backup_settings(config).map_err(io_error("read", config))?;
    // The name config.toml marks the set complete. Persist the other entries before
    // publishing it so a crash cannot leave a partial file under that name.
    let unfinished = dir.join("unfinished");
    write_private(&unfinished, &bytes)?;
    let saved = fs::read_to_string(&unfinished).map_err(io_error("read", &unfinished))?;
    fusenet_config::ConfigFile::check_backup(&saved, saved_secrets.as_deref())
        .map_err(|_| BackupError::InvalidSettings)?;
    let sums = checksums::render(&dir.join("fusenet.db"), &saved, saved_secrets.as_deref())
        .map_err(io_error("checksum", dir))?;
    write_private(&dir.join(checksums::NAME), sums.text.as_bytes())?;
    if let Some(now) = daily {
        retention::mark(dir, now)?;
    }
    sync_dir(dir).map_err(io_error("sync", dir))?;
    let settings = dir.join("config.toml");
    fs::rename(&unfinished, &settings).map_err(io_error("rename", &settings))?;
    sync_dir(dir).map_err(io_error("sync", dir))?;
    if let Some(backups) = dir.parent() {
        sync_dir(backups).map_err(io_error("sync", backups))?;
    }
    Ok(())
}

/// `<data_dir>/backups/` if it is missing, 0700, and in it the first directory of the second's name
/// that is not taken, 0700.
fn make_directory(data_dir: &Path, now: Timestamp) -> Result<(PathBuf, PathBuf), BackupError> {
    // SQLite's NOFOLLOW checks every component. Resolve only the configured root,
    // keeping backups/ and everything below it subject to the link checks.
    let reported = std::path::absolute(data_dir)
        .map_err(io_error("find", data_dir))?
        .join("backups");
    let data_dir = fs::canonicalize(data_dir).map_err(io_error("find", data_dir))?;
    let backups = data_dir.join("backups");
    prepare_private_dir(&backups).map_err(io_error("make the directory", &backups))?;
    sync_dir(&data_dir).map_err(io_error("sync", &data_dir))?;
    let stem = format!("fusenet-{}-{}", env!("CARGO_PKG_VERSION"), stamp(now));
    for n in 0..SAME_SECOND {
        let name = if n == 0 {
            stem.clone()
        } else {
            format!("{stem}-{n}")
        };
        let dir = backups.join(&name);
        match make_private_directory(&dir) {
            Ok(()) => return Ok((dir, reported.join(name))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("make the directory", &dir)(error)),
        }
    }
    Err(BackupError::Io {
        action: "find a free name in",
        path: backups,
        source: io::ErrorKind::AlreadyExists.into(),
    })
}

/// A directory of mode 0700 that must not exist yet.
fn make_private_directory(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    restrict(dir, 0o700)
}

// Never follow a link out of the copy or wait on a named pipe.
fn regular_file(path: &Path) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = fs::File::from(open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

/// A new file of mode 0600 with these bytes in it, synced.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), BackupError> {
    write_synced(path, bytes).map_err(io_error("write", path))
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = create_new_private(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// `YYYY.MM.DD_HH.MM.SS`, in UTC.
fn stamp(now: Timestamp) -> String {
    let secs = now.secs();
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rest = secs.rem_euclid(86_400);
    format!(
        "{year:04}.{month:02}.{day:02}_{:02}.{:02}.{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rotation_leaves_the_last_good_copy_when_the_new_copy_is_missing() {
        use crate::store::{DataDirLock, testing::TempDir};
        let temp = TempDir::new("daily-missing");
        let root = temp.path();
        let config = root.join("config.toml");
        fs::write(&config, "[web]\n").unwrap();
        let store = Store::open(DataDirLock::acquire(root).unwrap()).unwrap();
        let old = scheduled(&store, root, &config, Timestamp::from_secs(0))
            .await
            .unwrap();
        let fresh = scheduled(&store, root, &config, Timestamp::from_secs(86_400))
            .await
            .unwrap();
        fs::rename(&fresh, root.join("moved")).unwrap();
        let result = prune(&fresh, 1).await;
        assert!(old.join("config.toml").is_file());
        assert!(result.is_err());
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rotation_spares_edited_settings_and_files_with_the_names_of_backup_files() {
        use crate::store::{DataDirLock, testing::TempDir};
        let temp = TempDir::new("daily-edits");
        let root = temp.path();
        let config = root.join("config.toml");
        fs::write(&config, "[web]\n").unwrap();
        let store = Store::open(DataDirLock::acquire(root).unwrap()).unwrap();
        let mut days = Vec::new();
        for day in 1..=5 {
            days.push(
                scheduled(&store, root, &config, Timestamp::from_secs(day * 86_400))
                    .await
                    .unwrap(),
            );
        }
        fs::write(days[0].join("config.toml"), "[web]\n# kept for migration\n").unwrap();
        fs::write(days[1].join("secrets.toml"), "# added later\n").unwrap();
        let extra = days[2].join("nzb");
        fs::create_dir(&extra).unwrap();
        fs::write(extra.join(format!("{}.nzb", "a".repeat(64))), b"retained").unwrap();
        prune(&days[4], 1).await.unwrap();
        assert!(days[0].join("config.toml").is_file());
        assert!(days[1].join("secrets.toml").is_file());
        assert!(extra.is_dir());
        assert!(!days[3].exists());
        assert!(days[4].join("config.toml").is_file());
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rotation_counts_only_complete_untouched_daily_copies_and_keeps_the_newest() {
        use crate::store::{DataDirLock, testing::TempDir};
        let temp = TempDir::new("daily-rotation");
        let root = temp.path();
        let config = root.join("config.toml");
        fs::write(&config, "[web]\n").unwrap();
        let store = Store::open(DataDirLock::acquire(root).unwrap()).unwrap();
        let at = |day: i64| Timestamp::from_secs(day * 86_400);
        let manual = create(&store, root, &config, at(0)).await.unwrap();
        let mut days = Vec::new();
        for day in 1..=6 {
            days.push(scheduled(&store, root, &config, at(day)).await.unwrap());
        }
        let backups = root.join("backups");
        let upgrade = backups.join("fusenet-v32-123.db");
        fs::write(&upgrade, b"previous").unwrap();
        fs::remove_file(days[0].join("config.toml")).unwrap();
        fs::write(days[1].join("notes"), b"mine").unwrap();
        let moved = root.join("moved");
        fs::rename(&days[2], &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &days[2]).unwrap();
        prune(&days[5], 2).await.unwrap();
        assert!(manual.is_dir() && upgrade.is_file());
        assert!(days[0].is_dir() && days[1].join("notes").is_file());
        assert!(days[2].is_symlink() && moved.join("config.toml").is_file());
        assert!(!days[3].exists());
        assert!(days[4].is_dir() && days[5].is_dir());
        // Protect the freshly verified snapshot even after a clock correction.
        let fresh = scheduled(&store, root, &config, at(1)).await.unwrap();
        prune(&fresh, 1).await.unwrap();
        assert!(fresh.is_dir() && !days[4].exists() && !days[5].exists());
        store.shutdown().await.unwrap();
    }

    #[test]
    fn the_stamp_is_the_second_in_utc_with_every_field_padded() {
        for (secs, want) in [
            (0, "1970.01.01_00.00.00"),
            (1_800_000_000, "2027.01.15_08.00.00"),
            (1_800_000_000 + 59, "2027.01.15_08.00.59"),
            (951_782_400 + 86_399, "2000.02.29_23.59.59"),
            (-1, "1969.12.31_23.59.59"),
        ] {
            assert_eq!(stamp(Timestamp::from_secs(secs)), want, "{secs}");
        }
    }
}
