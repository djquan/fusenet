//! Unfiled videos from a completed library job. The watcher records the
//! candidates. A browser can pick only a recorded video and an unfilled
//! catalogue row. The writer checks both before and after the move.

use std::io;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use tokio::sync::MutexGuard;

use super::{LibraryKind, Store, StoreError, notices};
use crate::domain::notice::Event;
use crate::domain::{EpisodeId, MovieId, NzoId, SeriesId, Timestamp};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Candidate {
    pub path: PathBuf,
    pub size: u64,
    pub identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<crate::collect::files::Incoming>,
}

impl Candidate {
    pub(crate) fn subtitle_count(&self) -> usize {
        self.subtitles.as_ref().map_or(0, |s| s.count())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub job: NzoId,
    pub storage: PathBuf,
    pub videos: Vec<Candidate>,
    pub release: String,
    pub quality: String,
    pub revision: u8,
    pub kind: LibraryKind,
}

pub(crate) struct Offer {
    pub source: Source,
    pub pending: Option<Claim>,
}

/// Only these identifiers and the preview checksum come from the browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Request {
    pub video: usize,
    pub target: String,
    pub check: String,
}

/// The exact destination the operator confirmed. A metadata refresh or
/// naming rule change must not redirect a move that is already under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Claim {
    pub request: Request,
    pub owner: Target,
    pub root: PathBuf,
    pub root_id: (u64, u64),
    pub path: String,
    pub copied: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Target {
    pub id: i64,
    pub title: String,
    pub year: Option<u16>,
    pub folder: String,
    pub root: Option<i64>,
    pub episode: Option<Episode>,
    pub tmdb: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Episode {
    pub id: i64,
    pub season: u16,
    pub number: u16,
    pub title: String,
}

impl Target {
    pub fn key(&self) -> String {
        match &self.episode {
            Some(episode) => format!("episode-{}", episode.id),
            None => format!("movie-{}", self.id),
        }
    }

    pub fn kind(&self) -> LibraryKind {
        if self.episode.is_some() {
            LibraryKind::Series
        } else {
            LibraryKind::Movies
        }
    }
}

fn encode(value: &impl Serialize) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|error| io::Error::other(error).into())
}

// Start with the small candidate table, never the full job history. Once
// another job fills all the gaps the alert goes away without a disk walk.
const AVAILABLE: &str = "FROM manual_import r
    CROSS JOIN job j ON j.nzo_id=r.nzo_id
    LEFT JOIN movie_grab m ON m.nzo_id=r.nzo_id
    LEFT JOIN series_grab s ON s.nzo_id=r.nzo_id
    WHERE j.outcome='completed' AND j.storage=j.output_dir||'/'||j.folder AND NOT r.dismissed
    AND (r.pending IS NOT NULL OR
      ((m.settled IS NULL AND m.tries>0 OR m.outcome LIKE 'no video for %')
        AND EXISTS(SELECT 1 FROM movie WHERE id=m.movie AND file IS NULL))
      OR ((s.settled IS NULL AND s.tries>0 OR s.outcome LIKE 'no video for %')
        AND EXISTS(SELECT 1 FROM series_grab_episode ge JOIN episode e ON e.id=ge.episode
                   WHERE ge.nzo_id=s.nzo_id AND e.file IS NULL)))";

fn offer(conn: &Connection, job: &NzoId) -> Result<Option<Offer>, StoreError> {
    let sql = format!(
        "SELECT j.storage, r.videos, coalesce(s.title,m.title), coalesce(s.quality,m.quality),
                coalesce(s.revision,m.revision), s.series IS NOT NULL, r.pending
         {AVAILABLE} AND j.nzo_id=?1"
    );
    let mut query = conn.prepare(&sql)?;
    let mut rows = query.query([job.as_str()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let source = Source {
        job: job.clone(),
        storage: row.get::<_, String>(0)?.into(),
        videos: serde_json::from_str(&row.get::<_, String>(1)?).map_err(io::Error::other)?,
        release: row.get(2)?,
        quality: row.get(3)?,
        revision: row.get(4)?,
        kind: if row.get(5)? {
            LibraryKind::Series
        } else {
            LibraryKind::Movies
        },
    };
    Ok(Some(Offer {
        source,
        pending: row
            .get::<_, Option<String>>(6)?
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(io::Error::other)?,
    }))
}

const MOVIES: &str = "SELECT m.id,m.title,m.year,m.folder,m.root_id,NULL,NULL,NULL,NULL,m.tmdb
    FROM movie m WHERE m.file IS NULL AND NOT EXISTS(
        SELECT 1 FROM manual_import r WHERE r.target='movie-'||m.id AND r.nzo_id<>?1)
    AND NOT EXISTS(
        SELECT 1 FROM movie_grab g WHERE g.movie=m.id AND g.settled IS NULL AND g.nzo_id<>?1)";
const EPISODES: &str =
    "SELECT s.id,s.title,s.year,s.folder,s.root_id,e.id,e.season,e.number,e.title,NULL
    FROM episode e JOIN series s ON s.id=e.series
    WHERE e.file IS NULL AND e.number IS NOT NULL AND NOT EXISTS(
       SELECT 1 FROM manual_import r WHERE r.target='episode-'||e.id AND r.nzo_id<>?1)
    AND NOT EXISTS(
       SELECT 1 FROM series_grab_episode ge JOIN series_grab g USING(nzo_id)
       WHERE ge.episode=e.id AND g.settled IS NULL AND g.nzo_id<>?1)";

fn target(row: &Row<'_>) -> rusqlite::Result<Target> {
    Ok(Target {
        id: row.get(0)?,
        title: row.get(1)?,
        year: row.get(2)?,
        folder: row.get(3)?,
        root: row.get(4)?,
        episode: match row.get(5)? {
            Some(id) => Some(Episode {
                id,
                season: row.get(6)?,
                number: row.get(7)?,
                title: row.get(8)?,
            }),
            None => None,
        },
        tmdb: row.get(9)?,
    })
}

/// Removing the original title cascades to its grab and its confirmation.
/// Removing the destination would leave a moved video without an owner.
pub(super) fn before_removing(
    conn: &Connection,
    kind: LibraryKind,
    id: i64,
) -> Result<(), StoreError> {
    let table = kind.table();
    let destination = match kind {
        LibraryKind::Movies => "r.target='movie-'||?1",
        LibraryKind::Series => {
            "EXISTS(SELECT 1 FROM episode e WHERE e.series=?1 AND r.target='episode-'||e.id)"
        }
    };
    let sql = format!(
        "SELECT 1 FROM manual_import r WHERE r.target IS NOT NULL AND
         (EXISTS(SELECT 1 FROM {table}_grab g WHERE g.nzo_id=r.nzo_id AND g.{table}=?1)
          OR {destination})"
    );
    if conn.prepare(&sql)?.exists([id])? {
        return Err(StoreError::ImportPending);
    }
    Ok(())
}

/// A search or feed can select a release before confirmation and submit it
/// afterwards. Check every target on the writer before recording any grab.
pub(super) fn admit(
    conn: &Connection,
    kind: LibraryKind,
    ids: impl IntoIterator<Item = i64>,
) -> Result<(), StoreError> {
    let prefix = match kind {
        LibraryKind::Series => "episode",
        LibraryKind::Movies => "movie",
    };
    let mut reserved = conn.prepare("SELECT 1 FROM manual_import WHERE target=?1")?;
    for id in ids {
        if reserved.exists([format!("{prefix}-{id}")])? {
            return Err(StoreError::ImportPending);
        }
    }
    Ok(())
}

/// A retry can reopen a settled grab under the same or a new job ID.
pub(super) fn reserved(conn: &Connection, old: &NzoId) -> Result<bool, StoreError> {
    Ok(conn
        .prepare(
            "SELECT 1 FROM movie_grab g JOIN manual_import r ON r.target='movie-'||g.movie
        WHERE g.nzo_id=?1 UNION ALL
        SELECT 1 FROM series_grab_episode ge JOIN manual_import r ON r.target='episode-'||ge.episode
        WHERE ge.nzo_id=?1",
        )?
        .exists([old.as_str()])?)
}

fn selected(conn: &Connection, job: &NzoId, key: &str) -> Result<Option<Target>, StoreError> {
    let Some((kind, id)) = key
        .split_once('-')
        .and_then(|(k, n)| Some((k, n.parse::<i64>().ok()?)))
    else {
        return Ok(None);
    };
    let sql = match kind {
        "movie" => format!("{MOVIES} AND m.id=?2"),
        "episode" => format!("{EPISODES} AND e.id=?2"),
        _ => return Ok(None),
    };
    Ok(conn
        .query_row(&sql, params![job.as_str(), id], target)
        .optional()?)
}

pub(crate) const PAGE: usize = 50;

impl Store {
    /// A manual move and the watcher's two settlement loops share the same
    /// turn. Each library kind can keep working while the other is offline.
    pub(crate) async fn filing(&self, kind: LibraryKind) -> MutexGuard<'_, ()> {
        match kind {
            LibraryKind::Movies => self.inner.filing_movies.lock().await,
            LibraryKind::Series => self.inner.filing_series.lock().await,
        }
    }

    /// Check before a retry touches the previous download's work directory.
    pub(crate) async fn import_reserved(&self, job: NzoId) -> Result<bool, StoreError> {
        self.inner
            .readers
            .read(move |conn| reserved(conn, &job))
            .await
    }

    pub(crate) async fn offer_videos(
        &self,
        job: NzoId,
        videos: Vec<Candidate>,
    ) -> Result<(), StoreError> {
        let videos = encode(&videos)?;
        self.sql(move |conn| {
            // Never bless a different file after an automatic retry.
            conn.execute(
                "INSERT OR IGNORE INTO manual_import(nzo_id,videos)
                SELECT nzo_id,?2 FROM job WHERE nzo_id=?1 AND outcome='completed'",
                params![job.as_str(), videos],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn unfiled(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<(String, String)>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!(
                    "SELECT r.nzo_id,coalesce(s.title,m.title) {AVAILABLE}
                ORDER BY j.finished DESC,j.id DESC LIMIT ?1 OFFSET ?2"
                );
                let mut query = conn.prepare(&sql)?;
                let rows = query.query_map(params![limit as i64, offset as i64], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub(crate) async fn unfiled_job(&self, job: NzoId) -> Result<Option<Offer>, StoreError> {
        self.inner.readers.read(move |conn| offer(conn, &job)).await
    }

    pub(crate) async fn dismiss_import(
        &self,
        job: NzoId,
        check: String,
    ) -> Result<bool, StoreError> {
        let Some(row) = self.unfiled_job(job.clone()).await? else {
            return Ok(false);
        };
        // A long copy may just be finishing. Never dismiss or release the
        // claim under a write, or apply an old form to the next selection.
        let _alone = self.filing(row.source.kind).await;
        self.sql(move |conn| {
            let Some(row) = offer(conn, &job)? else {
                return Ok(false);
            };
            let expected = row
                .pending
                .as_ref()
                .map_or("", |claim| &claim.request.check);
            if check != expected {
                return Ok(false);
            }
            Ok(conn.execute(
                "UPDATE manual_import SET dismissed=1,videos='[]',pending=NULL WHERE nzo_id=?1",
                [job.as_str()],
            )? == 1)
        })
        .await
    }

    pub(crate) async fn import_targets(
        &self,
        job: NzoId,
        query: Option<String>,
        offset: usize,
    ) -> Result<Vec<Target>, StoreError> {
        let sql = if query.is_some() {
            format!(
                "{MOVIES} AND instr(lower(m.title), lower(?2))>0
                 UNION ALL {EPISODES} AND instr(lower(s.title || ' ' ||
                   printf('S%02dE%02d',e.season,e.number) || ' ' || e.title),lower(?2))>0"
            )
        } else {
            format!(
                "{MOVIES} AND m.id=(SELECT movie FROM movie_grab WHERE nzo_id=?1)
                 UNION ALL {EPISODES} AND e.id IN (
                   SELECT episode FROM series_grab_episode WHERE nzo_id=?1)"
            )
        };
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!("{sql} ORDER BY 2 COLLATE NOCASE, 1, 7, 8 LIMIT ?3 OFFSET ?4");
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(
                    params![job.as_str(), query, (PAGE + 1) as i64, offset as i64],
                    target,
                )?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub(crate) async fn import_target(
        &self,
        job: NzoId,
        key: String,
    ) -> Result<Option<Target>, StoreError> {
        self.inner
            .readers
            .read(move |conn| selected(conn, &job, &key))
            .await
    }

    pub(crate) async fn claim_import(
        &self,
        from: Source,
        to: Target,
        claim: Claim,
        previous: Option<Claim>,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            if !allowed(conn, &from, &to, &claim.path)? {
                return Ok(false);
            }
            Ok(conn.execute(
                "UPDATE manual_import SET pending=?2 WHERE nzo_id=?1 AND pending IS ?3",
                params![
                    from.job.as_str(),
                    encode(&claim)?,
                    previous.as_ref().map(encode).transpose()?
                ],
            )? == 1)
        })
        .await
    }

    pub(crate) async fn pending_imports(
        &self,
        kind: LibraryKind,
    ) -> Result<Vec<NzoId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut stmt = conn.prepare(&format!(
                    "SELECT r.nzo_id FROM manual_import r
                JOIN {}_grab g USING(nzo_id) WHERE r.target IS NOT NULL",
                    kind.table()
                ))?;
                let mut rows = stmt.query([])?;
                let mut found = Vec::new();
                while let Some(row) = rows.next()? {
                    if let Some(job) = NzoId::parse(&row.get::<_, String>(0)?) {
                        found.push(job);
                    }
                }
                Ok(found)
            })
            .await
    }

    pub(crate) async fn cancel_import(&self, job: NzoId) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "UPDATE manual_import SET pending=NULL WHERE nzo_id=?1",
                [job.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn finish_import(
        &self,
        mut from: Source,
        to: Target,
        claim: Claim,
        now: Timestamp,
        subtitles: Option<crate::collect::subtitles::Set>,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let job = from.job.as_str();
            let ours = conn
                .prepare("SELECT 1 FROM manual_import WHERE nzo_id=?1 AND pending=?2")?
                .exists(params![job, encode(&claim)?])?;
            if !ours
                || claim.request.video >= from.videos.len()
                || !allowed(conn, &from, &to, &claim.path)?
            {
                return Ok(false);
            }
            let video = from.videos.remove(claim.request.video);
            record(conn, &from, &to, &claim.path, video.size, now, subtitles)?;
            if settle(conn, &from, now)? || from.videos.is_empty() {
                conn.execute("DELETE FROM manual_import WHERE nzo_id=?1", [job])?;
            } else {
                conn.execute(
                    "UPDATE manual_import SET videos=?2,pending=NULL WHERE nzo_id=?1",
                    params![job, encode(&from.videos)?],
                )?;
            }
            Ok(true)
        })
        .await
    }
}

fn record(
    conn: &Connection,
    from: &Source,
    to: &Target,
    path: &str,
    size: u64,
    now: Timestamp,
    subtitles: Option<crate::collect::subtitles::Set>,
) -> Result<(), StoreError> {
    let size = i64::try_from(size)
        .map_err(|_| StoreError::Unrepresentable("a video size past i64::MAX"))?;
    let (table, id, extra, ready) = match &to.episode {
        Some(ep) => (
            "episode",
            ep.id,
            "",
            Event::episodes_ready(
                SeriesId::new(to.id),
                &to.title,
                [(
                    EpisodeId::new(ep.id),
                    ep.season,
                    ep.number,
                    ep.title.clone(),
                )],
            ),
        ),
        None => (
            "movie",
            to.id,
            ", gave_up=NULL",
            Event::movie_ready(MovieId::new(to.id), &to.title, to.year),
        ),
    };
    conn.execute(
        &format!(
            "UPDATE {table} SET file=?2, file_size=?3, file_quality=?4, file_at=?5,
             file_first=?5, file_revision=?6, file_release=?7, subtitles=?8, file_placed=1, replace_asked=NULL {extra}
             WHERE id=?1 AND file IS NULL"
        ),
        params![id, path, size, from.quality, now.secs(), from.revision, from.release, super::subtitles::encode(subtitles.as_ref())?],
    )?;
    notices::record(conn, &ready, now)
}

/// Preserve the original block if this was really for another title or
/// if a pack still lacks an episode. Resolve only this grab's own block.
fn settle(conn: &Connection, from: &Source, now: Timestamp) -> Result<bool, StoreError> {
    let job = from.job.as_str();
    let missing = match from.kind {
        LibraryKind::Series => {
            "SELECT 1 FROM series_grab_episode ge JOIN episode e ON e.id=ge.episode
             WHERE ge.nzo_id=?1 AND e.file IS NULL"
        }
        LibraryKind::Movies => {
            "SELECT 1 FROM movie_grab g JOIN movie m ON m.id=g.movie
             WHERE g.nzo_id=?1 AND m.file IS NULL"
        }
    };
    if conn.prepare(missing)?.exists([job])? {
        return Ok(false);
    }
    let name = from.kind.table();
    conn.execute(
        &format!(
            "DELETE FROM {name}_block WHERE reason LIKE 'no video for %'
             AND ({name},title,blocked) IN (SELECT {name}, title, settled FROM {name}_grab WHERE nzo_id=?1)"
        ),
        [job],
    )?;
    let size = if from.kind == LibraryKind::Movies {
        ", placing_size=NULL, placing_subtitles=NULL"
    } else {
        ""
    };
    conn.execute(
        &format!(
            "UPDATE {name}_grab SET outcome='imported', filing='filed', settled=?2,
             next_try=NULL, placing=NULL {size} WHERE nzo_id=?1"
        ),
        params![job, now.secs()],
    )?;
    Ok(true)
}

fn allowed(conn: &Connection, from: &Source, to: &Target, path: &str) -> Result<bool, StoreError> {
    Ok(offer(conn, &from.job)?.is_some_and(|o| o.source == *from)
        && selected(conn, &from.job, &to.key())?.as_ref() == Some(to)
        && !conn
            .prepare(
                "SELECT 1 FROM episode WHERE file=?1 UNION ALL SELECT 1 FROM movie WHERE file=?1
            UNION ALL SELECT 1 FROM replaced_file WHERE path=?1 AND moved IS NULL",
            )?
            .exists([path])?)
}
