//! The downloads made for a show, the releases that failed, and the searches that wait.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use fusenet_tv::{Quality, Scene};
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, params};

use super::super::library::{
    HOLD_AFTER_BLOCKS, HOLD_WITHIN_SECS, MAX_WINDOW, Placing, SEARCH_AFTER_FILE,
    SEARCH_AFTER_RELEASE, SEARCH_EVERY, below_sql, due_sql, rename_grab, window_sql,
};
use super::super::notices;
use super::super::replaced::{GaveWay, Previous, gave_way};
use super::{
    EpisodeFile, Store, StoreError, column_error, file_columns, nzo_id, parsed, series_by_id, time,
    time_opt,
};
use crate::collect::subtitles::Set;
use crate::domain::notice::Event;
use crate::domain::{
    Asker, BlockReason, EpisodeId, NzoId, SearchId, SearchNote, SeriesId, SeriesTarget, Timestamp,
};

/// What a show grabs a release for.
#[derive(Debug, Clone)]
pub struct SeriesPick {
    /// The show.
    pub series: SeriesId,
    /// The release numbering in effect at selection time.
    pub scene: std::sync::Arc<Scene>,
    /// What the release's name says of the picture.
    pub quality: Quality,
    /// Its revision: 2 for a `PROPER`.
    pub revision: u8,
    /// The episodes it holds.
    pub episodes: Vec<EpisodeId>,
    /// When it was grabbed.
    pub grabbed: Timestamp,
}

/// A download made for a show, to record with its job: the release the job is of, and what the
/// show picked it for.
#[derive(Debug, Clone)]
pub struct NewSeriesGrab {
    /// The indexer the release came from.
    pub indexer: u16,
    /// The indexer's id for the release.
    pub guid: String,
    /// The release's name.
    pub title: String,
    /// What the show picked it for.
    pub pick: SeriesPick,
}

/// A download made for a show. It is live until it is settled; the row stays as history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesGrab {
    /// The job.
    pub nzo_id: NzoId,
    /// The show.
    pub series: SeriesId,
    /// The release numbering in effect at selection time.
    pub scene: Scene,
    /// The indexer the release came from.
    pub indexer: u16,
    /// The indexer's id for the release.
    pub guid: String,
    /// The release's name.
    pub title: String,
    /// What the name says of the picture.
    pub quality: Quality,
    /// Its revision: 2 for a `PROPER`.
    pub revision: u8,
    /// When it was grabbed.
    pub grabbed: Timestamp,
    /// When it was settled, which is when its job's end was dealt with.
    pub settled: Option<Timestamp>,
    /// How it ended: `imported`, or the reason its release was blocked. `None` while it is live.
    pub outcome: Option<String>,
    /// How many imports of its job failed.
    pub tries: u32,
    /// No import of its job is made before this time, after one failed.
    pub next_try: Option<Timestamp>,
    /// What an import of its job was about to put in the library, the last time one ran.
    pub placing: Vec<Placing>,
    /// The episodes it holds that are still stored, by id.
    pub episodes: Vec<EpisodeId>,
}

/// How a grab ends.
#[derive(Debug, Clone, Default)]
pub struct Settlement {
    /// The file each episode got from the job.
    pub files: Vec<(EpisodeId, EpisodeFile)>,
    /// The file that was in the library for an episode where the job's would go. It came of no
    /// release, so it is one that no upgrade replaces.
    pub found: Vec<(EpisodeId, EpisodeFile)>,
    /// The files that gave way to those: each goes to `.fusenet/replaced/` once no episode has it.
    pub replaced: Vec<GaveWay>,
    /// The episodes whose file is no longer the one that was recorded, a person having put
    /// another there: each with the size of what is there, or `None` when it is no file.
    pub changed: Vec<(EpisodeId, Option<u64>)>,
    /// When set: the grab's release title is blocked for the show with this reason, and every
    /// episode of the grab that has no file, or that a person asked another file for, is searched
    /// for again.
    pub block: Option<BlockReason>,
}

/// What a queued search looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchScope {
    /// Every episode the show wants.
    Show,
    /// Every episode the show wants in this season.
    Season(u16),
    /// This episode.
    Episode(EpisodeId),
}

/// How long the row of a search that ran is kept, in seconds: a week.
const SEARCH_KEPT_SECS: i64 = 7 * 86_400;

/// A search that waits to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeriesSearch {
    /// The row's number.
    pub id: SearchId,
    /// The show.
    pub series: SeriesId,
    /// What it looks for.
    pub scope: SearchScope,
    /// When it was first asked for.
    pub asked: Timestamp,
    /// Who asked for it.
    pub asker: Asker,
}

/// What `series_search.note` holds while a search that a person asked for waits. It is NULL for
/// one of the watcher's, and once the search ran it holds the [`SearchNote`].
const BY_PERSON: &str = "by a person";

fn waiting_note(asker: Asker) -> Option<&'static str> {
    match asker {
        Asker::Person => Some(BY_PERSON),
        Asker::Watcher => None,
    }
}

impl Store {
    /// Records a download made for a show as the grab of the job `nzo_id`, with the episodes it
    /// holds, in one commit. It is live until [`Store::settle_series_grab`]. An episode or a show
    /// that is not stored fails the commit. The watcher records a grab in the commit that adds its
    /// job, with [`Store::add_library_job`].
    pub async fn record_series_grab(
        &self,
        nzo_id: &NzoId,
        grab: NewSeriesGrab,
    ) -> Result<(), StoreError> {
        let nzo_id = nzo_id.clone();
        self.sql(move |conn| record(conn, &nzo_id, &grab)).await
    }

    /// Settles a live grab, in one commit: the files of [`Settlement`] go on their episodes, a
    /// block is written and the episodes that still wait for a file and are not held (see
    /// [`Store::held_series_episodes`]) are queued for a search, the files that gave way are
    /// noted, and the grab is no longer live.
    /// `false`, and nothing written, when no live grab has this job, or when the job is in the
    /// queue: a grab is settled once, so a step that runs again after a crash changes nothing,
    /// and a watcher that read the job before a Retry put it back in the queue settles nothing.
    pub async fn settle_series_grab(
        &self,
        nzo_id: &NzoId,
        now: Timestamp,
        settlement: Settlement,
    ) -> Result<bool, StoreError> {
        self.settle_series_with_subtitles(nzo_id, now, settlement, HashMap::new())
            .await
    }

    pub(crate) async fn settle_series_with_subtitles(
        &self,
        nzo_id: &NzoId,
        now: Timestamp,
        settlement: Settlement,
        subtitles: HashMap<PathBuf, Set>,
    ) -> Result<bool, StoreError> {
        let nzo_id = nzo_id.clone();
        self.sql(move |conn| settle(conn, &nzo_id, now, settlement, subtitles))
            .await
    }

    /// The episodes of the show that are held at `now`: the configured number of grabs of each
    /// were settled with a block in the week before. The feed, the schedule and a search of a
    /// season or a show leave them out; a search of the episode itself does not.
    pub async fn held_series_episodes(
        &self,
        series: SeriesId,
        now: Timestamp,
    ) -> Result<HashSet<EpisodeId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT e.id FROM episode e WHERE e.series = ?1 AND {held}",
                    held = held_sql("e.id", "?2"),
                ))?;
                let held = statement
                    .query_map(params![series.get(), now.secs()], |row| {
                        Ok(EpisodeId::new(row.get(0)?))
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(held)
            })
            .await
    }

    /// Notes what an import of the live grab of `nzo_id` is about to put in the library. `false` when
    /// no live grab has this job, and then nothing may be put there for it.
    pub async fn note_series_placing(
        &self,
        nzo_id: &NzoId,
        placing: &[Placing],
    ) -> Result<bool, StoreError> {
        let nzo_id = nzo_id.clone();
        let placing = serde_json::to_string(placing)
            .map_err(|_| StoreError::Unrepresentable("a file path that is not UTF-8"))?;
        self.sql(move |conn| {
            Ok(conn
                .prepare(
                    "UPDATE series_grab SET placing = ?2 WHERE nzo_id = ?1 AND settled IS NULL",
                )?
                .execute(params![nzo_id.as_str(), placing])?
                > 0)
        })
        .await
    }

    /// Counts a failed import of the live grab of `nzo_id`, and makes the next wait until
    /// `next_try`. `false` when no live grab has this job.
    pub async fn defer_series_import(
        &self,
        nzo_id: &NzoId,
        next_try: Timestamp,
    ) -> Result<bool, StoreError> {
        let nzo_id = nzo_id.clone();
        self.sql(move |conn| {
            Ok(conn
                .prepare(
                    "UPDATE series_grab SET tries = tries + 1, next_try = ?2 \
                     WHERE nzo_id = ?1 AND settled IS NULL",
                )?
                .execute(params![nzo_id.as_str(), next_try.secs()])?
                > 0)
        })
        .await
    }

    /// Blocks a release title for a show: no release with this title is chosen for it again.
    /// A title that is blocked already keeps its place, with the new reason and time.
    pub async fn block_series_title(
        &self,
        series: SeriesId,
        title: &str,
        reason: &str,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let (title, reason) = (title.to_owned(), reason.to_owned());
        self.sql(move |conn| block(conn, series, &title, &reason, now))
            .await
    }

    /// The release titles blocked for the show.
    pub async fn blocked_series_titles(
        &self,
        series: SeriesId,
    ) -> Result<HashSet<String>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement =
                    conn.prepare("SELECT title FROM series_block WHERE series = ?1")?;
                let titles = statement
                    .query_map([series.get()], |row| row.get(0))?
                    .collect::<Result<_, _>>()?;
                Ok(titles)
            })
            .await
    }

    /// The names of the releases grabbed for any show since `since`, and of every release whose
    /// grab is not settled: the releases no show may grab again. The settled grabs of the show
    /// `but` are left out: what it may grab again when a person asks for it.
    pub async fn series_grab_titles(
        &self,
        since: Timestamp,
        but: Option<SeriesId>,
    ) -> Result<HashSet<String>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT title FROM series_grab \
                     WHERE settled IS NULL OR (grabbed >= ?1 AND series IS NOT ?2)",
                )?;
                let titles = statement
                    .query_map(params![since.secs(), but.map(SeriesId::get)], |row| {
                        row.get(0)
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(titles)
            })
            .await
    }

    /// The grabs that are not settled, oldest first, each with its episodes.
    pub async fn live_series_grabs(&self) -> Result<Vec<SeriesGrab>, StoreError> {
        self.inner
            .readers
            .read(|conn| grabs_where(conn, "WHERE settled IS NULL", params![]))
            .await
    }

    /// The grab of this job, settled or not.
    pub async fn series_grab(&self, nzo_id: &NzoId) -> Result<Option<SeriesGrab>, StoreError> {
        let nzo_id = nzo_id.clone();
        self.inner
            .readers
            .read(move |conn| {
                Ok(
                    grabs_where(conn, "WHERE nzo_id = ?1", params![nzo_id.as_str()])?
                        .into_iter()
                        .next(),
                )
            })
            .await
    }

    /// Asks for a search of what `target` names, unless the same search waits already: then that
    /// one is a person's from now on if a person asks. `false` when nothing is named: no such
    /// show, no episode in that season, no such episode.
    pub async fn queue_series_search(
        &self,
        target: SeriesTarget,
        now: Timestamp,
        asker: Asker,
    ) -> Result<Option<SearchId>, StoreError> {
        self.sql(move |conn| queue_search(conn, target, now, asker))
            .await
    }

    /// The searches that wait, those a person asked for first, then the oldest, at most
    /// `limit`: a person waits for the answer, and a search of the watcher that no indexer
    /// answers holds up only the watcher's. They wait until
    /// [`Store::finish_series_search`], so a search that was being run when the process stopped
    /// is run again.
    pub async fn queued_series_searches(
        &self,
        limit: u32,
    ) -> Result<Vec<SeriesSearch>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id, series, season, episode, asked, note IS NOT NULL \
                     FROM series_search WHERE finished IS NULL \
                     ORDER BY note IS NULL, id LIMIT ?1",
                )?;
                let searches = statement
                    .query_map([limit], |row| {
                        let season: Option<u16> = row.get(2)?;
                        let episode: Option<i64> = row.get(3)?;
                        Ok(SeriesSearch {
                            id: SearchId::new(row.get(0)?),
                            series: SeriesId::new(row.get(1)?),
                            scope: match (season, episode) {
                                (_, Some(episode)) => SearchScope::Episode(EpisodeId::new(episode)),
                                (Some(season), None) => SearchScope::Season(season),
                                (None, None) => SearchScope::Show,
                            },
                            asked: time(row, 4)?,
                            asker: if row.get(5)? {
                                Asker::Person
                            } else {
                                Asker::Watcher
                            },
                        })
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(searches)
            })
            .await
    }

    /// Remember each episode's earliest eligible release for the next backlog pass.
    pub(crate) async fn delay_episodes(
        &self,
        times: Vec<(EpisodeId, i64)>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let mut save = conn.prepare(
                "UPDATE episode SET delay_until = ?2 WHERE id = ?1 AND (delay_until IS NULL OR delay_until > ?2)"
            )?;
            for (id, at) in times {
                save.execute(params![id.get(), at])?;
            }
            Ok(())
        }).await
    }

    /// Notes that a search asked the indexers for these episodes at `now`, which is when the
    /// backlog schedule counts from (see [`Store::queue_due_series_searches`]).
    pub async fn mark_series_searched(
        &self,
        episodes: Vec<EpisodeId>,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let mut mark = conn.prepare("UPDATE episode SET searched = ?2, delay_until = CASE WHEN delay_until > ?2 THEN delay_until END WHERE id = ?1")?;
            for episode in &episodes {
                mark.execute(params![episode.get(), now.secs()])?;
            }
            Ok(())
        })
        .await
    }

    /// Queues the searches the backlog schedule says are due at `now`, and says how many. An
    /// episode is due when it is wanted (its show and it are monitored, it has a number, an air
    /// time, no file and no live grab, and is not held), no waiting search names it, its season or
    /// its show, and the first of these times that is after its last search has come: an hour, a day, a week
    /// and thirty days after it aired, then thirty days after its last search. An episode that has
    /// a file is due a day and a week after its first, while its show has upgrades, the
    /// file is below the resolution wanted and its window is open, and as long after a person asked for
    /// another file in its place. A season with one
    /// episode due gets a search of the episode, one with more a search of the season. At most
    /// `limit` are queued, those due longest first.
    pub async fn queue_due_series_searches(
        &self,
        now: Timestamp,
        limit: u32,
    ) -> Result<usize, StoreError> {
        self.queue_due_series_searches_in(now, limit, None).await
    }

    pub(crate) async fn queue_due_series_searches_in(
        &self,
        now: Timestamp,
        limit: u32,
        online: Option<Vec<i64>>,
    ) -> Result<usize, StoreError> {
        self.sql(move |conn| queue_due(conn, now, limit, online.as_deref()))
            .await
    }

    /// The shows that a release of an indexer's newest could be for at `now`, by title: those with an
    /// episode that is wanted, whose file has upgrades and is in its window, or that a person asked
    /// another file for, while the episode is not held and no live grab holds it.
    pub async fn series_with_openings(&self, now: Timestamp) -> Result<Vec<SeriesId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| with_openings(conn, now))
            .await
    }

    /// Takes a search out of the queue once it ran, and keeps what it came to on its row: how many
    /// episodes the releases it grabbed hold, and a note of why it grabbed none or not all. The rows of searches that finished
    /// more than a week before `now` go in the same commit. `false` when no waiting search has
    /// this id.
    pub async fn finish_series_search(
        &self,
        id: SearchId,
        now: Timestamp,
        grabbed: u32,
        note: Option<SearchNote>,
    ) -> Result<bool, StoreError> {
        self.record_series_search(id, now, grabbed, note, None)
            .await
    }

    pub(crate) async fn record_series_search(
        &self,
        id: SearchId,
        now: Timestamp,
        grabbed: u32,
        note: Option<SearchNote>,
        rejected: Option<String>,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let finished =
                conn.prepare(
                    "UPDATE series_search SET finished = ?2, grabbed = ?3, note = ?4, rejected = ?5 \
                     WHERE id = ?1 AND finished IS NULL",
                )?
                .execute(params![
                    id.get(),
                    now.secs(),
                    grabbed,
                    note.map(SearchNote::as_str),
                    rejected
                ])? > 0;
            conn.prepare("DELETE FROM series_search WHERE finished < ?1")?
                .execute([now.secs().saturating_sub(SEARCH_KEPT_SECS)])?;
            Ok(finished)
        })
        .await
    }
}

fn queue_due(
    conn: &Connection,
    now: Timestamp,
    limit: u32,
    online: Option<&[i64]>,
) -> Result<usize, StoreError> {
    let roots = online
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| StoreError::Unrepresentable("library roots"))?;
    let window = window_sql("s.resolution");
    let due = |since: &str, after: &[i64], every| due_sql("e", "?1", since, after, every);
    Ok(conn
        .prepare(&format!(
            "WITH due AS ( \
               SELECT e.id, e.series, e.season, s.root_id, {wanted} AS at \
                 FROM episode e INDEXED BY episode_missing CROSS JOIN series s ON s.id = e.series \
                 WHERE s.monitored = 1 AND e.monitored = 1 AND e.number IS NOT NULL \
                   AND e.aired <= ?1 AND (e.aired <= ?1 - {first} OR e.delay_until <= ?1) \
                   AND e.file IS NULL AND {free} \
               UNION ALL SELECT e.id, e.series, e.season, s.root_id, {better} \
                 FROM episode e INDEXED BY episode_arrived CROSS JOIN series s ON s.id = e.series \
                 WHERE s.monitored = 1 AND e.monitored = 1 AND e.number IS NOT NULL \
                   AND s.upgrade = 1 AND e.file_at > ?1 - {MAX_WINDOW} \
                   AND e.file_first > ?1 - {window} AND e.replace_asked IS NULL \
                   AND {below} AND {free} \
               UNION ALL SELECT e.id, e.series, e.season, s.root_id, {another} \
                 FROM episode e INDEXED BY episode_replace CROSS JOIN series s ON s.id = e.series \
                 WHERE e.replace_asked IS NOT NULL AND e.number IS NOT NULL AND {free}), \
             seasons AS ( \
               SELECT series, season, MIN(at) AS first, COUNT(*) AS count, MIN(id) AS one \
               FROM due WHERE at <= ?1 \
               AND (?3 IS NULL OR COALESCE(root_id,0) IN (SELECT value FROM json_each(?3))) \
             GROUP BY series, season \
               ORDER BY first, series, season LIMIT ?2) \
             INSERT OR IGNORE INTO series_search (series, season, episode, asked) \
             SELECT series, CASE WHEN count = 1 THEN NULL ELSE season END, \
               CASE WHEN count = 1 THEN one END, ?1 \
             FROM seasons ORDER BY first, series, season",
            first = SEARCH_AFTER_RELEASE[0],
            wanted = due("e.aired", &SEARCH_AFTER_RELEASE, Some(SEARCH_EVERY)),
            better = due("e.file_first", &SEARCH_AFTER_FILE, None),
            another = due("e.replace_asked", &SEARCH_AFTER_FILE, None),
            below = below_sql("e", "s.resolution"),
            free = free_sql("?1"),
        ))?
        .execute(params![now.secs(), limit, roots])?)
}

fn with_openings(conn: &Connection, now: Timestamp) -> Result<Vec<SeriesId>, StoreError> {
    let window = window_sql("s.resolution");
    let mut statement = conn.prepare(&format!(
        "SELECT id FROM series WHERE id IN ( \
           SELECT e.series FROM episode e INDEXED BY episode_missing \
             CROSS JOIN series s ON s.id = e.series \
             WHERE s.monitored = 1 AND e.monitored = 1 AND e.number IS NOT NULL \
               AND e.aired <= ?1 AND e.file IS NULL AND {open} \
           UNION ALL SELECT e.series FROM episode e INDEXED BY episode_arrived \
             CROSS JOIN series s ON s.id = e.series \
             WHERE s.monitored = 1 AND e.monitored = 1 AND e.number IS NOT NULL \
               AND s.upgrade = 1 AND e.file_at > ?1 - {MAX_WINDOW} \
               AND e.file_first > ?1 - {window} AND {open} \
           UNION ALL SELECT e.series FROM episode e INDEXED BY episode_replace \
             WHERE e.replace_asked IS NOT NULL AND e.number IS NOT NULL AND {open}) \
         ORDER BY title COLLATE NOCASE, id",
        open = open_sql("?1"),
    ))?;
    let shows = statement
        .query_map([now.secs()], |row| Ok(SeriesId::new(row.get(0)?)))?
        .collect::<Result<_, _>>()?;
    Ok(shows)
}

/// Whether the episode `e` may be grabbed at the time `now`, in SQL: it is not held, and no live
/// grab holds it.
fn open_sql(now: &str) -> String {
    format!(
        "NOT {held} AND NOT {live}",
        held = held_sql("e.id", now),
        live = fetched_sql("e.id"),
    )
}

/// Whether nothing is under way for the episode `e` at the time `now`, in SQL: it may be grabbed,
/// and no waiting search names it, its season or its show.
fn free_sql(now: &str) -> String {
    format!(
        "{open} \
         AND NOT EXISTS (SELECT 1 FROM series_search q \
           WHERE q.finished IS NULL AND q.series = e.series \
             AND (q.episode = e.id OR (q.episode IS NULL \
               AND (q.season IS NULL OR q.season = e.season))))",
        open = open_sql(now),
    )
}

/// Whether a live grab holds the episode whose id is the SQL `episode`, in SQL.
pub(in crate::store) fn fetched_sql(episode: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM series_grab_episode ge JOIN series_grab g ON g.nzo_id = ge.nzo_id \
         WHERE ge.episode = {episode} AND g.settled IS NULL) \
         OR EXISTS (SELECT 1 FROM manual_import WHERE target='episode-'||{episode}))"
    )
}

/// Whether the episode whose id is the SQL `episode` is held at the time `now`, in SQL.
pub(in crate::store) fn held_sql(episode: &str, now: &str) -> String {
    format!(
        "((SELECT COUNT(*) FROM series_grab_episode he \
           JOIN series_grab hg ON hg.nzo_id = he.nzo_id \
           WHERE he.episode = {episode} AND hg.outcome IS NOT NULL \
             AND hg.outcome <> '{IMPORTED}' AND hg.settled BETWEEN {now} - {HOLD_WITHIN_SECS} + 1 AND {now}) \
         >= {HOLD_AFTER_BLOCKS})"
    )
}

/// Whether the episode whose id is the SQL `episode` was held already before the job `but` was settled
/// at `now`, in SQL: a grab of it that was blocked in the week before was the last one of its own week
/// that made it so. A release that fails when the oldest of those blocks is a week old holds the
/// episode again, which is no news.
fn held_before_sql(episode: &str, now: &str, but: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM series_grab_episode be JOIN series_grab bg ON bg.nzo_id = be.nzo_id \
           WHERE be.episode = {episode} AND bg.nzo_id <> {but} AND bg.outcome IS NOT NULL \
             AND bg.outcome <> '{IMPORTED}' AND bg.settled > {now} - {HOLD_WITHIN_SECS} \
             AND (SELECT COUNT(*) FROM series_grab_episode he \
                JOIN series_grab hg ON hg.nzo_id = he.nzo_id \
                WHERE he.episode = {episode} AND hg.nzo_id <> {but} AND hg.outcome IS NOT NULL \
                  AND hg.outcome <> '{IMPORTED}' AND hg.settled <= bg.settled \
                  AND hg.settled > bg.settled - {HOLD_WITHIN_SECS}) >= {HOLD_AFTER_BLOCKS})"
    )
}

/// The outcome of a grab whose job was imported with nothing missing.
const IMPORTED: &str = "imported";

/// Writes the grab of the job `nzo` and the episodes it holds.
pub(in crate::store) fn record(
    conn: &Connection,
    nzo: &NzoId,
    grab: &NewSeriesGrab,
) -> Result<(), StoreError> {
    let pick = &grab.pick;
    crate::store::manual::admit(
        conn,
        crate::store::LibraryKind::Series,
        pick.episodes.iter().map(|id| id.get()),
    )?;
    conn.prepare(
        "INSERT INTO series_grab (nzo_id, series, indexer, guid, title, quality, revision, grabbed, scene) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        nzo.as_str(),
        pick.series.get(),
        grab.indexer,
        grab.guid,
        grab.title,
        pick.quality.to_string(),
        pick.revision,
        pick.grabbed.secs(),
        pick.scene.text(),
    ])?;
    let mut link = conn
        .prepare("INSERT OR IGNORE INTO series_grab_episode (nzo_id, episode) VALUES (?1, ?2)")?;
    for episode in &pick.episodes {
        link.execute(params![nzo.as_str(), episode.get()])?;
    }
    Ok(())
}

/// `library::follow_retry` for the grab of a show.
pub(in crate::store) fn follow_retry(
    conn: &Connection,
    old: &NzoId,
    new: &NzoId,
) -> Result<(), StoreError> {
    if old != new {
        const COLUMNS: &str = "series, indexer, guid, title, quality, revision, grabbed, scene";
        rename_grab(conn, "series_grab", COLUMNS, old, new)?;
        conn.prepare("UPDATE series_grab_episode SET nzo_id = ?2 WHERE nzo_id = ?1")?
            .execute(params![old.as_str(), new.as_str()])?;
        conn.prepare("DELETE FROM series_grab WHERE nzo_id = ?1")?
            .execute([old.as_str()])?;
    }
    let new = [new.as_str()];
    conn.prepare(
        "UPDATE series_grab SET settled = NULL, outcome = NULL, filing = NULL, tries = 0, next_try = NULL, \
           placing = NULL WHERE nzo_id = ?1",
    )?
    .execute(new)?;
    conn.prepare(
        "DELETE FROM series_block WHERE (series, title) IN \
         (SELECT series, title FROM series_grab WHERE nzo_id = ?1)",
    )?
    .execute(new)?;
    conn.prepare(
        "DELETE FROM series_search WHERE finished IS NULL AND episode IN \
         (SELECT episode FROM series_grab_episode WHERE nzo_id = ?1)",
    )?
    .execute(new)?;
    Ok(())
}

/// Queues the search of a whole show unless it waits already.
pub(super) fn queue_whole_show_search(
    conn: &Connection,
    series: SeriesId,
    now: Timestamp,
) -> Result<(), StoreError> {
    conn.prepare(
        "INSERT OR IGNORE INTO series_search (series, season, episode, asked) \
         VALUES (?1, NULL, NULL, ?2)",
    )?
    .execute(params![series.get(), now.secs()])?;
    Ok(())
}

pub(super) fn queue_search(
    conn: &Connection,
    target: SeriesTarget,
    now: Timestamp,
    asker: Asker,
) -> Result<Option<SearchId>, StoreError> {
    let (series, season, episode) = match target {
        SeriesTarget::Show(series) => {
            if series_by_id(conn, series)?.is_none() {
                return Ok(None);
            }
            (series, None, None)
        }
        SeriesTarget::Season(series, season) => {
            let any: bool = conn
                .prepare("SELECT EXISTS (SELECT 1 FROM episode WHERE series = ?1 AND season = ?2)")?
                .query_row(params![series.get(), season], |row| row.get(0))?;
            if !any {
                return Ok(None);
            }
            (series, Some(season), None)
        }
        SeriesTarget::Episode(series, episode) => {
            let any: bool = conn
                .prepare("SELECT EXISTS (SELECT 1 FROM episode WHERE id = ?1 AND series = ?2)")?
                .query_row(params![episode.get(), series.get()], |row| row.get(0))?;
            if !any {
                return Ok(None);
            }
            (series, None, Some(episode))
        }
    };
    let id = conn
        .prepare(
            "INSERT INTO series_search (series, season, episode, asked, note) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (series, COALESCE(season, -1), COALESCE(episode, -1)) \
         WHERE finished IS NULL DO UPDATE SET note = COALESCE(excluded.note, note) RETURNING id",
        )?
        .query_row(
            params![
                series.get(),
                season,
                episode.map(EpisodeId::get),
                now.secs(),
                waiting_note(asker),
            ],
            |row| row.get(0),
        )?;
    Ok(Some(SearchId::new(id)))
}

pub(super) fn block(
    conn: &Connection,
    series: SeriesId,
    title: &str,
    reason: &str,
    now: Timestamp,
) -> Result<(), StoreError> {
    conn.prepare(
        "INSERT INTO series_block (series, title, reason, blocked) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (series, title) DO UPDATE SET reason = excluded.reason, \
         blocked = excluded.blocked",
    )?
    .execute(params![series.get(), title, reason, now.secs()])?;
    Ok(())
}

fn settle(
    conn: &Connection,
    nzo: &NzoId,
    now: Timestamp,
    settlement: Settlement,
    subtitles: HashMap<PathBuf, Set>,
) -> Result<bool, StoreError> {
    let Some((series, title, show)) = conn
        .prepare(
            "SELECT g.series, g.title, s.title FROM series_grab g JOIN series s ON s.id = g.series \
             WHERE g.nzo_id = ?1 AND g.settled IS NULL \
             AND NOT EXISTS (SELECT 1 FROM job WHERE nzo_id = ?1 AND phase != 'finished')",
        )?
        .query_row([nzo.as_str()], |row| {
            Ok((
                SeriesId::new(row.get(0)?),
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .optional()?
    else {
        return Ok(false);
    };
    let before = settlement
        .replaced
        .iter()
        .map(|old| Previous::read(conn, old, super::super::LibraryKind::Series, series.get()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut ready = place(conn, nzo, &title, now, &settlement.files, &subtitles)?;
    ready.extend(take_found(conn, now, &settlement.found)?);
    if !ready.is_empty() {
        notices::record(conn, &Event::episodes_ready(series, &show, ready), now)?;
    }
    changed_by_hand(conn, &settlement.changed)?;
    for (old, previous) in settlement.replaced.iter().zip(before) {
        gave_way(conn, old, now, previous)?;
    }
    let why = settlement.block;
    let reason = why.as_ref().map(ToString::to_string);
    conn.prepare(
        "UPDATE series_grab SET settled = ?2, outcome = ?3, filing = ?4, placing = NULL WHERE nzo_id = ?1",
    )?
    .execute(params![
        nzo.as_str(),
        now.secs(),
        reason.as_deref().unwrap_or(IMPORTED),
        if !settlement.replaced.is_empty() {
            Some("upgrade")
        } else if !settlement.files.is_empty() {
            Some("filed")
        } else if !settlement.found.is_empty() {
            Some("found")
        } else if !settlement.changed.is_empty() {
            Some("changed")
        } else if reason.is_none() {
            Some("kept")
        } else {
            None
        }
    ])?;
    if let Some(reason) = reason {
        block(conn, series, &title, &reason, now)?;
        conn.prepare(&format!(
            "INSERT OR IGNORE INTO series_search (series, season, episode, asked) \
             SELECT ?2, NULL, e.id, ?3 FROM series_grab_episode g \
             JOIN episode e ON e.id = g.episode \
             WHERE g.nzo_id = ?1 AND {WAITS} AND NOT {held} ORDER BY e.id",
            held = held_sql("e.id", "?3"),
        ))?
        .execute(params![nzo.as_str(), series.get(), now.secs()])?;
        let given_up: bool = conn
            .prepare(&format!(
                "SELECT EXISTS (SELECT 1 FROM series_grab_episode g \
                 JOIN episode e ON e.id = g.episode \
                 WHERE g.nzo_id = ?1 AND {WAITS} AND {held} AND NOT {told})",
                held = held_sql("e.id", "?2"),
                told = held_before_sql("e.id", "?2", "?1"),
            ))?
            .query_row(params![nzo.as_str(), now.secs()], |row| row.get(0))?;
        if given_up && let Some(BlockReason::Failed(Some(kind))) = why {
            notices::record(conn, &Event::download_failed(nzo, &title, kind), now)?;
        }
    }
    Ok(true)
}

/// Whether the episode `e` waits for a file, in SQL: it has none, or a person asked for another.
const WAITS: &str = "(e.file IS NULL OR e.replace_asked IS NOT NULL)";

/// Takes the file of each of `episodes` as it is on the disk, a person having put it there: it came
/// of no release and has no window, and one that was asked for is here.
fn changed_by_hand(
    conn: &Connection,
    episodes: &[(EpisodeId, Option<u64>)],
) -> Result<(), StoreError> {
    let mut take = conn.prepare(
        "UPDATE episode SET file_size = COALESCE(?2, file_size), file_release = NULL, \
           file_revision = 1, file_first = NULL, subtitles = NULL, file_placed = 0, replace_asked = NULL \
         WHERE id = ?1",
    )?;
    for (episode, size) in episodes {
        let size = size
            .map(i64::try_from)
            .transpose()
            .map_err(|_| StoreError::Unrepresentable("a file size past i64::MAX"))?;
        take.execute(params![episode.get(), size])?;
    }
    Ok(())
}

/// An episode that is ready, as [`Event::episodes_ready`] takes it.
type Ready = (EpisodeId, u16, u16, String);

/// Which of `episodes` it is news that they have a file: those that had none, or whose file a person
/// asked to replace.
fn news(
    conn: &Connection,
    episodes: impl Iterator<Item = EpisodeId>,
) -> Result<Vec<Ready>, StoreError> {
    let mut news = conn.prepare(
        "SELECT season, number, title FROM episode \
         WHERE id = ?1 AND number IS NOT NULL AND (file IS NULL OR replace_asked IS NOT NULL)",
    )?;
    let mut ready = Vec::new();
    for episode in episodes {
        let told = news.query_row([episode.get()], |row| {
            Ok((episode, row.get(0)?, row.get(1)?, row.get(2)?))
        });
        ready.extend(told.optional()?);
    }
    Ok(ready)
}

/// Gives each episode the file of a person's that was there for it, with no release and no window.
fn take_found(
    conn: &Connection,
    now: Timestamp,
    found: &[(EpisodeId, EpisodeFile)],
) -> Result<Vec<Ready>, StoreError> {
    let ready = news(conn, found.iter().map(|(episode, _)| *episode))?;
    let mut take = conn.prepare(
        "UPDATE episode SET file = ?2, file_size = ?3, file_quality = ?4, file_at = ?5, \
           file_first = NULL, file_release = NULL, file_revision = 1, subtitles = NULL, file_placed = 0 \
         WHERE id = ?1",
    )?;
    for (episode, file) in found {
        let (path, size, quality) = file_columns(file)?;
        take.execute(params![episode.get(), path, size, quality, now.secs()])?;
    }
    Ok(ready)
}

/// Puts the files that the job `nzo` of the release `title` brought on their episodes, and says
/// which of them are news: those that had no file, or whose file a person asked to replace.
fn place(
    conn: &Connection,
    nzo: &NzoId,
    title: &str,
    now: Timestamp,
    files: &[(EpisodeId, EpisodeFile)],
    subtitles: &HashMap<PathBuf, Set>,
) -> Result<Vec<Ready>, StoreError> {
    let ready = news(conn, files.iter().map(|(episode, _)| *episode))?;
    let mut place = conn.prepare(
        "UPDATE episode SET file_first = CASE WHEN file IS NULL THEN ?5 ELSE file_first END, \
           file = ?2, file_size = ?3, file_quality = ?4, file_at = ?5, file_release = ?6, \
           file_revision = (SELECT revision FROM series_grab WHERE nzo_id = ?7), \
           file_placed = 1, replace_asked = NULL, subtitles = ?8 WHERE id = ?1",
    )?;
    for (episode, file) in files {
        let (path, size, quality) = file_columns(file)?;
        place.execute(params![
            episode.get(),
            path,
            size,
            quality,
            now.secs(),
            title,
            nzo.as_str(),
            super::super::subtitles::encode(subtitles.get(&file.path))?,
        ])?;
    }
    Ok(ready)
}

/// The grabs `condition` picks, oldest first, each with its episodes.
fn grabs_where(
    conn: &Connection,
    condition: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<SeriesGrab>, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let mut statement = tx.prepare(&format!(
        "SELECT nzo_id, series, indexer, guid, title, quality, grabbed, settled, outcome, \
         tries, next_try, revision, placing, scene FROM series_grab {condition} ORDER BY grabbed, nzo_id"
    ))?;
    let mut grabs: Vec<SeriesGrab> = statement
        .query_map(values, |row| {
            Ok(SeriesGrab {
                nzo_id: nzo_id(row, 0)?,
                series: SeriesId::new(row.get(1)?),
                indexer: row.get(2)?,
                guid: row.get(3)?,
                title: row.get(4)?,
                quality: parsed(row, 5)?,
                grabbed: time(row, 6)?,
                settled: time_opt(row, 7)?,
                outcome: row.get(8)?,
                tries: row.get(9)?,
                next_try: time_opt(row, 10)?,
                revision: row.get(11)?,
                scene: parsed(row, 13)?,
                placing: match row.get::<_, Option<String>>(12)? {
                    Some(text) => serde_json::from_str(&text)
                        .map_err(|error| column_error(12, Type::Text, error))?,
                    None => Vec::new(),
                },
                episodes: Vec::new(),
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut held =
        tx.prepare("SELECT episode FROM series_grab_episode WHERE nzo_id = ?1 ORDER BY episode")?;
    for grab in &mut grabs {
        grab.episodes = held
            .query_map([grab.nzo_id.as_str()], |row| {
                Ok(EpisodeId::new(row.get(0)?))
            })?
            .collect::<Result<_, _>>()?;
    }
    Ok(grabs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{LIBRARY_NOW, steps_of, with_library};

    const NOW: Timestamp = Timestamp::from_secs(LIBRARY_NOW);

    fn openings(conn: &Connection) -> Vec<i64> {
        let shows = with_openings(conn, NOW).unwrap();
        shows.into_iter().map(SeriesId::get).collect()
    }

    #[test]
    fn offline_titles_do_not_use_the_backlog_limit() {
        let (conn, _dir) = with_library(2);
        conn.execute_batch(
            "INSERT INTO library_root(kind,path) VALUES ('series','/online');
             UPDATE series SET root_id=1 WHERE id=2;
             UPDATE episode SET file=NULL, file_at=NULL, file_first=NULL WHERE id IN (1,51);",
        )
        .unwrap();
        assert_eq!(queue_due(&conn, NOW, 1, Some(&[1])).unwrap(), 1);
        let chosen: i64 = conn
            .query_row("SELECT series FROM series_search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(chosen, 2);
    }

    #[test]
    fn a_custom_window_applies_to_both_feed_and_scheduled_upgrades() {
        let (conn, _dir) = with_library(1);
        let first = LIBRARY_NOW - 20 * 86_400;
        conn.execute_batch(&format!(
            "UPDATE series SET upgrade = 1, resolution = 'balanced|30|0|0|0|0|' WHERE id = 1;
             UPDATE episode SET file_at = {first}, file_first = {first} WHERE id = 1;"
        ))
        .unwrap();
        assert_eq!(openings(&conn), [1]);
        assert_eq!(queue_due(&conn, NOW, 10, None).unwrap(), 1);
        conn.execute_batch("UPDATE series SET resolution = 'balanced|20|0|0|0|0|' WHERE id = 1; DELETE FROM series_search;").unwrap();
        assert!(openings(&conn).is_empty());
        assert_eq!(queue_due(&conn, NOW, 10, None).unwrap(), 0);
    }

    /// The watcher asks both questions every minute, of a library of any size.
    #[test]
    fn what_is_due_and_what_a_feed_is_for_cost_what_is_missing_and_not_what_is_here() {
        let mut steps = Vec::new();
        for shows in [20, 200] {
            let (mut conn, _dir) = with_library(shows);
            conn.execute_batch(
                "UPDATE episode SET file = NULL, file_at = NULL, file_first = NULL \
                   WHERE id IN (7, 107, 207); \
                 UPDATE episode SET replace_asked = 1 WHERE id = 307;",
            )
            .unwrap();
            steps.push(steps_of(&mut conn, |conn| {
                assert_eq!(openings(conn), [1, 3, 5, 7]);
                assert_eq!(queue_due(conn, NOW, 100, None).unwrap(), 4);
            }));
        }
        assert!(steps[1] < steps[0] + 200, "{steps:?}");
    }

    #[test]
    fn a_feed_is_for_the_shows_that_want_an_episode_or_a_better_file_or_were_asked_for_another() {
        let (conn, _dir) = with_library(12);
        let recent = LIBRARY_NOW - 13 * 86_400;
        assert_eq!(openings(&conn), [0_i64; 0], "every file is here, and old");
        let missing = "file = NULL, file_at = NULL, file_first = NULL";
        conn.execute_batch(&format!(
            "UPDATE episode SET {missing} WHERE series IN (1, 2, 3, 4, 5, 6) AND season = 1 AND number = 1; \
             UPDATE series SET monitored = 0 WHERE id = 2; \
             UPDATE episode SET monitored = 0 WHERE series = 3; \
             UPDATE episode SET aired = {LIBRARY_NOW} + 1 WHERE series = 4 AND file IS NULL; \
             UPDATE episode SET file_first = {recent}, file_at = {recent} \
               WHERE series IN (7, 8, 9) AND season = 1 AND number = 1; \
             UPDATE series SET upgrade = 1 WHERE id IN (7, 8, 10); \
             UPDATE series SET monitored = 0 WHERE id IN (8, 11); \
             UPDATE episode SET replace_asked = 5 WHERE series = 11 AND season = 1 AND number = 1; \
             INSERT INTO series_grab (nzo_id, series, indexer, guid, title, quality, grabbed) \
               VALUES ('live', 5, 1, 'g', 't', '720p', 1); \
             INSERT INTO series_grab_episode SELECT 'live', id FROM episode WHERE series = 5 AND file IS NULL; \
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) \
             INSERT INTO series_grab (nzo_id, series, indexer, guid, title, quality, grabbed, settled, outcome) \
               SELECT 'held' || i, 6, 1, 'g', 't', '720p', 1, {LIBRARY_NOW} - i, 'failed: incomplete' FROM n; \
             INSERT INTO series_grab_episode SELECT g.nzo_id, e.id FROM series_grab g JOIN episode e \
               ON e.series = 6 AND e.file IS NULL WHERE g.series = 6;"
        ))
        .unwrap();
        assert_eq!(
            openings(&conn),
            [1, 11, 7],
            "by title: not an unwatched show's, an unmonitored, a coming, a fetched or a held episode, \
             nor a new file of a show without upgrades or an old one of a show with them"
        );
    }
}
