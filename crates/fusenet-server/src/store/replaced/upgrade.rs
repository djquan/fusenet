//! Only a replacement of one known file by another has an Undo. Both the
//! button and the commit check the same current owner and live grabs.

use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};

use super::{GaveWay, stored_size, text};
use crate::collect::subtitles::Set;
use crate::domain::{EpisodeId, MovieId, SeriesId, Timestamp};
use crate::store::{LibraryKind, Placing, Store, StoreError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Movie(MovieId),
    Episode(SeriesId, EpisodeId),
}

impl Owner {
    pub(crate) fn title(self) -> i64 {
        match self {
            Self::Movie(id) => id.get(),
            Self::Episode(show, _) => show.get(),
        }
    }

    fn row(self) -> (&'static str, i64) {
        match self {
            Self::Movie(id) => ("movie", id.get()),
            Self::Episode(_, id) => ("episode", id.get()),
        }
    }
}

pub(crate) struct Previous {
    owner: Owner,
    root: Option<i64>,
    quality: Option<String>,
    revision: i64,
    release: Option<String>,
    arrived: Option<i64>,
    placed: bool,
    shared: bool,
    pub(super) subtitles: Option<String>,
}

impl Previous {
    /// Read before settlement overwrites the old metadata. A shared video
    /// cannot be put back on just one of its episodes.
    pub(crate) fn read(
        conn: &Connection,
        old: &GaveWay,
        kind: LibraryKind,
        title: i64,
    ) -> Result<Option<Self>, StoreError> {
        let (table, join, root, owner) = match kind {
            LibraryKind::Movies => ("movie", "", "f.root_id", "f.id"),
            LibraryKind::Series => (
                "episode",
                "JOIN series s ON s.id = f.series",
                "s.root_id",
                "s.id",
            ),
        };
        let sql = format!(
            "SELECT f.id, {root}, f.file_quality, f.file_revision, f.file_release, f.file_at, f.file_placed, \
                    EXISTS (SELECT 1 FROM {table} a WHERE a.file = ?2 AND a.id != f.id), f.subtitles \
             FROM {table} f {join} WHERE {owner} = ?1 AND f.file = ?2 AND f.file_size = ?3"
        );
        Ok(conn
            .query_row(
                &sql,
                params![title, text(&old.path)?, stored_size(old.size)?],
                |row| {
                    let id = row.get(0)?;
                    Ok(Self {
                        owner: match kind {
                            LibraryKind::Movies => Owner::Movie(MovieId::new(id)),
                            LibraryKind::Series => {
                                Owner::Episode(SeriesId::new(title), EpisodeId::new(id))
                            }
                        },
                        root: row.get(1)?,
                        quality: row.get(2)?,
                        revision: row.get(3)?,
                        release: row.get(4)?,
                        arrived: row.get(5)?,
                        placed: row.get(6)?,
                        shared: row.get(7)?,
                        subtitles: row.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    pub(super) fn remember(
        self,
        conn: &Connection,
        id: i64,
        at: Timestamp,
        current: &str,
    ) -> Result<(), StoreError> {
        if self.shared {
            return Ok(());
        }
        let (table, owner) = self.owner.row();
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO upgrade (replaced, {table}, root_id, quality, revision, release, arrived, placed, \
                   current_path, current_size, current_identity) \
                 SELECT ?1, id, ?3, ?4, ?5, ?6, ?7, ?8, file, file_size, ?10 FROM {table} \
                 WHERE id = ?2 AND file_placed AND file_at = ?9 AND file IS NOT NULL AND file_size IS NOT NULL"
            ),
            params![id, owner, self.root, self.quality, self.revision, self.release, self.arrived, self.placed, at.secs(), current],
        )?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upgrade {
    pub id: i64,
    pub owner: Owner,
    pub old: GaveWay,
    pub identity: String,
    pub current: Placing,
    pub current_identity: String,
    pub release: Option<String>,
    pub moved: Timestamp,
    pub restoring: bool,
    pub subtitles: Option<Set>,
}

enum Which {
    Title(LibraryKind, i64),
    One(i64),
}

fn eligible(conn: &Connection, which: Which, since: i64) -> Result<Vec<Upgrade>, StoreError> {
    let (condition, id) = match which {
        Which::Title(LibraryKind::Series, id) => ("e.series = ?1", id),
        Which::Title(LibraryKind::Movies, id) => ("u.movie = ?1", id),
        Which::One(id) => ("u.replaced = ?1", id),
    };
    let mut statement = conn.prepare(&format!(
        "SELECT r.id, u.movie, e.series, u.episode, r.library, r.path, r.size, r.identity, \
                u.current_path, u.current_size, u.current_identity, u.release, r.moved, u.restoring, r.subtitles \
         FROM upgrade u JOIN replaced_file r ON r.id = u.replaced \
         LEFT JOIN movie m ON m.id = u.movie LEFT JOIN episode e ON e.id = u.episode \
         LEFT JOIN series s ON s.id = e.series \
         WHERE {condition} AND r.moved > ?2 AND r.identity IS NOT NULL \
           AND u.root_id IS coalesce(s.root_id, m.root_id) \
           AND coalesce(e.file, m.file) = u.current_path AND coalesce(e.file_size, m.file_size) = u.current_size \
           AND coalesce(e.file_at, m.file_at) = r.at AND coalesce(e.file_placed, m.file_placed) \
           AND coalesce(e.replace_asked, m.replace_asked) IS NULL \
           AND NOT EXISTS (SELECT 1 FROM movie_grab WHERE movie = u.movie AND settled IS NULL) \
           AND NOT EXISTS (SELECT 1 FROM series_grab_episode ge JOIN series_grab g ON g.nzo_id = ge.nzo_id \
                           WHERE ge.episode = u.episode AND g.settled IS NULL) \
           AND NOT EXISTS (SELECT 1 FROM movie WHERE file IN (u.current_path, r.path) AND id IS NOT u.movie) \
           AND NOT EXISTS (SELECT 1 FROM episode WHERE file IN (u.current_path, r.path) AND id IS NOT u.episode) \
         ORDER BY r.id DESC"
    ))?;
    let upgrades = statement.query_map(params![id, since], |row| {
        let owner = match row.get::<_, Option<i64>>(1)? {
            Some(movie) => Owner::Movie(MovieId::new(movie)),
            None => Owner::Episode(SeriesId::new(row.get(2)?), EpisodeId::new(row.get(3)?)),
        };
        Ok(Upgrade {
            id: row.get(0)?,
            owner,
            old: GaveWay::new(
                PathBuf::from(row.get::<_, String>(4)?),
                PathBuf::from(row.get::<_, String>(5)?),
                u64::try_from(row.get::<_, i64>(6)?).unwrap_or_default(),
            ),
            identity: row.get(7)?,
            current: Placing {
                path: PathBuf::from(row.get::<_, String>(8)?),
                size: u64::try_from(row.get::<_, i64>(9)?).unwrap_or_default(),
                subtitles: None,
            },
            current_identity: row.get(10)?,
            release: row.get(11)?,
            moved: Timestamp::from_secs(row.get(12)?),
            restoring: row.get(13)?,
            subtitles: super::super::subtitles::read(row, 14)?,
        })
    })?;
    Ok(upgrades.collect::<Result<_, _>>()?)
}

impl Store {
    pub(crate) async fn upgrades(
        &self,
        kind: LibraryKind,
        title: i64,
        since: i64,
    ) -> Result<Vec<Upgrade>, StoreError> {
        self.inner
            .readers
            .read(move |conn| eligible(conn, Which::Title(kind, title), since))
            .await
    }

    pub(crate) async fn begin_undo(
        &self,
        owner: Owner,
        id: i64,
        root: PathBuf,
        since: i64,
    ) -> Result<Option<Upgrade>, StoreError> {
        self.sql(move |conn| {
            let Some(pair) = eligible(conn, Which::One(id), since)?.pop() else {
                return Ok(None);
            };
            if pair.owner != owner || pair.old.library != root {
                return Ok(None);
            }
            conn.execute("UPDATE upgrade SET restoring = 1 WHERE replaced = ?1", [id])?;
            Ok(Some(pair))
        })
        .await
    }

    pub(crate) async fn pending_undo(&self, id: i64) -> Result<Option<Upgrade>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(eligible(conn, Which::One(id), i64::MIN)?
                    .pop()
                    .filter(|p| p.restoring))
            })
            .await
    }

    pub(crate) async fn cancel_undo(&self, id: i64) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute("UPDATE upgrade SET restoring = 0 WHERE replaced = ?1", [id])?;
            Ok(())
        })
        .await
    }

    /// Recheck inside the writer transaction. The upgrade leaves only
    /// after this commit, under its own retention row and identity.
    pub(crate) async fn finish_undo(
        &self,
        mut pair: Upgrade,
        now: Timestamp,
        subtitles: Option<Set>,
    ) -> Result<Option<i64>, StoreError> {
        self.sql(move |conn| {
            pair.restoring = true;
            if eligible(conn, Which::One(pair.id), i64::MIN)?.pop().as_ref() != Some(&pair) {
                return Ok(None);
            }
            let (table, owner) = pair.owner.row();
            let displaced: Option<String> = conn.query_row(
                &format!("SELECT subtitles FROM {table} WHERE id = ?1"), [owner], |row| row.get(0)
            )?;
            conn.execute(&format!(
                "UPDATE {table} SET (file, file_size, file_quality, file_revision, file_release, file_at, file_placed) = \
                 (SELECT r.path, r.size, u.quality, u.revision, u.release, u.arrived, u.placed \
                  FROM upgrade u JOIN replaced_file r ON r.id = u.replaced WHERE r.id = ?2), \
                  file_first = NULL, replace_asked = NULL, subtitles = ?3 WHERE id = ?1"
            ), params![owner, pair.id, super::super::subtitles::encode(subtitles.as_ref())?])?;
            let new = conn.query_row(
                "INSERT INTO replaced_file (library, path, size, at, identity, after_undo, subtitles) \
                 SELECT r.library, u.current_path, u.current_size, ?2, u.current_identity, 1, ?3 \
                 FROM upgrade u JOIN replaced_file r ON r.id = u.replaced WHERE r.id = ?1 RETURNING id",
                params![pair.id, now.secs(), displaced], |row| row.get(0),
            )?;
            let filename = pair.old.path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            conn.execute(
                "INSERT INTO undo_activity (displaced, movie, episode, restored) \
                 SELECT ?1, movie, episode, coalesce(release, ?2) FROM upgrade WHERE replaced = ?3",
                params![new, filename, pair.id],
            )?;
            conn.execute("DELETE FROM replaced_file WHERE id = ?1", [pair.id])?;
            Ok(Some(new))
        }).await
    }
}
