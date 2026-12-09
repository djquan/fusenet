//! The Series pages as markup: askama templates over the lines, hits and shows of `model`. Every
//! value is printed by askama and so escaped: a show's title, its network and an episode's title
//! come from TVmaze.

use askama::Template;
use fusenet_tv::choose::ResolutionFilter;

use super::model::{
    AcrossLine, Choice, Episode, Header, Hit, Line, MONITORS, RESOLUTIONS, SearchButton, Season,
    Show, Sort, SortKey, TVMAZE,
};
use crate::domain::{EpisodeId, Monitor};
use crate::http::ui::Chrome;
use crate::http::ui::settings::Tab;

/// The tabs of the Series pages, `current` marked: Shows, Wanted, Upcoming.
pub fn tabs(base: &str, current: &str) -> Vec<Tab> {
    [
        ("Shows", "/series"),
        ("Wanted", "/series/wanted"),
        ("Upcoming", "/series/upcoming"),
    ]
    .into_iter()
    .map(|(label, path)| Tab {
        label: label.to_owned(),
        href: format!("{base}{path}"),
        current: label == current,
    })
    .collect()
}

/// The headers of the list of shows that sort it.
pub struct Headers {
    pub title: Header,
    pub status: Header,
    pub missing: Header,
    pub next: Header,
}

impl Headers {
    pub fn of(base: &str, sort: Sort) -> Self {
        Self {
            title: sort.header(base, SortKey::Title),
            status: sort.header(base, SortKey::Status),
            missing: sort.header(base, SortKey::Missing),
            next: sort.header(base, SortKey::Next),
        }
    }
}

/// `/series`: the library folder and the watched shows.
#[derive(Template)]
#[template(path = "series.html")]
pub struct ListPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub headers: Headers,
    /// The folder the episodes are filed in, once one is set.
    pub library: Option<String>,
    /// What the folder field holds: the folder, or what a refused form was sent with.
    pub typed: String,
    /// Why the folder was refused.
    pub error: Option<String>,
    pub shows: Vec<Line>,
    /// The count line.
    pub count: String,
}

/// `/series/add`: a search of TVmaze and its results.
#[derive(Template)]
#[template(path = "series_add.html")]
pub struct AddPage<'a> {
    pub chrome: &'a Chrome,
    pub q: String,
    /// The results, once there was something to look for.
    pub hits: Option<Vec<Hit>>,
    /// Why TVmaze gave none.
    pub error: Option<String>,
    pub resolutions: [Choice<ResolutionFilter>; 6],
    pub monitors: [Choice<Monitor>; 3],
    /// TVmaze's own address, which the credit its data asks for links to.
    pub credit: &'static str,
}

impl AddPage<'_> {
    /// The count line of the results.
    pub fn count(&self) -> Option<String> {
        self.hits
            .as_ref()
            .map(|hits| super::model::hits_count(hits.len()))
    }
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
            hits,
            error,
            resolutions: RESOLUTIONS,
            monitors: MONITORS,
            credit: TVMAZE,
        }
    }
}

/// `/series/{id}`.
#[derive(Template)]
#[template(path = "series_show.html")]
pub struct ShowPage<'a> {
    pub chrome: &'a Chrome,
    pub show: &'a Show,
}

/// The show, as the answer to its own Monitored button.
#[derive(Template)]
#[template(path = "series_show_fragment.html")]
pub struct ShowFragment<'a> {
    pub base: &'a str,
    pub show: &'a Show,
}

/// A season, with the show's facts out of band: the answer to its own Monitored button.
#[derive(Template)]
#[template(path = "series_season_fragment.html")]
pub struct SeasonFragment<'a> {
    pub base: &'a str,
    pub show: &'a Show,
    pub season: &'a Season,
}

/// An episode's row, with its season's heading and the show's facts out of band: the answer to
/// its own Monitored button.
#[derive(Template)]
#[template(path = "series_episode_fragment.html")]
pub struct EpisodeFragment<'a> {
    pub base: &'a str,
    pub show: &'a Show,
    pub season: &'a Season,
    pub episode: &'a Episode,
}

/// The answer of a show's poller once a grabbed row changed: the rows that changed, the rows
/// that are gone, their seasons' headings, the show's facts and the poller, all out of band.
/// With no show, the poller stops.
#[derive(Template)]
#[template(path = "series_grabbed.html")]
pub struct GrabbedAnswer<'a> {
    pub base: &'a str,
    pub show: Option<&'a Show>,
    pub rows: Vec<&'a Episode>,
    pub gone: Vec<EpisodeId>,
    pub heads: Vec<&'a Season>,
}

/// A Search button, as its own click and its poll answer it.
#[derive(Template)]
#[template(path = "series_search_button.html")]
pub struct SearchFragment<'a> {
    pub base: &'a str,
    pub button: &'a SearchButton,
}

/// `/series/wanted`: the episodes every watched show wants, or has grabbed, the newest first.
#[derive(Template)]
#[template(path = "series_wanted.html")]
pub struct WantedPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub library: bool,
    pub count: String,
    pub rows: Vec<AcrossLine>,
    /// The page of them, from 1, and how many pages there are.
    pub page: u32,
    pub pages: u32,
}

impl WantedPage<'_> {
    /// The address of the page `page` of the list.
    pub fn page_href(&self, page: u32) -> String {
        format!("{}/series/wanted?page={page}", self.chrome.base)
    }
}

/// `/series/upcoming`: the episodes that air in the next days, the soonest first.
#[derive(Template)]
#[template(path = "series_upcoming.html")]
pub struct UpcomingPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub library: bool,
    pub count: String,
    pub rows: Vec<AcrossLine>,
}
