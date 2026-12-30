//! What arrived, what comes and how much is wanted, across the shows and the movies: the reads of
//! Home and of the calendar feed (`docs/features/plan.md`). It writes nothing.
//!
//! Each statement walks an index that holds only what it lists, but for the movies that are not here
//! yet, which are read whole: there are tens of them.

use std::cmp::Reverse;

use fusenet_tv::{AirDate, Quality};
use rusqlite::{Connection, Row, params};

use super::{Store, StoreError};
use crate::domain::{EpisodeId, MovieId, ReleaseDates, SeriesId, Timestamp, is_day_ahead};

/// The days around an instant that an episode with no time of day may be listed under: TVmaze gives
/// it a moment on its day, or near it.
const DAY: i64 = 86_400;

/// An episode of a show, wherever it is listed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Episode {
    /// The show.
    pub series: SeriesId,
    /// Its title.
    pub show: String,
    /// The episode's number, which the pages' links carry.
    pub id: EpisodeId,
    /// The season.
    pub season: u16,
    /// The number in the season.
    pub number: u16,
    /// The title.
    pub title: String,
}

/// An episode that came to the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivedRow {
    /// The episode.
    pub episode: Episode,
    /// When its first file came: a better one that took its place later is no arrival.
    pub at: Timestamp,
}

/// A movie that came to the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivedMovie {
    /// The movie.
    pub id: MovieId,
    /// Its title.
    pub title: String,
    /// Its year.
    pub year: Option<u16>,
    /// What its file is.
    pub quality: Option<Quality>,
    /// When its first file came.
    pub at: Timestamp,
}

/// When an episode airs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Airs {
    /// At this moment.
    At(Timestamp),
    /// On this day where it airs, at no time that is known.
    On(AirDate),
}

/// An episode that is still to air.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComingRow {
    /// The episode.
    pub episode: Episode,
    /// When.
    pub airs: Airs,
}

/// A movie with its days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieDays {
    /// The movie.
    pub id: MovieId,
    /// Its title.
    pub title: String,
    /// Its year.
    pub year: Option<u16>,
    /// The days it comes out.
    pub dates: ReleaseDates,
}

/// What Home lists of the shows and the movies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Week {
    /// The episodes that arrived, the newest first.
    pub arrived: Vec<ArrivedRow>,
    /// The movies that arrived, the newest first.
    pub arrived_movies: Vec<ArrivedMovie>,
    /// The episodes that air next, the soonest first.
    pub coming: Vec<ComingRow>,
    /// The movies that are looked for and have no file, with a day to come in the window.
    pub coming_movies: Vec<MovieDays>,
    /// How many movies are wanted. The episodes are [`Store::wanted_shows`]' to count.
    pub wanted_movies: u32,
}

/// An episode in the calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEpisode {
    /// TVmaze's id of it.
    pub tvmaze: u32,
    /// The episode.
    pub episode: Episode,
    /// When it airs or aired.
    pub airs: Airs,
    /// When its show was last read from TVmaze.
    pub read: Timestamp,
}

/// A movie in the calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarMovie {
    /// TMDB's id of it.
    pub tmdb: u32,
    /// The movie, with its days.
    pub movie: MovieDays,
    /// When it was last read from TMDB.
    pub read: Timestamp,
}

/// The monitored episodes of watched shows by air date, and the columns [`episode`] and [`airs`]
/// read: `INDEXED BY` makes the index the walk, or the statement an error.
macro_rules! airing {
    ($columns:literal) => {
        concat!(
            "SELECT e.series, s.title, e.id, e.season, e.number, e.title, e.aired, e.airdate, \
             e.timed",
            $columns,
            " FROM episode e INDEXED BY episode_airs CROSS JOIN series s ON s.id = e.series \
             WHERE e.monitored = 1 AND e.number IS NOT NULL AND e.aired > ?1 - 64800 AND e.aired <= ?2 \
             AND (e.aired > ?1 OR (e.timed = 0 AND e.file IS NULL)) \
             AND s.monitored = 1 ORDER BY e.aired, e.id"
        )
    };
}

/// `file_at` is when the file that is here came, which is never before the first one did: the index
/// finds every arrival, and the ones that are only a better file are left out.
const ARRIVED: &str = "SELECT e.series, s.title, e.id, e.season, e.number, e.title, coalesce(e.file_first, e.file_at) \
     FROM episode e INDEXED BY episode_arrived CROSS JOIN series s ON s.id = e.series \
     WHERE e.file_at >= ?1 AND e.file IS NOT NULL AND e.number IS NOT NULL \
       AND coalesce(e.file_first, e.file_at) >= ?1 \
     ORDER BY e.file_at DESC, e.id";

const ARRIVED_MOVIES: &str = "SELECT id, title, year, file_quality, coalesce(file_first, file_at) \
     FROM movie INDEXED BY movie_arrived \
     WHERE file_at >= ?1 AND file IS NOT NULL AND coalesce(file_first, file_at) >= ?1 \
     ORDER BY file_at DESC, id";

const COMING: &str = airing!("");

/// At most so many, the soonest: a year of a thousand shows, and a bound to what TVmaze can make of
/// the feed.
const CALENDAR: &str = concat!(
    airing!(", e.tvmaze, coalesce(s.refreshed, s.added)"),
    " LIMIT 20000"
);

/// The movies that are looked for and are not here, each with whether a live grab is of it.
const MOVIES_AWAITED: &str = "SELECT id, title, year, cinemas, digital, physical, availability, \
       EXISTS (SELECT 1 FROM movie_grab g WHERE g.movie = movie.id AND g.settled IS NULL) \
     FROM movie INDEXED BY movie_missing WHERE monitored = 1 AND file IS NULL ORDER BY id";

const CALENDAR_MOVIES: &str = "SELECT id, title, year, cinemas, digital, physical, availability, tmdb, \
       coalesce(refreshed, added) FROM movie WHERE monitored = 1 ORDER BY id";

fn time(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<Timestamp>> {
    Ok(row.get::<_, Option<i64>>(at)?.map(Timestamp::from_secs))
}

fn episode(row: &Row<'_>) -> rusqlite::Result<Episode> {
    Ok(Episode {
        series: SeriesId::new(row.get(0)?),
        show: row.get(1)?,
        id: EpisodeId::new(row.get(2)?),
        season: row.get(3)?,
        number: row.get(4)?,
        title: row.get(5)?,
    })
}

/// When the episode of the row airs. One with no time of day has a day, and one whose show was not
/// read since fusenet keeps the day has the moment TVmaze gave.
fn airs(row: &Row<'_>) -> rusqlite::Result<Airs> {
    let day = row
        .get::<_, Option<String>>(7)?
        .as_deref()
        .and_then(AirDate::parse_iso);
    Ok(match day {
        Some(day) if !row.get::<_, bool>(8)? => Airs::On(day),
        _ => Airs::At(Timestamp::from_secs(row.get(6)?)),
    })
}

fn movie(row: &Row<'_>) -> rusqlite::Result<MovieDays> {
    Ok(MovieDays {
        id: MovieId::new(row.get(0)?),
        title: row.get(1)?,
        year: row.get(2)?,
        dates: ReleaseDates {
            availability: super::movies::availability(row, 6)?,
            cinemas: time(row, 3)?,
            digital: time(row, 4)?,
            physical: time(row, 5)?,
        },
    })
}

fn all<T>(
    conn: &Connection,
    sql: &str,
    values: impl rusqlite::Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, StoreError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map(values, read)?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

fn week(
    conn: &Connection,
    now: Timestamp,
    since: Timestamp,
    until: Timestamp,
) -> Result<Week, StoreError> {
    let mut arrived = all(conn, ARRIVED, [since.secs()], |row| {
        Ok(ArrivedRow {
            episode: episode(row)?,
            at: Timestamp::from_secs(row.get(6)?),
        })
    })?;
    // The index has them by their last file, and the first is what counts.
    arrived.sort_by_key(|row| Reverse(row.at));
    let mut arrived_movies = all(conn, ARRIVED_MOVIES, [since.secs()], |row| {
        Ok(ArrivedMovie {
            id: MovieId::new(row.get(0)?),
            title: row.get(1)?,
            year: row.get(2)?,
            quality: row
                .get::<_, Option<String>>(3)?
                .and_then(|text| text.parse().ok()),
            at: Timestamp::from_secs(row.get(4)?),
        })
    })?;
    arrived_movies.sort_by_key(|movie| Reverse(movie.at));
    Ok(Week {
        arrived,
        arrived_movies,
        ..upcoming_week(conn, now, until)?
    })
}

fn upcoming_week(conn: &Connection, now: Timestamp, until: Timestamp) -> Result<Week, StoreError> {
    let coming = all(conn, COMING, [now.secs(), until.secs()], |row| {
        Ok(ComingRow {
            episode: episode(row)?,
            airs: airs(row)?,
        })
    })?;
    let awaited = all(conn, MOVIES_AWAITED, [], |row| {
        Ok((movie(row)?, row.get::<_, bool>(7)?))
    })?;
    let mut coming_movies = Vec::new();
    let mut wanted_movies = 0;
    for (movie, grabbed) in awaited {
        let out = movie.dates.sought_from().is_some_and(|from| from <= now);
        if out && !grabbed {
            wanted_movies += 1;
        }
        let ahead =
            |day: Option<Timestamp>| day.is_some_and(|day| is_day_ahead(day, now) && day <= until);
        if ahead(movie.dates.cinemas) || ahead(movie.dates.home()) {
            coming_movies.push(movie);
        }
    }
    Ok(Week {
        coming,
        coming_movies,
        wanted_movies,
        ..Week::default()
    })
}

impl Store {
    /// The forward part of Home's week, without reading library arrivals.
    pub(crate) async fn upcoming_week(
        &self,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<Week, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                upcoming_week(&tx, now, until)
            })
            .await
    }

    /// What Home lists: what arrived from `since` on, what comes after `now` and by `until`, and
    /// the movies wanted at `now`. One read, of one state of the store.
    pub async fn week(
        &self,
        now: Timestamp,
        since: Timestamp,
        until: Timestamp,
    ) -> Result<Week, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                week(&tx, now, since, until)
            })
            .await
    }

    /// The monitored episodes of watched shows that air on the days from `from` to `to`, both
    /// whole, and the monitored movies.
    pub async fn calendar(
        &self,
        from: AirDate,
        to: AirDate,
    ) -> Result<(Vec<CalendarEpisode>, Vec<CalendarMovie>), StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                // A day wider on both sides, for the episodes that have a day and a made-up moment.
                let window = params![from.unix() - DAY - 1, to.unix() + 2 * DAY];
                let episodes = all(&tx, CALENDAR, window, |row| {
                    Ok(CalendarEpisode {
                        tvmaze: row.get(9)?,
                        episode: episode(row)?,
                        airs: airs(row)?,
                        read: Timestamp::from_secs(row.get(10)?),
                    })
                })?;
                let within = |entry: &CalendarEpisode| {
                    let day = match entry.airs {
                        Airs::On(day) => Some(day),
                        Airs::At(at) => AirDate::of_unix(at.secs()),
                    };
                    day.is_some_and(|day| (from..=to).contains(&day))
                };
                let movies = all(&tx, CALENDAR_MOVIES, [], |row| {
                    Ok(CalendarMovie {
                        tmdb: row.get(7)?,
                        movie: movie(row)?,
                        read: Timestamp::from_secs(row.get(8)?),
                    })
                })?;
                Ok((episodes.into_iter().filter(within).collect(), movies))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{LIBRARY_NOW, TempDir, steps_of, with_library};

    /// Home is read again whenever a job changes while it is open.
    #[test]
    fn a_week_with_nothing_in_it_costs_the_same_in_a_large_library() {
        let now = LIBRARY_NOW;
        let steps = [20, 200].map(|shows| {
            let (mut conn, _dir) = with_library(shows);
            steps_of(&mut conn, |conn| {
                let at = Timestamp::from_secs;
                let found = week(conn, at(now), at(now - 7 * DAY), at(now + 7 * DAY)).unwrap();
                assert_eq!((found.arrived.len(), found.wanted_movies), (0, 0));
            })
        });
        assert_eq!(steps[0], steps[1]);
    }

    /// Each statement of Home that can meet a large table walks the index of what it lists.
    #[test]
    fn the_reads_of_home_and_the_calendar_walk_an_index() {
        let dir = TempDir::new("arrivals-plans");
        let mut conn = Connection::open_in_memory().unwrap();
        crate::store::migrate::migrate(
            &mut conn,
            crate::store::migrate::MIGRATIONS,
            &dir.path().join("backups"),
        )
        .unwrap();
        for (sql, values, walk) in [
            (
                ARRIVED,
                1,
                "SEARCH e USING INDEX episode_arrived (file_at>?)",
            ),
            (
                ARRIVED_MOVIES,
                1,
                "SEARCH movie USING INDEX movie_arrived (file_at>?)",
            ),
            (
                COMING,
                2,
                "SEARCH e USING INDEX episode_airs (aired>? AND aired<?)",
            ),
            (
                CALENDAR,
                2,
                "SEARCH e USING INDEX episode_airs (aired>? AND aired<?)",
            ),
        ] {
            let steps: Vec<String> = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(rusqlite::params_from_iter(1..=values), |row| row.get(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(steps.iter().any(|step| step == walk), "{steps:?}");
            assert!(
                steps.iter().all(|step| !step.starts_with("SCAN")),
                "{steps:?}"
            );
        }
    }
}
