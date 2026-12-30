//! The tables of watched movies: `movie`, `movie_grab`, `movie_block` and `movie_search`
//! (`docs/features/plan.md`).
//!
//! Nothing here stores what a movie is: a read gives its row, the grab that is live and the last
//! that ended, and `domain::movie_state` works the state out. Every write is one command of the
//! writer thread.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::tmdb::Movie;
use fusenet_tv::upgrade::{Held, Picture, Wish};
use fusenet_tv::{AirDate, Quality};
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::library::{
    HOLD_AFTER_BLOCKS, HOLD_WITHIN_SECS, MAX_WINDOW, Placing, SEARCH_AFTER_FILE,
    SEARCH_AFTER_RELEASE, SEARCH_EVERY, below_sql, due_sql, rename_grab, window_sql,
};
use super::replaced::{GaveWay, Previous, gave_way};
use super::{FileAge, LastSearch, SearchResult, SettledGrab, Store, StoreError, notices};
use crate::domain::notice::Event;
use crate::domain::{
    Asker, Availability, BlockReason, GrabOutcome, HOME_AFTER_CINEMAS_SECS, MovieId, NzoId,
    ReleaseDates, SearchId, SearchNote, Timestamp,
};

/// A watched movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieRow {
    /// The row's number.
    pub id: MovieId,
    /// TMDB's id of the movie.
    pub tmdb: u32,
    /// IMDb's id, with its `tt`, when TMDB knows it.
    pub imdb: Option<String>,
    /// The title as TMDB last said it.
    pub title: String,
    /// The title in the movie's own language, when that is not English or the title is another.
    pub original: Option<String>,
    /// The year it came out.
    pub year: Option<u16>,
    /// The year it had before TMDB last moved it.
    pub year_was: Option<u16>,
    /// TMDB's status: `Rumored`, `Planned`, `In Production`, `Post Production`, `Released` or
    /// `Canceled`.
    pub status: String,
    /// Its length in minutes.
    pub runtime: Option<u16>,
    /// The days it comes out in the region of the settings.
    pub dates: ReleaseDates,
    /// The folder of the library it is kept in, `Title (Year)`. It follows the title and the year
    /// until something is grabbed for the movie or filed in it.
    pub folder: String,
    /// What it is wanted in.
    pub wish: Wish,
    /// Whether the watcher looks for it.
    pub monitored: bool,
    /// When it was added.
    pub added: Timestamp,
    /// The last good read of TMDB.
    pub refreshed: Option<Timestamp>,
    /// The file the import placed, once it did.
    pub file: Option<MovieFile>,
    /// What decides, with its quality, whether the file gives way to another.
    pub age: FileAge,
}

impl MovieRow {
    /// The file it has, as the choice of a release reads it.
    pub fn held(&self) -> Option<Held> {
        let file = self.file.as_ref()?;
        Some(Held {
            picture: Picture {
                quality: file.quality,
                revision: self.age.revision,
            },
            score: self.age.score,
            first: self.age.first.map(Timestamp::secs),
            replace: self.age.replace_asked.is_some(),
        })
    }
}

/// The file of a movie in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieFile {
    /// Where it is, below the library.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
    /// What the release it came from said of its picture.
    pub quality: Quality,
}

/// A movie with what its state is worked out from, read as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieStanding {
    /// The movie.
    pub movie: MovieRow,
    /// The job of its newest live grab.
    pub live: Option<NzoId>,
    /// The grab that was settled last.
    pub last: Option<SettledGrab>,
    /// The search that ended last, within a week.
    pub search: Option<LastSearch>,
    /// The search that waits to run.
    pub waiting: Option<SearchId>,
}

/// A movie to store.
#[derive(Debug, Clone)]
pub struct NewMovie {
    pub availability: Availability,
    pub(crate) origin: Option<super::Origin>,
    /// What TMDB says of it.
    pub movie: Movie,
    /// The folder it wants in the library. The store gives it the first free one: when another
    /// movie has this, `[<tmdb id>]` is added.
    pub folder: String,
    /// The folder its file was looked for in, and the file, if there is one. The movie is not
    /// stored when it gets another folder ([`MovieAdded::Elsewhere`]).
    pub on_disk: (String, Option<MovieFile>),
    /// What it is wanted in.
    pub wish: Wish,
    /// Whether the watcher looks for it.
    pub monitored: bool,
    /// Now.
    pub now: Timestamp,
}

/// What storing a new movie came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovieAdded {
    /// The follow was removed while this movie was being looked up.
    Cancelled,
    /// The movie is stored, under this id.
    Created(MovieId),
    /// The movie was stored already, under this id. Nothing was written.
    Existing(MovieId),
    /// The movie gets this folder and not the one its file was looked for in. Nothing was
    /// written.
    Elsewhere(String),
}

/// What a movie grabs a release for.
#[derive(Debug, Clone)]
pub struct MoviePick {
    /// The movie.
    pub movie: MovieId,
    /// What the release's name says of the picture.
    pub quality: Quality,
    /// Its revision: 2 for a `PROPER` or a `REPACK`.
    pub revision: u8,
    /// When it was grabbed.
    pub grabbed: Timestamp,
}

/// A download made for a movie, to record with its job.
#[derive(Debug, Clone)]
pub struct NewMovieGrab {
    /// The indexer the release came from.
    pub indexer: u16,
    /// The indexer's id for the release.
    pub guid: String,
    /// The release's name.
    pub title: String,
    /// What the movie picked it for.
    pub pick: MoviePick,
}

/// A download made for a movie. It is live until it is settled; the row stays as history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieGrab {
    /// The job.
    pub nzo_id: NzoId,
    /// The movie.
    pub movie: MovieId,
    /// The release's name.
    pub title: String,
    /// What the name says of the picture.
    pub picture: Picture,
    /// When it was grabbed.
    pub grabbed: Timestamp,
    /// How many imports of its job failed.
    pub tries: u32,
    /// No import of its job is made before this time, after one failed.
    pub next_try: Option<Timestamp>,
    /// Where an import of its job was putting the video when it was cut short.
    pub placing: Option<Placing>,
}

/// How the grab of a movie ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovieEnd {
    /// The movie has the file its job brought, and `replaced` gave way to it.
    Filed {
        /// The file.
        file: MovieFile,
        /// The one it had.
        replaced: Option<GaveWay>,
    },
    /// The movie has the file that was in the library where its own would go. It came of no release.
    Found(MovieFile),
    /// The movie keeps the file it has: the job brought no better one.
    Kept,
    /// The movie keeps what a person put in the place of its file: a file of this size, or no file.
    Changed(Option<u64>),
    /// The release is blocked for the movie, which is searched for again when it has no file or a
    /// person asked for another.
    Blocked(BlockReason),
}

/// What asking for another file in the place of a movie's came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovieReplace {
    /// It is asked for, and this search of the movie waits.
    Asked(SearchId),
    /// A release of the movie is being fetched already.
    Fetching,
    /// No such movie is stored, or it has no file.
    NoFile,
}

/// A search that waits to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovieSearch {
    /// The row's number.
    pub id: SearchId,
    /// The movie.
    pub movie: MovieId,
    /// Who asked for it.
    pub asker: Asker,
}

/// How long the row of a search that ran is kept, in seconds: a week.
const SEARCH_KEPT_SECS: i64 = 7 * 86_400;

/// What `movie_search.note` holds while a search that a person asked for waits, as
/// `series_search.note` does.
const BY_PERSON: &str = "by a person";

/// Why `movie_block` has the release of a file that a person asked to replace.
const REPLACED: &str = "replaced";

/// The outcome of a grab whose job was imported.
pub(super) const IMPORTED: &str = "imported";

/// The movies that grabbed the jobs of a JSON list.
const MOVIES_OF_JOBS: &str = "SELECT g.nzo_id, m.id, m.title FROM json_each(?1) j \
     CROSS JOIN movie_grab g ON g.nzo_id = j.value JOIN movie m ON m.id = g.movie";

const MOVIE_COLUMNS: &str = "id, tmdb, imdb, title, original, year, year_was, status, runtime, \
                             cinemas, digital, physical, folder, resolution, upgrade, monitored, \
                             added, refreshed, file, file_size, file_quality, \
                             file_revision, file_first, replace_asked, file_placed, availability, file_release";

/// The day the movie `m` is sought from, in SQL: `ReleaseDates::sought_from`.
pub(super) fn sought_sql() -> String {
    format!(
        "CASE m.availability WHEN 'announced' THEN 0 \
         WHEN 'inCinemas' THEN min(coalesce(m.cinemas, m.digital, m.physical), \
             coalesce(m.digital, m.physical, m.cinemas), coalesce(m.physical, m.cinemas, m.digital)) \
         ELSE COALESCE(min(m.digital, m.physical), m.digital, m.physical, \
         m.cinemas + {HOME_AFTER_CINEMAS_SECS}) END"
    )
}

/// Monitored movies available now, without a file or a live grab.
pub(super) fn missing_ids() -> String {
    format!(
        "SELECT m.id FROM movie m WHERE m.monitored = 1 AND m.file IS NULL \
         AND {} <= ?1 AND NOT {FETCHED}",
        sought_sql()
    )
}

/// Whether the movie whose id is the SQL `movie` is held at the time `now`, in SQL.
pub(super) fn held_sql(movie: &str, now: &str) -> String {
    format!(
        "((SELECT COUNT(*) FROM movie_grab hg WHERE hg.movie = {movie} \
             AND hg.outcome IS NOT NULL AND hg.outcome <> '{IMPORTED}' \
             AND hg.settled BETWEEN {now} - {HOLD_WITHIN_SECS} + 1 AND {now}) >= {HOLD_AFTER_BLOCKS})"
    )
}

/// Whether the movie `m` may be grabbed at the time `now`, in SQL: it is not held, and no live grab is
/// of it.
fn open_sql(now: &str) -> String {
    format!("NOT {held} AND NOT {FETCHED}", held = held_sql("m.id", now))
}

/// Whether nothing is under way for the movie `m` at the time `now`, in SQL: it may be grabbed, and no
/// search of it waits.
fn free_sql(now: &str) -> String {
    format!(
        "{open} \
         AND NOT EXISTS (SELECT 1 FROM movie_search q WHERE q.movie = m.id AND q.finished IS NULL)",
        open = open_sql(now),
    )
}

/// Whether a live grab is of the movie `m`, in SQL.
pub(super) const FETCHED: &str = "(EXISTS (SELECT 1 FROM movie_grab g WHERE g.movie = m.id AND g.settled IS NULL) \
     OR EXISTS (SELECT 1 FROM manual_import WHERE target='movie-'||m.id))";

impl Store {
    /// Stores a movie, as [`NewMovie`] says, in one commit, with a search of it queued when it is
    /// monitored, has no file and is out. A movie that is stored already is left as it is and
    /// named, so two adds of one movie make one.
    pub async fn add_movie(&self, new: NewMovie) -> Result<MovieAdded, StoreError> {
        self.add_movie_in(new, None, false).await
    }

    pub(crate) async fn add_movie_in(
        &self,
        new: NewMovie,
        root_id: Option<i64>,
        adopted: bool,
    ) -> Result<MovieAdded, StoreError> {
        self.sql(move |conn| add(conn, &new, root_id, adopted))
            .await
    }

    /// Takes the movie `id` from what TMDB says now, in one commit. A year that moved is kept as
    /// `year_was`, and one that is gone stays. `folder` is the folder the movie would have, which
    /// it gets while it owns no adopted folder, grab or file. One that got a folder of its
    /// own (`[<tmdb id>]`) for that title keeps it when the other movie is removed, whose files are
    /// still in the first. `false` when no such movie is stored.
    pub async fn refresh_movie(
        &self,
        id: MovieId,
        movie: Movie,
        folder: String,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| refresh(conn, id, &movie, &folder, now))
            .await
    }

    /// Notes that TMDB was asked for the movie at `now` and has it no longer, so that it is asked
    /// again as late as after a good read.
    pub async fn mark_movie_read(&self, id: MovieId, now: Timestamp) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.prepare("UPDATE movie SET refreshed = ?2 WHERE id = ?1")?
                .execute(params![id.get(), now.secs()])?;
            Ok(())
        })
        .await
    }

    /// Reads every movie from TMDB again at the next refresh: the region changed, and with it each
    /// date.
    pub async fn forget_movie_reads(&self) -> Result<(), StoreError> {
        self.sql(|conn| {
            conn.prepare("UPDATE movie SET refreshed = NULL")?
                .execute([])?;
            Ok(())
        })
        .await
    }

    /// Removes a movie with its grabs, blocks and searches. The file it had stays where it is.
    /// `false` when no such movie is stored.
    pub async fn remove_movie(&self, id: MovieId) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            super::manual::before_removing(conn, super::LibraryKind::Movies, id.get())?;
            Ok(conn
                .prepare("DELETE FROM movie WHERE id = ?1")?
                .execute([id.get()])?
                > 0)
        })
        .await
    }

    /// Monitors the movie, or stops. `false` when no such movie is stored.
    pub async fn set_movie_monitored(&self, id: MovieId, on: bool) -> Result<bool, StoreError> {
        self.set_movie_policy(id, None, Some(on)).await
    }

    pub(crate) async fn set_movie_policy(
        &self,
        id: MovieId,
        when: Option<Availability>,
        monitored: Option<bool>,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn.execute(
                "UPDATE movie SET availability = COALESCE(?2,availability),
                                  monitored = COALESCE(?3,monitored) WHERE id = ?1",
                params![id.get(), when.map(Availability::name), monitored],
            )? > 0)
        })
        .await
    }

    /// Wants the movie in `wish` from now on. `false` when no such movie is stored.
    pub async fn set_movie_wish(&self, id: MovieId, wish: Wish) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn
                .prepare("UPDATE movie SET resolution = ?2, upgrade = ?3 WHERE id = ?1")?
                .execute(params![id.get(), wish.resolution.to_string(), wish.upgrade])?
                > 0)
        })
        .await
    }

    /// The movie `id`.
    pub async fn movie(&self, id: MovieId) -> Result<Option<MovieRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(&format!("SELECT {MOVIE_COLUMNS} FROM movie WHERE id = ?1"))?
                    .query_row([id.get()], movie_row)
                    .optional()?)
            })
            .await
    }

    pub(crate) async fn movie_inventory(
        &self,
    ) -> Result<HashMap<u32, (MovieId, bool)>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement = conn.prepare("SELECT tmdb, id, file IS NOT NULL FROM movie")?;
                Ok(statement
                    .query_map([], |row| {
                        Ok((row.get(0)?, (MovieId::new(row.get(1)?), row.get(2)?)))
                    })?
                    .collect::<Result<_, _>>()?)
            })
            .await
    }

    /// The movies stored, by TMDB's id.
    pub async fn movies_by_tmdb(&self) -> Result<HashMap<u32, MovieId>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement = conn.prepare("SELECT tmdb, id FROM movie")?;
                let rows = statement
                    .query_map([], |row| Ok((row.get(0)?, MovieId::new(row.get(1)?))))?
                    .collect::<Result<_, _>>()?;
                Ok(rows)
            })
            .await
    }

    /// The movies `these` with what the state of each is worked out from, or every movie, by title.
    pub async fn movie_standings(
        &self,
        these: Option<Vec<MovieId>>,
    ) -> Result<Vec<MovieStanding>, StoreError> {
        self.inner
            .readers
            .read(move |conn| standings(conn, these.as_deref()))
            .await
    }

    /// The movies last read from TMDB at `by` or before, or never, or after `now`, by a clock that was
    /// ahead: the least recently read first.
    pub async fn movies_read_by(
        &self,
        by: Timestamp,
        now: Timestamp,
    ) -> Result<Vec<MovieId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id FROM movie \
                     WHERE refreshed IS NULL OR refreshed <= ?1 OR refreshed > ?2 \
                     ORDER BY refreshed IS NOT NULL, refreshed, id",
                )?;
                let ids = statement
                    .query_map([by.secs(), now.secs()], |row| Ok(MovieId::new(row.get(0)?)))?
                    .collect::<Result<_, _>>()?;
                Ok(ids)
            })
            .await
    }

    /// The grabs that are not settled, oldest first.
    pub async fn live_movie_grabs(&self) -> Result<Vec<MovieGrab>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement = conn.prepare(
                    "SELECT nzo_id, movie, title, quality, tries, next_try, revision, grabbed, \
                       placing, placing_size, placing_subtitles FROM movie_grab \
                     WHERE settled IS NULL ORDER BY grabbed, nzo_id",
                )?;
                let grabs = statement
                    .query_map([], |row| {
                        Ok(MovieGrab {
                            nzo_id: nzo_id(row, 0)?,
                            movie: MovieId::new(row.get(1)?),
                            title: row.get(2)?,
                            picture: Picture {
                                quality: parsed(row, 3)?,
                                revision: row.get(6)?,
                            },
                            grabbed: Timestamp::from_secs(row.get(7)?),
                            tries: row.get(4)?,
                            next_try: time_opt(row, 5)?,
                            placing: match row.get::<_, Option<String>>(8)? {
                                Some(path) => Some(Placing {
                                    path: PathBuf::from(path),
                                    size: size_at(row, 9)?,
                                    subtitles: super::subtitles::read(row, 10)?,
                                }),
                                None => None,
                            },
                        })
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(grabs)
            })
            .await
    }

    /// Settles a live grab, in one commit, as [`MovieEnd`] says. A movie that waits for a file after a
    /// block is queued for a search unless it is held (see [`Store::held_movies`]). `false`, and nothing written, when no live grab has this job, or
    /// when the job is in the queue, as [`Store::settle_series_grab`].
    pub async fn settle_movie_grab(
        &self,
        nzo_id: &NzoId,
        now: Timestamp,
        end: MovieEnd,
    ) -> Result<bool, StoreError> {
        self.settle_movie_with_subtitles(nzo_id, now, end, None)
            .await
    }

    pub(crate) async fn settle_movie_with_subtitles(
        &self,
        nzo_id: &NzoId,
        now: Timestamp,
        end: MovieEnd,
        subtitles: Option<crate::collect::subtitles::Set>,
    ) -> Result<bool, StoreError> {
        let nzo_id = nzo_id.clone();
        self.sql(move |conn| settle(conn, &nzo_id, now, end, subtitles))
            .await
    }

    /// Writes down that the import of the live grab of `nzo_id` is about to put its video at `placing`,
    /// in a commit of its own. `false` when no live grab has this job: nothing may be placed.
    pub async fn claim_movie_place(
        &self,
        nzo_id: &NzoId,
        placing: &Placing,
    ) -> Result<bool, StoreError> {
        let (nzo_id, placing) = (nzo_id.clone(), placing.clone());
        self.sql(move |conn| {
            Ok(conn
                .prepare(
                    "UPDATE movie_grab SET placing = ?2, placing_size = ?3, placing_subtitles = ?4 \
                     WHERE nzo_id = ?1 AND settled IS NULL",
                )?
                .execute(params![
                    nzo_id.as_str(),
                    path_text(&placing.path)?,
                    stored_size(placing.size)?,
                    super::subtitles::encode(placing.subtitles.as_ref())?
                ])?
                > 0)
        })
        .await
    }

    /// Counts a failed import of the live grab of `nzo_id`, and makes the next wait until
    /// `next_try`. `false` when no live grab has this job.
    pub async fn defer_movie_import(
        &self,
        nzo_id: &NzoId,
        next_try: Timestamp,
    ) -> Result<bool, StoreError> {
        let nzo_id = nzo_id.clone();
        self.sql(move |conn| {
            Ok(conn
                .prepare(
                    "UPDATE movie_grab SET tries = tries + 1, next_try = ?2 \
                     WHERE nzo_id = ?1 AND settled IS NULL",
                )?
                .execute(params![nzo_id.as_str(), next_try.secs()])?
                > 0)
        })
        .await
    }

    /// The movies that are held at `now`: the configured number of grabs of each were settled with a
    /// block in the week before. Only a person's search grabs one.
    pub async fn held_movies(&self, now: Timestamp) -> Result<HashSet<MovieId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT m.id FROM movie m WHERE {}",
                    held_sql("m.id", "?1")
                ))?;
                let held = statement
                    .query_map([now.secs()], |row| Ok(MovieId::new(row.get(0)?)))?
                    .collect::<Result<_, _>>()?;
                Ok(held)
            })
            .await
    }

    /// Blocks a release title for a movie: no release with this title is chosen for it again,
    /// unless a person searches.
    pub async fn block_movie_title(
        &self,
        movie: MovieId,
        title: &str,
        reason: &str,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let (title, reason) = (title.to_owned(), reason.to_owned());
        self.sql(move |conn| block(conn, movie, &title, &reason, now))
            .await
    }

    /// The release titles blocked for the movie.
    pub async fn blocked_movie_titles(
        &self,
        movie: MovieId,
    ) -> Result<HashSet<String>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement =
                    conn.prepare("SELECT title FROM movie_block WHERE movie = ?1")?;
                let titles = statement
                    .query_map([movie.get()], |row| row.get(0))?
                    .collect::<Result<_, _>>()?;
                Ok(titles)
            })
            .await
    }

    /// The names of the releases grabbed for any movie since `since`, and of every release whose
    /// grab is not settled: the releases no movie may grab again. The settled grabs of the movie
    /// `but` are left out: what it may grab again when a person asks for it.
    pub async fn movie_grab_titles(
        &self,
        since: Timestamp,
        but: Option<MovieId>,
    ) -> Result<HashSet<String>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT title FROM movie_grab \
                     WHERE settled IS NULL OR (grabbed >= ?1 AND movie IS NOT ?2)",
                )?;
                let titles = statement
                    .query_map(params![since.secs(), but.map(MovieId::get)], |row| {
                        row.get(0)
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(titles)
            })
            .await
    }

    /// Asks for a search of the movie, unless one waits already: then that one is a person's from
    /// now on if a person asks. Says which search it is, or `None` when no such movie is stored.
    pub async fn queue_movie_search(
        &self,
        movie: MovieId,
        now: Timestamp,
        asker: Asker,
    ) -> Result<Option<SearchId>, StoreError> {
        self.sql(move |conn| queue_search(conn, movie, now, asker))
            .await
    }

    /// Asks for another file in the place of the one the movie has, in one commit, as
    /// [`Store::ask_replace`] does for an episode: the release it came from is blocked for the movie,
    /// and a person's search waits. `size` is what the file has on the disk now.
    pub async fn ask_movie_replace(
        &self,
        movie: MovieId,
        size: Option<u64>,
        now: Timestamp,
    ) -> Result<MovieReplace, StoreError> {
        let size = size.map(stored_size).transpose()?;
        self.sql(move |conn| ask_replace(conn, movie, size, now))
            .await
    }

    /// Keeps the file the movie has: another is no longer asked for, and what asking for it wrote is
    /// undone. `false` when no such movie is stored.
    pub async fn keep_movie_file(&self, movie: MovieId) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            conn.prepare(
                "DELETE FROM movie_block WHERE reason = ?2 AND (movie, title) IN \
                 (SELECT id, file_release FROM movie \
                   WHERE id = ?1 AND replace_asked IS NOT NULL)",
            )?
            .execute(params![movie.get(), REPLACED])?;
            conn.prepare(
                "DELETE FROM movie_search WHERE finished IS NULL AND movie IN \
                 (SELECT id FROM movie WHERE id = ?1 AND replace_asked IS NOT NULL)",
            )?
            .execute([movie.get()])?;
            Ok(conn
                .prepare("UPDATE movie SET replace_asked = NULL WHERE id = ?1")?
                .execute([movie.get()])?
                > 0)
        })
        .await
    }

    /// Of `jobs`, those that a watched movie grabbed: the movie and its title.
    pub async fn movies_of_jobs(
        &self,
        jobs: Vec<NzoId>,
    ) -> Result<HashMap<NzoId, (MovieId, String)>, StoreError> {
        let ids: Vec<&str> = jobs.iter().map(NzoId::as_str).collect();
        let ids = serde_json::Value::from(ids).to_string();
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(MOVIES_OF_JOBS)?;
                let rows = statement.query_map([ids], |row| {
                    Ok((nzo_id(row, 0)?, (MovieId::new(row.get(1)?), row.get(2)?)))
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// The searches that wait, those a person asked for first, then the oldest, at most `limit`.
    pub async fn queued_movie_searches(&self, limit: u32) -> Result<Vec<MovieSearch>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id, movie, note IS NOT NULL FROM movie_search \
                     WHERE finished IS NULL ORDER BY note IS NULL, id LIMIT ?1",
                )?;
                let searches = statement
                    .query_map([limit], |row| {
                        Ok(MovieSearch {
                            id: SearchId::new(row.get(0)?),
                            movie: MovieId::new(row.get(1)?),
                            asker: if row.get(2)? {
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

    /// Remember the earliest eligible release for the next backlog pass.
    pub(crate) async fn delay_movie(&self, id: MovieId, at: i64) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute("UPDATE movie SET delay_until = ?2 WHERE id = ?1 AND (delay_until IS NULL OR delay_until > ?2)",
                params![id.get(), at])?;
            Ok(())
        }).await
    }

    /// Notes that the indexers were asked for the movie at `now`, which is when the schedule counts
    /// from (see [`Store::queue_due_movie_searches`]).
    pub async fn mark_movie_searched(
        &self,
        movie: MovieId,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.prepare("UPDATE movie SET searched = ?2, delay_until = CASE WHEN delay_until > ?2 THEN delay_until END WHERE id = ?1")?
                .execute(params![movie.get(), now.secs()])?;
            Ok(())
        })
        .await
    }

    /// Queues the searches the schedule says are due at `now`, and says how many. A movie is due
    /// when it is wanted (monitored, out, with no file and no live grab, and not held), no search
    /// of it waits, and the first of these times that is after its last search has come: an hour,
    /// a day, a week and thirty days after the day it is sought from, then thirty days after its
    /// last search. One that has a file is due a day and a week after its first, while it is
    /// monitored and has upgrades, the file is below the resolution wanted and its window is open,
    /// and as long after a person asked for another file in its place. At most `limit` are queued,
    /// those due longest first.
    pub async fn queue_due_movie_searches(
        &self,
        now: Timestamp,
        limit: u32,
    ) -> Result<usize, StoreError> {
        self.queue_due_movie_searches_in(now, limit, None).await
    }

    pub(crate) async fn queue_due_movie_searches_in(
        &self,
        now: Timestamp,
        limit: u32,
        online: Option<Vec<i64>>,
    ) -> Result<usize, StoreError> {
        self.sql(move |conn| queue_due(conn, now, limit, online.as_deref()))
            .await
    }

    /// Whether a release of an indexer's newest could be for some movie at `now`: one that is wanted,
    /// whose file has upgrades and is in its window, or that a person asked another file for, while
    /// it is not held and no live grab is of it.
    pub async fn movies_have_openings(&self, now: Timestamp) -> Result<bool, StoreError> {
        self.inner
            .readers
            .read(move |conn| have_openings(conn, now))
            .await
    }

    /// Takes a search out of the queue once it ran, with whether it grabbed a release and why not.
    /// The rows of searches that finished more than a week before `now` go in the same commit.
    /// `false` when no waiting search has this id.
    pub async fn finish_movie_search(
        &self,
        id: SearchId,
        now: Timestamp,
        note: Option<SearchNote>,
    ) -> Result<bool, StoreError> {
        self.record_movie_search(id, now, note, None).await
    }

    pub(crate) async fn record_movie_search(
        &self,
        id: SearchId,
        now: Timestamp,
        note: Option<SearchNote>,
        rejected: Option<String>,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let finished =
                conn.prepare(
                    "UPDATE movie_search SET finished = ?2, grabbed = ?3, note = ?4, rejected = ?5 \
                     WHERE id = ?1 AND finished IS NULL",
                )?
                .execute(params![
                    id.get(),
                    now.secs(),
                    note.is_none(),
                    note.map(SearchNote::as_str),
                    rejected
                ])? > 0;
            conn.prepare("DELETE FROM movie_search WHERE finished < ?1")?
                .execute([now.secs().saturating_sub(SEARCH_KEPT_SECS)])?;
            Ok(finished)
        })
        .await
    }

    /// The search `id` with what came of it once it ran, and the movie it is of. `None` once it is
    /// gone: pruned, or its movie removed.
    pub async fn movie_search_row(
        &self,
        id: SearchId,
    ) -> Result<Option<(MovieId, Option<SearchResult>)>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(
                        "SELECT movie, finished IS NOT NULL, grabbed, note \
                         FROM movie_search WHERE id = ?1",
                    )?
                    .query_row([id.get()], |row| {
                        let over: bool = row.get(1)?;
                        let result = over.then(|| result(row, 2)).transpose()?;
                        Ok((MovieId::new(row.get(0)?), result))
                    })
                    .optional()?)
            })
            .await
    }
}

fn details(movie: &Movie) -> Result<String, StoreError> {
    serde_json::to_string(&movie.details).map_err(|_| StoreError::Unrepresentable("movie details"))
}

fn add(
    conn: &Connection,
    new: &NewMovie,
    root_id: Option<i64>,
    adopted: bool,
) -> Result<MovieAdded, StoreError> {
    let movie = &new.movie;
    if let Some(origin) = new.origin
        && !origin.pending(conn, movie.id)?
    {
        return Ok(MovieAdded::Cancelled);
    }
    if let Some(id) = conn
        .prepare("SELECT id FROM movie WHERE tmdb = ?1")?
        .query_row([movie.id], |row| row.get(0))
        .optional()?
    {
        if let Some(super::Origin::Watchlist(entry)) = new.origin {
            conn.execute("DELETE FROM movie_watchlist WHERE id = ?1", [entry])?;
        }
        return Ok(MovieAdded::Existing(MovieId::new(id)));
    }
    let folder = free_folder(conn, &new.folder, movie.id, root_id)?;
    let (looked_in, file) = &new.on_disk;
    if *looked_in != folder {
        return Ok(MovieAdded::Elsewhere(folder));
    }
    let file = file.as_ref().map(file_columns).transpose()?;
    let id: i64 = conn
        .prepare(
            "INSERT INTO movie (tmdb, imdb, title, original, year, status, runtime, cinemas, \
             digital, physical, folder, resolution, upgrade, monitored, added, refreshed, \
             file, file_size, file_quality, availability, details, root_id, adopted) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15, \
             ?16, ?17, ?18, ?19, ?20, ?21, ?22) RETURNING id",
        )?
        .query_row(
            params![
                movie.id,
                movie.imdb,
                movie.title,
                movie.original,
                movie.year,
                movie.status.as_deref().unwrap_or("Unknown"),
                movie.runtime,
                movie.cinemas.map(AirDate::unix),
                movie.digital.map(AirDate::unix),
                movie.physical.map(AirDate::unix),
                folder,
                new.wish.resolution.to_string(),
                new.wish.upgrade,
                new.monitored,
                new.now.secs(),
                file.as_ref().map(|(path, _, _)| path),
                file.as_ref().map(|(_, size, _)| size),
                file.as_ref().map(|(_, _, quality)| quality),
                new.availability.name(),
                details(movie)?,
                root_id,
                adopted,
            ],
            |row| row.get(0),
        )?;
    conn.prepare(&format!(
        "INSERT INTO movie_search (movie, asked) SELECT m.id, ?2 FROM movie m \
         WHERE m.id = ?1 AND m.monitored = 1 AND m.file IS NULL AND {} <= ?2",
        sought_sql()
    ))?
    .execute(params![id, new.now.secs()])?;
    conn.execute(
        "UPDATE movie_member SET due = NULL WHERE tmdb = ?1 AND due IS NOT NULL",
        [movie.id],
    )?;
    conn.execute(
        "DELETE FROM movie_watchlist WHERE tmdb = ?1 OR imdb = ?2",
        params![movie.id, movie.imdb],
    )?;
    Ok(MovieAdded::Created(MovieId::new(id)))
}

/// `wanted` when no other movie than the one TMDB knows as `tmdb` has it (in any case), else
/// `wanted [<tmdb>]`.
fn free_folder(
    conn: &Connection,
    wanted: &str,
    tmdb: u32,
    root_id: Option<i64>,
) -> Result<String, StoreError> {
    let taken: bool = conn
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM movie WHERE folder = ?1 COLLATE NOCASE AND tmdb <> ?2 AND root_id IS ?3)",
        )?
        .query_row(params![wanted, tmdb, root_id], |row| row.get(0))?;
    Ok(if taken {
        with_id(wanted, tmdb)
    } else {
        wanted.to_owned()
    })
}

/// The folder of a movie whose title and year another had first.
fn with_id(folder: &str, tmdb: u32) -> String {
    format!("{folder} [{tmdb}]")
}

fn refresh(
    conn: &Connection,
    id: MovieId,
    movie: &Movie,
    folder: &str,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let own = with_id(folder, movie.id);
    let has_own: bool = conn
        .prepare("SELECT EXISTS (SELECT 1 FROM movie WHERE id = ?1 AND folder = ?2)")?
        .query_row(params![id.get(), own], |row| row.get(0))?;
    let folder = if has_own {
        own
    } else {
        let root_id = conn
            .query_row("SELECT root_id FROM movie WHERE id=?1", [id.get()], |row| {
                row.get(0)
            })
            .optional()?
            .flatten();
        free_folder(conn, folder, movie.id, root_id)?
    };
    Ok(conn
        .prepare(
            "UPDATE movie SET imdb = ?2, title = ?3, original = ?4, \
               year_was = CASE WHEN ?5 IS NOT NULL AND year IS NOT ?5 THEN year ELSE year_was END, \
               year = COALESCE(?5, year), status = ?6, runtime = ?7, cinemas = ?8, \
               digital = ?9, physical = ?10, refreshed = ?11, details = ?13, \
               folder = CASE WHEN adopted = 0 AND file IS NULL AND NOT EXISTS \
                 (SELECT 1 FROM movie_grab g WHERE g.movie = movie.id) THEN ?12 ELSE folder END \
             WHERE id = ?1",
        )?
        .execute(params![
            id.get(),
            movie.imdb,
            movie.title,
            movie.original,
            movie.year,
            movie.status.as_deref().unwrap_or("Unknown"),
            movie.runtime,
            movie.cinemas.map(AirDate::unix),
            movie.digital.map(AirDate::unix),
            movie.physical.map(AirDate::unix),
            now.secs(),
            folder,
            details(movie)?,
        ])?
        > 0)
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
    let window = window_sql("m.resolution");
    let due = |since: &str, after: &[i64], every| due_sql("m", "?1", since, after, every);
    Ok(conn
        .prepare(&format!(
            "INSERT OR IGNORE INTO movie_search (movie, asked) \
             SELECT id, ?1 FROM ( \
               SELECT m.id, m.root_id, {wanted} AS at FROM movie m INDEXED BY movie_missing \
                 WHERE m.monitored = 1 AND m.file IS NULL AND {from} <= ?1 AND {free} \
               UNION ALL SELECT m.id, m.root_id, {better} FROM movie m INDEXED BY movie_arrived \
                 WHERE m.monitored = 1 AND m.file IS NOT NULL AND m.upgrade = 1 \
                   AND m.file_at > ?1 - {MAX_WINDOW} \
                   AND m.file_first > ?1 - {window} AND m.replace_asked IS NULL \
                   AND {below} AND {free} \
               UNION ALL SELECT m.id, m.root_id, {another} FROM movie m INDEXED BY movie_replace \
                 WHERE m.replace_asked IS NOT NULL AND {free}) \
             WHERE at <= ?1 \
               AND (?3 IS NULL OR COALESCE(root_id,0) IN (SELECT value FROM json_each(?3))) \
             ORDER BY at, id LIMIT ?2",
            from = sought_sql(),
            wanted = due(&sought_sql(), &SEARCH_AFTER_RELEASE, Some(SEARCH_EVERY)),
            better = due("m.file_first", &SEARCH_AFTER_FILE, None),
            another = due("m.replace_asked", &SEARCH_AFTER_FILE, None),
            below = below_sql("m", "m.resolution"),
            free = free_sql("?1"),
        ))?
        .execute(params![now.secs(), limit, roots])?)
}

fn have_openings(conn: &Connection, now: Timestamp) -> Result<bool, StoreError> {
    let window = window_sql("m.resolution");
    Ok(conn
        .prepare(&format!(
            "SELECT EXISTS (SELECT 1 FROM movie m INDEXED BY movie_missing \
                 WHERE m.monitored = 1 AND m.file IS NULL AND {from} <= ?1 AND {open}) \
               OR EXISTS (SELECT 1 FROM movie m INDEXED BY movie_arrived \
                 WHERE m.monitored = 1 AND m.file IS NOT NULL AND m.upgrade = 1 \
                   AND m.file_at > ?1 - {MAX_WINDOW} AND m.file_first > ?1 - {window} \
                   AND {open}) \
               OR EXISTS (SELECT 1 FROM movie m INDEXED BY movie_replace \
                 WHERE m.replace_asked IS NOT NULL AND {open})",
            from = sought_sql(),
            open = open_sql("?1"),
        ))?
        .query_row([now.secs()], |row| row.get(0))?)
}

fn standings(
    conn: &Connection,
    these: Option<&[MovieId]>,
) -> Result<Vec<MovieStanding>, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let of = |column: &str| match these {
        Some(ids) => {
            let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
            format!("{column} IN ({})", ids.join(", "))
        }
        None => "1".to_owned(),
    };
    let movies: Vec<MovieRow> = tx
        .prepare(&format!(
            "SELECT {MOVIE_COLUMNS} FROM movie WHERE {} ORDER BY title COLLATE NOCASE, id",
            of("id")
        ))?
        .query_map([], movie_row)?
        .collect::<Result<_, _>>()?;
    let mut live: HashMap<i64, NzoId> = tx
        .prepare(&format!(
            "SELECT movie, nzo_id FROM movie_grab WHERE settled IS NULL AND {} \
             ORDER BY grabbed, nzo_id",
            of("movie")
        ))?
        .query_map([], |row| Ok((row.get(0)?, nzo_id(row, 1)?)))?
        .collect::<Result<_, _>>()?;
    let mut last: HashMap<i64, SettledGrab> = tx
        .prepare(&format!(
            "SELECT g.movie, g.nzo_id, g.outcome, g.settled, EXISTS (SELECT 1 FROM job j \
               WHERE j.nzo_id = g.nzo_id AND j.phase = 'finished'), \
               m.file_release IS g.title \
             FROM movie_grab g CROSS JOIN movie m ON m.id = g.movie WHERE g.settled IS NOT NULL AND g.outcome IS NOT NULL AND {} \
             ORDER BY g.settled, g.grabbed, g.nzo_id",
            of("g.movie")
        ))?
        .query_map([], |row| {
            let outcome: String = row.get(2)?;
            let grab = SettledGrab {
                nzo_id: nzo_id(row, 1)?,
                outcome: GrabOutcome::of(&outcome),
                settled: Timestamp::from_secs(row.get(3)?),
                in_history: row.get(4)?,
                brought: row.get(5)?,
            };
            Ok((row.get(0)?, grab))
        })?
        .collect::<Result<_, _>>()?;
    let mut searches: HashMap<i64, LastSearch> = HashMap::new();
    let mut waiting: HashMap<i64, SearchId> = HashMap::new();
    let mut statement = tx.prepare(&format!(
        "SELECT movie, id, finished, grabbed, note FROM movie_search WHERE {} \
         ORDER BY finished, id",
        of("movie")
    ))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let movie = row.get(0)?;
        match time_opt(row, 2)? {
            Some(at) => {
                let result = result(row, 3)?;
                searches.insert(movie, LastSearch { at, result });
            }
            None => {
                waiting.insert(movie, SearchId::new(row.get(1)?));
            }
        }
    }
    Ok(movies
        .into_iter()
        .map(|movie| {
            let id = movie.id.get();
            MovieStanding {
                live: live.remove(&id),
                last: last.remove(&id),
                search: searches.remove(&id),
                waiting: waiting.remove(&id),
                movie,
            }
        })
        .collect())
}

fn block(
    conn: &Connection,
    movie: MovieId,
    title: &str,
    reason: &str,
    now: Timestamp,
) -> Result<(), StoreError> {
    conn.prepare(
        "INSERT INTO movie_block (movie, title, reason, blocked) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (movie, title) DO UPDATE SET reason = excluded.reason, \
         blocked = excluded.blocked",
    )?
    .execute(params![movie.get(), title, reason, now.secs()])?;
    Ok(())
}

/// What the store has of a movie whose grab is settled.
struct Settling {
    movie: MovieId,
    release: String,
    title: String,
    year: Option<u16>,
    /// Whether it waits for a file: it has none, or a person asked for another.
    waits: bool,
}

fn settle(
    conn: &Connection,
    nzo: &NzoId,
    now: Timestamp,
    end: MovieEnd,
    subtitles: Option<crate::collect::subtitles::Set>,
) -> Result<bool, StoreError> {
    let live = conn
        .prepare(
            "SELECT g.movie, g.title, m.title, m.year, m.file IS NULL OR m.replace_asked IS NOT NULL \
             FROM movie_grab g JOIN movie m ON m.id = g.movie \
             WHERE g.nzo_id = ?1 AND g.settled IS NULL \
             AND NOT EXISTS (SELECT 1 FROM job WHERE nzo_id = ?1 AND phase != 'finished')",
        )?
        .query_row([nzo.as_str()], |row| {
            Ok(Settling {
                movie: MovieId::new(row.get(0)?),
                release: row.get(1)?,
                title: row.get(2)?,
                year: row.get(3)?,
                waits: row.get(4)?,
            })
        })
        .optional()?;
    let Some(of) = live else {
        return Ok(false);
    };
    let blocked = match &end {
        MovieEnd::Blocked(why) => Some(why.to_string()),
        _ => None,
    };
    conn.prepare(
        "UPDATE movie_grab SET settled = ?2, outcome = ?3, filing = ?4, placing = NULL, placing_size = NULL, placing_subtitles = NULL \
         WHERE nzo_id = ?1",
    )?
    .execute(params![
        nzo.as_str(),
        now.secs(),
        blocked.as_deref().unwrap_or(IMPORTED),
        match &end {
            MovieEnd::Filed { replaced: Some(_), .. } => Some("upgrade"),
            MovieEnd::Filed { .. } => Some("filed"),
            MovieEnd::Found(_) => Some("found"),
            MovieEnd::Kept => Some("kept"),
            MovieEnd::Changed(_) => Some("changed"),
            MovieEnd::Blocked(_) => None,
        }
    ])?;
    let ready = |conn: &Connection| {
        let event = Event::movie_ready(of.movie, &of.title, of.year);
        if of.waits {
            notices::record(conn, &event, now)
        } else {
            Ok(())
        }
    };
    match end {
        MovieEnd::Filed { file, replaced } => {
            let (path, size, quality) = file_columns(&file)?;
            let before = match &replaced {
                Some(old) => Previous::read(conn, old, super::LibraryKind::Movies, of.movie.get())?,
                None => None,
            };
            conn.prepare(
                "UPDATE movie SET file_first = CASE WHEN file IS NULL THEN ?5 ELSE file_first END, \
                   file = ?2, file_size = ?3, file_quality = ?4, file_at = ?5, file_release = ?6, \
                   file_revision = (SELECT revision FROM movie_grab WHERE nzo_id = ?7), \
                   file_placed = 1, subtitles = ?8, \
                   replace_asked = NULL, gave_up = NULL WHERE id = ?1",
            )?
            .execute(params![
                of.movie.get(),
                path,
                size,
                quality,
                now.secs(),
                of.release,
                nzo.as_str(),
                super::subtitles::encode(subtitles.as_ref())?,
            ])?;
            if let Some(old) = replaced {
                gave_way(conn, &old, now, before)?;
            }
            ready(conn)?;
        }
        MovieEnd::Found(file) => {
            let (path, size, quality) = file_columns(&file)?;
            conn.prepare(
                "UPDATE movie SET file = ?2, file_size = ?3, file_quality = ?4, file_at = ?5, \
                   file_first = NULL, file_release = NULL, file_revision = 1, subtitles = NULL, file_placed = 0, \
                   gave_up = NULL \
                 WHERE id = ?1",
            )?
            .execute(params![of.movie.get(), path, size, quality, now.secs()])?;
            ready(conn)?;
        }
        MovieEnd::Kept => {}
        MovieEnd::Changed(size) => {
            let size = size.map(stored_size).transpose()?;
            conn.prepare(
                "UPDATE movie SET file_size = COALESCE(?2, file_size), file_release = NULL, \
                   file_revision = 1, file_first = NULL, subtitles = NULL, file_placed = 0, replace_asked = NULL \
                 WHERE id = ?1",
            )?
            .execute(params![of.movie.get(), size])?;
        }
        MovieEnd::Blocked(why) => {
            block(conn, of.movie, &of.release, &why.to_string(), now)?;
            let held: bool = conn
                .prepare(&format!("SELECT {}", held_sql("?1", "?2")))?
                .query_row(params![of.movie.get(), now.secs()], |row| row.get(0))?;
            if of.waits && !held {
                conn.prepare("INSERT OR IGNORE INTO movie_search (movie, asked) VALUES (?1, ?2)")?
                    .execute(params![of.movie.get(), now.secs()])?;
            }
            let event = match why {
                BlockReason::Failed(Some(kind)) => {
                    Some(Event::download_failed(nzo, &of.release, kind))
                }
                BlockReason::NoVideo(_) => Some(Event::download_empty(nzo, &of.release)),
                BlockReason::Failed(None) | BlockReason::Removed => None,
            };
            if let Some(event) = event.filter(|_| of.waits && held)
                && gives_up(conn, of.movie, now)?
            {
                notices::record(conn, &event, now)?;
            }
        }
    }
    Ok(true)
}

/// Notes that the watcher gave the movie up, and says whether that is new since it last had a file or a
/// person asked for it: the blocks of a hold run out one by one, and each makes another try.
fn gives_up(conn: &Connection, movie: MovieId, now: Timestamp) -> Result<bool, StoreError> {
    Ok(conn
        .prepare("UPDATE movie SET gave_up = ?2 WHERE id = ?1 AND gave_up IS NULL")?
        .execute(params![movie.get(), now.secs()])?
        > 0)
}

fn queue_search(
    conn: &Connection,
    movie: MovieId,
    now: Timestamp,
    asker: Asker,
) -> Result<Option<SearchId>, StoreError> {
    if asker == Asker::Person {
        conn.prepare("UPDATE movie SET gave_up = NULL WHERE id = ?1")?
            .execute([movie.get()])?;
    }
    let by = (asker == Asker::Person).then_some(BY_PERSON);
    Ok(conn
        .prepare(
            "INSERT INTO movie_search (movie, asked, note) \
             SELECT id, ?2, ?3 FROM movie WHERE id = ?1 \
             ON CONFLICT (movie) WHERE finished IS NULL \
             DO UPDATE SET note = COALESCE(excluded.note, note) RETURNING id",
        )?
        .query_row(params![movie.get(), now.secs(), by], |row| {
            row.get(0).map(SearchId::new)
        })
        .optional()?)
}

fn ask_replace(
    conn: &Connection,
    movie: MovieId,
    size: Option<i64>,
    now: Timestamp,
) -> Result<MovieReplace, StoreError> {
    let had = conn
        .prepare(&format!(
            "SELECT file_size, file_release, replace_asked IS NOT NULL, {FETCHED} FROM movie m \
             WHERE id = ?1 AND file IS NOT NULL"
        ))?
        .query_row([movie.get()], |row| {
            Ok((
                row.get::<_, Option<i64>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })
        .optional()?;
    let Some((had, release, asked, fetching)) = had else {
        return Ok(MovieReplace::NoFile);
    };
    if fetching {
        return Ok(MovieReplace::Fetching);
    }
    if size.is_some() && size != had {
        conn.prepare(
            "UPDATE movie SET file_size = ?2, file_release = NULL, file_revision = 1, \
               file_first = NULL, subtitles = NULL, file_placed = 0 WHERE id = ?1",
        )?
        .execute(params![movie.get(), size])?;
    } else if let Some(release) = release.filter(|_| !asked) {
        block(conn, movie, &release, REPLACED, now)?;
    }
    conn.prepare("UPDATE movie SET replace_asked = COALESCE(replace_asked, ?2) WHERE id = ?1")?
        .execute(params![movie.get(), now.secs()])?;
    let search = queue_search(conn, movie, now, Asker::Person)?;
    Ok(search.map_or(MovieReplace::NoFile, MovieReplace::Asked))
}

pub(super) fn availability(row: &Row<'_>, column: usize) -> rusqlite::Result<Availability> {
    let value: String = row.get(column)?;
    Availability::parse(&value).ok_or(rusqlite::Error::InvalidQuery)
}

fn movie_row(row: &Row<'_>) -> rusqlite::Result<MovieRow> {
    let resolution = parsed::<ResolutionFilter>(row, 13)?;
    let score = super::library::held_score(row, 26, &resolution)?;
    Ok(MovieRow {
        id: MovieId::new(row.get(0)?),
        tmdb: row.get(1)?,
        imdb: row.get(2)?,
        title: row.get(3)?,
        original: row.get(4)?,
        year: row.get(5)?,
        year_was: row.get(6)?,
        status: row.get(7)?,
        runtime: row.get(8)?,
        dates: ReleaseDates {
            availability: availability(row, 25)?,
            cinemas: time_opt(row, 9)?,
            digital: time_opt(row, 10)?,
            physical: time_opt(row, 11)?,
        },
        folder: row.get(12)?,
        wish: Wish {
            resolution,
            upgrade: row.get(14)?,
        },
        monitored: row.get(15)?,
        added: Timestamp::from_secs(row.get(16)?),
        refreshed: time_opt(row, 17)?,
        file: match row.get::<_, Option<String>>(18)? {
            Some(path) => Some(MovieFile {
                path: PathBuf::from(path),
                size: size_at(row, 19)?,
                quality: parsed(row, 20)?,
            }),
            None => None,
        },
        age: FileAge {
            score,
            revision: row.get(21)?,
            first: time_opt(row, 22)?,
            replace_asked: time_opt(row, 23)?,
            placed: row.get(24)?,
        },
    })
}

/// What a search that ran came to, of its columns `grabbed` and `note` from `at`.
fn result(row: &Row<'_>, at: usize) -> rusqlite::Result<SearchResult> {
    Ok(SearchResult {
        grabbed: row.get::<_, Option<u32>>(at)?.unwrap_or_default(),
        note: row
            .get::<_, Option<String>>(at + 1)?
            .and_then(|note| SearchNote::parse(&note)),
    })
}

fn file_columns(file: &MovieFile) -> Result<(&str, i64, String), StoreError> {
    Ok((
        path_text(&file.path)?,
        stored_size(file.size)?,
        file.quality.to_string(),
    ))
}

fn path_text(path: &Path) -> Result<&str, StoreError> {
    path.to_str()
        .ok_or(StoreError::Unrepresentable("a file path that is not UTF-8"))
}

fn stored_size(size: u64) -> Result<i64, StoreError> {
    i64::try_from(size).map_err(|_| StoreError::Unrepresentable("a file size past i64::MAX"))
}

fn size_at(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    u64::try_from(row.get::<_, i64>(index)?)
        .map_err(|error| column_error(index, Type::Integer, error))
}

fn time_opt(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Timestamp>> {
    Ok(row.get::<_, Option<i64>>(index)?.map(Timestamp::from_secs))
}

fn nzo_id(row: &Row<'_>, index: usize) -> rusqlite::Result<NzoId> {
    let text: String = row.get(index)?;
    NzoId::parse(&text).ok_or_else(|| {
        let error = std::io::Error::other(format!("{text:?} is not a job id"));
        column_error(index, Type::Text, error)
    })
}

pub(super) fn parsed<T: FromStr>(row: &Row<'_>, index: usize) -> rusqlite::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let text: String = row.get(index)?;
    text.parse()
        .map_err(|error| column_error(index, Type::Text, error))
}

fn column_error(
    index: usize,
    kind: Type,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, kind, Box::new(error))
}

/// Writes the grab of the job `nzo`.
pub(super) fn record(
    conn: &Connection,
    nzo: &NzoId,
    grab: &NewMovieGrab,
) -> Result<(), StoreError> {
    let pick = &grab.pick;
    super::manual::admit(conn, super::LibraryKind::Movies, [pick.movie.get()])?;
    conn.prepare(
        "INSERT INTO movie_grab (nzo_id, movie, indexer, guid, title, quality, revision, grabbed) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        nzo.as_str(),
        pick.movie.get(),
        grab.indexer,
        grab.guid,
        grab.title,
        pick.quality.to_string(),
        pick.revision,
        pick.grabbed.secs(),
    ])?;
    Ok(())
}

/// `library::follow_retry` for the grab of a movie.
pub(super) fn follow_retry(conn: &Connection, old: &NzoId, new: &NzoId) -> Result<(), StoreError> {
    if old != new {
        const COLUMNS: &str = "movie, indexer, guid, title, quality, revision, grabbed";
        rename_grab(conn, "movie_grab", COLUMNS, old, new)?;
        conn.prepare("DELETE FROM movie_grab WHERE nzo_id = ?1")?
            .execute([old.as_str()])?;
    }
    let new = [new.as_str()];
    conn.prepare(
        "UPDATE movie_grab SET settled = NULL, outcome = NULL, filing = NULL, tries = 0, next_try = NULL, \
           placing = NULL, placing_size = NULL, placing_subtitles = NULL \
         WHERE nzo_id = ?1",
    )?
    .execute(new)?;
    conn.prepare(
        "DELETE FROM movie_block WHERE (movie, title) IN \
         (SELECT movie, title FROM movie_grab WHERE nzo_id = ?1)",
    )?
    .execute(new)?;
    conn.prepare(
        "DELETE FROM movie_search WHERE finished IS NULL AND movie IN \
         (SELECT movie FROM movie_grab WHERE nzo_id = ?1)",
    )?
    .execute(new)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{LIBRARY_NOW, steps_of, with_library};

    const NOW: Timestamp = Timestamp::from_secs(LIBRARY_NOW);

    #[test]
    fn an_adopted_empty_movie_folder_survives_metadata_refresh() {
        let (conn, _dir) = with_library(1);
        let movie = fusenet_tv::tmdb::read_movie(br#"{"id":603,"title":"Harbor"}"#, "US").unwrap();
        let new = NewMovie {
            movie,
            origin: None,
            availability: Availability::Released,
            folder: "Custom".into(),
            on_disk: ("Custom".into(), None),
            wish: Wish {
                resolution: ResolutionFilter::Any,
                upgrade: false,
            },
            monitored: false,
            now: NOW,
        };
        let MovieAdded::Created(id) = add(&conn, &new, None, true).unwrap() else {
            panic!("movie not added")
        };
        assert!(refresh(&conn, id, &new.movie, "Harbor", NOW).unwrap());
        let folder: String = conn
            .query_row("SELECT folder FROM movie WHERE id=?1", [id.get()], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(folder, "Custom");
    }

    #[test]
    fn offline_titles_do_not_use_the_backlog_limit() {
        let (conn, _dir) = with_library(2);
        conn.execute_batch(
            "INSERT INTO library_root(kind,path) VALUES ('movies','/online');
             UPDATE movie SET root_id=1 WHERE id=2;
             UPDATE movie SET file=NULL, file_at=NULL, file_first=NULL WHERE id IN (1,2);",
        )
        .unwrap();
        assert_eq!(queue_due(&conn, NOW, 1, Some(&[1])).unwrap(), 1);
        let chosen: i64 = conn
            .query_row("SELECT movie FROM movie_search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(chosen, 2);
    }

    #[test]
    fn a_custom_window_applies_to_both_feed_and_scheduled_upgrades() {
        let (conn, _dir) = with_library(1);
        let first = LIBRARY_NOW - 20 * 86_400;
        conn.execute_batch(&format!(
            "UPDATE movie SET upgrade = 1, resolution = 'balanced|30|0|0|0|0|' WHERE id = 1;
             UPDATE movie SET file_at = {first}, file_first = {first} WHERE id = 1;"
        ))
        .unwrap();
        assert!(have_openings(&conn, NOW).unwrap());
        assert_eq!(queue_due(&conn, NOW, 10, None).unwrap(), 1);
        conn.execute_batch("UPDATE movie SET resolution = 'balanced|20|0|0|0|0|' WHERE id = 1; DELETE FROM movie_search;").unwrap();
        assert!(!have_openings(&conn, NOW).unwrap());
        assert_eq!(queue_due(&conn, NOW, 10, None).unwrap(), 0);
    }

    /// The watcher asks both questions every minute, of a library of any size.
    #[test]
    fn what_is_due_and_whether_a_feed_is_read_cost_what_is_missing_and_not_what_is_here() {
        let mut steps = Vec::new();
        for shows in [20, 200] {
            let (mut conn, _dir) = with_library(shows);
            assert!(!have_openings(&conn, NOW).unwrap(), "every file is here");
            conn.execute_batch(
                "UPDATE movie SET file = NULL, file_at = NULL, file_first = NULL WHERE id IN (7, 17); \
                 UPDATE movie SET replace_asked = 1 WHERE id = 27;",
            )
            .unwrap();
            steps.push(steps_of(&mut conn, |conn| {
                assert!(have_openings(conn, NOW).unwrap());
                assert_eq!(queue_due(conn, NOW, 100, None).unwrap(), 3);
            }));
        }
        assert!(steps[1] < steps[0] + 200, "{steps:?}");
    }

    /// The poller of the Movies page asks for the movies that move, every 2 seconds.
    #[test]
    fn a_few_movies_are_read_without_the_others() {
        let (mut conn, _dir) = with_library(200);
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000) \
             INSERT INTO movie_grab (nzo_id, movie, indexer, guid, title, quality, grabbed, settled, outcome) \
               SELECT printf('SABnzbd_nzo_%08d', i), i, 1, 'g', 't', '720p', 1, \
                 CASE WHEN i <> 7 THEN 2 END, CASE WHEN i <> 7 THEN 'imported' END FROM n;",
        )
        .unwrap();
        let steps = steps_of(&mut conn, |conn| {
            let these = [MovieId::new(907), MovieId::new(7), MovieId::new(9_999)];
            let read = standings(conn, Some(&these)).unwrap();
            let read: Vec<_> = read
                .iter()
                .map(|of| (of.movie.id.get(), of.live.is_some(), of.last.is_some()))
                .collect();
            assert_eq!(read, [(7, true, false), (907, false, true)]);
        });
        assert!(steps < 500, "{steps} steps for 2 of 1,000 movies");
        assert_eq!(standings(&conn, None).unwrap().len(), 1_000);
        assert!(standings(&conn, Some(&[])).unwrap().is_empty());
    }

    #[test]
    fn a_feed_is_for_a_movie_that_is_wanted_or_may_be_better_or_was_asked_for_again() {
        let recent = LIBRARY_NOW - 13 * 86_400;
        let missing = "file = NULL, file_at = NULL, file_first = NULL";
        let grab = "INSERT INTO movie_grab (nzo_id, movie, indexer, guid, title, quality, grabbed, \
                      settled, outcome) ";
        for (change, open, why) in [
            (String::new(), false, "it is here"),
            (format!("SET {missing}"), true, "it is wanted"),
            (
                format!("SET {missing}, monitored = 0"),
                false,
                "it is not looked for",
            ),
            (
                format!("SET {missing}, digital = {LIBRARY_NOW} + 1"),
                false,
                "it is not out",
            ),
            (
                format!("SET upgrade = 1, file_first = {recent}, file_at = {recent}"),
                true,
                "a better one",
            ),
            (
                format!("SET file_first = {recent}, file_at = {recent}"),
                false,
                "no upgrades",
            ),
            ("SET upgrade = 1".to_owned(), false, "its window is over"),
            (
                "SET replace_asked = 5, monitored = 0".to_owned(),
                true,
                "a person asked",
            ),
        ] {
            let (conn, _dir) = with_library(1);
            if !change.is_empty() {
                conn.execute_batch(&format!("UPDATE movie {change} WHERE id = 2"))
                    .unwrap();
            }
            assert_eq!(have_openings(&conn, NOW).unwrap(), open, "{why}");
            conn.execute_batch(&format!(
                "{grab} VALUES ('a', 2, 1, 'g', 't', '720p', 1, NULL, NULL)"
            ))
            .unwrap();
            assert!(!have_openings(&conn, NOW).unwrap(), "it is being fetched");
            conn.execute_batch(&format!(
                "DELETE FROM movie_grab; \
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) \
                 {grab} SELECT 'b' || i, 2, 1, 'g', 't', '720p', 1, {LIBRARY_NOW} - i, 'failed' FROM n;"
            ))
            .unwrap();
            assert!(!have_openings(&conn, NOW).unwrap(), "it is held");
        }
    }
}
