//! A restore takes a selection through three checks. The browser previews it,
//! rechecks it with the confirmation, then hands the approval to the next
//! owner of the data lock. Only that last check can replace files.

mod install;
pub use install::apply;
pub(crate) use install::recover;

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use fusenet_config::{MAX_SETTINGS_BYTES, Settings, Web};
use sha2::{Digest, Sha256};

use super::verify::{database, present, read_text};
use super::{Verified, VerifyError, verify};
use crate::store::{SCHEMA_VERSION, restore::Counts, stream_nzb};

#[derive(Debug)]
pub(crate) struct CopyInfo {
    pub name: String,
    pub date: String,
    pub daily: bool,
    pub database_bytes: u64,
}

fn date(name: &str) -> Option<(&str, u32)> {
    let (version, stamp) = name.strip_prefix("fusenet-")?.split_once('-')?;
    let mut parts = version.split('.');
    for _ in 0..3 {
        parts.next()?.parse::<u32>().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    let (stamp, number) = match stamp.split_once('-') {
        Some((stamp, n)) => (stamp, n.parse::<u32>().ok()?),
        None => (stamp, 0),
    };
    let format = b"0000.00.00_00.00.00";
    (stamp.len() == format.len()
        && stamp.bytes().zip(format).all(|(b, &f)| {
            if f == b'0' {
                b.is_ascii_digit()
            } else {
                b == f
            }
        }))
    .then_some((stamp, number))
}

pub(crate) fn list(data: &Path) -> io::Result<Vec<CopyInfo>> {
    let root = data.join("backups");
    match root.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Ok(meta) if meta.is_dir() => {}
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let mut copies = Vec::new();
    for item in fs::read_dir(root)? {
        let item = item?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        let Some((stamp, n)) = date(&name) else {
            continue;
        };
        let dir = item.path();
        if !item.file_type()?.is_dir()
            || present(&dir.join("unfinished")).unwrap_or(true)
            || !dir
                .join("config.toml")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            continue;
        }
        let Ok(meta) = dir.join("fusenet.db").symlink_metadata() else {
            continue;
        };
        if meta.is_file() {
            copies.push((
                n,
                CopyInfo {
                    date: format!(
                        "{} {}",
                        stamp[..10].replace('.', "-"),
                        stamp[11..].replace('.', ":")
                    ),
                    name,
                    daily: dir
                        .join(".daily")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file()),
                    database_bytes: meta.len(),
                },
            ));
        }
    }
    copies.sort_unstable_by(|(n, a), (m, b)| (&b.date, m).cmp(&(&a.date, n)));
    Ok(copies.into_iter().map(|(_, copy)| copy).collect())
}

/// Opaque, single-run approval. No path from a form is used as a filename.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Approval {
    id: [u8; 32],
    digest: [u8; 32],
}

impl std::fmt::Debug for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("confirmed")
    }
}

impl Approval {
    pub(crate) fn token(&self, csrf: &str) -> String {
        let digest = Sha256::new()
            .chain_update(self.digest)
            .chain_update(csrf)
            .finalize();
        crate::http::auth::password::hex(&digest)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Report {
    pub restored: String,
    pub rollback: String,
}

impl Report {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let report: Self = serde_json::from_slice(bytes).ok()?;
        date(&report.restored)?;
        date(&report.rollback)?;
        Some(report)
    }
}

pub(crate) struct Preview {
    pub checked: Verified,
    pub current: Counts,
    pub saved: Option<Counts>,
    pub approval: Result<Approval, &'static str>,
}

impl Preview {
    pub fn upgrade_to(&self) -> Option<usize> {
        (self.saved.is_some() && (self.checked.schema as usize) < SCHEMA_VERSION)
            .then_some(SCHEMA_VERSION)
    }
}

fn same_access(a: &Web, b: &Web) -> bool {
    a.data_dir == b.data_dir
        && a.listen == b.listen
        && a.url_base == b.url_base
        && a.public_url == b.public_url
        && a.tls == b.tls
        && a.auth == b.auth
        && a.auth_header == b.auth_header
        && a.trusted_proxies == b.trusted_proxies
        && a.local_networks == b.local_networks
        && a.allowed_hosts == b.allowed_hosts
}

fn settings(path: &Path) -> Result<String, VerifyError> {
    read_text(path, MAX_SETTINGS_BYTES).map_err(|_| VerifyError::Settings)
}

pub(crate) fn preview(
    data: &Path,
    config: &Path,
    name: &str,
    current: Counts,
) -> Result<Preview, VerifyError> {
    let dir = directory(data, name)?;
    let inputs = data.join("nzb");
    let ready = inputs.symlink_metadata().is_ok_and(|m| m.is_dir())
        && inputs
            .join("tmp")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir());
    let mut conflict = false;
    let (checked, sums) = verify::checked(&dir, |id| {
        if ready && !conflict {
            let target = inputs.join(format!("{id}.nzb"));
            conflict = !matches!(present(&target), Ok(false))
                && stream_nzb(&target, id, io::sink()).is_err();
        }
    })?;
    // Schema 34 was the first version that wrote SHA256SUMS.
    let saved = match &sums {
        _ if checked.schema as usize == SCHEMA_VERSION => {
            let db = database(&dir.join("fusenet.db")).map_err(|_| VerifyError::Database)?;
            Ok(Counts::saved(&db).map_err(|_| VerifyError::Database)?)
        }
        None => Err("No checksums"),
        _ if checked.schema < 34 => Err("Unsupported database version"),
        _ if !ready => Err("NZB folder unavailable"),
        Some(sums) => install::preview_upgrade(data, &dir, sums.database)
            .map_err(|_| "Cannot upgrade or verify a temporary copy"),
    };
    let approval = match (saved, sums) {
        (Err(reason), _) => Err(reason),
        (_, None) => Err("No checksums"),
        _ if current.queue != 0 => Err("Current queue must be empty"),
        _ if !checked.password_source => Err("No saved password or invalid hash"),
        _ if !ready => Err("NZB folder unavailable"),
        _ if conflict => Err("NZB conflict in the data folder"),
        (Ok(saved), _) if saved.in_progress || current.in_progress => {
            Err("Unfinished import, media move, fetch or recovery")
        }
        (_, Some(sums)) => approve(data, config, &dir, &sums.text, current),
    };
    Ok(Preview {
        checked,
        current,
        saved: saved.ok(),
        approval,
    })
}

fn directory(data: &Path, name: &str) -> Result<PathBuf, VerifyError> {
    let root = data
        .canonicalize()
        .map_err(|_| VerifyError::Incomplete)?
        .join("backups");
    if date(name).is_none() || !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(VerifyError::Incomplete);
    }
    let dir = root.join(name);
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !dir
            .join("config.toml")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
        || !dir
            .join("fusenet.db")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    {
        return Err(VerifyError::Incomplete);
    }
    Ok(dir)
}

fn approve(
    data: &Path,
    config: &Path,
    dir: &Path,
    sums: &str,
    current: Counts,
) -> Result<Approval, &'static str> {
    let old = settings(config).map_err(|_| "Live settings unavailable")?;
    let new = settings(&dir.join("config.toml")).map_err(|_| "Backup unavailable")?;
    let old_web = Settings::parse(&old)
        .map_err(|_| "Live settings invalid")?
        .web;
    let new_web = Settings::parse(&new)
        .map_err(|_| "Saved settings invalid")?
        .web;
    if !same_access(&old_web, &new_web) {
        return Err("Different data folder, address or access rules");
    }
    let secrets = data.join("secrets.toml");
    let id = Sha256::digest(
        dir.file_name()
            .ok_or("Backup unavailable")?
            .as_encoded_bytes(),
    );
    let mut digest = Sha256::new();
    digest.update(id);
    digest.update(SCHEMA_VERSION.to_le_bytes());
    digest.update(
        dir.symlink_metadata()
            .map_err(|_| "Backup unavailable")?
            .ino()
            .to_le_bytes(),
    );
    digest.update(Sha256::digest(sums));
    digest.update(Sha256::digest(old));
    if present(&secrets).map_err(|_| "Live secrets unavailable")? {
        digest.update(Sha256::digest(
            settings(&secrets).map_err(|_| "Live secrets unavailable")?,
        ));
    }
    for count in [
        current.queue,
        current.history,
        current.series,
        current.movies,
    ] {
        digest.update(count.to_le_bytes());
    }
    Ok(Approval {
        id: id.into(),
        digest: digest.finalize().into(),
    })
}
