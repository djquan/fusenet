//! The recent decisions for a single title. Only the activity page reads these
//! rows. A single read transaction keeps the queue links and the schedule in sync.

use rusqlite::{Connection, OptionalExtension, params};

use super::library::{
    SEARCH_AFTER_FILE, SEARCH_AFTER_RELEASE, SEARCH_EVERY, below_sql, due_sql, window_sql,
};
use super::{LibraryKind, Store, StoreError, movies, series};
use crate::domain::{GrabOutcome, NzoId, SearchNote, Timestamp};

const LIMIT: usize = 50;

pub(crate) struct Activity {
    pub title: String,
    pub queued: bool,
    pub held: u32,
    pub next: Option<Timestamp>,
    pub events: Vec<Event>,
}

pub(crate) struct Event {
    pub at: Timestamp,
    pub scope: Option<(u16, Option<u16>)>,
    pub action: Action,
}

pub(crate) enum Action {
    Restored(String),
    Search {
        grabbed: Option<u32>,
        note: Option<SearchNote>,
        rejected: Vec<(String, String)>,
    },
    Release {
        title: String,
        job: Option<(NzoId, bool)>,
        outcome: Option<GrabOutcome>,
        filing: Option<String>,
    },
}

impl Store {
    pub(crate) async fn activity(
        &self,
        kind: LibraryKind,
        id: i64,
        now: Timestamp,
    ) -> Result<Option<Activity>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                read(&tx, kind, id, now)
            })
            .await
    }
}

fn read(
    conn: &Connection,
    kind: LibraryKind,
    id: i64,
    now: Timestamp,
) -> Result<Option<Activity>, StoreError> {
    let table = match kind {
        LibraryKind::Series => "series",
        LibraryKind::Movies => "movie",
    };
    let title = conn
        .query_row(
            &format!("SELECT title FROM {table} WHERE id=?1"),
            [id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(title) = title else {
        return Ok(None);
    };
    let queued = conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM {table}_search
                                WHERE {table}=?1 AND finished IS NULL)"
        ),
        [id],
        |row| row.get(0),
    )?;
    let (held, next) = schedule(conn, kind, id, now)?;
    let mut events = restores(conn, kind, id)?;
    events.extend(searches(conn, kind, table, id)?);
    events.extend(releases(conn, kind, table, id)?);
    // Stable sorting keeps a settlement ahead of the matching grab in
    // reverse chronological order when both happen in the same second.
    events.sort_by_key(|event| std::cmp::Reverse(event.at.secs()));
    events.truncate(LIMIT);
    Ok(Some(Activity {
        title,
        queued,
        held,
        next,
        events,
    }))
}

fn restores(conn: &Connection, kind: LibraryKind, id: i64) -> rusqlite::Result<Vec<Event>> {
    let (scope, owner) = match kind {
        LibraryKind::Movies => ("NULL, NULL", "WHERE a.movie=?1"),
        LibraryKind::Series => (
            "e.season, e.number",
            "JOIN episode e ON e.id=a.episode WHERE e.series=?1",
        ),
    };
    let mut statement = conn.prepare(&format!(
        "SELECT r.at, a.restored, {scope} FROM undo_activity a
           JOIN replaced_file r ON r.id=a.displaced {owner}
           ORDER BY r.at DESC, r.id DESC LIMIT {LIMIT}"
    ))?;
    statement
        .query_map([id], |row| {
            let number = row.get(3)?;
            Ok(Event {
                at: Timestamp::from_secs(row.get(0)?),
                scope: row.get::<_, Option<u16>>(2)?.map(|season| (season, number)),
                action: Action::Restored(row.get(1)?),
            })
        })?
        .collect()
}

fn searches(
    conn: &Connection,
    kind: LibraryKind,
    table: &str,
    id: i64,
) -> rusqlite::Result<Vec<Event>> {
    let (scope, join) = match kind {
        LibraryKind::Series => (
            "coalesce(e.season,s.season), e.number",
            "LEFT JOIN episode e ON e.id=s.episode",
        ),
        LibraryKind::Movies => ("NULL,NULL", ""),
    };
    let mut statement = conn.prepare(&format!(
        "SELECT coalesce(s.finished,s.asked), s.finished, s.grabbed, s.note, {scope}, s.rejected
           FROM {table}_search s {join} WHERE s.{table}=?1
          ORDER BY coalesce(s.finished,s.asked) DESC,s.id DESC LIMIT {LIMIT}"
    ))?;
    statement
        .query_map([id], |row| {
            let done = row.get::<_, Option<i64>>(1)?.is_some();
            let number = row.get(5)?;
            Ok(Event {
                at: Timestamp::from_secs(row.get(0)?),
                scope: row.get::<_, Option<u16>>(4)?.map(|season| (season, number)),
                action: Action::Search {
                    grabbed: done.then_some(row.get::<_, Option<u32>>(2)?.unwrap_or_default()),
                    rejected: row
                        .get::<_, Option<String>>(6)?
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_default(),
                    note: row
                        .get::<_, Option<String>>(3)?
                        .as_deref()
                        .and_then(SearchNote::parse),
                },
            })
        })?
        .collect()
}

fn releases(
    conn: &Connection,
    kind: LibraryKind,
    table: &str,
    id: i64,
) -> rusqlite::Result<Vec<Event>> {
    // Identify a single episode without fanning a pack out into hundreds of rows.
    let scope = match kind {
        LibraryKind::Movies => "NULL, NULL",
        LibraryKind::Series => {
            "(SELECT min(e.season) FROM series_grab_episode ge JOIN episode e ON e.id=ge.episode
            WHERE ge.nzo_id=g.nzo_id HAVING min(e.season)=max(e.season)),
            (SELECT min(e.number) FROM series_grab_episode ge JOIN episode e ON e.id=ge.episode
            WHERE ge.nzo_id=g.nzo_id HAVING count(*)=1)"
        }
    };
    let mut statement = conn.prepare(&format!(
        "SELECT g.title, g.grabbed, g.settled, g.outcome, g.filing, j.nzo_id, j.phase='finished', {scope}
           FROM {table}_grab g LEFT JOIN job j ON j.nzo_id=g.nzo_id
          WHERE g.{table}=?1 ORDER BY coalesce(g.settled,g.grabbed) DESC,g.rowid DESC LIMIT {LIMIT}"
    ))?;
    let mut rows = statement.query([id])?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        let number = row.get(8)?;
        let scope = row.get::<_, Option<u16>>(7)?.map(|season| (season, number));
        let job = row
            .get::<_, Option<String>>(5)?
            .as_deref()
            .and_then(NzoId::parse)
            .zip(row.get::<_, Option<bool>>(6)?);
        let title: String = row.get(0)?;
        if let Some(at) = row.get::<_, Option<i64>>(2)? {
            events.push(Event {
                at: Timestamp::from_secs(at),
                scope,
                action: Action::Release {
                    title: title.clone(),
                    job: job.clone(),
                    outcome: row
                        .get::<_, Option<String>>(3)?
                        .as_deref()
                        .map(GrabOutcome::of),
                    filing: row.get(4)?,
                },
            });
        }
        events.push(Event {
            at: Timestamp::from_secs(row.get(1)?),
            scope,
            action: Action::Release {
                title,
                job,
                outcome: None,
                filing: None,
            },
        });
    }
    Ok(events)
}

/// Earliest scheduled search, excluding live grabs and weekly holds.
/// An indexer feed may supply a release sooner. A minimum-age delay can
/// mature before the regular search even if no more upgrades are planned.
fn schedule(
    conn: &Connection,
    kind: LibraryKind,
    id: i64,
    now: Timestamp,
) -> rusqlite::Result<(u32, Option<Timestamp>)> {
    let (from, item, profile, since, held, busy) = match kind {
        LibraryKind::Movies => (
            "movie m WHERE m.id=?2",
            "m",
            "m",
            movies::sought_sql(),
            movies::held_sql("m.id", "?1"),
            movies::FETCHED.to_owned(),
        ),
        LibraryKind::Series => (
            "episode e JOIN series s ON s.id=e.series WHERE s.id=?2 AND e.number IS NOT NULL",
            "e",
            "s",
            "e.aired".to_owned(),
            series::held_sql("e.id", "?1"),
            series::fetched_sql("e.id"),
        ),
    };
    let filter = format!("{profile}.resolution");
    let window = window_sql(&filter);
    let below = below_sql(item, &filter);
    let wanted = due_sql(
        item,
        "?1",
        &since,
        &SEARCH_AFTER_RELEASE,
        Some(SEARCH_EVERY),
    );
    let better = due_sql(
        item,
        "?1",
        &format!("{item}.file_first"),
        &SEARCH_AFTER_FILE,
        None,
    );
    let replace = due_sql(
        item,
        "?1",
        &format!("{item}.replace_asked"),
        &SEARCH_AFTER_FILE,
        None,
    );
    let monitored = match kind {
        LibraryKind::Series => "s.monitored=1 AND e.monitored=1",
        LibraryKind::Movies => "m.monitored=1",
    };
    let sql = format!(
        "WITH plan AS (
           SELECT {held} AS held, {item}.delay_until AS delayed,
             CASE WHEN {item}.replace_asked IS NOT NULL THEN {replace}
                  WHEN {item}.file IS NULL THEN {wanted}
                  ELSE {better} END AS scheduled,
             CASE WHEN {item}.file IS NOT NULL AND {item}.replace_asked IS NULL
                  THEN coalesce({item}.file_first+{window},0) END AS cutoff
           FROM {from} AND NOT {busy}
             AND ({item}.replace_asked IS NOT NULL OR ({monitored}
                 AND ({item}.file IS NULL OR ({profile}.upgrade=1 AND {below}
                     AND {item}.file_first+{window}>?1))))),
         dates AS (SELECT held,cutoff,CASE WHEN delayed IS NOT NULL AND (scheduled IS NULL OR delayed<scheduled)
                                         THEN delayed ELSE scheduled END AS due FROM plan)
         SELECT count(*) FILTER(WHERE held),
                min(due) FILTER(WHERE NOT held AND (cutoff IS NULL OR due<cutoff)) FROM dates"
    );
    conn.query_row(&sql, params![now.secs(), id], |row| {
        Ok((
            row.get(0)?,
            row.get::<_, Option<i64>>(1)?.map(Timestamp::from_secs),
        ))
    })
}
