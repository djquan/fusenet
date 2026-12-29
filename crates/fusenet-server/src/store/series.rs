//! The tables of watched series: `series`, `episode`, `series_grab`, `series_grab_episode`,
//! `series_block` and `series_search` (S3 of `docs/series/plan.md`).
//!
//! A show and its episodes are written as TVmaze lists them. Nothing here stores what an episode
//! is: the reads give the rows and the live grabs, and `series::model` works the state out.
//! Every write is one command of the writer thread, so a show is never half stored, and a read
//! of a show with its episodes and grabs is one transaction.

mod grabs;
mod refresh;
mod replace;
mod searches;
mod seasons;
mod titles;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::str::FromStr;

use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::tvmaze::Show;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{AirDate, Quality, Scene, Scheme};
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Store, StoreError};
use crate::domain::{
    EpisodeId, GrabOutcome, Monitor, NzoId, SearchId, SearchNote, SeriesId, SeriesTarget,
    Timestamp, has_aired,
};

use grabs::queue_whole_show_search;
pub use grabs::{NewSeriesGrab, SearchScope, SeriesGrab, SeriesPick, SeriesSearch, Settlement};
pub(super) use grabs::{fetched_sql, follow_retry, held_sql, record as record_grab};
pub use refresh::Refreshed;
pub use replace::ReplaceAsked;
pub use searches::LastSearch;
use searches::{Asked, Unanswered, asked_columns, unanswered};
pub use seasons::{SeasonCounts, SeasonsTaken, SeriesSeasons};
pub use titles::{NamedShow, TitleRow};

/// A watched show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesRow {
    /// The row's number.
    pub id: SeriesId,
    /// TVmaze's id of the show.
    pub tvmaze: u32,
    /// TheTVDB's id, when TVmaze knows it.
    pub tvdb: Option<u32>,
    /// IMDb's id, with its `tt`, when TVmaze knows it.
    pub imdb: Option<String>,
    /// The title as TVmaze last said it.
    pub title: String,
    /// The year of the first episode.
    pub year: Option<u16>,
    /// TVmaze's status: `Running`, `Ended`, `To Be Determined` or `In Development`.
    pub status: String,
    /// The network, or the web channel.
    pub network: Option<String>,
    /// The country of the network, else of the web channel, as ISO 3166 writes it (`US`, `GB`):
    /// what a release name that adds a country to the title has to name.
    pub country: Option<String>,
    /// The folder of the library the show is kept in, `Title (Year)`: made once, never renamed.
    pub folder: String,
    /// The resolutions the show is wanted in.
    pub resolution: ResolutionFilter,
    /// Whether a lower resolution is taken until the wanted one is found, and a file gives way to
    /// a better one for a time (`fusenet_tv::upgrade`).
    pub upgrade: bool,
    /// Whether the show is watched. While it is not, none of its episodes is wanted, and each
    /// keeps its own `monitored` for when it is again.
    pub monitored: bool,
    /// Whether an episode that TVmaze adds is monitored: the rule the show was added with
    /// (`Monitor::All` and `Monitor::Future` take new episodes, `Monitor::None` does not).
    pub monitor_new: bool,
    /// Whether `monitor_new` is for a season that starts later and not for every episode: the show was
    /// asked for by its seasons (`Monitor::Seasons`). The episodes TVmaze adds to a season
    /// that is wanted (`series_asked`) are monitored whatever this is.
    pub by_season: bool,
    /// Whether TVmaze says no TheTVDB id of the show any more, and `tvdb` is the last it said.
    pub tvdb_kept: bool,
    /// How its releases number its episodes: TVmaze's guess, until a person says otherwise.
    pub numbering: Scheme,
    /// When the show was added.
    pub added: Timestamp,
    /// The last good read of TVmaze.
    pub refreshed: Option<Timestamp>,
}

/// An episode of a watched show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeRow {
    /// The row's number.
    pub id: EpisodeId,
    /// The show.
    pub series: SeriesId,
    /// TVmaze's id of the episode.
    pub tvmaze: u32,
    /// The season: 0 for the specials TVmaze numbers.
    pub season: u16,
    /// The number in the season.
    pub number: u16,
    /// The title as TVmaze last said it.
    pub title: String,
    /// When it airs or aired. `None` while TVmaze gives no date.
    pub aired: Option<Timestamp>,
    /// The day it airs or aired where it airs, which is another than that of `aired` in UTC for an
    /// evening in America.
    pub airdate: Option<AirDate>,
    /// Whether TVmaze gives the time of day it airs. `aired` is some moment of the day when not.
    pub timed: bool,
    /// Whether the watcher looks for it.
    pub monitored: bool,
    /// The file the import placed, once it did.
    pub file: Option<EpisodeFile>,
    /// What decides, with its quality, whether the file gives way to another.
    pub age: FileAge,
    /// The last search for it, of the episode, its season or its show.
    pub search: Option<LastSearch>,
}

/// A special TVmaze gives no number. It is listed with its show and never wanted, so no grab
/// holds it and the watcher never reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialRow {
    /// The row's number.
    pub id: EpisodeId,
    /// TVmaze's id of the episode.
    pub tvmaze: u32,
    /// The season TVmaze lists it in.
    pub season: u16,
    /// The title as TVmaze last said it.
    pub title: String,
    /// When it airs or aired. `None` while TVmaze gives no date.
    pub aired: Option<Timestamp>,
    /// The day it airs or aired where it airs.
    pub airdate: Option<AirDate>,
    /// Whether TVmaze gives the time of day it airs.
    pub timed: bool,
    /// The file it has, which only an episode that lost its number keeps.
    pub file: Option<EpisodeFile>,
}

/// The file of an episode in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeFile {
    /// Where it is, below the library.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
    /// What the release it came from said of its picture.
    pub quality: Quality,
}

/// What the store knows of the file of an episode beside where it is and what it shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileAge {
    /// The release's current format score, when the file has a source and a score target.
    pub score: Option<i32>,
    /// The revision of the release it came from: 2 for a `PROPER`.
    pub revision: u8,
    /// When the first file of the episode came. `None` for one that was found in the library.
    pub first: Option<Timestamp>,
    /// When a person asked for another file in its place, until one is there.
    pub replace_asked: Option<Timestamp>,
    /// Whether fusenet placed it. Any other is a person's.
    pub placed: bool,
}

/// A show to store, with what its TVmaze answer lists.
#[derive(Debug, Clone)]
pub struct NewSeries {
    /// What TVmaze says of the show, with its episodes.
    pub show: Show,
    /// The folder the show wants in the library. The store gives it the first free one: when
    /// another show has this, `[<tvmaze id>]` is added.
    pub folder: String,
    /// The files of its episodes that are in the library already, and the folder they were
    /// looked for in. The show is not stored when it gets another folder
    /// ([`SeriesAdded::Elsewhere`]). `None` when nobody looked.
    pub on_disk: Option<OnDisk>,
    /// What it is wanted in, and whether a lower resolution will do until it is found.
    pub wish: Wish,
    /// Which of its episodes are monitored, and whether the ones TVmaze adds later are. `All`
    /// also queues a search of the whole show, and `Seasons` when it says so. The show is watched whatever this is.
    pub monitor: Monitor,
    /// Now: the show's `added`, its first `refreshed`, and what `Monitor::Future` compares air
    /// dates with.
    pub now: Timestamp,
}

/// The files a new show has in the library already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDisk {
    /// The folder they are in.
    pub folder: String,
    /// The file of each episode that has one, by season and number.
    pub files: HashMap<(u16, u16), EpisodeFile>,
}

/// What storing a new show came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesAdded {
    /// The show is stored, under this id.
    Created(SeriesId),
    /// The show was stored already, under this id. Nothing was written.
    Existing(SeriesId),
    /// The show gets this folder and not the one its files were looked for in. Nothing was
    /// written.
    Elsewhere(String),
}

/// An episode of a watched show that airs soon, as the page that lists them across shows reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcrossRow {
    /// The show.
    pub series: SeriesId,
    /// The show's title.
    pub show: String,
    /// The year of the show's first episode.
    pub year: Option<u16>,
    /// The episode.
    pub id: EpisodeId,
    /// Its season.
    pub season: u16,
    /// Its number in the season.
    pub number: u16,
    /// Its title.
    pub title: String,
    /// When it airs.
    pub aired: Option<Timestamp>,
    /// The day it airs where it airs, when TVmaze gives no time of day: `aired` is then a moment of
    /// it that TVmaze made up.
    pub only_day: Option<AirDate>,
}

/// A page of the shows that want episodes, the one whose newest wanted episode aired last first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedShows {
    /// The shows of the page.
    pub shows: Vec<SeriesId>,
    /// How many shows want an episode.
    pub shows_in_all: u32,
    /// How many episodes they want.
    pub episodes: u32,
}

/// A search of the queue, as the button that asked for it reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRow {
    /// What it looks for.
    pub target: SeriesTarget,
    /// What came of it, once the watcher has run it.
    pub result: Option<SearchResult>,
}

/// What a search came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchResult {
    /// The episodes that the releases it grabbed hold.
    pub grabbed: u32,
    /// Why it grabbed none, or not all it looked for.
    pub note: Option<SearchNote>,
}

/// A show with the counts the list of shows gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesCounts {
    /// The show.
    pub series: SeriesRow,
    /// The episodes that have a file.
    pub had: u32,
    /// The episodes that [count as aired](crate::domain::counts_as_aired).
    pub aired: u32,
    /// When the next episode airs, if one is dated after now.
    pub next_air: Option<Timestamp>,
    /// The day of that one, when TVmaze gives it no time of day.
    pub next_day: Option<AirDate>,
}

/// Whether new release numbers could safely take effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneSaved {
    /// The mapping was saved or cleared.
    Saved,
    /// The show is gone.
    NoShow,
    /// A destination is missing.
    NoEpisode(u16, u16),
    /// Changing the meaning of names during a download could file the wrong video.
    Fetching,
}

/// A show, its episodes in order, and the live grab that holds each episode it holds: what the
/// state of every episode is worked out from, read as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesEpisodes {
    /// How a release's numbers differ from the listing.
    pub scene: Scene,
    /// The show.
    pub series: SeriesRow,
    /// Its other titles, in the order they came.
    pub titles: Vec<TitleRow>,
    /// Its episodes, by season and number.
    pub episodes: Vec<EpisodeRow>,
    /// Its specials with no number, by air date.
    pub specials: Vec<SpecialRow>,
    /// For each episode a live grab holds, the job of the newest such grab.
    pub grabs: HashMap<EpisodeId, NzoId>,
    /// For each episode a settled grab held, the one settled last with its outcome written.
    pub settled: HashMap<EpisodeId, SettledGrab>,
    /// The last search of the show as a whole that ended in the last week.
    pub search: Option<LastSearch>,
    /// The same of each season that was searched for by itself.
    pub season_searches: BTreeMap<u16, LastSearch>,
}

/// A grab the watcher settled, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledGrab {
    /// Its job.
    pub nzo_id: NzoId,
    /// How it ended.
    pub outcome: GrabOutcome,
    /// When the watcher settled it.
    pub settled: Timestamp,
    /// Whether its job is in history still, where a link can find it.
    pub in_history: bool,
    /// Whether the file the episode or the movie has now is of its release.
    pub brought: bool,
}

/// The episodes of a watched show that are monitored and have a number, by an index that holds
/// only those: `episode_missing` (no file either) or `episode_airs`. `INDEXED BY` makes the index
/// the walk, or the statement an error: the planner sees two that fit and may choose the wider.
macro_rules! monitored_episodes {
    ($index:literal) => {
        concat!(
            "FROM episode e INDEXED BY ",
            $index,
            " CROSS JOIN series s ON s.id = e.series ",
        )
    };
}

/// The episodes that are wanted across shows at `?1`: aired, no file, monitored with a number, of
/// a watched show, and held by no live grab.
macro_rules! wanted {
    () => {
        "WHERE e.file IS NULL AND e.monitored = 1 AND e.number IS NOT NULL AND e.aired <= ?1 \
         AND s.monitored = 1 AND NOT EXISTS (SELECT 1 FROM series_grab_episode ge \
           CROSS JOIN series_grab g ON g.nzo_id = ge.nzo_id \
           WHERE ge.episode = e.id AND g.settled IS NULL)"
    };
}

pub(super) const MISSING_IDS: &str = concat!(
    "SELECT e.series ",
    monitored_episodes!("episode_missing"),
    wanted!()
);

/// The shows that want an episode, by the air date of the newest: `?2` of them from `?3`.
const WANTED_SHOWS: &str = concat!(
    "SELECT e.series ",
    monitored_episodes!("episode_missing"),
    wanted!(),
    " GROUP BY e.series ORDER BY max(e.aired) DESC, e.series LIMIT ?2 OFFSET ?3"
);

/// How many shows want an episode, and how many episodes are wanted.
const WANTED_COUNT: &str = concat!(
    "SELECT count(DISTINCT e.series), count(*) ",
    monitored_episodes!("episode_missing"),
    wanted!()
);

/// The episodes that air after `?1` and by `?2` across shows: monitored with a number, of a
/// watched show, the soonest first. One with a day and no time stays for 18 hours after the moment
/// TVmaze made up for it, which is of that day, while it has no file.
const UPCOMING: &str = concat!(
    "SELECT e.series, s.title, s.year, e.id, e.season, e.number, e.title, e.aired, \
     CASE WHEN e.timed = 0 THEN e.airdate END ",
    monitored_episodes!("episode_airs"),
    "WHERE e.monitored = 1 AND e.number IS NOT NULL AND e.aired > ?1 - 64800 AND e.aired <= ?2 \
     AND (e.aired > ?1 OR (e.timed = 0 AND e.file IS NULL)) \
     AND s.monitored = 1 ORDER BY e.aired, e.id"
);

/// The show that grabbed each job of the JSON list `?1`, with the first episode of the grab by season
/// and number. A page of History asks it for each of its rows, so each is found by its key.
const SERIES_OF_JOBS: &str = "SELECT g.nzo_id, s.id, s.title, \
       (SELECT e.id FROM series_grab_episode ge CROSS JOIN episode e ON e.id = ge.episode \
         WHERE ge.nzo_id = g.nzo_id ORDER BY e.season, e.number LIMIT 1) AS first \
     FROM json_each(?1) job CROSS JOIN series_grab g ON g.nzo_id = job.value \
     CROSS JOIN series s ON s.id = g.series WHERE first IS NOT NULL";

const SERIES_COLUMNS: &str = "id, tvmaze, tvdb, imdb, title, year, status, network, country, \
                              folder, resolution, monitored, monitor_new, added, refreshed, upgrade, \
                              numbering, by_season, tvdb_kept";

const EPISODE_COLUMNS: &str = concat!(
    "e.id, e.series, e.tvmaze, e.season, e.number, e.title, e.aired, e.monitored, \
     e.file, e.file_size, e.file_quality, ",
    asked_columns!(),
    ", e.airdate, e.timed, e.file_revision, e.file_first, e.replace_asked, e.file_placed, e.file_release"
);

/// Whether the episode `e` aired by `?2`, is monitored and has no file, or `?2` is NULL.
const MISSING: &str = "(?2 IS NULL OR (e.file IS NULL AND e.monitored = 1 AND e.aired <= ?2))";

impl Store {
    /// Stores a show with its episodes, as [`NewSeries`] says, in one commit. A show that is
    /// stored already is left as it is and named, so two adds of one show make one.
    pub async fn add_series(&self, new: NewSeries) -> Result<SeriesAdded, StoreError> {
        self.add_series_in(new, None, true).await
    }

    pub(crate) async fn add_series_in(
        &self,
        new: NewSeries,
        root_id: Option<i64>,
        monitored: bool,
    ) -> Result<SeriesAdded, StoreError> {
        self.sql(move |conn| add(conn, &new, root_id, monitored))
            .await
    }

    /// Takes the show `id` from what TVmaze says now, in one commit: its fields, and its
    /// episodes by TVmaze's id (see [`Refreshed`]). `None` when no such show is stored.
    pub async fn refresh_series(
        &self,
        id: SeriesId,
        show: Show,
        now: Timestamp,
    ) -> Result<Option<Refreshed>, StoreError> {
        self.sql(move |conn| refresh::refresh(conn, id, &show, now))
            .await
    }

    /// Wants the show as `wish` says from now on: what is grabbed later is of it. What the show
    /// has stays, and nothing is searched for. `false` when no such show is stored.
    pub async fn set_series_wish(&self, id: SeriesId, wish: Wish) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn
                .prepare("UPDATE series SET resolution = ?2, upgrade = ?3 WHERE id = ?1")?
                .execute(params![id.get(), wish.resolution.to_string(), wish.upgrade])?
                > 0)
        })
        .await
    }

    /// Numbers the show by `scheme` from now on, whatever TVmaze says later. Its episodes, their
    /// files and the releases being fetched stay as they are. A show that is counted is read from
    /// TVmaze again at once, since the count needs every episode TVmaze no longer lists to be out of
    /// it (`refresh`). `false` when no such show is stored.
    pub async fn set_series_numbering(
        &self,
        id: SeriesId,
        scheme: Scheme,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn
                .prepare(
                    "UPDATE series SET numbering = ?2, \
                     refreshed = CASE WHEN ?2 = 'absolute' THEN NULL ELSE refreshed END \
                     WHERE id = ?1",
                )?
                .execute(params![id.get(), scheme.to_string()])?
                > 0)
        })
        .await
    }

    /// Saves explicit release numbers. Validate against the same snapshot the writer updates.
    pub async fn set_series_scene(
        &self,
        id: SeriesId,
        scene: Scene,
    ) -> Result<SceneSaved, StoreError> {
        self.sql(move |conn| {
            if series_by_id(conn, id)?.is_none() {
                return Ok(SceneSaved::NoShow);
            }
            let live: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM series_grab WHERE series = ?1 AND settled IS NULL)",
                [id.get()],
                |row| row.get(0),
            )?;
            if live {
                return Ok(SceneSaved::Fetching);
            }
            let mut episode = conn.prepare(
                "SELECT 1 FROM episode WHERE series = ?1 AND season = ?2 AND number = ?3",
            )?;
            for (season, number) in scene.targets() {
                if !episode.exists(params![id.get(), season, number])? {
                    return Ok(SceneSaved::NoEpisode(season, number));
                }
            }
            if scene.text().is_empty() {
                conn.execute("DELETE FROM series_scene WHERE series = ?1", [id.get()])?;
            } else {
                conn.execute(
                    "INSERT INTO series_scene (series, mapping) VALUES (?1, ?2) \
                              ON CONFLICT (series) DO UPDATE SET mapping = excluded.mapping",
                    params![id.get(), scene.text()],
                )?;
            }
            Ok(SceneSaved::Saved)
        })
        .await
    }

    /// Removes a show with its episodes, grabs, blocks and queued searches. The files it had
    /// stay where they are. `false` when no such show is stored.
    pub async fn remove_series(&self, id: SeriesId) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            super::manual::before_removing(conn, super::LibraryKind::Series, id.get())?;
            Ok(conn
                .prepare("DELETE FROM series WHERE id = ?1")?
                .execute([id.get()])?
                > 0)
        })
        .await
    }

    /// Monitors or stops monitoring what `target` names: a show (whether it is watched, which
    /// leaves each episode's own flag as it is), every episode of a season, or an episode. A season is
    /// wanted from then on, with the episodes TVmaze adds to it, or no more. `false`
    /// when nothing is named: no such show, no episode in that season, no such episode.
    pub async fn set_series_monitored(
        &self,
        target: SeriesTarget,
        on: bool,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| set_monitored(conn, target, on)).await
    }

    /// The show `id`.
    pub async fn series(&self, id: SeriesId) -> Result<Option<SeriesRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| series_by_id(conn, id))
            .await
    }

    /// The show TVmaze knows as `tvmaze`.
    pub async fn series_by_tvmaze(&self, tvmaze: u32) -> Result<Option<SeriesRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(&format!(
                        "SELECT {SERIES_COLUMNS} FROM series WHERE tvmaze = ?1"
                    ))?
                    .query_row([tvmaze], series_row)
                    .optional()?)
            })
            .await
    }

    /// Every show, by number.
    pub async fn every_series(&self) -> Result<Vec<SeriesRow>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement =
                    conn.prepare(&format!("SELECT {SERIES_COLUMNS} FROM series ORDER BY id"))?;
                let shows = statement
                    .query_map([], series_row)?
                    .collect::<Result<_, _>>()?;
                Ok(shows)
            })
            .await
    }

    /// Every show by title, with the counts of its episodes at `now`, as one read. `aired` is
    /// [`counts_as_aired`](crate::domain::counts_as_aired) in SQL; a test holds the two together.
    pub async fn series_counts(&self, now: Timestamp) -> Result<Vec<SeriesCounts>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT {columns}, \
                       (SELECT COUNT(*) FROM episode e \
                         WHERE e.series = s.id AND e.file IS NOT NULL), \
                       (SELECT COUNT(*) FROM episode e WHERE e.series = s.id \
                         AND ((e.aired <= ?1 AND e.number IS NOT NULL) \
                           OR e.file IS NOT NULL)), \
                       (SELECT MIN(e.aired) FROM episode e WHERE e.series = s.id AND e.aired > ?1), \
                       (SELECT CASE WHEN e.timed = 0 THEN e.airdate END FROM episode e \
                         WHERE e.series = s.id AND e.aired > ?1 ORDER BY e.aired, e.id LIMIT 1) \
                     FROM series s ORDER BY s.title COLLATE NOCASE, s.id",
                    columns = prefixed(SERIES_COLUMNS, "s."),
                ))?;
                let rows = statement.query_map([now.secs()], |row| {
                    Ok(SeriesCounts {
                        series: series_row(row)?,
                        had: row.get(19)?,
                        aired: row.get(20)?,
                        next_air: time_opt(row, 21)?,
                        next_day: day(row, 22)?,
                    })
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// The show `id` with its episodes and the grabs that hold them, from one snapshot.
    pub async fn series_episodes(
        &self,
        id: SeriesId,
    ) -> Result<Option<SeriesEpisodes>, StoreError> {
        self.read_show(id, None).await
    }

    /// The show `id` with those of its episodes that aired by `now`, are monitored and have no file,
    /// and none of its specials with no number. A show that is numbered through its seasons comes
    /// whole, since an episode's number is then its place among all of them.
    pub async fn series_missing(
        &self,
        id: SeriesId,
        now: Timestamp,
    ) -> Result<Option<SeriesEpisodes>, StoreError> {
        self.read_show(id, Some(now)).await
    }

    async fn read_show(
        &self,
        id: SeriesId,
        missing: Option<Timestamp>,
    ) -> Result<Option<SeriesEpisodes>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let Some(series) = series_by_id(&tx, id)? else {
                    return Ok(None);
                };
                let scene: Scene = tx.query_row("SELECT mapping FROM series_scene WHERE series = ?1", [id.get()], |row| parsed(row, 0)).optional()?.unwrap_or_default();
                let missing = missing.filter(|_| series.numbering != Scheme::Absolute);
                let of = params![id.get(), missing.map(Timestamp::secs)];
                let mut statement = tx.prepare(&format!(
                    "SELECT {EPISODE_COLUMNS} FROM episode e \
                     WHERE e.series = ?1 AND e.number IS NOT NULL AND {MISSING} \
                     ORDER BY e.season, e.number"
                ))?;
                let silent = unanswered(&tx, id)?;
                let episodes = statement
                    .query_map(of, |row| episode_row(row, &silent, &series.resolution))?
                    .collect::<Result<_, _>>()?;
                let mut statement = tx.prepare(
                    "SELECT id, tvmaze, season, title, aired, file, file_size, file_quality, airdate, \
                       timed FROM episode WHERE series = ?1 AND number IS NULL AND ?2 IS NULL \
                     ORDER BY aired, id",
                )?;
                let specials = statement
                    .query_map(of, special_row)?
                    .collect::<Result<_, _>>()?;
                let mut statement = tx.prepare(
                    "SELECT g.episode, g.nzo_id FROM series_grab_episode g \
                     JOIN series_grab s ON s.nzo_id = g.nzo_id \
                     WHERE s.series = ?1 AND s.settled IS NULL \
                     ORDER BY s.grabbed, s.nzo_id",
                )?;
                let grabs = statement
                    .query_map([id.get()], |row| {
                        Ok((EpisodeId::new(row.get(0)?), nzo_id(row, 1)?))
                    })?
                    .collect::<Result<_, _>>()?;
                let mut statement = tx.prepare(&format!(
                    "SELECT ge.episode, g.nzo_id, g.outcome, \
                       EXISTS (SELECT 1 FROM job j \
                                WHERE j.nzo_id = g.nzo_id AND j.phase = 'finished'), g.settled, \
                       e.file_release IS g.title \
                     FROM series_grab g CROSS JOIN series_grab_episode ge ON ge.nzo_id = g.nzo_id \
                     CROSS JOIN episode e ON e.id = ge.episode \
                     WHERE g.series = ?1 AND g.settled IS NOT NULL AND g.outcome IS NOT NULL \
                       AND {MISSING} \
                     ORDER BY g.settled, g.grabbed, g.nzo_id",
                ))?;
                let settled = statement
                    .query_map(of, |row| {
                        let outcome: String = row.get(2)?;
                        Ok((
                            EpisodeId::new(row.get(0)?),
                            SettledGrab {
                                nzo_id: nzo_id(row, 1)?,
                                outcome: GrabOutcome::of(&outcome),
                                in_history: row.get(3)?,
                                settled: time(row, 4)?,
                                brought: row.get(5)?,
                            },
                        ))
                    })?
                    .collect::<Result<_, _>>()?;
                let (search, season_searches) = searches::of_show(&tx, id)?;
                Ok(Some(SeriesEpisodes {
                    scene,
                    titles: titles::of_show(&tx, id)?,
                    search,
                    season_searches,
                    series,
                    episodes,
                    specials,
                    grabs,
                    settled,
                }))
            })
            .await
    }

    /// Of `jobs`, those that a watched show grabbed: the show, its title, and the first episode the
    /// grab holds.
    pub async fn series_of_jobs(
        &self,
        jobs: Vec<NzoId>,
    ) -> Result<HashMap<NzoId, (SeriesId, String, EpisodeId)>, StoreError> {
        let ids: Vec<&str> = jobs.iter().map(NzoId::as_str).collect();
        let ids = serde_json::Value::from(ids).to_string();
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(SERIES_OF_JOBS)?;
                let rows = statement.query_map([ids], |row| {
                    Ok((
                        nzo_id(row, 0)?,
                        (
                            SeriesId::new(row.get(1)?),
                            row.get(2)?,
                            EpisodeId::new(row.get(3)?),
                        ),
                    ))
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// The searches that wait to run, of the show `series` or of every show, by what each looks
    /// for: what a page shows as a busy button.
    pub async fn waiting_series_searches(
        &self,
        series: Option<SeriesId>,
    ) -> Result<HashMap<SeriesTarget, SearchId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id, series, season, episode FROM series_search \
                     WHERE (?1 IS NULL OR series = ?1) AND finished IS NULL",
                )?;
                let rows = statement.query_map([series.map(SeriesId::get)], |row| {
                    Ok((
                        search_target(SeriesId::new(row.get(1)?), row.get(2)?, row.get(3)?),
                        SearchId::new(row.get(0)?),
                    ))
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// The search `id` of the queue, waiting or finished. `None` once it is gone: pruned, or
    /// its show removed.
    pub async fn series_search_row(&self, id: SearchId) -> Result<Option<SearchRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(
                        "SELECT series, season, episode, finished, grabbed, note \
                         FROM series_search WHERE id = ?1",
                    )?
                    .query_row([id.get()], |row| {
                        let finished: Option<i64> = row.get(3)?;
                        Ok(SearchRow {
                            target: search_target(
                                SeriesId::new(row.get(0)?),
                                row.get(1)?,
                                row.get(2)?,
                            ),
                            result: match finished {
                                Some(_) => Some(SearchResult {
                                    grabbed: row.get::<_, Option<u32>>(4)?.unwrap_or_default(),
                                    note: row
                                        .get::<_, Option<String>>(5)?
                                        .and_then(|note| SearchNote::parse(&note)),
                                }),
                                None => None,
                            },
                        })
                    })
                    .optional()?)
            })
            .await
    }

    /// The watched shows with an episode that is wanted at `now`: aired, monitored, with a number, no
    /// file and no live grab. `limit` of them from `offset`, the one whose newest such episode aired
    /// last first, and how many shows and episodes there are.
    pub async fn wanted_shows(
        &self,
        now: Timestamp,
        limit: u32,
        offset: u32,
    ) -> Result<WantedShows, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let (shows_in_all, episodes) = tx
                    .prepare(WANTED_COUNT)?
                    .query_row([now.secs()], |row| Ok((row.get(0)?, row.get(1)?)))?;
                let shows = tx
                    .prepare(WANTED_SHOWS)?
                    .query_map(params![now.secs(), limit, offset], |row| {
                        row.get(0).map(SeriesId::new)
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(WantedShows {
                    shows,
                    shows_in_all,
                    episodes,
                })
            })
            .await
    }

    /// The episodes of every watched show that are monitored, have a number and air after `now`
    /// and by `until`: the soonest first.
    pub async fn upcoming_episodes(
        &self,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<Vec<AcrossRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(UPCOMING)?;
                let rows = statement
                    .query_map([now.secs(), until.secs()], across_row)?
                    .collect::<Result<_, _>>()?;
                Ok(rows)
            })
            .await
    }

    /// The shows last read from TVmaze at `by` or before, or never, or after `now`, by a clock that
    /// was ahead: the least recently read first.
    pub async fn series_read_by(
        &self,
        by: Timestamp,
        now: Timestamp,
    ) -> Result<Vec<SeriesId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id FROM series \
                     WHERE refreshed IS NULL OR refreshed <= ?1 OR refreshed > ?2 \
                     ORDER BY refreshed IS NOT NULL, refreshed, id",
                )?;
                let ids = statement
                    .query_map([by.secs(), now.secs()], |row| {
                        Ok(SeriesId::new(row.get(0)?))
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(ids)
            })
            .await
    }
}

/// What a row of `series_search` looks for: the whole show when both are NULL, a season, or an
/// episode.
fn search_target(series: SeriesId, season: Option<u16>, episode: Option<i64>) -> SeriesTarget {
    match (season, episode) {
        (_, Some(episode)) => SeriesTarget::Episode(series, EpisodeId::new(episode)),
        (Some(season), None) => SeriesTarget::Season(series, season),
        (None, None) => SeriesTarget::Show(series),
    }
}

fn series_by_id(conn: &Connection, id: SeriesId) -> Result<Option<SeriesRow>, StoreError> {
    Ok(conn
        .prepare(&format!(
            "SELECT {SERIES_COLUMNS} FROM series WHERE id = ?1"
        ))?
        .query_row([id.get()], series_row)
        .optional()?)
}

fn details(show: &Show) -> Result<String, StoreError> {
    serde_json::to_string(&show.details).map_err(|_| StoreError::Unrepresentable("series details"))
}

fn add(
    conn: &Connection,
    new: &NewSeries,
    root_id: Option<i64>,
    monitored: bool,
) -> Result<SeriesAdded, StoreError> {
    let show = &new.show;
    if let Some(id) = conn
        .prepare("SELECT id FROM series WHERE tvmaze = ?1")?
        .query_row([show.id], |row| row.get::<_, i64>(0))
        .optional()?
    {
        return Ok(SeriesAdded::Existing(SeriesId::new(id)));
    }
    let folder = free_folder(conn, &new.folder, show.id, root_id)?;
    if new
        .on_disk
        .as_ref()
        .is_some_and(|have| have.folder != folder)
    {
        return Ok(SeriesAdded::Elsewhere(folder));
    }
    let id: i64 = conn
        .prepare(
            "INSERT INTO series (tvmaze, tvdb, imdb, title, year, status, network, country, \
             folder, resolution, monitored, monitor_new, added, refreshed, numbering, upgrade, \
             by_season, details, root_id) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?18, ?11, ?12, ?12, ?13, ?14, ?15, ?16, ?17) \
             RETURNING id",
        )?
        .query_row(
            params![
                show.id,
                show.tvdb,
                show.imdb,
                show.name,
                show.premiered.map(|date| date.year()),
                show.status.as_deref().unwrap_or("Unknown"),
                show.network,
                show.country,
                folder,
                new.wish.resolution.to_string(),
                match &new.monitor {
                    Monitor::All | Monitor::Future => true,
                    Monitor::None => false,
                    Monitor::Seasons(asked) => asked.new_seasons,
                },
                new.now.secs(),
                show.numbering.to_string(),
                new.wish.upgrade,
                matches!(new.monitor, Monitor::Seasons(_)),
                details(show)?,
                root_id,
                monitored,
            ],
            |row| row.get(0),
        )?;
    let mut insert = conn.prepare(
        "INSERT INTO episode (series, tvmaze, season, number, title, aired, monitored, \
         file, file_size, file_quality, airdate, timed) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    for episode in &show.episodes {
        let monitored = match &new.monitor {
            Monitor::All => true,
            Monitor::Future => !has_aired(episode.aired.map(Timestamp::from_secs), new.now),
            Monitor::None => false,
            Monitor::Seasons(asked) => asked.seasons.contains(&episode.season),
        };
        let file = new
            .on_disk
            .as_ref()
            .zip(episode.number)
            .and_then(|(have, number)| have.files.get(&(episode.season, number)))
            .map(file_columns)
            .transpose()?;
        insert.execute(params![
            id,
            episode.id,
            episode.season,
            episode.number,
            episode.name,
            episode.aired,
            monitored,
            file.as_ref().map(|(path, _, _)| path),
            file.as_ref().map(|(_, size, _)| size),
            file.as_ref().map(|(_, _, quality)| quality),
            episode.airdate.map(|day| day.to_string()),
            episode.timed,
        ])?;
    }
    let id = SeriesId::new(id);
    if let Some(tvdb) = show.tvdb {
        seasons::take_tvdb(conn, id, tvdb)?;
    }
    if let Monitor::Seasons(asked) = &new.monitor {
        seasons::note(conn, id, asked.seasons.iter().copied())?;
    }
    titles::take(
        conn,
        id,
        &show.name,
        show.titles.as_deref().unwrap_or_default(),
    )?;
    if new.monitor.searches() {
        queue_whole_show_search(conn, id, new.now)?;
    }
    Ok(SeriesAdded::Created(id))
}

/// `wanted` when no show has it (in any case), else `wanted [<tvmaze>]`.
fn free_folder(
    conn: &Connection,
    wanted: &str,
    tvmaze: u32,
    root_id: Option<i64>,
) -> Result<String, StoreError> {
    let taken: bool = conn
        .prepare("SELECT EXISTS (SELECT 1 FROM series WHERE folder = ?1 COLLATE NOCASE AND root_id IS ?2)")?
        .query_row(params![wanted, root_id], |row| row.get(0))?;
    Ok(if taken {
        format!("{wanted} [{tvmaze}]")
    } else {
        wanted.to_owned()
    })
}

fn set_monitored(conn: &Connection, target: SeriesTarget, on: bool) -> Result<bool, StoreError> {
    let changed = match target {
        SeriesTarget::Show(id) => conn
            .prepare("UPDATE series SET monitored = ?2 WHERE id = ?1")?
            .execute(params![id.get(), on])?,
        SeriesTarget::Season(id, season) => conn
            .prepare("UPDATE episode SET monitored = ?3 WHERE series = ?1 AND season = ?2")?
            .execute(params![id.get(), season, on])?,
        SeriesTarget::Episode(series, id) => conn
            .prepare("UPDATE episode SET monitored = ?3 WHERE id = ?1 AND series = ?2")?
            .execute(params![id.get(), series.get(), on])?,
    };
    if let SeriesTarget::Season(id, season) = target {
        if !on {
            conn.prepare("DELETE FROM series_asked WHERE series = ?1 AND season = ?2")?
                .execute(params![id.get(), season])?;
        } else if changed > 0 {
            seasons::note(conn, id, [season].into_iter())?;
        }
    }
    Ok(changed > 0)
}

/// `columns` with `prefix` before each name.
fn prefixed(columns: &str, prefix: &str) -> String {
    columns
        .split(',')
        .map(|name| format!("{prefix}{}", name.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn series_row(row: &Row<'_>) -> rusqlite::Result<SeriesRow> {
    Ok(SeriesRow {
        id: SeriesId::new(row.get(0)?),
        tvmaze: row.get(1)?,
        tvdb: row.get(2)?,
        imdb: row.get(3)?,
        title: row.get(4)?,
        year: row.get(5)?,
        status: row.get(6)?,
        network: row.get(7)?,
        country: row.get(8)?,
        folder: row.get(9)?,
        resolution: parsed(row, 10)?,
        monitored: row.get(11)?,
        monitor_new: row.get(12)?,
        added: time(row, 13)?,
        refreshed: time_opt(row, 14)?,
        upgrade: row.get(15)?,
        numbering: match row.get::<_, Option<String>>(16)? {
            Some(text) => parse_at(16, &text)?,
            None => Scheme::default(),
        },
        by_season: row.get(17)?,
        tvdb_kept: row.get(18)?,
    })
}

fn episode_row(
    row: &Row<'_>,
    silent: &[Unanswered],
    filter: &ResolutionFilter,
) -> rusqlite::Result<EpisodeRow> {
    let id = EpisodeId::new(row.get(0)?);
    let series = SeriesId::new(row.get(1)?);
    let season = row.get(3)?;
    Ok(EpisodeRow {
        id,
        series,
        tvmaze: row.get(2)?,
        season,
        number: row.get(4)?,
        title: row.get(5)?,
        aired: time_opt(row, 6)?,
        monitored: row.get(7)?,
        file: file_at(row, 8)?,
        search: Asked::at(row, 11)?.last(series, season, id, silent),
        airdate: day(row, 13)?,
        timed: row.get(14)?,
        age: FileAge {
            score: super::library::held_score(row, 19, filter)?,
            revision: row.get(15)?,
            first: time_opt(row, 16)?,
            replace_asked: time_opt(row, 17)?,
            placed: row.get(18)?,
        },
    })
}

fn across_row(row: &Row<'_>) -> rusqlite::Result<AcrossRow> {
    Ok(AcrossRow {
        series: SeriesId::new(row.get(0)?),
        show: row.get(1)?,
        year: row.get(2)?,
        id: EpisodeId::new(row.get(3)?),
        season: row.get(4)?,
        number: row.get(5)?,
        title: row.get(6)?,
        aired: time_opt(row, 7)?,
        only_day: day(row, 8)?,
    })
}

fn special_row(row: &Row<'_>) -> rusqlite::Result<SpecialRow> {
    Ok(SpecialRow {
        id: EpisodeId::new(row.get(0)?),
        tvmaze: row.get(1)?,
        season: row.get(2)?,
        title: row.get(3)?,
        aired: time_opt(row, 4)?,
        airdate: day(row, 8)?,
        timed: row.get(9)?,
        file: file_at(row, 5)?,
    })
}

/// What the columns `file`, `file_size` and `file_quality` hold of a file.
fn file_columns(file: &EpisodeFile) -> Result<(&str, i64, String), StoreError> {
    let path = file
        .path
        .to_str()
        .ok_or(StoreError::Unrepresentable("a file path that is not UTF-8"))?;
    let size = i64::try_from(file.size)
        .map_err(|_| StoreError::Unrepresentable("a file size past i64::MAX"))?;
    Ok((path, size, file.quality.to_string()))
}

/// The file of the columns `file`, `file_size` and `file_quality` from `at`.
fn file_at(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<EpisodeFile>> {
    let Some(path) = row.get::<_, Option<String>>(at)? else {
        return Ok(None);
    };
    let size: i64 = row.get::<_, Option<i64>>(at + 1)?.unwrap_or_default();
    Ok(Some(EpisodeFile {
        path: PathBuf::from(path),
        size: u64::try_from(size).map_err(|e| column_error(at + 1, Type::Integer, e))?,
        quality: match row.get::<_, Option<String>>(at + 2)? {
            Some(text) => parse_at::<Quality>(at + 2, &text)?,
            None => Quality::default(),
        },
    }))
}

fn day(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<AirDate>> {
    let text: Option<String> = row.get(index)?;
    Ok(text.as_deref().and_then(AirDate::parse_iso))
}

fn time(row: &Row<'_>, index: usize) -> rusqlite::Result<Timestamp> {
    row.get(index).map(Timestamp::from_secs)
}

fn time_opt(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Timestamp>> {
    Ok(row.get::<_, Option<i64>>(index)?.map(Timestamp::from_secs))
}

fn nzo_id(row: &Row<'_>, index: usize) -> rusqlite::Result<NzoId> {
    let text: String = row.get(index)?;
    NzoId::parse(&text).ok_or_else(|| {
        column_error(
            index,
            Type::Text,
            std::io::Error::other(format!("{text:?} is not a job id")),
        )
    })
}

/// The column `index`, text a type reads.
pub(super) fn parsed<T: FromStr>(row: &Row<'_>, index: usize) -> rusqlite::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let text: String = row.get(index)?;
    parse_at(index, &text)
}

fn parse_at<T: FromStr>(index: usize, text: &str) -> rusqlite::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    text.parse().map_err(|e| column_error(index, Type::Text, e))
}

fn column_error(
    index: usize,
    kind: Type,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, kind, Box::new(error))
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{SERIES_OF_JOBS, UPCOMING, WANTED_COUNT, WANTED_SHOWS};
    use crate::store::testing::TempDir;

    fn store() -> (Connection, TempDir) {
        let dir = TempDir::new("series-plans");
        let mut conn = Connection::open_in_memory().unwrap();
        crate::store::migrate::migrate(
            &mut conn,
            crate::store::migrate::MIGRATIONS,
            &dir.path().join("backups"),
        )
        .unwrap();
        (conn, dir)
    }

    fn plan(conn: &Connection, sql: &str, values: impl rusqlite::Params) -> Vec<String> {
        conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(values, |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// Wanted and Upcoming walk the index that holds what they list, and no table.
    #[test]
    fn the_reads_across_shows_walk_the_episodes_they_list_by_air_date() {
        let (conn, _dir) = store();
        for (sql, values, index) in [
            (WANTED_SHOWS, 3, "episode_missing (aired<?)"),
            (WANTED_COUNT, 1, "episode_missing (aired<?)"),
            (UPCOMING, 2, "episode_airs (aired>? AND aired<?)"),
        ] {
            let values: Vec<i64> = (1..=values).collect();
            let steps = plan(&conn, sql, rusqlite::params_from_iter(values));
            assert!(
                steps
                    .iter()
                    .any(|step| step == &format!("SEARCH e USING INDEX {index}")),
                "{steps:?}"
            );
            assert!(
                steps.iter().all(|step| !step.starts_with("SCAN")),
                "{steps:?}"
            );
        }
    }

    /// A page that lists jobs asks for the show of each: no grab of another job is read.
    #[test]
    fn the_show_of_a_job_is_found_by_the_jobs_id() {
        let (conn, _dir) = store();
        let steps = plan(&conn, SERIES_OF_JOBS, ["[]"]);
        assert!(
            steps
                .iter()
                .all(|step| !step.starts_with("SCAN") || step.starts_with("SCAN job ")),
            "{steps:?}"
        );
    }
}
