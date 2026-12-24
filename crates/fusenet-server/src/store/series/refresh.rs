//! Bringing a stored show in step with what TVmaze says of it now.
//!
//! An episode is found again by TVmaze's id. One that TVmaze gave a new id keeps its row when
//! its season and number are the same as a stored episode's that TVmaze no longer lists (a
//! special with no number is found by its id only). What
//! is left of the stored ones is deleted unless it has a file or is being fetched, and what is left of
//! TVmaze's is
//! inserted: one of a season that was asked for (`series_asked`) is monitored when the last one before it
//! is, and any other when the show takes new episodes (`monitor_new`, and `by_season` for those of a later
//! season alone). Of a show that is counted
//! over its seasons, a stored one that stays loses its number and is listed as a
//! special: it would move the count of every episode after it. `UNIQUE (series, season, number)` is checked as each
//! row is written, so an episode that TVmaze renumbers is first moved out of the way (to season
//! -1, number -id), which no episode can be, and then written with its new place.
//!
//! An answer with no episode at all for a show that has some changes nothing: TVmaze is wrong for a
//! while, and to believe it would lose what each episode is monitored for.

use std::collections::{HashMap, HashSet};

use fusenet_tv::tvmaze::{Episode, Show};
use fusenet_tv::{AirDate, Scheme};
use rusqlite::{Connection, params};

use super::grabs::fetched_sql;
use super::{SeriesRow, StoreError, day, seasons, series_by_id, titles};
use crate::domain::{SeriesId, Timestamp};

/// What a refresh changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refreshed {
    /// Episodes TVmaze lists that were not stored.
    pub added: u32,
    /// Stored episodes whose title, air date, season, number or TVmaze id changed.
    pub changed: u32,
    /// Stored episodes TVmaze no longer lists. One that has a file or is being fetched stays, unless TVmaze gives
    /// its season and number to another episode.
    pub removed: u32,
}

struct Stored {
    id: i64,
    tvmaze: u32,
    season: u16,
    number: Option<u16>,
    title: String,
    aired: Option<i64>,
    /// Whether it has a file, or a release of it is being fetched.
    stays: bool,
    airdate: Option<AirDate>,
    timed: bool,
    monitored: bool,
}

/// Which episodes that TVmaze adds to a show are monitored, by what the show had.
struct Takes<'a> {
    series: &'a SeriesRow,
    stored: &'a [Stored],
    /// The seasons that were asked for.
    asked: HashSet<u16>,
}

impl Takes<'_> {
    /// Whether `season` starts after every one the show had, and such a season is wanted.
    fn is_later(&self, season: u16) -> bool {
        let mut listed = self.stored.iter().filter(|row| row.number.is_some());
        self.series.by_season && self.series.monitor_new && listed.all(|row| row.season < season)
    }

    fn takes(&self, season: u16) -> bool {
        if self.asked.contains(&season) {
            let listed = self.stored.iter().filter(|row| row.number.is_some());
            let last = listed
                .filter(|row| row.season == season)
                .max_by_key(|row| row.number);
            return last.is_none_or(|last| last.monitored);
        }
        self.is_later(season) || (self.series.monitor_new && !self.series.by_season)
    }
}

pub(super) fn refresh(
    conn: &Connection,
    id: SeriesId,
    show: &Show,
    now: Timestamp,
) -> Result<Option<Refreshed>, StoreError> {
    let Some(series) = series_by_id(conn, id)? else {
        return Ok(None);
    };
    let stored = stored_episodes(conn, id)?;
    if let Some(tvdb) = show.tvdb {
        seasons::take_tvdb(conn, id, tvdb)?;
    }
    if show.episodes.is_empty() && !stored.is_empty() {
        conn.prepare("UPDATE series SET refreshed = ?2 WHERE id = ?1")?
            .execute([id.get(), now.secs()])?;
        return Ok(Some(Refreshed::default()));
    }
    conn.prepare(
        "UPDATE series SET tvdb = COALESCE(?2, tvdb), \
         tvdb_kept = (?2 IS NULL AND tvdb IS NOT NULL), imdb = ?3, title = ?4, year = ?5, status = ?6, \
         network = ?7, country = ?8, refreshed = ?9, \
         numbering = COALESCE(numbering, ?10) WHERE id = ?1",
    )?
    .execute(params![
        id.get(),
        show.tvdb,
        show.imdb,
        show.name,
        show.premiered.map(|date| date.year()),
        show.status.as_deref().unwrap_or("Unknown"),
        show.network,
        show.country,
        now.secs(),
        show.numbering.to_string(),
    ])?;
    if let Some(titles) = &show.titles {
        titles::take(conn, id, &show.name, titles)?;
    }
    let counted = series_by_id(conn, id)?.is_some_and(|now| now.numbering == Scheme::Absolute);

    let plan = Plan::make(&stored, &show.episodes);
    let mut counts = Refreshed::default();

    let mut delete = conn.prepare("DELETE FROM episode WHERE id = ?1")?;
    for &at in &plan.delete {
        delete.execute([stored[at].id])?;
        counts.removed += 1;
    }
    if counted {
        let mut uncount = conn.prepare("UPDATE episode SET number = NULL WHERE id = ?1")?;
        for &at in &plan.keep {
            uncount.execute([stored[at].id])?;
        }
    }
    let mut park = conn.prepare("UPDATE episode SET season = -1, number = -id WHERE id = ?1")?;
    for &(at, listed) in &plan.update {
        let (old, new) = (&stored[at], &show.episodes[listed]);
        if (old.season, old.number) != (new.season, new.number) {
            park.execute([old.id])?;
        }
    }
    let mut update = conn.prepare(
        "UPDATE episode SET tvmaze = ?2, season = ?3, number = ?4, title = ?5, aired = ?6, \
         airdate = ?7, timed = ?8 WHERE id = ?1",
    )?;
    for &(at, listed) in &plan.update {
        let (old, new) = (&stored[at], &show.episodes[listed]);
        if differs(old, new) {
            update.execute(params![
                old.id,
                new.id,
                new.season,
                new.number,
                new.name,
                new.aired,
                new.airdate.map(|day| day.to_string()),
                new.timed,
            ])?;
            counts.changed += 1;
        }
    }
    let mut insert = conn.prepare(
        "INSERT INTO episode (series, tvmaze, season, number, title, aired, monitored, \
         airdate, timed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let takes = Takes {
        series: &series,
        stored: &stored,
        asked: seasons::asked_of(conn, id)?,
    };
    for &new in &plan.insert {
        let new = &show.episodes[new];
        insert.execute(params![
            id.get(),
            new.id,
            new.season,
            new.number,
            new.name,
            new.aired,
            takes.takes(new.season),
            new.airdate.map(|day| day.to_string()),
            new.timed,
        ])?;
        counts.added += 1;
    }
    // A later season that is wanted is asked for from its first episode on.
    let later = plan.insert.iter().map(|&new| &show.episodes[new]);
    let later = later.filter(|new| new.number.is_some() && takes.is_later(new.season));
    seasons::note(conn, id, later.map(|new| new.season))?;
    Ok(Some(counts))
}

fn stored_episodes(conn: &Connection, id: SeriesId) -> Result<Vec<Stored>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT id, tvmaze, season, number, title, aired, file IS NOT NULL OR {}, \
         airdate, timed, monitored FROM episode \
         WHERE series = ?1 ORDER BY id",
        fetched_sql("episode.id")
    ))?;
    let rows = statement.query_map([id.get()], |row| {
        Ok(Stored {
            id: row.get(0)?,
            tvmaze: row.get(1)?,
            season: row.get(2)?,
            number: row.get(3)?,
            title: row.get(4)?,
            aired: row.get(5)?,
            stays: row.get(6)?,
            airdate: day(row, 7)?,
            timed: row.get(8)?,
            monitored: row.get(9)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn differs(old: &Stored, new: &Episode) -> bool {
    old.tvmaze != new.id
        || old.season != new.season
        || old.number != new.number
        || old.title != new.name
        || old.aired != new.aired
        || old.airdate != new.airdate
        || old.timed != new.timed
}

/// What to do with the stored episodes and TVmaze's, as indexes into the two lists.
struct Plan {
    /// Stored episodes to write TVmaze's episode over: `(stored, listed)`.
    update: Vec<(usize, usize)>,
    /// Listed episodes no stored one matches.
    insert: Vec<usize>,
    /// Stored episodes to delete.
    delete: Vec<usize>,
    /// Stored episodes that TVmaze no longer lists and that stay.
    keep: Vec<usize>,
}

impl Plan {
    fn make(stored: &[Stored], listed: &[Episode]) -> Self {
        let by_id: HashMap<u32, usize> = listed
            .iter()
            .enumerate()
            .map(|(at, episode)| (episode.id, at))
            .collect();
        let mut update = Vec::new();
        let mut loose_stored = Vec::new();
        let mut taken = HashSet::new();
        for (at, row) in stored.iter().enumerate() {
            match by_id.get(&row.tvmaze) {
                Some(&listed_at) => {
                    taken.insert(listed_at);
                    update.push((at, listed_at));
                }
                None => loose_stored.push(at),
            }
        }
        let mut loose_listed: Vec<usize> =
            (0..listed.len()).filter(|at| !taken.contains(at)).collect();

        // A new id for an episode that has the same place is the same episode.
        let mut left_stored = Vec::new();
        for at in loose_stored {
            let place = (stored[at].season, stored[at].number);
            match loose_listed.iter().position(|&listed_at| {
                place.1.is_some() && (listed[listed_at].season, listed[listed_at].number) == place
            }) {
                Some(found) => update.push((at, loose_listed.remove(found))),
                None => left_stored.push(at),
            }
        }

        let claimed: HashSet<(u16, Option<u16>)> = update
            .iter()
            .map(|&(_, listed_at)| listed_at)
            .chain(loose_listed.iter().copied())
            .filter(|&listed_at| listed[listed_at].number.is_some())
            .map(|listed_at| (listed[listed_at].season, listed[listed_at].number))
            .collect();
        let (delete, keep) = left_stored.into_iter().partition(|&at| {
            let row = &stored[at];
            !row.stays || claimed.contains(&(row.season, row.number))
        });
        Self {
            update,
            insert: loose_listed,
            delete,
            keep,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(id: i64, tvmaze: u32, season: u16, number: Option<u16>) -> Stored {
        Stored {
            id,
            tvmaze,
            season,
            number,
            title: String::new(),
            aired: None,
            stays: false,
            airdate: None,
            timed: true,
            monitored: true,
        }
    }

    fn listed(id: u32, season: u16, number: Option<u16>) -> Episode {
        Episode {
            id,
            season,
            number,
            name: String::new(),
            aired: None,
            airdate: None,
            timed: true,
        }
    }

    #[test]
    fn a_special_with_no_number_is_found_by_its_id_and_never_by_its_place() {
        let stored = [
            stored(1, 10, 1, None),
            stored(2, 11, 1, Some(1)),
            stored(3, 12, 1, None),
        ];
        let listed = [
            listed(20, 1, None),
            listed(21, 1, Some(1)),
            listed(12, 1, None),
        ];
        let plan = Plan::make(&stored, &listed);
        assert_eq!(
            plan.update,
            [(2, 2), (1, 1)],
            "the special found by its id, and the episode TVmaze gave a new id in its place"
        );
        assert_eq!(plan.insert, [0], "a special with a new id is a new special");
        assert_eq!(plan.delete, [0]);
    }
}
