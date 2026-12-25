//! The Movies pages as markup: askama templates over the lines of `model`. Every value is printed by
//! askama and so escaped: a title comes from TMDB.

use askama::Template;
use fusenet_tv::choose::ResolutionFilter;

use super::Polled;
use super::model::{Coming, Hit, Movie, Sort, SortKey};
use crate::domain::MovieId;
use crate::http::calendar;
use crate::http::ui::Chrome;
use crate::http::ui::series::model::{Choice, Header, RESOLUTIONS, SearchButton};
use crate::http::ui::settings::Tab;

/// The tabs of the Movies pages, `current` marked.
pub fn tabs(base: &str, current: &str) -> Vec<Tab> {
    [
        ("Movies", "/movies"),
        ("Wanted", "/movies/wanted"),
        ("Upcoming", "/movies/upcoming"),
        ("Discover", "/movies/discover"),
    ]
    .into_iter()
    .map(|(label, path)| Tab {
        label: label.to_owned(),
        href: format!("{base}{path}"),
        current: label == current,
    })
    .collect()
}

/// The event that the answer to a Search button triggers once it is in the page.
pub const ASKED: &str = "movies-asked";

/// What a page asks its changes by.
pub struct Poller {
    /// Where it asks.
    pub path: String,
    /// The movies of the page that can change by themselves, each as the page shows it
    /// (`model::Shown`).
    pub rows: String,
    /// Whether one of them does now, so that it asks every two seconds.
    pub moving: bool,
}

/// The poller of `page`, which shows `movies`.
pub fn poller<'a>(page: Polled, movies: impl IntoIterator<Item = &'a Movie>) -> Poller {
    let open: Vec<&Movie> = movies
        .into_iter()
        .filter(|movie| movie.may_change)
        .collect();
    let rows: Vec<String> = open.iter().map(|movie| movie.shown().name()).collect();
    Poller {
        path: page.path(),
        rows: rows.join(","),
        moving: open.iter().any(|movie| movie.is_moving()),
    }
}

/// A Search button that was pressed, and the search that was asked for, for the poller.
#[derive(Template)]
#[template(path = "movies_search_button.html")]
pub struct SearchFragment<'a> {
    pub base: &'a str,
    pub button: &'a SearchButton,
    /// `12.5`: the movie, and the search of it.
    pub search: String,
}

/// What Replace and Keep answer with: the file of the movie, and out of band what it is, its Search,
/// the search that was asked for and the poller.
#[derive(Template)]
#[template(path = "movies_replace.html")]
pub struct ReplaceFragment<'a> {
    pub base: &'a str,
    pub movie: &'a Movie,
    pub poller: Poller,
    /// `12.5`: the movie, and the search of it. Empty for Keep.
    pub search: String,
}

/// The headers of the list, which sort it.
pub struct Headers {
    pub sort: String,
    pub title: Header,
    pub cinemas: Header,
    pub home: Header,
    pub state: Header,
}

impl Headers {
    pub fn of(base: &str, sort: Sort) -> Self {
        Self {
            sort: sort.value(),
            title: sort.header(base, SortKey::Title),
            cinemas: sort.header(base, SortKey::Cinemas),
            home: sort.header(base, SortKey::Home),
            state: sort.header(base, SortKey::State),
        }
    }
}

/// `/movies` and `/movies/wanted`.
#[derive(Template)]
#[template(path = "movies_list.html")]
pub struct ListPage<'a> {
    pub chrome: &'a Chrome,
    /// `Movies`, or `Wanted`.
    pub name: &'static str,
    pub tabs: Vec<Tab>,
    /// None on Wanted, which has one order.
    pub headers: Option<Headers>,
    pub count: String,
    pub movies: Vec<Movie>,
    pub poller: Poller,
}

/// `/movies/upcoming`.
#[derive(Template)]
#[template(path = "movies_upcoming.html")]
pub struct UpcomingPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub count: String,
    pub rows: Vec<Coming>,
    /// The address of the calendar feed, for Copy calendar link.
    pub calendar: calendar::Link,
}

/// `/movies/add`: a search of TMDB and its results.
#[derive(Template)]
#[template(path = "movies_add.html")]
pub struct AddPage<'a> {
    pub(crate) roots: Vec<crate::store::Root>,
    pub chrome: &'a Chrome,
    pub q: String,
    /// The results, once there was something to look for, with their count line.
    pub hits: Option<(String, Vec<Hit>)>,
    /// Why TMDB gave none.
    pub error: Option<String>,
    pub resolutions: [Choice<ResolutionFilter>; 11],
}

impl<'a> AddPage<'a> {
    pub fn new(
        chrome: &'a Chrome,
        q: String,
        hits: Option<Vec<Hit>>,
        error: Option<String>,
    ) -> Self {
        Self {
            chrome,
            q,
            hits: hits.map(|hits| (super::model::count_text(hits.len()), hits)),
            error,
            resolutions: RESOLUTIONS,
            roots: Vec::new(),
        }
    }
}

/// `/movies/{id}`.
#[derive(Template)]
#[template(path = "movies_movie.html")]
pub struct MoviePage<'a> {
    pub(crate) root: Option<String>,
    pub details: fusenet_tv::tmdb::Details,
    pub profiles: Vec<crate::store::ReleaseProfile>,
    pub chrome: &'a Chrome,
    pub movie: &'a Movie,
    pub poller: Poller,
}

/// The answer of a poller: the rows of a list, or the parts of a movie's page, that differ, those
/// that are gone, and the poller, all out of band.
#[derive(Template)]
#[template(path = "movies_live.html")]
pub struct Live<'a> {
    pub base: &'a str,
    pub rows: Vec<&'a Movie>,
    pub gone: Vec<MovieId>,
    /// Whether the page is a movie's, and not a list.
    pub is_page: bool,
    /// How many are wanted now, on Wanted.
    pub wanted: Option<String>,
    pub poller: Poller,
}
