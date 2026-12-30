//! The one wall clock shared by recurring tasks. The UTC default needs no files.
//! A missing zone after a move holds timed work until the operator can correct it.
#[cfg(test)]
mod tests;
mod tzif;

use std::{fs::File, io::Read, path::Path, sync::Arc};

use crate::domain::Timestamp;
use tzif::Table;

const ROOT: &str = "/usr/share/zoneinfo";
const DAY: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Zone {
    pub name: Arc<str>,
    table: Option<Arc<Table>>,
}

impl Default for Zone {
    fn default() -> Self {
        Self {
            name: "UTC".into(),
            table: Some(Arc::default()),
        }
    }
}

impl Zone {
    pub fn available(&self) -> bool {
        self.table.is_some()
    }

    pub async fn resolve(self, name: &str) -> Self {
        if &*self.name == name && self.available() {
            return self;
        }
        let owned = name.to_owned();
        tokio::task::spawn_blocking(move || Self::read(&owned))
            .await
            .unwrap_or_else(|_| Self {
                name: name.into(),
                table: None,
            })
    }

    fn read(name: &str) -> Self {
        if name == "UTC" {
            return Self::default();
        }
        let table = valid_name(name)
            .then(|| read_file(name))
            .flatten()
            .and_then(|bytes| Table::parse(&bytes))
            .map(Arc::new);
        Self {
            name: name.into(),
            table,
        }
    }

    pub fn today(&self, now: Timestamp) -> Option<Today<'_>> {
        let table = self.table.as_deref()?;
        let local = now.secs().saturating_add(table.offset(now.secs()));
        Some(Today {
            number: local.div_euclid(DAY),
            minute: local.rem_euclid(DAY) / 60,
            now,
            table,
        })
    }
}

fn valid_name(name: &str) -> bool {
    let Some((region, _)) = name.split_once('/') else {
        return false;
    };
    name.len() <= 64
        && matches!(
            region,
            "Africa"
                | "America"
                | "Antarctica"
                | "Arctic"
                | "Asia"
                | "Atlantic"
                | "Australia"
                | "Europe"
                | "Indian"
                | "Pacific"
                | "Etc"
        )
        && name.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+'))
        })
}

fn read_file(name: &str) -> Option<Vec<u8>> {
    let root = Path::new(ROOT);
    let path = root.join(name).canonicalize().ok()?;
    if !path.starts_with(root) || !path.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(65_537)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= 65_536).then_some(bytes)
}

pub(crate) async fn choices() -> Vec<String> {
    tokio::task::spawn_blocking(|| {
        let mut zones = vec!["UTC".to_owned()];
        if let Some(bytes) = read_file("zone.tab") {
            zones.extend(
                String::from_utf8_lossy(&bytes)
                    .lines()
                    .filter(|line| !line.starts_with('#'))
                    .filter_map(|line| line.split('\t').nth(2))
                    .filter(|name| valid_name(name))
                    .map(str::to_owned),
            );
            zones[1..].sort_unstable();
        }
        zones
    })
    .await
    .unwrap_or_default()
}

#[derive(Clone, Copy)]
pub(crate) struct Today<'a> {
    pub number: i64,
    pub minute: i64,
    now: Timestamp,
    table: &'a Table,
}

impl Today<'_> {
    pub fn at(self, minute: i64) -> Timestamp {
        self.instant(self.number, minute)
    }

    /// The last digest cutoff can precede a clock change even within the same day.
    pub fn latest(self, minute: i64) -> Timestamp {
        let cutoff = self.at(minute);
        if cutoff <= self.now {
            cutoff
        } else {
            self.instant(self.number - 1, minute)
        }
    }

    fn instant(self, day: i64, minute: i64) -> Timestamp {
        let local = day.saturating_mul(DAY).saturating_add(minute * 60);
        Timestamp::from_secs(self.table.first_at(local))
    }
}
