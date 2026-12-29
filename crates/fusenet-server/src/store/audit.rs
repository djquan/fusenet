//! A single read snapshot for a library check. No connection stays open for the disk walk.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use fusenet_tv::{Quality, Resolution, choose::ResolutionFilter};
use rusqlite::{Connection, params};

use super::{LibraryKind, Store, StoreError};

pub(crate) struct Title {
    pub id: i64,
    pub target: Option<Resolution>,
}

pub(crate) struct File {
    pub size: Option<u64>,
    pub quality: Quality,
    pub episodes: Vec<(u16, u16)>,
}

pub(crate) struct Import {
    pub folder: String,
    pub release: String,
    pub reason: Option<String>,
    pub tries: u32,
}

#[derive(Default)]
pub(crate) struct Catalogue {
    pub titles: BTreeMap<String, Title>,
    pub files: BTreeMap<PathBuf, File>,
    pub imports: Vec<Import>,
    pub other_folders: HashSet<PathBuf>,
    pub partial: bool,
}

impl Store {
    pub(crate) async fn recorded_in_root(
        &self,
        kind: LibraryKind,
        root: Option<i64>,
    ) -> Result<bool, StoreError> {
        let sql = match kind {
            LibraryKind::Movies => {
                "SELECT EXISTS (SELECT 1 FROM movie WHERE root_id IS ?1 AND file IS NOT NULL)"
            }
            LibraryKind::Series => {
                "SELECT EXISTS (SELECT 1 FROM series s JOIN episode e ON s.id=e.series
                WHERE s.root_id IS ?1 AND e.file IS NOT NULL)"
            }
        };
        self.inner
            .readers
            .read(move |conn| Ok(conn.query_row(sql, [root], |row| row.get(0))?))
            .await
    }

    pub(crate) async fn audit(
        &self,
        kind: LibraryKind,
        root: Option<i64>,
        shared: Vec<(LibraryKind, Option<i64>)>,
        limit: usize,
    ) -> Result<Catalogue, StoreError> {
        self.inner
            .readers
            .read(move |conn| read(conn, kind, root, &shared, limit))
            .await
    }
}

fn read(
    conn: &Connection,
    kind: LibraryKind,
    root: Option<i64>,
    shared: &[(LibraryKind, Option<i64>)],
    limit: usize,
) -> Result<Catalogue, StoreError> {
    let table = kind.table();
    let (rows, missing) = match kind {
        LibraryKind::Movies => (
            "SELECT file, file_size, file_quality, NULL, NULL FROM movie
             WHERE root_id IS ?1 AND file IS NOT NULL",
            "t.file IS NULL",
        ),
        LibraryKind::Series => (
            "SELECT e.file, e.file_size, e.file_quality, e.season, e.number
             FROM episode e JOIN series s ON s.id=e.series
             WHERE s.root_id IS ?1 AND e.file IS NOT NULL",
            "EXISTS (SELECT 1 FROM series_grab_episode ge JOIN episode e ON ge.episode=e.id
                 WHERE ge.nzo_id=g.nzo_id AND e.file IS NULL)",
        ),
    };
    let rows_limit = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let tx = conn.unchecked_transaction()?;
    let mut catalogue = Catalogue::default();
    for (other, id) in shared {
        let mut query = tx.prepare(&format!(
            "SELECT folder FROM {} WHERE root_id IS ?1 LIMIT ?2",
            other.table()
        ))?;
        let mut rows = query.query(params![id, rows_limit])?;
        while let Some(row) = rows.next()? {
            if catalogue.other_folders.len() == limit {
                catalogue.partial = true;
                break;
            }
            catalogue
                .other_folders
                .insert(PathBuf::from(row.get::<_, String>(0)?));
        }
    }
    let mut titles = tx.prepare(&format!(
        "SELECT folder,id,resolution FROM {table} WHERE root_id IS ?1 LIMIT ?2"
    ))?;
    let mut read = titles.query(params![root, rows_limit])?;
    while let Some(row) = read.next()? {
        if catalogue.titles.len() == limit {
            catalogue.partial = true;
            break;
        }
        let filter: String = row.get(2)?;
        let target = filter
            .parse::<ResolutionFilter>()
            .ok()
            .and_then(|f| f.cutoff());
        catalogue.titles.insert(
            row.get(0)?,
            Title {
                id: row.get(1)?,
                target,
            },
        );
    }
    let mut files = tx.prepare(&format!("{rows} LIMIT ?2"))?;
    let mut read = files.query(params![root, rows_limit])?;
    let mut count = 0;
    while let Some(row) = read.next()? {
        if count == limit {
            catalogue.partial = true;
            break;
        }
        count += 1;
        let path = PathBuf::from(row.get::<_, String>(0)?);
        let quality = row
            .get::<_, Option<String>>(2)?
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();
        let file = catalogue.files.entry(path).or_insert(File {
            size: row
                .get::<_, Option<i64>>(1)?
                .and_then(|size| u64::try_from(size).ok()),
            quality,
            episodes: Vec::new(),
        });
        if let (Some(season), Some(number)) = (row.get(3)?, row.get(4)?) {
            file.episodes.push((season, number));
        }
    }
    let mut imports = tx.prepare(&format!(
        "SELECT t.folder,g.title,g.outcome,g.tries FROM {table}_grab g
         JOIN {table} t ON t.id=g.{table} WHERE t.root_id IS ?1
         AND ((g.settled IS NULL AND g.tries>0)
              OR (g.outcome LIKE 'no video for %' AND {missing}))
         ORDER BY g.grabbed DESC, g.nzo_id LIMIT ?2"
    ))?;
    let mut read = imports.query(params![root, rows_limit])?;
    while let Some(row) = read.next()? {
        if catalogue.imports.len() == limit {
            catalogue.partial = true;
            break;
        }
        catalogue.imports.push(Import {
            folder: row.get(0)?,
            release: row.get(1)?,
            reason: row.get(2)?,
            tries: row.get(3)?,
        });
    }
    Ok(catalogue)
}
