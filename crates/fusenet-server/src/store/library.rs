//! What the watched series and the watched movies share of the store: a job that a watcher grabbed
//! for one of its libraries, whichever it is.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use fusenet_tv::{Resolution, choose::ResolutionFilter};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::movies::{self, IMPORTED, MoviePick, NewMovieGrab};
use super::series::{self, NewSeriesGrab, SeriesPick};
use super::{Store, StoreError};
use crate::domain::NzoId;

/// The first blocked release plus the allowed alternatives. The schedule is a
/// JSON blob in meta. Read it once per statement, in the same snapshot as the
/// grabs, including the grab that just finished. Older schedules allowed four.
pub(super) const HOLD_AFTER_BLOCKS: &str = "COALESCE((SELECT CASE WHEN json_valid(CAST(value AS TEXT)) THEN \
       1 + min(4, max(0, CAST(json_extract(CAST(value AS TEXT), '$.replacements') AS INTEGER))) \
       END FROM meta WHERE key = 'automation'), 5)";

pub(super) const HOLD_WITHIN_SECS: i64 = 7 * 86_400;

/// A monitored file below its resolution or score target, even after the window closed.
pub(crate) struct BelowCutoff {
    pub title: String,
    pub series_or_movie: i64,
    pub episode: Option<(i64, u16, u16)>,
    pub quality: String,
    pub target: String,
    pub open: bool,
    pub count: u32,
}

impl BelowCutoff {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let filter = row
            .get::<_, String>(6)?
            .parse::<ResolutionFilter>()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        let episode = match row.get::<_, Option<i64>>(2)? {
            Some(id) => Some((id, row.get(3)?, row.get(4)?)),
            None => None,
        };
        let mut quality: String = row.get(5)?;
        let mut target = filter.cutoff().unwrap_or_default().to_string();
        if let Some(limit) = filter.rules().score_cutoff()
            && let Some(score) = held_score(row, 9, &filter)?
        {
            quality.push_str(&format!(" · Score {score}"));
            target.push_str(&format!(" · Score {limit}"));
        }
        Ok(Self {
            title: row.get(0)?,
            series_or_movie: row.get(1)?,
            episode,
            quality,
            target,
            open: row.get(7)?,
            count: row.get(8)?,
        })
    }
}

/// The same file eligibility on Wanted and in the library editor.
pub(super) fn cutoff_files(kind: LibraryKind) -> String {
    let (table, item) = match kind {
        LibraryKind::Series => (
            "series s JOIN episode e ON e.series = s.id AND e.monitored = 1 AND e.number IS NOT NULL",
            "e",
        ),
        LibraryKind::Movies => ("movie s", "s"),
    };
    format!(
        "FROM {table} WHERE s.monitored AND s.upgrade AND {item}.file IS NOT NULL AND {}",
        below_sql(item, "s.resolution")
    )
}

impl Store {
    pub(crate) async fn below_cutoff(
        &self,
        kind: LibraryKind,
        now: i64,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<BelowCutoff>, StoreError> {
        self.inner.readers.read(move |conn| {
            let (item, numbers) = match kind {
                LibraryKind::Series => ("e", "e.id, e.season, e.number"),
                LibraryKind::Movies => ("s", "NULL, NULL, NULL"),
            };
            let query = format!(
                "SELECT s.title, s.id, {numbers}, {item}.file_quality, s.resolution, \
                    coalesce({item}.file_first > ?1 - {window}, 0), count(*) OVER (), {item}.file_release \
                 {files} ORDER BY s.title COLLATE NOCASE, s.id, 4, 5 LIMIT ?2 OFFSET ?3",
                files = cutoff_files(kind), window = window_sql("s.resolution"),
            );
            let tx = conn.unchecked_transaction()?;
            let mut statement = tx.prepare(&query)?;
            let mut read = |offset| {
                statement.query_map(params![now, limit, offset], BelowCutoff::from_row)?.collect::<rusqlite::Result<Vec<_>>>()
            };
            let mut rows = read(offset)?;
            // Only a stale link needs a second count. Keep the count and the
            // replacement page in the same snapshot as the original read.
            if rows.is_empty() && offset > 0 && limit > 0 {
                let count: u32 = tx.query_row(&format!("SELECT count(*) {}", cutoff_files(kind)), [], |r| r.get(0))?;
                if count > 0 {
                    rows = read((count - 1) / limit * limit)?;
                }
            }
            drop(statement);
            tx.commit()?;
            Ok(rows)
        }).await
    }
}

/// Where an import is putting a video, as the grab's row says from before the file is there until the
/// grab is settled. It is the one record by which an import that runs again knows a file for its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placing {
    /// The path below the library.
    pub path: PathBuf,
    /// The size of the video in bytes.
    pub size: u64,
    /// Only the subtitle names and identities observed before this move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<crate::collect::files::Incoming>,
}

/// What a library is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    /// Watched shows.
    Series,
    /// Watched movies.
    Movies,
}

/// What a watcher grabs a release for.
#[derive(Debug, Clone)]
pub enum LibraryPick {
    /// Episodes of a show.
    Series(SeriesPick),
    /// A movie.
    Movie(MoviePick),
}

impl LibraryPick {
    /// The grab of the release `title`, which the indexer numbered `indexer` lists as `guid`.
    pub fn of_release(self, indexer: u16, guid: String, title: String) -> LibraryGrab {
        match self {
            Self::Series(pick) => LibraryGrab::Series(NewSeriesGrab {
                indexer,
                guid,
                title,
                pick,
            }),
            Self::Movie(pick) => LibraryGrab::Movie(NewMovieGrab {
                indexer,
                guid,
                title,
                pick,
            }),
        }
    }
}

/// A download made for a library, to record with its job.
#[derive(Debug, Clone)]
pub enum LibraryGrab {
    /// For a show.
    Series(NewSeriesGrab),
    /// For a movie.
    Movie(NewMovieGrab),
}

impl Store {
    /// Whether the job was grabbed for a library, live or settled: it is published where the import
    /// files it from, whatever its category becomes.
    pub async fn is_library_grab(&self, nzo_id: &NzoId) -> Result<bool, StoreError> {
        let nzo_id = nzo_id.clone();
        self.inner
            .readers
            .read(move |conn| is_grab(conn, &nzo_id))
            .await
    }

    /// The names in the folder `dir` that jobs are published under, now, before or to come: the job's
    /// own folder, or the one on the way to it.
    pub async fn published_in(&self, dir: &Path) -> Result<HashSet<OsString>, StoreError> {
        let dir = dir.to_owned();
        self.inner
            .readers
            .read(move |conn| published_in(conn, &dir))
            .await
    }

    /// Whether a job that was published in `incoming`, the hidden folder of a library, was imported into
    /// the library. History may have forgotten the job.
    pub async fn has_imported_from(&self, incoming: &Path) -> Result<bool, StoreError> {
        let incoming = incoming.to_string_lossy().into_owned();
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(
                        "SELECT EXISTS (SELECT 1 FROM job j WHERE j.output_dir = ?1 AND ( \
                           EXISTS (SELECT 1 FROM series_grab g \
                             WHERE g.nzo_id = j.nzo_id AND g.outcome = ?2) \
                           OR EXISTS (SELECT 1 FROM movie_grab g \
                             WHERE g.nzo_id = j.nzo_id AND g.outcome = ?2)))",
                    )?
                    .query_row(params![incoming, IMPORTED], |row| row.get(0))?)
            })
            .await
    }

    /// Whether a show, or a movie, is watched at all.
    pub async fn watches_any(&self, kind: LibraryKind) -> Result<bool, StoreError> {
        let table = match kind {
            LibraryKind::Series => "series",
            LibraryKind::Movies => "movie",
        };
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!("SELECT EXISTS (SELECT 1 FROM {table})");
                Ok(conn.query_row(&sql, [], |row| row.get(0))?)
            })
            .await
    }

    /// Whether an episode, or a movie, has a file in the library of its kind.
    pub async fn has_library_files(&self, kind: LibraryKind) -> Result<bool, StoreError> {
        let table = match kind {
            LibraryKind::Series => "episode",
            LibraryKind::Movies => "movie",
        };
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE file IS NOT NULL)");
                Ok(conn.prepare(&sql)?.query_row([], |row| row.get(0))?)
            })
            .await
    }
}

/// What [`Store::published_in`] says, from the jobs whose output directory begins with `dir`: a watcher
/// asks every minute while a library is not there.
fn published_in(conn: &Connection, dir: &Path) -> Result<HashSet<OsString>, StoreError> {
    let from = dir.to_string_lossy();
    let mut jobs = conn.prepare(
        "SELECT output_dir, folder FROM job INDEXED BY job_target \
         WHERE output_dir >= ?1 AND output_dir < ?2 AND folder IS NOT NULL",
    )?;
    let paths = jobs.query_map([&*from, &format!("{from}{}", char::MAX)], |row| {
        Ok(PathBuf::from(row.get::<_, String>(0)?).join(row.get::<_, String>(1)?))
    })?;
    let mut names = HashSet::new();
    for path in paths {
        let path = path?;
        let below = path.strip_prefix(dir).ok();
        let name = below.and_then(|below| below.iter().next());
        names.extend(name.map(ToOwned::to_owned));
    }
    Ok(names)
}

/// Whether the job `nzo` was grabbed for a library: by a watcher, or by a person on the Search page
/// for a show or a movie that is watched.
pub(super) fn is_grab(conn: &Connection, nzo: &NzoId) -> Result<bool, StoreError> {
    Ok(conn
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM series_grab WHERE nzo_id = ?1) \
             OR EXISTS (SELECT 1 FROM movie_grab WHERE nzo_id = ?1)",
        )?
        .query_row([nzo.as_str()], |row| row.get(0))?)
}

/// Writes the grab of the job `nzo`.
pub(super) fn record(conn: &Connection, nzo: &NzoId, grab: &LibraryGrab) -> Result<(), StoreError> {
    match grab {
        LibraryGrab::Series(grab) => series::record_grab(conn, nzo, grab),
        LibraryGrab::Movie(grab) => movies::record(conn, nzo, grab),
    }
}

/// The grab that names the job `old` now names `new`, the job that retries it, which is `old`
/// itself when a script runs again, and is live again: the watcher settled it when `old` failed,
/// so the settling is undone, and the block of its release title and the searches that wait for
/// what it holds, which that settling wrote, go. Nothing is done when no grab names `old`.
pub(super) fn follow_retry(conn: &Connection, old: &NzoId, new: &NzoId) -> Result<(), StoreError> {
    if super::manual::reserved(conn, old)? {
        return Err(StoreError::ImportPending);
    }
    series::follow_retry(conn, old, new)?;
    movies::follow_retry(conn, old, new)
}

/// Whether a grab that is not settled names the job of the SQL `nzo_id`.
pub(super) fn live_grab_sql(nzo_id: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM series_grab g WHERE g.nzo_id = {nzo_id} AND g.settled IS NULL) \
         OR EXISTS (SELECT 1 FROM movie_grab g WHERE g.nzo_id = {nzo_id} AND g.settled IS NULL))"
    )
}

/// The job `old` of the grab table `table` becomes `new`, with its first `columns`, and is live.
pub(super) fn rename_grab(
    conn: &Connection,
    table: &str,
    columns: &str,
    old: &NzoId,
    new: &NzoId,
) -> Result<(), StoreError> {
    conn.prepare(&format!(
        "INSERT INTO {table} (nzo_id, {columns}) SELECT ?2, {columns} FROM {table} \
         WHERE nzo_id = ?1"
    ))?
    .execute(params![old.as_str(), new.as_str()])?;
    Ok(())
}

/// Search after release or airing, then monthly after the last scheduled check.
pub(super) const SEARCH_AFTER_RELEASE: [i64; 4] = [3_600, 86_400, 7 * 86_400, 30 * 86_400];
pub(super) const SEARCH_EVERY: i64 = 30 * 86_400;

/// When a better file than the one it has is searched for: a day and a week after the first file
/// came, or after a person asked for another, in seconds. The feeds are read for one all the while.
pub(super) const SEARCH_AFTER_FILE: [i64; 2] = [86_400, 7 * 86_400];

/// When something is next due for a search, in SQL: the first of the times `after` the SQL `since`
/// after the row's last search, then `every` after that search, or never again. A delayed
/// release that has reached its minimum age also makes the item due. A
/// search after the SQL `now` was written down by a clock that was ahead, and counts as none.
pub(super) fn due_sql(
    item: &str,
    now: &str,
    since: &str,
    after: &[i64],
    every: Option<i64>,
) -> String {
    let searched = format!("(CASE WHEN {item}.searched <= {now} THEN {item}.searched END)");
    let mut sql = format!("CASE WHEN {item}.delay_until <= {now} THEN {item}.delay_until");
    for (index, after) in after.iter().enumerate() {
        let never = if index == 0 {
            format!("{searched} IS NULL OR ")
        } else {
            String::new()
        };
        sql.push_str(&format!(
            " WHEN {never}{searched} < {since} + {after} THEN {since} + {after}"
        ));
    }
    if let Some(every) = every {
        sql.push_str(&format!(" ELSE {searched} + {every}"));
    }
    sql.push_str(" END");
    sql
}

/// A fixed upper bound keeps the recent-file index usable. The first field after the
/// profile key is the configured window in days. Older rows have just the key.
pub(super) const MAX_WINDOW: i64 = fusenet_tv::formats::MAX_DAYS as i64 * 86_400;

pub(super) fn window_sql(column: &str) -> String {
    let default = fusenet_tv::upgrade::WINDOW_SECS;
    format!(
        "(CASE WHEN instr({column}, '|') > 0 THEN CAST(substr({column}, instr({column}, '|') + 1) AS INTEGER) * 86400 ELSE {default} END)"
    )
}

/// Fetch the original name only for an item whose rules ask for score upgrades.
pub(super) fn held_score(
    row: &rusqlite::Row<'_>,
    index: usize,
    filter: &ResolutionFilter,
) -> rusqlite::Result<Option<i32>> {
    if filter.rules().score_cutoff().is_none() {
        return Ok(None);
    }
    let title: Option<String> = row.get(index)?;
    Ok(title.and_then(|title| filter.rules().held_score(&title)))
}

/// SQL and the chooser use the same weights. A changed profile immediately changes
/// the score of files already held, without a write or a stale cached score.
pub(super) fn register_score(conn: &Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags as Flags;
    conn.create_scalar_function(
        "below_score",
        2,
        Flags::SQLITE_UTF8 | Flags::SQLITE_DETERMINISTIC | Flags::SQLITE_DIRECTONLY,
        |context| {
            let text: String = context.get(0)?;
            let Ok(filter) = text.parse::<ResolutionFilter>() else {
                return Ok(false);
            };
            let rules = filter.rules();
            let Some(target) = rules.score_cutoff() else {
                return Ok(false);
            };
            let title: String = context.get(1)?;
            Ok(rules.held_score(&title).is_some_and(|score| score < target))
        },
    )
}

/// Only a tagged profile at its resolution cutoff needs to enter Rust.
/// SQLite evaluates CASE branches lazily, including on the scheduled searches.
pub(super) fn below_sql(item: &str, filter: &str) -> String {
    let have = resolution_sql(&format!("{item}.file_quality"));
    let want = resolution_sql(filter);
    format!(
        "({have} < {want} OR CASE WHEN instr({filter}, '|@') > 0 \
        AND {item}.file_release IS NOT NULL AND {have} = {want} \
        THEN below_score({filter}, {item}.file_release) ELSE 0 END)"
    )
}

/// The resolution that the text of a quality or of a filter in the SQL `column` begins with, as a
/// number that is larger for a larger one, in SQL.
pub(super) fn resolution_sql(column: &str) -> String {
    let known = [
        Resolution::R480,
        Resolution::R576,
        Resolution::R720,
        Resolution::R1080,
        Resolution::R2160,
    ];
    let cases: String = known
        .iter()
        .map(|known| format!(" WHEN {column} LIKE '{known}%' THEN {}", *known as u8))
        .collect();
    let profiles: String = fusenet_tv::profile::Profile::ALL
        .iter()
        .map(|p| {
            format!(
                " WHEN {column} LIKE '{}%' THEN {}",
                p.key(),
                p.cutoff() as u8
            )
        })
        .collect();
    format!("CASE{cases}{profiles} ELSE 0 END")
}

#[cfg(test)]
mod tests {
    use fusenet_tv::Quality;

    use super::*;
    use crate::domain::{MovieId, Timestamp};
    use crate::store::migrate::{MIGRATIONS, migrate};
    use crate::store::testing::{TempDir, steps_of, with_history};

    fn job(id: &str) -> NzoId {
        NzoId::parse(&format!("SABnzbd_nzo_{id}")).unwrap()
    }

    #[test]
    fn the_jobs_published_in_a_folder_are_found_without_reading_the_others() {
        let (mut conn, _dir) = with_history(10_000);
        for (id, dir, folder) in [
            (1, "/tv", "Mine"),
            (2, "/tv/.fusenet", "Grabbed"),
            (3, "/tv/Deep/Down", "Under"),
            (4, "/tv2", "Beside"),
            (5, "/t", "Above"),
            (6, "/tv/", "Slash"),
        ] {
            conn.execute(
                "UPDATE job SET output_dir = ?2, folder = ?3 WHERE id = ?1",
                params![id, dir, folder],
            )
            .unwrap();
        }
        let steps = steps_of(&mut conn, |conn| {
            let names = published_in(conn, Path::new("/tv")).unwrap();
            let expected = ["Mine", ".fusenet", "Deep", "Slash"].map(OsString::from);
            assert_eq!(names, HashSet::from(expected));
        });
        assert!(steps < 200, "{steps} steps for 5 of 10,000 jobs");
    }

    /// Both grabs were selected before the manual claim. Their writer
    /// transactions are ordered after it. A pack cannot take just one of
    /// its two episodes, and retry cannot reopen an older grab either.
    #[test]
    fn a_manual_import_reserves_its_movie_or_episode_at_grab_admission() {
        use crate::domain::{EpisodeId, SeriesId};
        let (conn, _dir) = with_history(2);
        conn.execute_batch(
            "
            INSERT INTO movie(id,tmdb,title,status,folder,resolution,monitored,added)
            VALUES(1,603,'Film','Released','Film','1080p',1,1);
            INSERT INTO series(id,tvmaze,title,status,folder,resolution,monitored,added)
            VALUES(1,11,'Show','Ended','Show','1080p',1,1);
            INSERT INTO episode(id,series,tvmaze,season,number,title,monitored)
            VALUES(1,1,100,1,1,'Pilot',1),(2,1,101,1,2,'Part Two',1);
            INSERT INTO manual_import(nzo_id,videos) SELECT nzo_id,'[]' FROM job WHERE id=1;
        ",
        )
        .unwrap();
        let at = Timestamp::from_secs(11);
        let film = LibraryPick::Movie(MoviePick {
            movie: MovieId::new(1),
            quality: Quality::default(),
            revision: 1,
            grabbed: at,
        })
        .of_release(1, "film".into(), "Film.1080p".into());
        let pack = LibraryPick::Series(SeriesPick {
            series: SeriesId::new(1),
            episodes: vec![EpisodeId::new(2), EpisodeId::new(1)],
            quality: Quality::default(),
            scene: Default::default(),
            revision: 1,
            grabbed: at,
        })
        .of_release(1, "pack".into(), "Show.S01.1080p".into());
        let reserve = |key: Option<&str>| {
            conn.execute("UPDATE manual_import SET pending=CASE WHEN ?1 IS NULL THEN NULL ELSE json_object('request',json_object('target',?1)) END",[key]).unwrap();
        };
        for (target, grab, old, new) in [
            ("movie-1", film, job("aaaaaaa1"), job("bbbbbbb1")),
            ("episode-1", pack, job("aaaaaaa2"), job("bbbbbbb2")),
        ] {
            reserve(Some(target));
            assert!(record(&conn, &old, &grab).is_err(), "{target} is reserved");
            assert!(!is_grab(&conn, &old).unwrap());
            reserve(None);
            record(&conn, &old, &grab).unwrap();
            conn.execute_batch(
                "UPDATE movie_grab SET settled=10, outcome='failed: incomplete';
                UPDATE series_grab SET settled=10, outcome='failed: incomplete';",
            )
            .unwrap();
            reserve(Some(target));
            assert!(follow_retry(&conn, &old, &new).is_err());
            assert!(follow_retry(&conn, &old, &old).is_err());
            assert!(is_grab(&conn, &old).unwrap() && !is_grab(&conn, &new).unwrap());
            reserve(None);
            follow_retry(&conn, &old, &new).unwrap();
            assert!(!is_grab(&conn, &old).unwrap() && is_grab(&conn, &new).unwrap());
        }
    }

    /// The grab of a movie, as the one of a show does, follows its job through a retry: it is live
    /// again under the new id, and what its settling wrote is undone.
    #[test]
    fn the_grab_of_a_movie_follows_the_retry_of_its_job() {
        let dir = TempDir::new("movie-grab-retry");
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&mut conn, MIGRATIONS, dir.path()).unwrap();
        conn.execute_batch(
            "INSERT INTO movie (id, tmdb, title, year, status, folder, resolution, monitored, added) \
             VALUES (3, 603, 'Film', 2020, 'Released', 'Film (2020)', '1080p', 1, 1);",
        )
        .unwrap();
        let grab = LibraryPick::Movie(MoviePick {
            movie: MovieId::new(3),
            quality: Quality::default(),
            revision: 2,
            grabbed: Timestamp::from_secs(5),
        })
        .of_release(1, "guid".into(), "Film.2020.1080p".into());
        let (old, new) = (job("aaaaaaaa"), job("bbbbbbbb"));
        record(&conn, &old, &grab).unwrap();
        let live = |id: &NzoId| -> bool {
            conn.query_row(
                &format!("SELECT {}", live_grab_sql("?1")),
                [id.as_str()],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert!(live(&old) && !live(&new));
        conn.execute_batch(
            "UPDATE movie_grab SET settled = 9, outcome = 'failed: incomplete', tries = 2;
             INSERT INTO movie_block VALUES (3, 'Film.2020.1080p', 'failed: incomplete', 9), \
               (3, 'Other', 'failed: incomplete', 9);
             INSERT INTO movie_search (movie, asked) VALUES (3, 9);",
        )
        .unwrap();
        assert!(!live(&old));
        follow_retry(&conn, &old, &new).unwrap();
        assert!(live(&new) && !live(&old));
        let (grabs, revision, tries, blocked, waiting): (i64, i64, i64, String, i64) = conn
            .query_row(
                "SELECT count(*), max(revision), max(tries), \
                   (SELECT group_concat(title) FROM movie_block), \
                   (SELECT count(*) FROM movie_search) FROM movie_grab",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!((grabs, revision, tries, waiting), (1, 2, 0, 0));
        assert_eq!(blocked, "Other");
        follow_retry(&conn, &new, &new).unwrap();
        assert!(live(&new), "a script that runs again keeps the id");
    }
}
