//! What a person asks of a file that is not good: another in its place.

use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};

use super::super::{Store, StoreError};
use super::grabs::{block, fetched_sql, queue_search};
use crate::domain::{Asker, EpisodeId, SeriesId, SeriesTarget, Timestamp};

/// Why `series_block` has the release of a file that a person asked to replace.
const REPLACED: &str = "replaced";

/// What asking for another file came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceAsked {
    /// It is asked for, and a search of the episode waits.
    Asked,
    /// A release that holds the episode is being fetched already.
    Fetching,
    /// The show has no such episode, or the episode has no file or no number to look for.
    NoFile,
}

impl Store {
    /// Where the file of an episode of the show is, below the library.
    pub async fn episode_file_path(
        &self,
        series: SeriesId,
        episode: EpisodeId,
    ) -> Result<Option<PathBuf>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare("SELECT file FROM episode WHERE id = ?1 AND series = ?2")?
                    .query_row(params![episode.get(), series.get()], |row| {
                        row.get::<_, Option<String>>(0)
                    })
                    .optional()?
                    .flatten()
                    .map(PathBuf::from))
            })
            .await
    }

    /// Asks for another file in the place of the one the episode has, in one commit: the release it
    /// came from is blocked for the show, and a person's search of the episode waits. `size` is what
    /// the file has on the disk now. One of another size than the store has is not the file of the
    /// release, which is not blocked, but one a person put there, and it is what gives way. Asked
    /// again it only searches again. Nothing is written while a release is being fetched for the
    /// episode.
    pub async fn ask_replace(
        &self,
        series: SeriesId,
        episode: EpisodeId,
        size: Option<u64>,
        now: Timestamp,
    ) -> Result<ReplaceAsked, StoreError> {
        let size = size
            .map(i64::try_from)
            .transpose()
            .map_err(|_| StoreError::Unrepresentable("a file size past i64::MAX"))?;
        self.sql(move |conn| ask(conn, series, episode, size, now))
            .await
    }

    /// Keeps the file the episode has: another is no longer asked for, and what asking for it
    /// wrote is undone. `false` when the show has no such episode.
    pub async fn keep_file(
        &self,
        series: SeriesId,
        episode: EpisodeId,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let ids = params![episode.get(), series.get()];
            conn.prepare(
                "DELETE FROM series_block WHERE reason = ?3 AND (series, title) IN \
                 (SELECT series, file_release FROM episode \
                   WHERE id = ?1 AND series = ?2 AND replace_asked IS NOT NULL)",
            )?
            .execute(params![episode.get(), series.get(), REPLACED])?;
            conn.prepare(
                "DELETE FROM series_search WHERE finished IS NULL AND episode IN \
                 (SELECT id FROM episode \
                   WHERE id = ?1 AND series = ?2 AND replace_asked IS NOT NULL)",
            )?
            .execute(ids)?;
            Ok(conn
                .prepare("UPDATE episode SET replace_asked = NULL WHERE id = ?1 AND series = ?2")?
                .execute(ids)?
                > 0)
        })
        .await
    }
}

/// What the store has of the file of an episode.
struct Had {
    size: Option<i64>,
    release: Option<String>,
    asked: bool,
    fetching: bool,
}

fn ask(
    conn: &Connection,
    series: SeriesId,
    episode: EpisodeId,
    size: Option<i64>,
    now: Timestamp,
) -> Result<ReplaceAsked, StoreError> {
    let had = conn
        .prepare(&format!(
            "SELECT file_size, file_release, replace_asked IS NOT NULL, {fetched} FROM episode e \
             WHERE id = ?1 AND series = ?2 AND file IS NOT NULL AND number IS NOT NULL",
            fetched = fetched_sql("e.id"),
        ))?
        .query_row(params![episode.get(), series.get()], |row| {
            Ok(Had {
                size: row.get(0)?,
                release: row.get(1)?,
                asked: row.get(2)?,
                fetching: row.get(3)?,
            })
        })
        .optional()?;
    let Some(had) = had else {
        return Ok(ReplaceAsked::NoFile);
    };
    if had.fetching {
        return Ok(ReplaceAsked::Fetching);
    }
    if size.is_some() && size != had.size {
        conn.prepare(
            "UPDATE episode SET file_size = ?2, file_release = NULL, file_revision = 1, \
               file_first = NULL, subtitles = NULL, file_placed = 0 WHERE id = ?1",
        )?
        .execute(params![episode.get(), size])?;
    } else if let Some(release) = had.release.filter(|_| !had.asked) {
        block(conn, series, &release, REPLACED, now)?;
    }
    conn.prepare("UPDATE episode SET replace_asked = COALESCE(replace_asked, ?2) WHERE id = ?1")?
        .execute(params![episode.get(), now.secs()])?;
    queue_search(
        conn,
        SeriesTarget::Episode(series, episode),
        now,
        Asker::Person,
    )?;
    Ok(ReplaceAsked::Asked)
}
