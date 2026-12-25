//! The Series pages as markup: askama templates over the lines, hits and shows of `model`. Every
//! value is printed by askama and so escaped: a show's title, its network and an episode's title
//! come from TVmaze.

use askama::Template;
use fusenet_tv::choose::ResolutionFilter;

use super::live::Listed;
use super::model::{
    AcrossLine, Choice, Episode, Group, Header, Hit, Line, MONITORS, RESOLUTIONS, SearchButton,
    Searching, Season, Show, Sort, SortKey, TVMAZE, Title,
};
use crate::domain::{EpisodeId, Monitor, SeriesId};
use crate::http::calendar;
use crate::http::ui::Chrome;
use crate::http::ui::settings::Tab;

/// The event that an answer to a Search button triggers, which the page's poller hears.
pub const ASKED: &str = r#"{"series-asked":true}"#;

/// The one poller of a page, a hidden element. It asks every two seconds while something of the page
/// can change by itself, and else only once a Search was asked for.
pub struct Poller {
    /// Where it asks. Empty for one that is over.
    pub url: String,
    pub moving: bool,
}

impl Poller {
    fn of_show(show: &Show) -> Self {
        Self {
            url: show.poll(),
            moving: show.is_moving(),
        }
    }

    pub fn of_wanted(listed: &Listed, searching: &Searching) -> Self {
        Self {
            url: listed.poll(searching),
            moving: !listed.coming.is_empty() || !searching.is_empty(),
        }
    }

    /// The poller of a show that is watched no more.
    pub fn over() -> Self {
        Self {
            url: String::new(),
            moving: false,
        }
    }
}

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
    pub sort: String,
    pub title: Header,
    pub status: Header,
    pub missing: Header,
    pub next: Header,
}

impl Headers {
    pub fn of(base: &str, sort: Sort) -> Self {
        Self {
            sort: sort.value(),
            title: sort.header(base, SortKey::Title),
            status: sort.header(base, SortKey::Status),
            missing: sort.header(base, SortKey::Missing),
            next: sort.header(base, SortKey::Next),
        }
    }
}

/// `/series`: the watched shows.
#[derive(Template)]
#[template(path = "series.html")]
pub struct ListPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub headers: Headers,
    pub shows: Vec<Line>,
    /// The count line.
    pub count: String,
}

/// `/series/add`: a search of TVmaze and its results.
#[derive(Template)]
#[template(path = "series_add.html")]
pub struct AddPage<'a> {
    pub(crate) roots: Vec<crate::store::Root>,
    pub chrome: &'a Chrome,
    pub q: String,
    /// The results, once there was something to look for.
    pub hits: Option<Vec<Hit>>,
    /// Why TVmaze gave none.
    pub error: Option<String>,
    pub resolutions: [Choice<ResolutionFilter>; 11],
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
            roots: Vec::new(),
            monitors: MONITORS,
            credit: TVMAZE,
        }
    }
}

/// `/series/{id}`.
#[derive(Template)]
#[template(path = "series_show.html")]
pub struct ShowPage<'a> {
    pub(crate) root: Option<String>,
    pub details: fusenet_tv::tvmaze::Details,
    pub profiles: Vec<crate::store::ReleaseProfile>,
    pub chrome: &'a Chrome,
    pub show: &'a Show,
    pub titles: Vec<Title>,
}

/// The other titles of the show, their count and, for one that was added, an empty box, out of band:
/// the answer to a button of theirs.
#[derive(Template)]
#[template(path = "series_titles_fragment.html")]
pub struct TitlesFragment<'a> {
    pub base: &'a str,
    pub show: SeriesId,
    pub titles: Vec<Title>,
    pub added: bool,
}

impl Show {
    pub fn poller(&self) -> Poller {
        Poller::of_show(self)
    }
}

/// The seasons of the show, with its toggle, its count and the poller out of band: the answer to
/// its own Monitored button.
#[derive(Template)]
#[template(path = "series_show_fragment.html")]
pub struct ShowFragment<'a> {
    pub base: &'a str,
    pub show: &'a Show,
}

/// A season, with the show's count out of band: the answer to its own Monitored button.
#[derive(Template)]
#[template(path = "series_season_fragment.html")]
pub struct SeasonFragment<'a> {
    pub base: &'a str,
    pub show: &'a Show,
    pub season: &'a Season,
}

/// An episode's row, with its season's heading and the show's count out of band: the answer to
/// its own Monitored button.
#[derive(Template)]
#[template(path = "series_episode_fragment.html")]
pub struct EpisodeFragment<'a> {
    pub base: &'a str,
    pub show: &'a Show,
    pub season: &'a Season,
    pub episode: &'a Episode,
    /// The searches asked for on the page, when the button asked for one.
    pub asked: Option<String>,
}

/// The answer of a show's poller: the rows that differ, the rows that are gone, the counts of their
/// seasons and of the show, the Search buttons and the poller, all out of band.
#[derive(Template)]
#[template(path = "series_show_live.html")]
pub struct ShowLive<'a> {
    pub base: &'a str,
    pub show: &'a Show,
    pub rows: Vec<&'a Episode>,
    /// The seasons that were opened and whose rows the page did not have: each with its Monitored, and
    /// with its count among those of `seasons`.
    pub opened: Vec<&'a Season>,
    pub gone: Vec<EpisodeId>,
    pub seasons: Vec<&'a Season>,
    pub buttons: Vec<&'a SearchButton>,
}

/// The poller by itself, out of band.
#[derive(Template)]
#[template(path = "series_poller.html")]
pub struct PollerFragment<'a> {
    pub base: &'a str,
    pub poller: Poller,
}

/// A Search button, as its own click answers it.
#[derive(Template)]
#[template(path = "series_search_button.html")]
pub struct SearchFragment<'a> {
    pub base: &'a str,
    pub button: &'a SearchButton,
    /// The searches asked for on the page, as `asked=` names them.
    pub asked: String,
}

/// `/series/wanted`: the watched shows that want episodes, each folded over them, the one whose
/// newest wanted episode aired last first.
#[derive(Template)]
#[template(path = "series_wanted.html")]
pub struct WantedPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub count: String,
    pub groups: Vec<Group>,
    pub poller: Poller,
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

/// The answer of the poller of Wanted: the rows that differ, those that are gone, the shows that
/// are watched no more, the Search buttons, the counts and the poller, all out of band.
#[derive(Template)]
#[template(path = "series_wanted_live.html")]
pub struct WantedLive<'a> {
    pub base: &'a str,
    /// The shows that were looked at.
    pub groups: Vec<Group>,
    pub rows: Vec<&'a Episode>,
    pub gone: Vec<EpisodeId>,
    pub removed: Vec<SeriesId>,
    pub buttons: Vec<&'a SearchButton>,
    pub count: String,
    pub poller: Poller,
}

/// `/series/upcoming`: the episodes that air in the next days, the soonest first.
#[derive(Template)]
#[template(path = "series_upcoming.html")]
pub struct UpcomingPage<'a> {
    pub chrome: &'a Chrome,
    pub tabs: Vec<Tab>,
    pub count: String,
    pub rows: Vec<AcrossLine>,
    /// The address of the calendar feed, for its Copy button.
    pub calendar: calendar::Link,
}
