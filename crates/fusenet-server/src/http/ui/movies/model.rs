//! The Movies pages as they show: what the service reads turned into the lines a template prints.
//! Everything here is a pure function of what it is given.

use std::cmp::Ordering;
use std::hash::{DefaultHasher, Hash, Hasher};

use fusenet_tv::AirDate;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::tmdb::{MovieHit, imdb_number};

use crate::domain::{
    Asker, BlockReason, GrabOutcome, MovieId, MovieState, NzoId, SearchId, Timestamp, is_day_ahead,
};
use crate::http::ui::fmt::{PathBreaks, path_breaks};
use crate::http::ui::series::model::{
    Choice, Header, Jobs, Next, Note, RESOLUTIONS, SearchButton, State, When, heading, sort_title,
};
use crate::movies::MovieView;
use crate::store::{LastSearch, SearchResult};

/// Where a movie is on TMDB, by its id there.
const TMDB_MOVIE: &str = "https://www.themoviedb.org/movie/";
/// Where a movie is on IMDb, by its id there.
const IMDB_TITLE: &str = "https://www.imdb.com/title/";

/// A day a movie comes out, which is the same day wherever the visitor is, so the page's script
/// leaves it alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Day {
    /// `<time datetime>`: `2019-06-04`.
    pub iso: String,
    /// `Jun 4`, and `Jun 4, 2019` of another year than this one.
    pub text: String,
}

impl Day {
    pub fn of(at: Timestamp, now: Timestamp) -> Option<Self> {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let day = AirDate::of_unix(at.secs())?;
        let month = MONTHS.get(usize::from(day.month()).checked_sub(1)?)?;
        let mut text = format!("{month} {}", day.day());
        if AirDate::of_unix(now.secs()).map(AirDate::year) != Some(day.year()) {
            text = format!("{text}, {}", day.year());
        }
        Some(Self {
            iso: day.to_string(),
            text,
        })
    }
}

/// A movie as the pages show it: a row of the list and of Wanted, and the page of the movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movie {
    pub id: MovieId,
    /// `Title (Year)`.
    pub heading: String,
    pub title: String,
    pub original: Option<String>,
    pub cinemas: Option<Day>,
    /// The first day it is at home.
    pub home: Option<Day>,
    pub digital: Option<Day>,
    pub physical: Option<Day>,
    pub runtime: Option<u16>,
    pub state: State,
    pub monitored: bool,
    pub availability: &'static str,
    pub resolution: ResolutionFilter,
    /// Whether a lower resolution is taken until that one is found.
    pub upgrade: bool,
    /// None for one that is being fetched, or here with nothing better to look for.
    pub search: Option<SearchButton>,
    /// Where its file is, below the library.
    pub file: Option<String>,
    /// Whether another file is asked for in the place of the one it has: what Replace turns to Keep.
    /// None for one with no file, or whose file is being replaced as it is.
    pub replacing: Option<bool>,
    /// Whether the row can change by itself, now or later, so that the page's poller names it.
    pub may_change: bool,
    pub tmdb: u32,
    pub link: String,
    pub imdb: Option<(String, String)>,
    /// The search that waits to run.
    pub waiting: Option<SearchId>,
    /// Whether a job fetches it now.
    pub coming: bool,
    /// The days that sort it.
    out: Option<Timestamp>,
}

impl Movie {
    pub fn compare(&self) -> String {
        serde_urlencoded::to_string([
            ("q", self.title.clone()),
            ("cat", "2000".to_owned()),
            ("compare", format!("movie-{}", self.id)),
        ])
        .unwrap_or_default()
    }

    pub fn of(view: MovieView, now: Timestamp, jobs: &Jobs) -> Self {
        let state = state(&view, jobs);
        let fetched = matches!(view.state, MovieState::Grabbed(_));
        let coming = fetched || view.better.is_some();
        let has = matches!(view.state, MovieState::Have(_));
        let sought = !has || view.seeks_better(Asker::Person, now);
        let may_change = !has || coming || view.may_give_way(Asker::Person, now).is_some();
        let replacing = view.replacing();
        let row = view.movie;
        let day = |at: Option<Timestamp>| at.and_then(|at| Day::of(at, now));
        let imdb = row.imdb.filter(|id| imdb_number(id).is_some());
        Self {
            id: row.id,
            heading: heading(&row.title, row.year),
            original: row.original.filter(|original| *original != row.title),
            cinemas: day(row.dates.cinemas),
            home: day(row.dates.home()),
            digital: day(row.dates.digital),
            physical: day(row.dates.physical),
            runtime: row.runtime,
            state,
            monitored: row.monitored,
            availability: row.dates.availability.name(),
            resolution: row.wish.resolution,
            upgrade: row.wish.upgrade,
            replacing: (has && (!coming || replacing)).then_some(replacing),
            may_change,
            search: (sought && !coming).then(|| SearchButton {
                path: format!("/movies/{}/search", row.id),
                label: row.title.clone(),
                waiting: view.waiting.is_some(),
            }),
            title: row.title,
            file: row.file.map(|file| file.path.display().to_string()),
            tmdb: row.tmdb,
            link: format!("{TMDB_MOVIE}{}", row.tmdb),
            imdb: imdb.map(|id| (format!("{IMDB_TITLE}{id}/"), id)),
            waiting: view.waiting,
            coming,
            out: row.dates.sought_from(),
        }
    }

    /// The file's path, which may break after each `/` and nowhere else.
    pub fn file_breaks(&self) -> PathBreaks<'_> {
        path_breaks(self.file.as_deref().unwrap_or_default())
    }

    /// The choices of the resolution select, each with whether it is the movie's.
    pub fn resolutions(&self) -> impl Iterator<Item = (Choice<ResolutionFilter>, bool)> {
        RESOLUTIONS
            .map(|choice| {
                let selected = &choice.means == self.resolution.base();
                (choice, selected)
            })
            .into_iter()
    }

    /// Whether the row can change by itself, so that the page's poller asks for it.
    pub fn is_moving(&self) -> bool {
        self.coming || self.waiting.is_some()
    }

    /// How the row is shown, as its poller names it.
    pub fn shown(&self) -> Shown {
        let mut hasher = DefaultHasher::new();
        let buttons = (
            self.waiting.is_some(),
            self.search.is_some(),
            self.replacing,
        );
        (&self.state, buttons, &self.file).hash(&mut hasher);
        let [a, b, c, d, ..] = hasher.finish().to_be_bytes();
        Shown {
            id: self.id,
            digest: u32::from_be_bytes([a, b, c, d]),
            search: self.waiting,
        }
    }
}

/// A row as a poller names it: `12.9f3a01c2`, and with the search the page shows waiting
/// `12.9f3a01c2.5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub id: MovieId,
    /// Another number once the row would be drawn another way.
    pub digest: u32,
    pub search: Option<SearchId>,
}

impl Shown {
    pub fn name(&self) -> String {
        let Self { id, digest, search } = self;
        let search = search.map(|search| format!(".{search}"));
        format!("{id}.{digest:08x}{}", search.unwrap_or_default())
    }

    pub fn read(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let id = MovieId::new(row(parts.next()?)?);
        let digest = u32::from_str_radix(parts.next()?, 16).ok()?;
        let search = match parts.next() {
            Some(search) => Some(SearchId::new(row(search)?)),
            None => None,
        };
        parts
            .next()
            .is_none()
            .then_some(Self { id, digest, search })
    }
}

fn row(text: &str) -> Option<i64> {
    text.parse().ok().filter(|id| *id > 0)
}

/// What a movie is, as its cell says it, in the words the episodes of a show have where they are the
/// same.
fn state(view: &MovieView, jobs: &Jobs) -> State {
    let quiet = |word, look| State {
        word,
        look,
        ..State::default()
    };
    let history = view.last.as_ref().and_then(|last| {
        last.in_history
            .then(|| format!("/history#job-{}", last.nzo_id))
    });
    let missing = || notes(view, history.clone());
    match &view.state {
        MovieState::Announced => State {
            notes: missing(),
            ..quiet("Announced", "unaired")
        },
        MovieState::InCinemas => State {
            notes: missing(),
            ..quiet("In cinemas", "unaired")
        },
        MovieState::ToCinemas(_) => State {
            notes: missing(),
            ..quiet("Not out", "unaired")
        },
        MovieState::ToHome(home) => {
            let seen = view.movie.dates.cinemas.is_some_and(|at| at < *home);
            let word = if seen { "In cinemas" } else { "Not out" };
            State {
                notes: missing(),
                ..quiet(word, "unaired")
            }
        }
        MovieState::Unmonitored => State {
            notes: missing(),
            ..quiet("Unmonitored", "off")
        },
        MovieState::Wanted => State {
            chip: "wait",
            notes: missing(),
            ..quiet("Wanted", "wanted")
        },
        MovieState::Grabbed(id) => {
            let (job, notes) = job(id, jobs);
            State {
                chip: job.chip,
                job: job.job,
                notes,
                ..quiet(job.word, "coming")
            }
        }
        MovieState::Have(quality) => {
            let text = quality.to_string();
            let (resolution, source) = text.split_once(' ').unwrap_or((&text, ""));
            let (next, notes) = next(view, jobs);
            State {
                chip: "done",
                job: history.filter(|_| view.last.as_ref().is_some_and(|last| last.brought)),
                quality: Some((resolution.to_owned(), source.to_owned())),
                next,
                notes,
                ..quiet("Have", "have")
            }
        }
    }
}

/// The job `id` that fetches a movie, in the word of the page that lists it, and why it stands
/// still. A job that is over is in History, and every other in the Queue.
fn job(id: &NzoId, jobs: &Jobs) -> (Next, Vec<Note>) {
    let job = jobs.get(id);
    let word = job.map_or("Queued", |job| job.word);
    let page = match word {
        "Completed" | "Failed" => "/history",
        _ => "/queue",
    };
    let next = Next {
        word,
        chip: job.map_or("wait", |job| job.look),
        job: Some(format!("{page}#job-{id}")),
    };
    let note = job.filter(|job| !job.note.is_empty());
    (
        next,
        note.map(|job| plain(job.note.clone()))
            .into_iter()
            .collect(),
    )
}

/// What brings another file to a movie that has one: the job that fetches it, or a person's ask, with
/// what became of the last search for it once none waits.
fn next(view: &MovieView, jobs: &Jobs) -> (Option<Next>, Vec<Note>) {
    if let Some(id) = &view.better {
        let (next, notes) = job(id, jobs);
        return (Some(next), notes);
    }
    if !view.replacing() {
        return (None, Vec::new());
    }
    let next = Next {
        word: "Replacing",
        chip: "wait",
        job: None,
    };
    let search = view.search.filter(|_| view.waiting.is_none());
    (Some(next), search.and_then(searched).into_iter().collect())
}

fn plain(text: String) -> Note {
    Note {
        text,
        href: None,
        at: None,
    }
}

/// Why it is not here: why its last release was blocked, and what became of the last search for it.
fn notes(view: &MovieView, history: Option<String>) -> Vec<Note> {
    let blocked = view.last.as_ref().and_then(|last| match &last.outcome {
        GrabOutcome::Imported => None,
        GrabOutcome::Blocked(reason) => Some(Note {
            href: history,
            ..plain(match reason {
                BlockReason::Failed(Some(kind)) => kind.headline().to_owned(),
                BlockReason::NoVideo(_) => "no video".to_owned(),
                other => other.to_string(),
            })
        }),
    });
    let searched = view.search.and_then(searched);
    blocked.into_iter().chain(searched).collect()
}

/// What the last search for it came to. One that grabbed it says nothing: what became of the grab is
/// said.
fn searched(search: LastSearch) -> Option<Note> {
    let text = search.result.note?.said()?;
    Some(Note {
        at: Some(When::of(search.at)),
        ..plain(text.to_owned())
    })
}

/// What a notice says a finished search came to: `Dune: grabbed`, `Dune: nothing found`.
pub fn result_text(title: &str, result: &SearchResult) -> String {
    match result.note {
        Some(note) => format!("{title}: {}", note.as_str()),
        None => format!("{title}: grabbed"),
    }
}

/// How many movies there are, as a list's count line says it.
pub fn count_text(movies: usize) -> String {
    match movies {
        1 => "1 movie".to_owned(),
        movies => format!("{movies} movies"),
    }
}

/// What the list of movies can be sorted by: a header of its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Title,
    Cinemas,
    Home,
    State,
}

/// How the list of movies is sorted: by title from A unless the address says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

impl Sort {
    const KEYS: [(SortKey, &str); 4] = [
        (SortKey::Title, "title"),
        (SortKey::Cinemas, "cinemas"),
        (SortKey::Home, "home"),
        (SortKey::State, "state"),
    ];

    /// The sort `?sort=` names: a key, after a `-` for the other way. Anything else is the default.
    pub fn parse(text: &str) -> Self {
        let word = text.strip_prefix('-');
        let found = Self::KEYS
            .into_iter()
            .find(|(_, name)| *name == word.unwrap_or(text));
        found.map_or(
            Self {
                key: SortKey::Title,
                descending: false,
            },
            |(key, _)| Self {
                key,
                descending: word.is_some(),
            },
        )
    }

    pub(super) fn value(self) -> String {
        let name = Self::KEYS
            .into_iter()
            .find(|(known, _)| *known == self.key)
            .map_or("title", |(_, name)| name);
        let turn = if self.descending { "-" } else { "" };
        format!("{turn}{name}")
    }

    /// The header of `key` while the list is sorted this way: a second click turns the way.
    pub fn header(self, base: &str, key: SortKey) -> Header {
        let current = self.key == key;
        let next = Self {
            key,
            descending: current && !self.descending,
        };
        Header {
            href: format!("{base}/movies?sort={}", next.value()),
            aria: match (current, self.descending) {
                (false, _) => "",
                (true, true) => "descending",
                (true, false) => "ascending",
            },
        }
    }

    /// `movies` in this order. One with no such day is after those with one whichever way, and a tie
    /// is by title.
    pub fn apply(self, movies: &mut [Movie]) {
        movies.sort_by_cached_key(|movie| (sort_title(&movie.title), movie.id));
        let turned = |order: Ordering| {
            if self.descending {
                order.reverse()
            } else {
                order
            }
        };
        let by_day = |a: &Option<Day>, b: &Option<Day>| match (a, b) {
            (Some(a), Some(b)) => turned(a.iso.cmp(&b.iso)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        match self.key {
            SortKey::Title if self.descending => movies.reverse(),
            SortKey::Title => {}
            SortKey::Cinemas => movies.sort_by(|a, b| by_day(&a.cinemas, &b.cinemas)),
            SortKey::Home => movies.sort_by(|a, b| by_day(&a.home, &b.home)),
            SortKey::State => movies.sort_by(|a, b| turned(a.state.word.cmp(b.state.word))),
        }
    }
}

/// Puts the movies that came out last first.
pub fn newest_first(movies: &mut [Movie]) {
    movies.sort_by_key(|movie| std::cmp::Reverse((movie.out, movie.id)));
}

/// A day of Upcoming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coming {
    pub movie: MovieId,
    pub heading: String,
    pub day: Day,
    /// `Cinemas` or `Home`.
    pub place: &'static str,
}

/// The days that the monitored movies of `views` with no file come to cinemas or to homes after
/// `now` and by `until`, the soonest first.
pub fn coming(views: &[MovieView], now: Timestamp, until: Timestamp) -> Vec<Coming> {
    let mut found: Vec<(Timestamp, Coming)> = Vec::new();
    for view in views {
        let movie = &view.movie;
        if !movie.monitored || movie.file.is_some() {
            continue;
        }
        let places = [
            ("Cinemas", movie.dates.cinemas),
            ("Home", movie.dates.home()),
        ];
        for (place, at) in places {
            if let Some(at) = at.filter(|at| is_day_ahead(*at, now) && *at <= until)
                && let Some(day) = Day::of(at, now)
            {
                let coming = Coming {
                    movie: movie.id,
                    heading: heading(&movie.title, movie.year),
                    day,
                    place,
                };
                found.push((at, coming));
            }
        }
    }
    found.sort_by(|(a, one), (b, other)| a.cmp(b).then_with(|| one.heading.cmp(&other.heading)));
    found.into_iter().map(|(_, coming)| coming).collect()
}

/// One row of the results of a search of TMDB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub tmdb: u32,
    pub title: String,
    pub year: String,
    pub link: String,
    /// The movie's number here, when it is watched already: its row links to it.
    pub watched: Option<MovieId>,
}

impl Hit {
    pub fn of(hit: MovieHit, watched: Option<MovieId>) -> Self {
        Self {
            tmdb: hit.id,
            title: hit.title,
            year: hit.year.map(|year| year.to_string()).unwrap_or_default(),
            link: format!("{TMDB_MOVIE}{}", hit.id),
            watched,
        }
    }
}

#[cfg(test)]
mod tests {
    use fusenet_tv::upgrade::Wish;

    use super::*;
    use crate::domain::SearchNote;
    use crate::domain::{FailKind, NzoId, ReleaseDates};
    use crate::http::ui::series::model::Job;
    use crate::store::{FileAge, MovieFile, MovieRow, SettledGrab};

    const DAY: i64 = 86_400;
    /// 2023-11-14.
    const NOW: Timestamp = Timestamp::from_secs(1_700_000_000);

    fn at(days: i64) -> Option<Timestamp> {
        Some(Timestamp::from_secs((NOW.secs() / DAY + days) * DAY))
    }

    fn view(id: i64, title: &str, cinemas: Option<i64>, home: Option<i64>) -> MovieView {
        MovieView {
            movie: MovieRow {
                id: MovieId::new(id),
                tmdb: 603,
                imdb: Some("tt0133093".to_owned()),
                title: title.to_owned(),
                original: Some(title.to_owned()),
                year: Some(2023),
                year_was: None,
                status: "Released".to_owned(),
                runtime: None,
                dates: ReleaseDates {
                    availability: Default::default(),
                    cinemas: cinemas.and_then(at),
                    digital: home.and_then(at),
                    physical: None,
                },
                folder: String::new(),
                wish: Wish {
                    resolution: ResolutionFilter::Any,
                    upgrade: false,
                },
                monitored: true,
                added: NOW,
                refreshed: None,
                file: None,
                age: FileAge::default(),
            },
            state: MovieState::Wanted,
            last: None,
            search: None,
            waiting: None,
            held: None,
            better: None,
        }
    }

    /// `view` with a file in 720p that came an hour ago.
    fn had(mut view: MovieView) -> MovieView {
        let quality = "720p WEB-DL".parse().unwrap();
        view.movie.file = Some(MovieFile {
            path: "Film/Film [720p WEB-DL].mkv".into(),
            size: 9,
            quality,
        });
        view.movie.age.first = Some(Timestamp::from_secs(NOW.secs() - 3_600));
        view.held = view.movie.held();
        view.state = MovieState::Have(quality);
        view
    }

    fn drawn(view: MovieView) -> Movie {
        Movie::of(view, NOW, &Jobs::new())
    }

    #[test]
    fn a_day_is_the_same_day_everywhere_and_says_another_year() {
        let day = |days| Day::of(at(days).unwrap(), NOW).unwrap();
        assert_eq!(
            (day(0).iso.as_str(), day(0).text.as_str()),
            ("2023-11-14", "Nov 14")
        );
        assert_eq!(day(60).text, "Jan 13, 2024");
    }

    #[test]
    fn each_state_has_its_word() {
        let job = NzoId::parse("SABnzbd_nzo_abcdefgh").unwrap();
        let home = at(9).unwrap();
        for (state, cinemas, word) in [
            (MovieState::Announced, None, "Announced"),
            (MovieState::ToCinemas(home), Some(9), "Not out"),
            (MovieState::InCinemas, Some(-3), "In cinemas"),
            (MovieState::ToHome(home), Some(-3), "In cinemas"),
            (MovieState::ToHome(home), None, "Not out"),
            (MovieState::Unmonitored, Some(-300), "Unmonitored"),
            (MovieState::Wanted, Some(-300), "Wanted"),
            (MovieState::Grabbed(job), Some(-300), "Queued"),
            (MovieState::Have(Default::default()), Some(-300), "Have"),
        ] {
            let mut view = view(1, "Film", cinemas, None);
            view.state = state.clone();
            let movie = drawn(view);
            assert_eq!(movie.state.word, word, "{state:?}");
            let searchable = !matches!(state, MovieState::Have(_) | MovieState::Grabbed(_));
            assert_eq!(movie.search.is_some(), searchable, "{state:?}");
        }
    }

    #[test]
    fn a_wanted_movie_says_why_it_is_not_here() {
        let mut wanted = view(1, "Film", Some(-300), None);
        wanted.last = Some(SettledGrab {
            nzo_id: NzoId::parse("SABnzbd_nzo_abcdefgh").unwrap(),
            outcome: GrabOutcome::Blocked(BlockReason::Failed(Some(FailKind::Incomplete))),
            settled: NOW,
            in_history: true,
            brought: false,
        });
        wanted.search = Some(LastSearch {
            at: NOW,
            result: SearchResult {
                grabbed: 0,
                note: Some(SearchNote::NothingFound),
            },
        });
        let notes = drawn(wanted).state.notes;
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].text, FailKind::Incomplete.headline());
        assert_eq!(
            notes[0].href.as_deref(),
            Some("/history?job=SABnzbd_nzo_abcdefgh#job-SABnzbd_nzo_abcdefgh")
        );
        assert_eq!(notes[1].text, "Not found");
        assert!(notes[1].at.is_some());
    }

    #[test]
    fn a_movie_that_is_here_says_what_brings_another_file_and_offers_what_can_be_asked() {
        let job = NzoId::parse("SABnzbd_nzo_abcdefgh").unwrap();
        let next = |movie: &Movie| movie.state.next.as_ref().map(|next| next.word);
        let content = drawn(had(view(1, "Film", Some(-300), None)));
        assert_eq!((next(&content), content.replacing), (None, Some(false)));
        assert!(content.search.is_none() && !content.may_change);

        let mut open = had(view(1, "Film", Some(-300), None));
        open.movie.wish = Wish {
            resolution: ResolutionFilter::Only(fusenet_tv::Resolution::R1080),
            upgrade: true,
        };
        let below = drawn(open.clone());
        assert!(below.search.is_some() && below.may_change && !below.is_moving());
        open.better = Some(job.clone());
        let fetched = drawn(open.clone());
        assert_eq!((next(&fetched), fetched.replacing), (Some("Queued"), None));
        assert!(fetched.search.is_none() && fetched.is_moving());
        assert_ne!(below.shown().digest, fetched.shown().digest);

        open.better = None;
        open.movie.age.replace_asked = Some(NOW);
        open.held = open.movie.held();
        open.search = Some(LastSearch {
            at: NOW,
            result: SearchResult {
                grabbed: 0,
                note: Some(SearchNote::NothingFound),
            },
        });
        let asked = drawn(open.clone());
        assert_eq!(
            (next(&asked), asked.replacing),
            (Some("Replacing"), Some(true))
        );
        assert_eq!(asked.state.notes[0].text, "Not found");
        open.waiting = Some(SearchId::new(5));
        assert!(drawn(open).state.notes.is_empty(), "a search waits");
    }

    #[test]
    fn a_job_that_is_over_is_linked_in_history_and_every_other_in_the_queue() {
        let id = NzoId::parse("SABnzbd_nzo_abcdefgh").unwrap();
        let mut view = view(1, "Film", Some(-300), None);
        view.state = MovieState::Grabbed(id.clone());
        let page = |jobs: &Jobs| Movie::of(view.clone(), NOW, jobs).state.job.unwrap();
        assert!(page(&Jobs::new()).starts_with("/queue#"));
        let over = Jobs::from([(id, Job::over(false))]);
        assert_eq!(
            page(&over),
            "/history?job=SABnzbd_nzo_abcdefgh#job-SABnzbd_nzo_abcdefgh"
        );
    }

    #[test]
    fn a_row_is_read_as_it_is_named_and_changes_its_name_with_what_it_shows() {
        let mut one = view(12, "Film", Some(-300), None);
        let before = drawn(one.clone()).shown();
        assert_eq!(Shown::read(&before.name()), Some(before));
        one.waiting = Some(SearchId::new(5));
        let after = drawn(one).shown();
        assert_ne!(before.digest, after.digest);
        assert!(after.name().ends_with(".5"));
        assert_eq!(Shown::read(&after.name()), Some(after));
        for wrong in [
            "", "12", "12.", "0.1", "x.1", "12.zz", "12.1.0", "12.1.5.6", "-1.1",
        ] {
            assert_eq!(Shown::read(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn the_list_sorts_by_each_header_and_a_movie_with_no_day_is_last() {
        let list = || {
            vec![
                drawn(view(1, "The Zebra", Some(3), None)),
                drawn(view(2, "Apple", Some(1), Some(9))),
                drawn(view(3, "Middle", None, Some(4))),
            ]
        };
        let sorted = |by: &str| {
            let mut list = list();
            Sort::parse(by).apply(&mut list);
            list.iter().map(|movie| movie.id.get()).collect::<Vec<_>>()
        };
        assert_eq!(sorted(""), [2, 3, 1]);
        assert_eq!(sorted("-title"), [1, 3, 2]);
        assert_eq!(sorted("cinemas"), [2, 1, 3]);
        assert_eq!(sorted("-cinemas"), [1, 2, 3]);
        assert_eq!(sorted("home"), [3, 2, 1]);
        assert_eq!(sorted("nonsense"), [2, 3, 1]);
        let header = Sort::parse("home").header("/b", SortKey::Home);
        assert_eq!(
            (header.href.as_str(), header.aria),
            ("/b/movies?sort=-home", "ascending")
        );
        let other = Sort::parse("-home").header("", SortKey::Title);
        assert_eq!(
            (other.href.as_str(), other.aria),
            ("/movies?sort=title", "")
        );
    }

    #[test]
    fn upcoming_is_the_days_to_come_of_the_monitored_movies() {
        let mut off = view(4, "Off", Some(2), None);
        off.movie.monitored = false;
        let views = [
            view(1, "Both", Some(5), Some(60)),
            view(2, "Past", Some(-5), Some(91)),
            view(3, "Soon", Some(-5), Some(1)),
            off,
        ];
        let until = Timestamp::from_secs(NOW.secs() + 90 * DAY);
        let found = coming(&views, NOW, until);
        let read: Vec<(i64, &str)> = found.iter().map(|c| (c.movie.get(), c.place)).collect();
        assert_eq!(read, [(3, "Home"), (1, "Cinemas"), (1, "Home")]);
    }
}
