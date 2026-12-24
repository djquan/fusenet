//! A show by its seasons, as an app that asks for seasons reads and writes it.

use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, params};

use super::grabs::queue_whole_show_search;
use super::{SERIES_COLUMNS, SeriesRow, Store, StoreError, series_by_id, series_row};
use crate::domain::{EpisodeId, SeasonsAsked, SeriesId, Timestamp};

/// What a season of a show has. The specials that TVmaze gives no number are in none of the counts:
/// they are never wanted, so a season that counted them would never be complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonCounts {
    /// Its number: 0 is the specials.
    pub season: u16,
    /// Its episodes, those to come included.
    pub episodes: u32,
    /// Those that have a file.
    pub had: u32,
    /// Those that have a file, or aired and are monitored.
    pub expected: u32,
    /// Whether an episode of it is monitored.
    pub monitored: bool,
    /// The bytes of its files.
    pub bytes: u64,
}

/// A show with what each of its seasons has, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesSeasons {
    /// The show.
    pub series: SeriesRow,
    /// Its seasons.
    pub seasons: Vec<SeasonCounts>,
}

/// What came of asking a watched show for seasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeasonsTaken {
    /// They are monitored.
    Taken,
    /// The show has none of them, and nothing was written. These are the ones it has.
    NoSuch(Vec<u16>),
    /// No such show is stored.
    NoShow,
}

/// The counts of each season of the shows that `of` leaves. An episode of a file that holds two counts
/// as one that has a file, and the bytes of the file count once.
fn counts_sql(of: &str) -> String {
    format!(
        "SELECT series, season, sum(episodes), sum(had), sum(expected), max(monitored), sum(bytes) \
         FROM (SELECT series, season, count(*) AS episodes, count(file) AS had, \
                 sum(file IS NOT NULL OR (monitored = 1 AND aired IS NOT NULL AND aired <= ?1)) \
                   AS expected, \
                 max(monitored) AS monitored, coalesce(max(file_size), 0) AS bytes \
               FROM episode WHERE number IS NOT NULL {of} \
               GROUP BY series, season, coalesce(file, id)) \
         GROUP BY series, season ORDER BY series, season"
    )
}

impl Store {
    /// The show that TheTVDB knows as `tvdb`: the first that was added, if two say they are.
    pub async fn series_by_tvdb(&self, tvdb: u32) -> Result<Option<SeriesRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(&format!(
                        "SELECT {SERIES_COLUMNS} FROM series WHERE tvdb = ?1 ORDER BY id LIMIT 1"
                    ))?
                    .query_row([tvdb], series_row)
                    .optional()?)
            })
            .await
    }

    /// Every show, or the show `one` alone, with what each of its seasons has at `now`, as one read.
    pub async fn series_seasons(
        &self,
        one: Option<SeriesId>,
        now: Timestamp,
    ) -> Result<Vec<SeriesSeasons>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let id = one.map(SeriesId::get);
                let (shows_of, episodes_of) = match id {
                    Some(id) => (format!("WHERE id = {id}"), format!("AND series = {id}")),
                    None => (String::new(), String::new()),
                };
                let mut counts: HashMap<i64, Vec<SeasonCounts>> = HashMap::new();
                let mut statement = tx.prepare(&counts_sql(&episodes_of))?;
                let mut rows = statement.query([now.secs()])?;
                while let Some(row) = rows.next()? {
                    counts.entry(row.get(0)?).or_default().push(SeasonCounts {
                        season: row.get(1)?,
                        episodes: row.get(2)?,
                        had: row.get(3)?,
                        expected: row.get(4)?,
                        monitored: row.get(5)?,
                        bytes: u64::try_from(row.get::<_, i64>(6)?).unwrap_or_default(),
                    });
                }
                let mut statement = tx.prepare(&format!(
                    "SELECT {SERIES_COLUMNS} FROM series {shows_of} ORDER BY id"
                ))?;
                let shows = statement
                    .query_map([], series_row)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(shows
                    .into_iter()
                    .map(|series| SeriesSeasons {
                        seasons: counts.remove(&series.id.get()).unwrap_or_default(),
                        series,
                    })
                    .collect())
            })
            .await
    }

    /// Monitors the seasons `asked` names of the show `id`, in one commit, and has their new episodes
    /// follow them. What the show was monitored for stays, so two that ask at once both get theirs.
    /// A show that was not watched is watched for the seasons asked for and no other: what was
    /// monitored of it when a person stopped it stays unasked for. A search of the show is queued
    /// when `asked` says so and an episode became monitored.
    pub async fn ask_seasons(
        &self,
        id: SeriesId,
        asked: SeasonsAsked,
        now: Timestamp,
    ) -> Result<SeasonsTaken, StoreError> {
        self.sql(move |conn| ask(conn, id, &asked, now)).await
    }

    /// Monitors the episodes `ids`, or stops. One that is not stored is passed over.
    pub async fn set_episodes_monitored(
        &self,
        ids: Vec<EpisodeId>,
        on: bool,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let mut update = conn.prepare("UPDATE episode SET monitored = ?2 WHERE id = ?1")?;
            for id in ids {
                update.execute(params![id.get(), on])?;
            }
            Ok(())
        })
        .await
    }
}

fn ask(
    conn: &Connection,
    id: SeriesId,
    asked: &SeasonsAsked,
    now: Timestamp,
) -> Result<SeasonsTaken, StoreError> {
    let Some(show) = series_by_id(conn, id)? else {
        return Ok(SeasonsTaken::NoShow);
    };
    let has: BTreeSet<u16> = conn
        .prepare("SELECT DISTINCT season FROM episode WHERE series = ?1 AND number IS NOT NULL")?
        .query_map([id.get()], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    if has.is_disjoint(&asked.seasons) {
        return Ok(SeasonsTaken::NoSuch(has.into_iter().collect()));
    }
    let mut update = conn.prepare(
        "UPDATE episode SET monitored = ?3 WHERE series = ?1 AND season = ?2 AND monitored <> ?3",
    )?;
    if !show.monitored {
        for season in has.difference(&asked.seasons) {
            update.execute(params![id.get(), season, false])?;
        }
    }
    let mut changed = usize::from(!show.monitored);
    for season in &asked.seasons {
        changed += update.execute(params![id.get(), season, true])?;
    }
    conn.prepare(
        "UPDATE series SET monitored = 1, by_season = by_season OR monitor_new = 0 OR monitored = 0 \
         WHERE id = ?1",
    )?
    .execute([id.get()])?;
    if asked.search && changed > 0 {
        queue_whole_show_search(conn, id, now)?;
    }
    Ok(SeasonsTaken::Taken)
}
