//! What became of the last search of a show, a season and an episode, for the pages.
//!
//! A search of a show or a season is its row, which is kept for a week. An episode is looked for
//! by the searches of its season and its show too, so what became of its last search is worked
//! out: from when the indexers were last asked for it (`episode.searched`, which every search
//! writes), the grabs that hold it, and the searches that no indexer answered.

use std::collections::BTreeMap;

use rusqlite::{Connection, Row, params};

use super::{StoreError, search_target, time, time_opt};
use crate::domain::{EpisodeId, SearchNote, SeriesId, SeriesTarget, Timestamp};
use crate::store::SearchResult;

/// The last search of something, and what came of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastSearch {
    /// When it ended, or for an episode when the indexers were asked for it.
    pub at: Timestamp,
    /// What it came to.
    pub result: SearchResult,
}

/// The last searches of a show as a whole, and of each of its seasons.
pub(super) type OfShow = (Option<LastSearch>, BTreeMap<u16, LastSearch>);

/// The last search of the show `series` and of each season of it that ended within the week.
pub(super) fn of_show(conn: &Connection, series: SeriesId) -> Result<OfShow, StoreError> {
    let mut statement = conn.prepare(
        "SELECT season, finished, grabbed, note FROM series_search \
         WHERE series = ?1 AND episode IS NULL AND finished IS NOT NULL ORDER BY finished, id",
    )?;
    let mut rows = statement.query([series.get()])?;
    let mut found = OfShow::default();
    while let Some(row) = rows.next()? {
        let note = match row.get::<_, Option<String>>(3)? {
            // A note no longer written is of a search that became others.
            Some(text) => match SearchNote::parse(&text) {
                Some(note) => Some(note),
                None => continue,
            },
            None => None,
        };
        let search = LastSearch {
            at: time(row, 1)?,
            result: SearchResult {
                grabbed: row.get::<_, Option<u32>>(2)?.unwrap_or_default(),
                note,
            },
        };
        match row.get::<_, Option<u16>>(0)? {
            Some(season) => {
                found.1.insert(season, search);
            }
            None => found.0 = Some(search),
        }
    }
    Ok(found)
}

/// A search that ended with no indexer having answered.
#[derive(Debug)]
pub(super) struct Unanswered {
    target: SeriesTarget,
    asked: Timestamp,
    finished: Timestamp,
    note: SearchNote,
}

impl Unanswered {
    /// Whether it was to look for the episode `id` of `season` of the show `series`.
    fn covers(&self, series: SeriesId, season: u16, id: EpisodeId) -> bool {
        match self.target {
            SeriesTarget::Show(of) => of == series,
            SeriesTarget::Season(of, number) => of == series && number == season,
            SeriesTarget::Episode(_, episode) => episode == id,
        }
    }
}

/// The searches of the show `series`, or of every show, that no indexer answered, or that were not made
/// for want of the library.
pub(super) fn unanswered(
    conn: &Connection,
    series: Option<SeriesId>,
) -> Result<Vec<Unanswered>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT series, season, episode, asked, finished, note FROM series_search \
         WHERE finished IS NOT NULL AND note IN (?2, ?3) AND (?1 IS NULL OR series = ?1)",
    )?;
    let [silent, away] = [SearchNote::NoIndexerAnswered, SearchNote::NoLibrary];
    let of = params![series.map(SeriesId::get), silent.as_str(), away.as_str()];
    let rows = statement.query_map(of, |row| {
        let note: String = row.get(5)?;
        Ok(Unanswered {
            note: if note == away.as_str() { away } else { silent },
            target: search_target(SeriesId::new(row.get(0)?), row.get(1)?, row.get(2)?),
            asked: time(row, 3)?,
            finished: time(row, 4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The columns [`Asked::at`] reads, of `episode e`: when the indexers were last asked for it, and
/// when a release that holds it was last grabbed.
macro_rules! asked_columns {
    () => {
        "e.searched, (SELECT MAX(ag.grabbed) FROM series_grab_episode ae \
           CROSS JOIN series_grab ag ON ag.nzo_id = ae.nzo_id WHERE ae.episode = e.id)"
    };
}
pub(super) use asked_columns;

/// What the row of an episode says of its last search.
#[derive(Debug, Clone, Copy)]
pub(super) struct Asked {
    searched: Option<Timestamp>,
    grabbed: Option<Timestamp>,
}

impl Asked {
    /// The [`asked_columns`] from `at`.
    pub(super) fn at(row: &Row<'_>, at: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            searched: time_opt(row, at)?,
            grabbed: time_opt(row, at + 1)?,
        })
    }

    /// The last search of the episode `id`: one that no indexer answered, when the episode was not
    /// asked for since that search was asked, else the last time the indexers were asked for it. It
    /// grabbed the episode if a release that holds it was grabbed since.
    pub(super) fn last(
        self,
        series: SeriesId,
        season: u16,
        id: EpisodeId,
        unanswered: &[Unanswered],
    ) -> Option<LastSearch> {
        let silent = unanswered
            .iter()
            .filter(|search| search.covers(series, season, id))
            .filter(|search| self.searched.is_none_or(|at| at < search.asked))
            .max_by_key(|search| search.finished);
        let result = |grabbed, note| SearchResult { grabbed, note };
        if let Some(search) = silent {
            return Some(LastSearch {
                at: search.finished,
                result: result(0, Some(search.note)),
            });
        }
        let at = self.searched?;
        let grabbed = self.grabbed.is_some_and(|grabbed| grabbed >= at);
        Some(LastSearch {
            at,
            result: if grabbed {
                result(1, None)
            } else {
                result(0, Some(SearchNote::NothingFound))
            },
        })
    }
}
