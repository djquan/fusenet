//! Offline restore. The marker is an undo record, never an instruction to
//! install something. Until it disappears a new start puts the old set back.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fusenet_config::{ConfigFile, Env};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};

use super::{Approval, Counts, Report, approve, directory, list, preview};
use crate::backup::{
    backup_queue, checksums, complete, make_directory, make_private_directory, regular_file,
    verify, write_synced,
};
use crate::domain::Timestamp;
use crate::settings::Snapshot;
use crate::store::files::{create_new_private, sync_dir};
use crate::store::{DataDirLock, restore, stream_nzb};

const MARKER: &str = ".fusenet-restore";
const FILES: [&str; 3] = ["config.toml", "secrets.toml", "fusenet.db"];
type Hashes = [Option<[u8; 32]>; 3];

#[derive(serde::Serialize, serde::Deserialize)]
struct Undo {
    config: [u8; 32],
    rollback: String,
    before: Hashes,
    after: Hashes,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn digest(file: &Path) -> io::Result<Option<[u8; 32]>> {
    match file.symlink_metadata() {
        Ok(meta) if meta.is_file() => checksums::digest(file).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(invalid()),
    }
}

fn hashes(dir: &Path) -> io::Result<Hashes> {
    Ok([
        Some(checksums::digest(&dir.join(FILES[0]))?),
        digest(&dir.join(FILES[1]))?,
        Some(checksums::digest(&dir.join(FILES[2]))?),
    ])
}

fn temporary(dir: &Path) -> io::Result<PathBuf> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(dir.join(format!(
        ".fusenet-restore-{:032x}",
        u128::from_le_bytes(bytes)
    )))
}

fn copy(source: &Path, mut output: fs::File) -> io::Result<()> {
    let mut input = regular_file(source)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()
}

/// Live SQLite can leave a WAL when the last connection was read-only.
/// Checkpoint it with the data lock held before making a plain file copy.
fn stopped(data: &Path) -> io::Result<Counts> {
    let side_files =
        ["fusenet.db-wal", "fusenet.db-shm", "fusenet.db-journal"].map(|name| data.join(name));
    for path in &side_files {
        match path.symlink_metadata() {
            Ok(m) if m.is_file() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(invalid()),
        }
    }
    let db = Connection::open_with_flags(
        data.join("fusenet.db"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    let clean: bool = db
        .query_row(
            "SELECT value = x'31' FROM meta WHERE key='clean_exit'",
            [],
            |r| r.get(0),
        )
        .map_err(io::Error::other)?;
    if !clean {
        return Err(invalid());
    }
    let counts = Counts::read(&db).map_err(io::Error::other)?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .map_err(io::Error::other)?;
    db.close().map_err(|(_, e)| io::Error::other(e))?;
    for path in side_files {
        if super::present(&path).map_err(io::Error::other)? {
            return Err(invalid());
        }
    }
    Ok(counts)
}

fn snapshot(data: &Path, config: &Path, dir: &Path) -> io::Result<String> {
    copy(
        &data.join("fusenet.db"),
        create_new_private(&dir.join("fusenet.db"))?,
    )?;
    complete(dir, data, config, None).map_err(io::Error::other)?;
    let (_, sums) = verify::checked(dir, |_| {}).map_err(io::Error::other)?;
    sums.map(|manifest| manifest.text).ok_or_else(invalid)
}

/// A missing NZB can be added without changing any other file. An existing
/// file is only usable if its content already matches the job id.
fn restore_inputs(from: &Path, data: &Path) -> io::Result<()> {
    let inputs = data.join("nzb");
    if !inputs.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    backup_queue(&from.join("fusenet.db"), |id| {
        let name = format!("{id}.nzb");
        let target = inputs.join(&name);
        if !super::present(&target).map_err(io::Error::other)? {
            fs::hard_link(from.join("nzb").join(name), &target)?;
        }
        stream_nzb(&target, id, io::sink())
    })
    .map_err(io::Error::other)?;
    sync_dir(&inputs)
}

fn config_id(config: &Path) -> io::Result<[u8; 32]> {
    Ok(Sha256::digest(config.canonicalize()?.as_os_str().as_encoded_bytes()).into())
}

impl Undo {
    fn record(&self, data: &Path, stage: &Path) -> io::Result<()> {
        let temp = stage.join("undo");
        write_synced(&temp, &serde_json::to_vec(self)?)?;
        fs::hard_link(temp, data.join(MARKER))?;
        sync_dir(data)
    }

    fn switch(&self, data: &Path, config: &Path, source: &Path, rollback: bool) -> io::Result<()> {
        if self.config != config_id(config)? {
            return Err(invalid());
        }
        let (old, new) = if rollback {
            (self.after, self.before)
        } else {
            (self.before, self.after)
        };
        let targets = [
            config.to_owned(),
            data.join("secrets.toml"),
            data.join("fusenet.db"),
        ];
        for (i, target) in targets.iter().enumerate() {
            let found = digest(target)?;
            if found == new[i] {
                continue;
            }
            if found != old[i] {
                return Err(invalid());
            }
            let parent = target.parent().ok_or_else(invalid)?;
            match new[i] {
                None => fs::remove_file(target)?,
                Some(sum) => {
                    let temp = temporary(parent)?;
                    let output = create_new_private(&temp)?;
                    let result = (|| {
                        copy(&source.join(FILES[i]), output)?;
                        if checksums::digest(&temp)? != sum || digest(target)? != found {
                            return Err(invalid());
                        }
                        if found.is_none() {
                            fs::hard_link(&temp, target)?;
                            fs::remove_file(&temp)
                        } else {
                            fs::rename(&temp, target)
                        }
                    })();
                    if result.is_err() {
                        let _ = fs::remove_file(&temp);
                    }
                    result?;
                }
            }
            sync_dir(parent)?;
            crash_point!("mid_restore", if !rollback);
        }
        Ok(())
    }
}

fn commit(data: &Path) -> io::Result<()> {
    fs::remove_file(data.join(MARKER))?;
    sync_dir(data)
}

/// Called under the lock, before startup opens the store. The original
/// backup is read-only even when undo itself is interrupted and retried.
pub(crate) fn recover(lock: &DataDirLock, config: &Path) -> io::Result<()> {
    let data = lock.data_dir();
    let marker = match super::read_text(&data.join(MARKER), 4096) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let undo: Undo = serde_json::from_str(&marker)?;
    let rollback = directory(data, &undo.rollback).map_err(io::Error::other)?;
    verify(&rollback).map_err(io::Error::other)?;
    if hashes(&rollback)? != undo.before {
        return Err(invalid());
    }
    undo.switch(data, &std::path::absolute(config)?, &rollback, true)?;
    commit(data)?;
    tracing::warn!("an interrupted restore was rolled back");
    Ok(())
}

/// Startup sweeps nzb/tmp if the server dies before cleanup.
fn with_stage<T>(data: &Path, work: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    let inputs = data.canonicalize()?.join("nzb");
    let tmp = inputs.join("tmp");
    if !inputs.symlink_metadata()?.is_dir() || !tmp.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    let stage = temporary(&tmp)?;
    make_private_directory(&stage)?;
    let result = work(&stage);
    let _ = fs::remove_dir_all(&stage);
    result
}

pub(super) fn preview_upgrade(data: &Path, from: &Path, expected: [u8; 32]) -> io::Result<Counts> {
    with_stage(data, |stage| {
        let db = stage.join("fusenet.db");
        copy(&from.join("fusenet.db"), create_new_private(&db)?)?;
        if checksums::digest(&db)? != expected {
            return Err(invalid());
        }
        restore::upgrade(&db).map_err(io::Error::other)
    })
}

/// Install a confirmed selection after dropping the serving runtime. Recheck
/// the exact copy and the live settings before taking a fresh rollback copy.
pub fn apply(approval: Approval, config: Option<&Path>) -> io::Result<()> {
    let env = Env::from_process();
    let config = std::path::absolute(env.config_path(config).map_err(|_| invalid())?)?;
    let file = ConfigFile::open(&config, env).map_err(|_| invalid())?;
    let data = file.data_dir().canonicalize()?;
    let lock = DataDirLock::acquire(&data).map_err(io::Error::other)?;
    if super::present(&data.join(MARKER)).map_err(io::Error::other)? {
        return Err(invalid());
    }
    let selected = list(&data)?
        .into_iter()
        .find(|item| <[u8; 32]>::from(Sha256::digest(&item.name)) == approval.id)
        .ok_or_else(invalid)?;
    let counts = stopped(&data)?;
    let checked = preview(&data, &config, &selected.name, counts).map_err(io::Error::other)?;
    if checked.approval != Ok(approval) {
        return Err(invalid());
    }

    let from = directory(&data, &selected.name).map_err(io::Error::other)?;
    let result = with_stage(&data, |stage| {
        let sums = snapshot(&from, &from.join("config.toml"), stage)?;
        let (rollback, _) = make_directory(&data, Timestamp::now()).map_err(io::Error::other)?;
        snapshot(&data, &config, &rollback)?;
        if approve(
            &rollback,
            &rollback.join("config.toml"),
            &from,
            &sums,
            counts,
        ) != Ok(approval)
        {
            return Err(invalid());
        }
        if checked.upgrade_to().is_some() {
            let saved = restore::upgrade(&stage.join("fusenet.db")).map_err(io::Error::other)?;
            if Some(saved) != checked.saved {
                return Err(invalid());
            }
        }
        let report = Report {
            restored: selected.name,
            rollback: rollback
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(invalid)?
                .to_owned(),
        };
        restore::prepare(&stage.join("fusenet.db"), &serde_json::to_vec(&report)?)
            .map_err(io::Error::other)?;
        let undo = Undo {
            config: config_id(&config)?,
            rollback: report.rollback,
            before: hashes(&rollback)?,
            after: hashes(stage)?,
        };
        restore_inputs(stage, &data)?;
        undo.record(&data, stage)?;
        undo.switch(&data, &config, stage, false)?;
        let file = ConfigFile::open(&config, Env::from_process()).map_err(|_| invalid())?;
        let snapshot = Snapshot::read(&file).map_err(|_| invalid())?;
        if file.data_dir().canonicalize()? != data
            || !snapshot
                .password_hash
                .is_some_and(|hash| crate::http::auth::password::usable_hash(hash.expose()))
        {
            return Err(invalid());
        }
        crash_point!("before_restore_commit");
        commit(&data)
    });
    if result.is_err() {
        recover(&lock, &config)?;
    }
    result
}
