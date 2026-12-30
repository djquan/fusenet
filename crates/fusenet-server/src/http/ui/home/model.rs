//! What Home says, worked out from the queue and the store: five parts, each a heading with its
//! count and its rows. Everything here is pure.
//!
//! ```text
//!   QueueState ──► active, slots ──► Download ─┐
//!   attention::notices ────────────► Notice ───┤
//!   Week ──► arrived, coming ──────► Row ──────┼─► Part { heading, count, body } ─► digest
//!   the wanted counts ─────────────► Link ─────┘
//! ```

use std::cmp::Reverse;
use std::hash::{DefaultHasher, Hash, Hasher};

use fusenet_tv::AirDate;

use crate::domain::{JobRow, NzoId, Outcome, Phase, Timestamp, is_day_ahead};
use crate::http::date::iso8601;
use crate::http::sab::slot::Status;
use crate::http::ui::attention::Notices;
use crate::http::ui::queue::model::{self as queue, QueueState};
use crate::store::{Airs, Episode, MovieDays, Week};

/// The most downloads that are listed.
pub const DOWNLOADS: usize = 5;
/// How many it lists at most when some of them only wait.
const WAITING: usize = 3;
/// The most rows of what arrived, and of what comes: a phone shows the top of both at once.
const ARRIVED: usize = 4;
const COMING: usize = 6;

/// The episodes of a season that arrive within this many seconds of each other are one row.
const TOGETHER_SECS: i64 = 12 * 3600;

/// A job, as Home shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub id: NzoId,
    pub name: String,
    /// What it does, and the colour of the word.
    pub status: &'static str,
    pub look: &'static str,
    /// Where it is listed, below the site's own base.
    pub path: String,
    /// What moves each second. `None` for a job that ended.
    pub live: Option<Live>,
}

/// The numbers of a job, which the stream writes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub bar: Option<u16>,
    pub percent: String,
    pub speed: String,
    pub missing: String,
    pub left: String,
}

impl Download {
    pub fn of(row: &queue::Row) -> Self {
        Self {
            id: row.id.clone(),
            name: row.fixed.name.clone(),
            status: row.status_label(),
            look: row.look(),
            path: format!("/queue#job-{}", row.id),
            live: Some(Live {
                bar: row.bar(),
                percent: row.percent(),
                speed: row.speed_text(),
                missing: row.missing_text(),
                left: row.eta_text(),
            }),
        }
    }

    /// A job that ended while the page was open. `None` for one that is in no list.
    pub fn ended(row: &JobRow) -> Option<Self> {
        let Phase::Finished(outcome) = &row.phase else {
            return None;
        };
        let (status, look) = match outcome {
            Outcome::Completed { .. } => (Status::Completed.as_str(), "done"),
            Outcome::Failed { .. } => (Status::Failed.as_str(), "bad"),
        };
        Some(Self {
            id: row.nzo_id.clone(),
            name: row.name.clone(),
            status,
            look,
            path: crate::http::ui::history::job_link(&row.nzo_id),
            live: None,
        })
    }
}

/// The jobs that are worked on now, in the order of the queue, and after them the next ones, up to
/// [`WAITING`] in all: they say what comes, or why nothing moves.
pub fn active(state: &QueueState) -> Vec<&queue::Row> {
    let works = |row: &&queue::Row| {
        row.is_post() || matches!(row.fixed.status, Status::Downloading | Status::Fetching)
    };
    let (mut rows, waiting): (Vec<_>, Vec<_>) = state.rows.iter().partition(works);
    rows.truncate(DOWNLOADS);
    rows.extend(waiting.into_iter().take(WAITING.saturating_sub(rows.len())));
    rows
}

/// The jobs of a page that shows `shown`, while `now` are the ones to show. A row keeps its place
/// for as long as the page is open, so that nothing under it moves: a job that is not to be shown
/// any more gives its row to one that is new, or, while none is, keeps it.
pub fn slots(shown: &[NzoId], now: &[NzoId]) -> Vec<NzoId> {
    let mut new = now.iter().filter(|id| !shown.contains(id));
    let mut slots: Vec<NzoId> = shown
        .iter()
        .take(DOWNLOADS)
        .map(|id| {
            if now.contains(id) {
                id
            } else {
                new.next().unwrap_or(id)
            }
        })
        .cloned()
        .collect();
    slots.extend(new.cloned());
    slots
}

/// When something was, or is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct When(Airs);

impl When {
    /// Seconds since 1970, which the page's script writes in the visitor's own time. `None` for a
    /// day, which is the same day everywhere.
    pub fn secs(self) -> Option<i64> {
        match self.0 {
            Airs::At(at) => Some(at.secs()),
            Airs::On(_) => None,
        }
    }

    /// `<time datetime>`.
    pub fn iso(self) -> String {
        match self.0 {
            Airs::At(at) => iso8601(at.secs()),
            Airs::On(day) => iso_day(day),
        }
    }

    /// The words for a browser that runs no script: the day, in UTC.
    pub fn text(self) -> String {
        self.iso().chars().take(10).collect()
    }

    /// Where it stands in the order of time.
    fn order(self) -> i64 {
        match self.0 {
            Airs::At(at) => at.secs(),
            Airs::On(day) => day.unix(),
        }
    }
}

fn iso_day(day: AirDate) -> String {
    format!("{:04}-{:02}-{:02}", day.year(), day.month(), day.day())
}

/// Something that arrived or comes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Row {
    /// Its id on the page, which holds its place when rows come in over it.
    pub id: String,
    pub name: String,
    /// Where it is, below the site's own base.
    pub path: String,
    /// `S02E04`, or what a movie does.
    pub what: String,
    /// The title of an episode, how many there are of several, or what a movie's file is.
    pub note: String,
    pub when: When,
}

/// The episodes of a list as rows. The ones of a season that follow each other and belong
/// `together` are one row, so a season that came whole does not fill the page.
fn episode_rows<'a>(
    list: &str,
    episodes: impl Iterator<Item = (&'a Episode, Airs)>,
    together: impl Fn(Airs, Airs) -> bool,
) -> Vec<Row> {
    let mut groups: Vec<(Airs, Vec<&Episode>)> = Vec::new();
    for (episode, at) in episodes {
        match groups.last_mut() {
            Some((first, group))
                if group[0].series == episode.series
                    && group[0].season == episode.season
                    && together(*first, at) =>
            {
                group.push(episode);
            }
            _ => groups.push((at, vec![episode])),
        }
    }
    groups
        .into_iter()
        .map(|(at, mut group)| {
            group.sort_by_key(|episode| episode.number);
            let first = group[0];
            Row {
                id: format!("{list}-e{}", first.id),
                name: first.show.clone(),
                path: format!("/series/{}#episode-{}", first.series, first.id),
                what: code(&group),
                note: match group.len() {
                    1 => first.title.clone(),
                    n => format!("{n} episodes"),
                },
                when: When(at),
            }
        })
        .collect()
}

/// `S02E04`, `S02E01-E08` for all from one to another, or `S02` for some of a season.
fn code(group: &[&Episode]) -> String {
    let (first, last) = (group[0], group[group.len() - 1]);
    if group.len() == 1 {
        format!("S{:02}E{:02}", first.season, first.number)
    } else if usize::from(last.number - first.number) + 1 == group.len() {
        format!(
            "S{:02}E{:02}-E{:02}",
            first.season, first.number, last.number
        )
    } else {
        format!("S{:02}", first.season)
    }
}

/// `Dune (2021)`.
fn movie_name(title: &str, year: Option<u16>) -> String {
    match year {
        Some(year) => format!("{title} ({year})"),
        None => title.to_owned(),
    }
}

fn arrived(week: &Week) -> Vec<Row> {
    let near = |first: Airs, at: Airs| match (first, at) {
        (Airs::At(first), Airs::At(at)) => first.secs() - at.secs() <= TOGETHER_SECS,
        _ => false,
    };
    let episodes = week
        .arrived
        .iter()
        .map(|row| (&row.episode, Airs::At(row.at)));
    let mut rows = episode_rows("arrived", episodes, near);
    rows.extend(week.arrived_movies.iter().map(|movie| {
        Row {
            id: format!("arrived-m{}", movie.id),
            name: movie_name(&movie.title, movie.year),
            path: format!("/movies/{}", movie.id),
            what: "Movie".to_owned(),
            note: movie
                .quality
                .map(|quality| quality.to_string())
                .unwrap_or_default(),
            when: When(Airs::At(movie.at)),
        }
    }));
    rows.sort_by_key(|row| Reverse(row.when.order()));
    rows
}

/// The days of a movie that are after `now` and by `until`.
fn days(movie: &MovieDays, now: Timestamp, until: Timestamp) -> impl Iterator<Item = Row> {
    [
        ("cinemas", "In cinemas", movie.dates.cinemas),
        ("home", "At home", movie.dates.home()),
    ]
    .into_iter()
    .filter_map(move |(key, what, day)| {
        let day = day.filter(|day| is_day_ahead(*day, now) && *day <= until)?;
        Some(Row {
            id: format!("coming-m{}-{key}", movie.id),
            name: movie_name(&movie.title, movie.year),
            path: format!("/movies/{}", movie.id),
            what: what.to_owned(),
            note: String::new(),
            when: When(Airs::On(AirDate::of_unix(day.secs())?)),
        })
    })
}

pub(super) fn coming(week: &Week, now: Timestamp, until: Timestamp) -> (usize, Vec<Row>) {
    let episodes = week.coming.iter().map(|row| (&row.episode, row.airs));
    let mut rows = episode_rows("coming", episodes, |first, at| first == at);
    let movies: Vec<Row> = week
        .coming_movies
        .iter()
        .flat_map(|movie| days(movie, now, until))
        .collect();
    let count = week.coming.len() + movies.len();
    rows.extend(movies);
    rows.sort_by_key(|row| row.when.order());
    (count, rows)
}

/// A link of a part that has no rows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Link {
    pub path: &'static str,
    pub text: String,
}

/// What a part lists.
#[derive(Debug, Clone)]
pub enum Body {
    Downloads(Vec<Download>),
    Notices(Notices),
    Rows(Vec<Row>),
    Links(Vec<Link>),
}

/// A part of the page.
#[derive(Debug, Clone)]
pub struct Part {
    /// Its id on the page.
    pub id: &'static str,
    pub heading: &'static str,
    /// Where all of it is, below the site's own base.
    pub path: &'static str,
    pub count: usize,
    pub body: Body,
}

impl Part {
    /// A number that is the same for two parts that show the same, but for the numbers of a job
    /// that move each second.
    pub fn digest(&self) -> u32 {
        let mut hasher = DefaultHasher::new();
        self.count.hash(&mut hasher);
        match &self.body {
            Body::Downloads(rows) => {
                for row in rows {
                    (row.id.as_str(), &row.name, row.status, row.look).hash(&mut hasher);
                }
            }
            Body::Notices(notices) => {
                notices.failures.hash(&mut hasher);
                for notice in &notices.rows {
                    (&notice.text, &notice.link).hash(&mut hasher);
                }
            }
            Body::Rows(rows) => rows.hash(&mut hasher),
            Body::Links(links) => links.hash(&mut hasher),
        }
        let [a, b, c, d, ..] = hasher.finish().to_be_bytes();
        u32::from_be_bytes([a, b, c, d])
    }
}

/// What Home is made of.
pub struct Inputs {
    /// How many jobs the queue has.
    pub jobs: usize,
    pub downloads: Vec<Download>,
    pub notices: Notices,
    pub week: Week,
    /// How many episodes are wanted.
    pub wanted: u32,
    /// The time the week was read for, and its end.
    pub now: Timestamp,
    pub until: Timestamp,
}

/// How many parts there are.
pub const PARTS: usize = 5;

/// `1 episode`, `14 episodes`.
fn counted(n: u32, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {one}{s}")
}

/// The parts, in the order of the page.
pub fn parts(inputs: Inputs) -> [Part; PARTS] {
    let Inputs {
        jobs,
        downloads,
        notices,
        week,
        wanted,
        now,
        until,
    } = inputs;
    let mut here = arrived(&week);
    here.truncate(ARRIVED);
    let (ahead, mut next) = coming(&week, now, until);
    next.truncate(COMING);
    let links = [
        ("/series/wanted", wanted, "episode"),
        ("/movies/wanted", week.wanted_movies, "movie"),
    ]
    .into_iter()
    .filter(|(_, n, _)| *n > 0)
    .map(|(path, n, one)| Link {
        path,
        text: counted(n, one),
    })
    .collect();
    [
        Part {
            id: "home-downloads",
            heading: "Downloads",
            path: "/queue",
            count: jobs,
            body: Body::Downloads(downloads),
        },
        Part {
            id: "home-attention",
            heading: "Needs attention",
            path: "/system/status",
            count: notices.len(),
            body: Body::Notices(notices),
        },
        Part {
            id: "home-arrived",
            heading: "Arrived",
            path: "/history",
            count: week.arrived.len() + week.arrived_movies.len(),
            body: Body::Rows(here),
        },
        Part {
            id: "home-coming",
            heading: "Coming",
            path: "/more/upcoming",
            count: ahead,
            body: Body::Rows(next),
        },
        Part {
            id: "home-wanted",
            heading: "Wanted",
            path: "/series/wanted",
            count: usize::try_from(wanted.saturating_add(week.wanted_movies)).unwrap_or(usize::MAX),
            body: Body::Links(links),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{EpisodeId, MovieId, ReleaseDates, SeriesId, shapes};
    use crate::store::{ArrivedMovie, ArrivedRow, ComingRow};

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_705_276_800;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_secs(secs)
    }

    fn episode(show: i64, season: u16, number: u16) -> Episode {
        Episode {
            series: SeriesId::new(show),
            show: format!("Show {show}"),
            id: EpisodeId::new(show * 1_000 + i64::from(season) * 100 + i64::from(number)),
            season,
            number,
            title: format!("Title {number}"),
        }
    }

    fn came(show: i64, season: u16, number: u16, ago: i64) -> ArrivedRow {
        ArrivedRow {
            episode: episode(show, season, number),
            at: at(NOW - ago),
        }
    }

    fn said(rows: &[Row]) -> Vec<(&str, &str, &str)> {
        rows.iter()
            .map(|row| (row.name.as_str(), row.what.as_str(), row.note.as_str()))
            .collect()
    }

    #[test]
    fn a_season_that_came_at_once_is_one_row_and_a_weekly_show_is_one_a_week() {
        let week = Week {
            arrived: vec![
                came(1, 1, 3, 60),
                came(1, 1, 1, 60),
                came(1, 1, 2, 3_600),
                came(2, 4, 7, 7_200),
                came(2, 4, 5, 7_200),
                came(1, 1, 4, 10_000),
                came(3, 1, 2, 20_000),
                came(3, 1, 1, 20_000 + 6 * DAY),
            ],
            ..Week::default()
        };
        assert_eq!(
            said(&arrived(&week)),
            [
                ("Show 1", "S01E01-E03", "3 episodes"),
                ("Show 2", "S04", "2 episodes"),
                ("Show 1", "S01E04", "Title 4"),
                ("Show 3", "S01E02", "Title 2"),
                ("Show 3", "S01E01", "Title 1"),
            ]
        );
    }

    #[test]
    fn movies_stand_among_the_episodes_by_time_and_a_day_of_theirs_is_a_row() {
        let on = |days: i64| Some(at(NOW + days * DAY));
        let week = Week {
            arrived: vec![came(1, 1, 1, 3_600)],
            arrived_movies: vec![ArrivedMovie {
                id: MovieId::new(5),
                title: "Dune".to_owned(),
                year: Some(2021),
                quality: "2160p BluRay".parse().ok(),
                at: at(NOW - 60),
            }],
            coming: vec![
                ComingRow {
                    episode: episode(1, 1, 2),
                    airs: Airs::At(at(NOW + 3_600)),
                },
                ComingRow {
                    episode: episode(2, 1, 1),
                    airs: Airs::On(AirDate::of_unix(NOW + 5 * DAY).unwrap()),
                },
                ComingRow {
                    episode: episode(2, 1, 2),
                    airs: Airs::On(AirDate::of_unix(NOW + 5 * DAY).unwrap()),
                },
            ],
            coming_movies: vec![MovieDays {
                id: MovieId::new(6),
                title: "Harbor".to_owned(),
                year: None,
                dates: ReleaseDates {
                    availability: Default::default(),
                    cinemas: on(-60),
                    digital: on(2),
                    physical: on(6),
                },
            }],
            ..Week::default()
        };
        let here = arrived(&week);
        assert_eq!(here[0].name, "Dune (2021)");
        assert_eq!(
            (here[0].what.as_str(), here[0].path.as_str()),
            ("Movie", "/movies/5")
        );
        assert_eq!(here[1].path, "/series/1#episode-1101");
        let (count, next) = coming(&week, at(NOW), at(NOW + 7 * DAY));
        assert_eq!(
            count, 4,
            "each episode counts, and the first day at home of the movie"
        );
        assert_eq!(
            said(&next),
            [
                ("Show 1", "S01E02", "Title 2"),
                ("Harbor", "At home", ""),
                ("Show 2", "S01E01-E02", "2 episodes"),
            ]
        );
        assert_eq!(
            next[1].when.secs(),
            None,
            "a day is the same day everywhere"
        );
        assert_eq!(next[1].when.iso(), "2024-01-17");
    }

    #[test]
    fn a_job_keeps_its_row_until_another_takes_it() {
        let ids =
            |numbers: &[u32]| -> Vec<NzoId> { numbers.iter().map(|n| shapes::nzo(*n)).collect() };
        for (shown, now, slots_are) in [
            (&[][..], &[1, 2][..], &[1, 2][..]),
            (&[1, 2], &[2, 1], &[1, 2]),
            (&[1, 2, 3], &[1, 3], &[1, 2, 3]),
            (&[1, 2, 3], &[4, 1, 3], &[1, 4, 3]),
            (&[1], &[2, 3], &[2, 3]),
            (&[1, 2], &[], &[1, 2]),
            (&[1, 2, 3, 4, 5, 6, 7], &[8], &[8, 2, 3, 4, 5]),
        ] {
            assert_eq!(
                slots(&ids(shown), &ids(now)),
                ids(slots_are),
                "{shown:?} {now:?}"
            );
        }
    }

    #[test]
    fn a_part_with_nothing_in_it_is_its_heading_and_a_zero() {
        let parts = parts(Inputs {
            jobs: 0,
            downloads: Vec::new(),
            notices: Notices::default(),
            week: Week::default(),
            wanted: 0,
            now: at(NOW),
            until: at(NOW + 7 * DAY),
        });
        for part in &parts {
            assert_eq!(part.count, 0, "{}", part.heading);
            let empty = match &part.body {
                Body::Downloads(rows) => rows.is_empty(),
                Body::Notices(rows) => rows.is_empty(),
                Body::Rows(rows) => rows.is_empty(),
                Body::Links(links) => links.is_empty(),
            };
            assert!(empty, "{}", part.heading);
        }
    }

    #[test]
    fn the_wanted_are_counted_together_and_linked_apart() {
        let wanted = |episodes, movies| {
            let [.., wanted] = parts(Inputs {
                jobs: 0,
                downloads: Vec::new(),
                notices: Notices::default(),
                week: Week {
                    wanted_movies: movies,
                    ..Week::default()
                },
                wanted: episodes,
                now: at(NOW),
                until: at(NOW),
            });
            let Body::Links(links) = wanted.body else {
                panic!("the wanted part has links");
            };
            let texts: Vec<String> = links.into_iter().map(|link| link.text).collect();
            (wanted.count, texts)
        };
        assert_eq!(
            wanted(14, 3),
            (17, vec!["14 episodes".into(), "3 movies".into()])
        );
        assert_eq!(wanted(0, 1), (1, vec!["1 movie".into()]));
    }
}
