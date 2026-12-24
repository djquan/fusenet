//! A show by its seasons, as an app that asks for seasons reads and writes it.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, params};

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
    /// Whether the season is wanted as a whole, and not only episodes of it.
    pub asked: bool,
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
        "SELECT series, season, sum(episodes), sum(had), sum(expected), max(monitored), sum(bytes), \
           EXISTS (SELECT 1 FROM series_asked a WHERE a.series = f.series AND a.season = f.season) \
         FROM (SELECT series, season, count(*) AS episodes, count(file) AS had, \
                 sum(file IS NOT NULL OR (monitored = 1 AND aired IS NOT NULL AND aired <= ?1)) \
                   AS expected, \
                 max(monitored) AS monitored, coalesce(max(file_size), 0) AS bytes \
               FROM episode WHERE number IS NOT NULL {of} \
               GROUP BY series, season, coalesce(file, id)) f \
         GROUP BY series, season ORDER BY series, season"
    )
}

impl Store {
    /// The shows that have the TheTVDB id `tvdb`: one, but for what a version stored that let two have it.
    pub async fn series_by_tvdb(&self, tvdb: u32) -> Result<Vec<SeriesRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(&format!(
                        "SELECT {SERIES_COLUMNS} FROM series WHERE tvdb = ?1 ORDER BY id"
                    ))?
                    .query_map([tvdb], series_row)?
                    .collect::<Result<_, _>>()?)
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
                        asked: row.get(7)?,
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

    /// Monitors the seasons `asked` names of the show `id`, in one commit, and notes that they were asked
    /// for, so that their new episodes are monitored. What the show was monitored for stays, so two that
    /// ask at once both get theirs. A show that was not watched is watched for the seasons asked for and
    /// no other: what was monitored of it when a person stopped it is not asked for, and neither are the
    /// seasons that start later unless `asked` says so. A search of the show is queued when `asked` says
    /// so and an episode became monitored.
    pub async fn ask_seasons(
        &self,
        id: SeriesId,
        asked: SeasonsAsked,
        now: Timestamp,
    ) -> Result<SeasonsTaken, StoreError> {
        self.sql(move |conn| ask(conn, id, &asked, now)).await
    }

    /// Notes that TVmaze says no TheTVDB id of the show any more.
    pub async fn keep_series_tvdb(&self, id: SeriesId) -> Result<(), StoreError> {
        self.sql(move |conn| keep_tvdb(conn, id)).await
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
        conn.prepare("DELETE FROM series_asked WHERE series = ?1")?
            .execute([id.get()])?;
        conn.prepare(
            "UPDATE series SET monitored = 1, by_season = 1, monitor_new = ?2 WHERE id = ?1",
        )?
        .execute(params![id.get(), asked.new_seasons])?;
    }
    note(conn, id, asked.seasons.iter().copied())?;
    let mut changed = usize::from(!show.monitored);
    for season in &asked.seasons {
        changed += update.execute(params![id.get(), season, true])?;
    }
    if asked.search && changed > 0 {
        queue_whole_show_search(conn, id, now)?;
    }
    Ok(SeasonsTaken::Taken)
}

/// Notes that the seasons of the show are wanted, by an app or a person: their new episodes are
/// monitored.
pub(super) fn note(
    conn: &Connection,
    id: SeriesId,
    seasons: impl Iterator<Item = u16>,
) -> Result<(), StoreError> {
    let mut insert =
        conn.prepare("INSERT OR IGNORE INTO series_asked (series, season) VALUES (?1, ?2)")?;
    for season in seasons {
        insert.execute(params![id.get(), season])?;
    }
    Ok(())
}

/// The seasons of the show that are wanted.
pub(super) fn asked_of(conn: &Connection, id: SeriesId) -> Result<HashSet<u16>, StoreError> {
    let mut statement = conn.prepare("SELECT season FROM series_asked WHERE series = ?1")?;
    let seasons = statement.query_map([id.get()], |row| row.get(0))?;
    Ok(seasons.collect::<Result<_, _>>()?)
}

/// Gives the show `id` the TheTVDB id `tvdb`, as TVmaze does, and takes it from every other: an id is of
/// one show.
pub(super) fn take_tvdb(conn: &Connection, id: SeriesId, tvdb: u32) -> Result<(), StoreError> {
    conn.prepare("UPDATE series SET tvdb = NULL, tvdb_kept = 0 WHERE tvdb = ?1 AND id <> ?2")?
        .execute(params![tvdb, id.get()])?;
    conn.prepare("UPDATE series SET tvdb = ?1, tvdb_kept = 0 WHERE id = ?2")?
        .execute(params![tvdb, id.get()])?;
    Ok(())
}

/// Notes that TVmaze says no TheTVDB id of the show any more. The last it said stays.
pub(super) fn keep_tvdb(conn: &Connection, id: SeriesId) -> Result<(), StoreError> {
    conn.prepare("UPDATE series SET tvdb_kept = 1 WHERE id = ?1 AND tvdb IS NOT NULL")?
        .execute([id.get()])?;
    Ok(())
}
