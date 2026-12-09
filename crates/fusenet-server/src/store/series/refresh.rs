//! Bringing a stored show in step with what TVmaze says of it now.
//!
//! An episode is found again by TVmaze's id. One that TVmaze gave a new id keeps its row when
//! its season and number are the same as a stored episode's that TVmaze no longer lists. What
//! is left of the stored ones is deleted unless it has a file, and what is left of TVmaze's is
//! inserted, taking the show's `monitored`. `UNIQUE (series, season, number)` is checked as each
//! row is written, so an episode that TVmaze renumbers is first moved out of the way (to season
//! -1, number -id), which no episode can be, and then written with its new place.

use std::collections::{HashMap, HashSet};

use fusenet_tv::tvmaze::{Episode, Show};
use rusqlite::{Connection, params};

use super::{StoreError, series_by_id};
use crate::domain::{SeriesId, Timestamp};

/// What a refresh changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refreshed {
    /// Episodes TVmaze lists that were not stored.
    pub added: u32,
    /// Stored episodes whose title, air date, season, number or TVmaze id changed.
    pub changed: u32,
    /// Stored episodes TVmaze no longer lists. One that has a file stays, unless TVmaze gives
    /// its season and number to another episode.
    pub removed: u32,
}

struct Stored {
    id: i64,
    tvmaze: u32,
    season: u16,
    number: u16,
    title: String,
    aired: Option<i64>,
    has_file: bool,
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
    conn.prepare(
        "UPDATE series SET tvdb = ?2, imdb = ?3, title = ?4, year = ?5, status = ?6, \
         network = ?7, refreshed = ?8 WHERE id = ?1",
    )?
    .execute(params![
        id.get(),
        show.tvdb,
        show.imdb,
        show.name,
        show.premiered.map(|date| date.year()),
        show.status.as_deref().unwrap_or("Unknown"),
        show.network,
        now.secs(),
    ])?;

    let stored = stored_episodes(conn, id)?;
    let plan = Plan::make(&stored, &show.episodes);
    let mut counts = Refreshed::default();

    let mut delete = conn.prepare("DELETE FROM episode WHERE id = ?1")?;
    for &at in &plan.delete {
        delete.execute([stored[at].id])?;
        counts.removed += 1;
    }
    let mut park = conn.prepare("UPDATE episode SET season = -1, number = -id WHERE id = ?1")?;
    for &(at, listed) in &plan.update {
        let (old, new) = (&stored[at], &show.episodes[listed]);
        if (old.season, old.number) != (new.season, new.number) {
            park.execute([old.id])?;
        }
    }
    let mut update = conn.prepare(
        "UPDATE episode SET tvmaze = ?2, season = ?3, number = ?4, title = ?5, aired = ?6 \
         WHERE id = ?1",
    )?;
    for &(at, listed) in &plan.update {
        let (old, new) = (&stored[at], &show.episodes[listed]);
        if differs(old, new) {
            update.execute(params![
                old.id, new.id, new.season, new.number, new.name, new.aired
            ])?;
            counts.changed += 1;
        }
    }
    let mut insert = conn.prepare(
        "INSERT INTO episode (series, tvmaze, season, number, title, aired, monitored) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for &new in &plan.insert {
        let new = &show.episodes[new];
        insert.execute(params![
            id.get(),
            new.id,
            new.season,
            new.number,
            new.name,
            new.aired,
            series.monitored,
        ])?;
        counts.added += 1;
    }
    Ok(Some(counts))
}

fn stored_episodes(conn: &Connection, id: SeriesId) -> Result<Vec<Stored>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, tvmaze, season, number, title, aired, file IS NOT NULL FROM episode \
         WHERE series = ?1 ORDER BY id",
    )?;
    let rows = statement.query_map([id.get()], |row| {
        Ok(Stored {
            id: row.get(0)?,
            tvmaze: row.get(1)?,
            season: row.get(2)?,
            number: row.get(3)?,
            title: row.get(4)?,
            aired: row.get(5)?,
            has_file: row.get(6)?,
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
}

/// What to do with the stored episodes and TVmaze's, as indexes into the two lists.
struct Plan {
    /// Stored episodes to write TVmaze's episode over: `(stored, listed)`.
    update: Vec<(usize, usize)>,
    /// Listed episodes no stored one matches.
    insert: Vec<usize>,
    /// Stored episodes to delete.
    delete: Vec<usize>,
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
                (listed[listed_at].season, listed[listed_at].number) == place
            }) {
                Some(found) => update.push((at, loose_listed.remove(found))),
                None => left_stored.push(at),
            }
        }

        let claimed: HashSet<(u16, u16)> = update
            .iter()
            .map(|&(_, listed_at)| listed_at)
            .chain(loose_listed.iter().copied())
            .map(|listed_at| (listed[listed_at].season, listed[listed_at].number))
            .collect();
        let delete = left_stored
            .into_iter()
            .filter(|&at| {
                let row = &stored[at];
                !row.has_file || claimed.contains(&(row.season, row.number))
            })
            .collect();
        Self {
            update,
            insert: loose_listed,
            delete,
        }
    }
}
