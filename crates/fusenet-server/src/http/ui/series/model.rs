//! The Series pages as they show: what the service reads (`ShowSummary`, `ShowDetail`, a TVmaze
//! hit) turned into the lines, seasons and cells a template prints. Everything here is a pure
//! function of what it is given, so a page, a fragment a button answers with and the tests all
//! say the same thing.
//!
//! ```text
//!   Series::list   ──► Line                      one row of /series
//!   Series::lookup ──► Hit                       one row of the results of /series/add
//!   Series::detail ──► Show ─► Season ─► Episode  /series/{id}, a season, one row of it
//! ```

use std::collections::{BTreeMap, HashMap, HashSet};

use fusenet_tv::Resolution;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::tvmaze::ShowHit;

use crate::domain::{
    BlockReason, EpisodeId, EpisodeState, GrabOutcome, Monitor, NzoId, SearchId, SeriesId,
    SeriesTarget, Timestamp, counts_as_aired, episode_state,
};
use crate::http::date::iso8601;
use crate::http::ui::history::model::headline;
use crate::series::{EpisodeView, ShowDetail, ShowSummary, SpecialView};
use crate::store::{AcrossRow, SearchResult, SeriesRow, SettledGrab};

/// Where a show is on TVmaze, by its id there.
const TVMAZE_SHOW: &str = "https://www.tvmaze.com/shows/";

/// Where TVmaze is, for the credit its data asks for.
pub const TVMAZE: &str = "https://www.tvmaze.com/";

/// An instant as a `<time>` writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When {
    /// Seconds since 1970, which the page's script writes in the visitor's own time.
    pub secs: i64,
    /// `<time datetime>`.
    pub iso: String,
    /// The instant in words for a browser that does not run the script: UTC to the minute.
    pub text: String,
}

impl When {
    pub fn of(at: Timestamp) -> Self {
        let iso = iso8601(at.secs());
        let text = format!("{} {} UTC", &iso[..10], &iso[11..16]);
        Self {
            secs: at.secs(),
            iso,
            text,
        }
    }
}

/// `Title (2013)`, or the title alone for a show with no year.
pub fn heading(title: &str, year: Option<u16>) -> String {
    match year {
        Some(year) => format!("{title} ({year})"),
        None => title.to_owned(),
    }
}

/// How a resolution filter reads in a table.
pub fn resolution_label(filter: ResolutionFilter) -> String {
    match filter {
        ResolutionFilter::Any => "Any".to_owned(),
        ResolutionFilter::Only(resolution) => resolution.to_string(),
    }
}

/// One row of the list of shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub id: SeriesId,
    pub heading: String,
    pub network: String,
    pub status: String,
    pub had: u32,
    pub aired: u32,
    pub next: Option<When>,
    /// The title as the list sorts it: in lower case, without a leading `The`, `A` or `An`.
    by_title: String,
}

impl Line {
    pub fn of(show: ShowSummary) -> Self {
        Self {
            id: show.id,
            heading: heading(&show.title, show.year),
            by_title: sort_title(&show.title),
            network: show.network.unwrap_or_default(),
            status: show.status,
            had: show.had,
            aired: show.aired,
            next: show.next_air.map(When::of),
        }
    }

    /// The episodes that aired and have no file.
    fn missing(&self) -> u32 {
        self.aired.saturating_sub(self.had)
    }
}

/// A title as a list sorts it: in lower case, without a leading `The`, `A` or `An`, so that The
/// Office is among the Os.
pub fn sort_title(title: &str) -> String {
    let lower = title.trim().to_lowercase();
    ["the ", "a ", "an "]
        .iter()
        .find_map(|article| lower.strip_prefix(article))
        .map_or(lower.clone(), |rest| rest.trim_start().to_owned())
}

/// What the list of shows can be sorted by: a header of its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Title,
    Status,
    /// The episodes that aired and have no file.
    Missing,
    /// When the next episode airs.
    Next,
}

impl SortKey {
    const ALL: [Self; 4] = [Self::Title, Self::Status, Self::Missing, Self::Next];

    /// The word of the address: `?sort=missing`.
    fn word(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Status => "status",
            Self::Missing => "missing",
            Self::Next => "next",
        }
    }

    /// The way a first click sorts: the most missing first, the rest from the start.
    fn first(self) -> Sort {
        Sort {
            key: self,
            descending: self == Self::Missing,
        }
    }
}

/// How the list of shows is sorted: by title from A unless the address says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        SortKey::Title.first()
    }
}

/// A header of the list that sorts it: where its link goes, and `aria-sort` for the one the list
/// is sorted by (empty for the others).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub href: String,
    pub aria: &'static str,
}

impl Sort {
    /// The sort `?sort=` names: a key, after a `-` for the other way. Anything else is the
    /// default.
    pub fn parse(text: &str) -> Self {
        let (descending, word) = match text.strip_prefix('-') {
            Some(word) => (true, word),
            None => (false, text),
        };
        SortKey::ALL
            .into_iter()
            .find(|key| key.word() == word)
            .map_or_else(Self::default, |key| Self { key, descending })
    }

    /// The value of `?sort=` that names this sort.
    fn value(self) -> String {
        format!(
            "{}{}",
            if self.descending { "-" } else { "" },
            self.key.word()
        )
    }

    /// The header of `key` while the list is sorted this way: a second click turns the way.
    pub fn header(self, base: &str, key: SortKey) -> Header {
        let (next, aria) = if self.key == key {
            let aria = if self.descending {
                "descending"
            } else {
                "ascending"
            };
            (
                Self {
                    key,
                    descending: !self.descending,
                },
                aria,
            )
        } else {
            (key.first(), "")
        };
        Header {
            href: format!("{base}/series?sort={}", next.value()),
            aria,
        }
    }

    /// `lines` in this order. A show with nothing to come is after those with a date whichever
    /// way, and a tie is by title.
    pub fn apply(self, lines: &mut [Line]) {
        lines.sort_by(|a, b| {
            let by_title = a.by_title.cmp(&b.by_title).then(a.id.cmp(&b.id));
            let key = match self.key {
                SortKey::Title => a.by_title.cmp(&b.by_title),
                SortKey::Status => a.status.to_lowercase().cmp(&b.status.to_lowercase()),
                SortKey::Missing => a.missing().cmp(&b.missing()),
                SortKey::Next => match (&a.next, &b.next) {
                    (Some(a), Some(b)) => a.secs.cmp(&b.secs),
                    (Some(_), None) => return std::cmp::Ordering::Less,
                    (None, Some(_)) => return std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                },
            };
            let key = if self.descending { key.reverse() } else { key };
            key.then(by_title)
        });
    }
}

/// An episode of a page that lists episodes across shows: Wanted and Upcoming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcrossLine {
    pub id: EpisodeId,
    pub show: SeriesId,
    /// `Title (Year)` of the show.
    pub heading: String,
    /// `S01E02`.
    pub code: String,
    pub title: String,
    pub aired: Option<When>,
    pub state: State,
    pub search: SearchButton,
}

impl AcrossLine {
    /// `finished` holds the jobs in history, and `searching` the searches that wait.
    pub fn of(
        row: AcrossRow,
        now: Timestamp,
        finished: &HashSet<NzoId>,
        searching: &Searching,
    ) -> Self {
        let code = format!("S{:02}E{:02}", row.season, row.number);
        let label = format!("{code} {}", row.title).trim_end().to_owned();
        let state = episode_state(row.aired, true, None, row.live.as_ref(), now);
        Self {
            id: row.id,
            show: row.series,
            heading: heading(&row.show, row.year),
            search: SearchButton::of(SeriesTarget::Episode(row.series, row.id), &label, searching),
            code,
            title: row.title,
            aired: row.aired.map(When::of),
            state: State::of(&state, finished, row.last.as_ref()),
        }
    }
}

/// How many episodes a list of them across shows has, as its count line says it.
pub fn episodes_count(count: u32, what: &str) -> String {
    format!("{count} {what}")
}

/// How many shows are watched, as the list's count line says it.
pub fn count_text(shows: usize) -> String {
    format!("{shows} series")
}

/// One choice of a select: the value a form posts, what the person reads, and what it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice<T> {
    pub value: &'static str,
    pub label: &'static str,
    pub means: T,
}

const fn choice<T>(value: &'static str, label: &'static str, means: T) -> Choice<T> {
    Choice {
        value,
        label,
        means,
    }
}

/// The resolutions a show can be wanted in, in the order the select lists them. `Any` is first
/// and the default.
pub const RESOLUTIONS: [Choice<ResolutionFilter>; 6] = [
    choice("any", "Any", ResolutionFilter::Any),
    choice("2160p", "2160p", ResolutionFilter::Only(Resolution::R2160)),
    choice("1080p", "1080p", ResolutionFilter::Only(Resolution::R1080)),
    choice("720p", "720p", ResolutionFilter::Only(Resolution::R720)),
    choice("576p", "576p", ResolutionFilter::Only(Resolution::R576)),
    choice("480p", "480p", ResolutionFilter::Only(Resolution::R480)),
];

/// Which episodes a new show monitors, in the order the select lists them. `All` is the default.
pub const MONITORS: [Choice<Monitor>; 3] = [
    choice("all", "All", Monitor::All),
    choice("future", "Future", Monitor::Future),
    choice("none", "None", Monitor::None),
];

/// What the choice of `choices` that a form posts as `value` means, if one is.
fn chosen<T: Copy>(choices: &[Choice<T>], value: &str) -> Option<T> {
    choices
        .iter()
        .find(|choice| choice.value == value)
        .map(|choice| choice.means)
}

/// The filter a form's `resolution` names: one of [`RESOLUTIONS`], nothing else (`unknown` is a
/// resolution to the filter, and no choice of the select).
pub fn resolution(value: &str) -> Option<ResolutionFilter> {
    chosen(&RESOLUTIONS, value)
}

/// What a form's `monitor` names: one of [`MONITORS`].
pub fn monitor(value: &str) -> Option<Monitor> {
    chosen(&MONITORS, value)
}

/// One row of the results of a search of TVmaze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub tvmaze: u32,
    pub title: String,
    pub year: String,
    pub network: String,
    pub status: String,
    /// The show's page on TVmaze.
    pub link: String,
    /// The show's number here, when it is watched already: its row links to it.
    pub watched: Option<SeriesId>,
}

/// How many shows a search found, as the results' count line says it.
pub fn hits_count(hits: usize) -> String {
    match hits {
        1 => "1 show".to_owned(),
        hits => format!("{hits} shows"),
    }
}

impl Hit {
    /// `watched` is the show's number here, if it is watched already.
    pub fn of(hit: ShowHit, watched: Option<SeriesId>) -> Self {
        let show = hit.show;
        Self {
            watched,
            tvmaze: show.id,
            title: show.name,
            year: show
                .premiered
                .map(|date| date.year().to_string())
                .unwrap_or_default(),
            network: show.network.unwrap_or_default(),
            status: show.status.unwrap_or_default(),
            link: format!("{TVMAZE_SHOW}{}", show.id),
        }
    }
}

/// Where a job is listed: the queue while it runs, history after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    Queue,
    History,
}

impl Listed {
    /// Where the job of `job` is, by the jobs that are in history.
    pub fn of(job: &NzoId, finished: &HashSet<NzoId>) -> Self {
        if finished.contains(job) {
            Self::History
        } else {
            Self::Queue
        }
    }

    /// The page that lists it.
    pub fn page(self) -> &'static str {
        match self {
            Self::Queue => "/queue",
            Self::History => "/history",
        }
    }

    /// The word a poller's address names it by.
    pub fn key(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::History => "history",
        }
    }
}

/// What an episode is, as its cell says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    /// The word: `Unaired`, `Unmonitored`, `Wanted`, `Grabbed` or `Have`.
    pub word: &'static str,
    /// The class of the word, which sets its colour.
    pub look: &'static str,
    /// Where a grabbed episode's job is: the queue while it runs, history after, at its row.
    pub job: Option<String>,
    /// Where the job of a grabbed episode is listed, which the page's poller asks about.
    pub grab: Option<Listed>,
    /// What a file the episode has is.
    pub quality: Option<String>,
    /// Why the last grab of a wanted episode was blocked.
    pub note: Option<Note>,
}

/// Why the last grab of an episode that is wanted again was blocked, and where its job is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// `no video for S01E08`, `removed`, or for a job that failed the words History has for it:
    /// `Missing articles`.
    pub text: String,
    /// The job's row in History, while it is there.
    pub href: Option<String>,
}

/// The row in History of a settled grab's job, while it is there.
fn history_row(last: &SettledGrab) -> Option<String> {
    last.in_history
        .then(|| format!("/history#job-{}", last.nzo_id))
}

/// Why a release was blocked, in History's words when its job failed (D24).
fn reason_text(reason: &BlockReason) -> String {
    match reason {
        BlockReason::Failed(Some(kind)) => headline(*kind).to_owned(),
        BlockReason::Removed | BlockReason::Failed(None) | BlockReason::NoVideo(_) => {
            reason.to_string()
        }
    }
}

impl State {
    /// `last` is the grab the watcher settled last: what a Have row links to, and why a Wanted
    /// row is wanted again.
    fn of(state: &EpisodeState, finished: &HashSet<NzoId>, last: Option<&SettledGrab>) -> Self {
        let (word, look) = match state {
            EpisodeState::Unaired => ("Unaired", "unaired"),
            EpisodeState::Unmonitored => ("Unmonitored", "off"),
            EpisodeState::Wanted => ("Wanted", "wanted"),
            EpisodeState::Grabbed(_) => ("Grabbed", "grabbed"),
            EpisodeState::Have(_) => ("Have", "have"),
        };
        let grab = match state {
            EpisodeState::Grabbed(job) => Some((job, Listed::of(job, finished))),
            _ => None,
        };
        let job = match state {
            EpisodeState::Have(_) => last.and_then(history_row),
            _ => grab.map(|(job, listed)| format!("{}#job-{job}", listed.page())),
        };
        let note = match (state, last) {
            (
                EpisodeState::Wanted,
                Some(
                    last @ SettledGrab {
                        outcome: GrabOutcome::Blocked(reason),
                        ..
                    },
                ),
            ) => Some(Note {
                text: reason_text(reason),
                href: history_row(last),
            }),
            _ => None,
        };
        Self {
            word,
            look,
            job,
            note,
            grab: grab.map(|(_, listed)| listed),
            quality: match state {
                EpisodeState::Have(quality) => Some(quality.to_string()),
                _ => None,
            },
        }
    }
}

/// The searches that wait, by what each looks for.
pub type Searching = HashMap<SeriesTarget, SearchId>;

/// A Search button: what it asks for, and the search of it that waits, while one does. A waiting
/// search makes it busy, asking every two seconds whether its row of the queue has finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchButton {
    /// Where it posts: `/series/7/season/2/search`. Its busy form asks here too, with `?id=`.
    pub path: String,
    /// What it searches for, as its label and its notice say: `Season 2`, `S01E02 Pilot`.
    pub label: String,
    /// Whether it is the quiet kind of a row or a heading, and not the show's own.
    pub quiet: bool,
    /// The search of it that waits.
    pub waiting: Option<SearchId>,
}

impl SearchButton {
    fn of(target: SeriesTarget, label: &str, searching: &Searching) -> Self {
        let path = match target {
            SeriesTarget::Show(show) => format!("/series/{show}/search"),
            SeriesTarget::Season(show, number) => format!("/series/{show}/season/{number}/search"),
            SeriesTarget::Episode(show, id) => format!("/series/{show}/episode/{id}/search"),
        };
        Self {
            path,
            label: label.to_owned(),
            quiet: !matches!(target, SeriesTarget::Show(_)),
            waiting: searching.get(&target).copied(),
        }
    }

    /// The button's id, the same in each markup that replaces it, so that htmx keeps the focus
    /// on it: `search-series-7-season-2` for `/series/7/season/2/search`.
    pub fn dom_id(&self) -> String {
        let target = self.path.strip_suffix("/search").unwrap_or(&self.path);
        format!("search{}", target.replace('/', "-"))
    }
}

/// What a notice says a finished search came to: `Season 1: 2 grabbed`, `S01E02 Pilot: nothing
/// found` (the watcher's note), `The Office: nothing new`.
pub fn result_text(label: &str, result: &SearchResult) -> String {
    match (result.grabbed, result.note) {
        (0, Some(note)) => format!("{label}: {}", note.as_str()),
        (0, None) => format!("{label}: nothing new"),
        (grabbed, _) => format!("{label}: {grabbed} grabbed"),
    }
}

/// One row of a season's table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    pub id: EpisodeId,
    pub show: SeriesId,
    /// `None` for a special TVmaze gives no number, which has no button: it is never wanted.
    pub number: Option<u16>,
    pub title: String,
    /// What a button of the row says it is for: `S01E02 Pilot`.
    pub name: String,
    pub aired: Option<When>,
    pub monitored: bool,
    pub state: State,
    /// Its Search: none for an episode that has not aired, is here, or has no number.
    pub search: Option<SearchButton>,
    /// Where its file is, below the library.
    pub file: Option<String>,
    /// Whether it counts among the aired of its season (see `counts_as_aired`).
    counted: bool,
    /// Whether there is nothing to do for it: it is had, or it aired and is not looked for.
    idle: bool,
}

impl Episode {
    fn of(
        show: &SeriesRow,
        view: EpisodeView,
        now: Timestamp,
        finished: &HashSet<NzoId>,
        searching: &Searching,
    ) -> Self {
        let has = matches!(view.state, EpisodeState::Have(_));
        let name = format!("S{:02}E{:02} {}", view.season, view.number, view.title)
            .trim_end()
            .to_owned();
        Self {
            id: view.id,
            show: show.id,
            number: Some(view.number),
            search: (view.state != EpisodeState::Unaired && !has).then(|| {
                SearchButton::of(SeriesTarget::Episode(show.id, view.id), &name, searching)
            }),
            name,
            counted: counts_as_aired(view.aired, true, has, now),
            idle: is_idle(&view.state),
            title: view.title,
            aired: view.aired.map(When::of),
            monitored: view.monitored,
            state: State::of(&view.state, finished, view.last.as_ref()),
            file: view.file.map(|path| path.display().to_string()),
        }
    }

    fn special(show: SeriesId, view: SpecialView, finished: &HashSet<NzoId>) -> Self {
        Self {
            id: view.id,
            show,
            number: None,
            name: format!("S{:02} {}", view.season, view.title)
                .trim_end()
                .to_owned(),
            counted: matches!(view.state, EpisodeState::Have(_)),
            idle: is_idle(&view.state),
            title: view.title,
            aired: view.aired.map(When::of),
            monitored: false,
            state: State::of(&view.state, finished, None),
            search: None,
            file: None,
        }
    }
}

/// Whether an episode in `state` leaves nothing to do: it is had, or it aired and is not looked
/// for. One that is wanted, grabbed or still to air is something to watch.
fn is_idle(state: &EpisodeState) -> bool {
    matches!(state, EpisodeState::Have(_) | EpisodeState::Unmonitored)
}

/// A season: its heading with what it has, and its episodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Season {
    pub show: SeriesId,
    pub number: u16,
    /// `Season 3`, or `Specials` for season 0.
    pub name: String,
    /// How many of its episodes have a file.
    pub had: usize,
    /// How many have aired and have a number, or have a file.
    pub aired: usize,
    /// Whether every episode of it that has a number is monitored.
    pub monitored: bool,
    /// Whether it is shown folded under its heading: nothing is to do for any of its episodes.
    pub folded: bool,
    /// Its Search, with its Monitored, where it has an episode with a number for them to act on:
    /// the specials can be only specials with none.
    pub search: Option<SearchButton>,
    pub episodes: Vec<Episode>,
}

impl Season {
    /// The season `number` of `show`, of its episodes in order.
    fn of(show: SeriesId, number: u16, episodes: Vec<Episode>, searching: &Searching) -> Self {
        let numbered = || episodes.iter().filter(|episode| episode.number.is_some());
        let name = match number {
            0 => "Specials".to_owned(),
            number => format!("Season {number}"),
        };
        Self {
            show,
            number,
            search: numbered()
                .next()
                .map(|_| SearchButton::of(SeriesTarget::Season(show, number), &name, searching)),
            name,
            had: episodes
                .iter()
                .filter(|episode| episode.state.word == "Have")
                .count(),
            aired: episodes.iter().filter(|episode| episode.counted).count(),
            monitored: numbered().all(|episode| episode.monitored),
            folded: episodes.iter().all(|episode| episode.idle),
            episodes,
        }
    }

    /// The count the heading shows: `3/10`.
    pub fn count(&self) -> String {
        format!("{}/{}", self.had, self.aired)
    }
}

/// A show with its seasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    pub id: SeriesId,
    pub title: String,
    pub heading: String,
    pub network: String,
    pub status: String,
    pub resolution: ResolutionFilter,
    pub monitored: bool,
    pub had: usize,
    pub aired: usize,
    /// The show's page on TVmaze.
    pub link: String,
    pub tvmaze: u32,
    /// The Search of the whole show.
    pub search: SearchButton,
    pub seasons: Vec<Season>,
}

impl Show {
    /// `finished` holds the jobs that are in history, which a grabbed episode links to there and
    /// not in the queue, and `searching` the searches of the show that wait.
    pub fn of(
        detail: ShowDetail,
        now: Timestamp,
        finished: &HashSet<NzoId>,
        searching: &Searching,
    ) -> Self {
        let show = detail.show;
        let episodes = detail.episodes.into_iter().map(|view| {
            (
                view.season,
                Episode::of(&show, view, now, finished, searching),
            )
        });
        let specials = detail
            .specials
            .into_iter()
            .map(|view| (0, Episode::special(show.id, view, finished)));
        let seasons: Vec<Season> = by_season(episodes.chain(specials))
            .into_iter()
            .map(|(number, episodes)| Season::of(show.id, number, episodes, searching))
            .collect();
        Self {
            id: show.id,
            search: SearchButton::of(SeriesTarget::Show(show.id), &show.title, searching),
            heading: heading(&show.title, show.year),
            title: show.title,
            network: show.network.unwrap_or_default(),
            status: show.status,
            resolution: show.resolution,
            monitored: show.monitored,
            had: seasons.iter().map(|season| season.had).sum(),
            aired: seasons.iter().map(|season| season.aired).sum(),
            link: format!("{TVMAZE_SHOW}{}", show.tvmaze),
            tvmaze: show.tvmaze,
            seasons,
        }
    }

    /// The count the facts show: `3/10`.
    pub fn count(&self) -> String {
        format!("{}/{}", self.had, self.aired)
    }

    /// The choices of the resolution select, each with whether it is the show's.
    pub fn resolutions(&self) -> impl Iterator<Item = (Choice<ResolutionFilter>, bool)> {
        RESOLUTIONS
            .map(|choice| (choice, choice.means == self.resolution))
            .into_iter()
    }

    /// Where the page's poller asks, while an episode is grabbed: the grabbed rows, by where
    /// their jobs are listed (`/series/7/grabbed?queue=12,13&history=14`). `None` while none is.
    pub fn poll(&self) -> Option<String> {
        let lists: Vec<String> = [Listed::Queue, Listed::History]
            .into_iter()
            .filter_map(|listed| {
                let ids: Vec<String> = self
                    .episodes()
                    .filter(|episode| episode.state.grab == Some(listed))
                    .map(|episode| episode.id.to_string())
                    .collect();
                (!ids.is_empty()).then(|| format!("{}={}", listed.key(), ids.join(",")))
            })
            .collect();
        (!lists.is_empty()).then(|| format!("/series/{}/grabbed?{}", self.id, lists.join("&")))
    }

    /// Every episode, season by season.
    pub fn episodes(&self) -> impl Iterator<Item = &Episode> {
        self.seasons
            .iter()
            .flat_map(|season| season.episodes.iter())
    }

    /// The Search of `target`, where the show has one.
    pub fn search_of(&self, target: SeriesTarget) -> Option<&SearchButton> {
        match target {
            SeriesTarget::Show(_) => Some(&self.search),
            SeriesTarget::Season(_, number) => self.season(number)?.search.as_ref(),
            SeriesTarget::Episode(_, id) => self.episode(id)?.1.search.as_ref(),
        }
    }

    /// What a notice calls `target`, where the show has it.
    pub fn name_of(&self, target: SeriesTarget) -> Option<&str> {
        match target {
            SeriesTarget::Show(_) => Some(&self.title),
            SeriesTarget::Season(_, number) => Some(&self.season(number)?.name),
            SeriesTarget::Episode(_, id) => Some(&self.episode(id)?.1.name),
        }
    }

    /// The season with this number.
    pub fn season(&self, number: u16) -> Option<&Season> {
        self.seasons.iter().find(|season| season.number == number)
    }

    /// The episode with this id, and the season it is in.
    pub fn episode(&self, id: EpisodeId) -> Option<(&Season, &Episode)> {
        self.seasons.iter().find_map(|season| {
            season
                .episodes
                .iter()
                .find(|episode| episode.id == id)
                .map(|episode| (season, episode))
        })
    }
}

/// The episodes in seasons, the newest first and the specials (season 0) last, each season's in
/// the order they come in.
fn by_season(episodes: impl Iterator<Item = (u16, Episode)>) -> Vec<(u16, Vec<Episode>)> {
    let mut seasons: BTreeMap<u16, Vec<Episode>> = BTreeMap::new();
    for (season, episode) in episodes {
        seasons.entry(season).or_default().push(episode);
    }
    let specials = seasons.remove_entry(&0);
    seasons.into_iter().rev().chain(specials).collect()
}

/// The jobs that grabbed episodes of `detail`, each once: the ones to ask the store about.
pub fn grabs(detail: &ShowDetail) -> Vec<NzoId> {
    let mut seen = HashSet::new();
    let mut jobs = Vec::new();
    for episode in &detail.episodes {
        if let EpisodeState::Grabbed(job) = &episode.state
            && seen.insert(job.clone())
        {
            jobs.push(job.clone());
        }
    }
    jobs
}

#[cfg(test)]
mod tests {
    use fusenet_tv::{Quality, Resolution, Source};

    use super::*;
    use crate::domain::{FailKind, SearchNote};

    const NOW: Timestamp = Timestamp::from_secs(1_000_000);

    fn job(id: &str) -> NzoId {
        NzoId::parse(id).unwrap()
    }

    fn row() -> SeriesRow {
        SeriesRow {
            id: SeriesId::new(3),
            tvmaze: 526,
            tvdb: None,
            imdb: None,
            title: "The Office".to_owned(),
            year: Some(2005),
            status: "Ended".to_owned(),
            network: Some("NBC".to_owned()),
            country: Some("US".to_owned()),
            folder: "The Office (2005)".to_owned(),
            resolution: ResolutionFilter::Only(Resolution::R1080),
            monitored: true,
            monitor_new: true,
            added: Timestamp::from_secs(0),
            refreshed: None,
        }
    }

    fn view(
        id: i64,
        season: u16,
        number: u16,
        state: EpisodeState,
        monitored: bool,
    ) -> EpisodeView {
        EpisodeView {
            id: EpisodeId::new(id),
            season,
            number,
            title: format!("Episode {number}"),
            aired: Some(Timestamp::from_secs(NOW.secs() - 100)),
            monitored,
            state,
            last: None,
            file: None,
            search: None,
        }
    }

    fn detail(episodes: Vec<EpisodeView>) -> ShowDetail {
        ShowDetail {
            show: row(),
            episodes,
            specials: Vec::new(),
            search: None,
            season_searches: BTreeMap::new(),
        }
    }

    fn special(id: i64, season: u16, title: &str, state: EpisodeState) -> SpecialView {
        SpecialView {
            id: EpisodeId::new(id),
            season,
            title: title.to_owned(),
            aired: Some(Timestamp::from_secs(NOW.secs() - 100)),
            state,
        }
    }

    #[test]
    fn a_finished_search_says_what_it_grabbed_or_why_it_grabbed_nothing() {
        let result = |grabbed, note| SearchResult { grabbed, note };
        assert_eq!(
            result_text("Season 1", &result(2, None)),
            "Season 1: 2 grabbed"
        );
        assert_eq!(
            result_text("Season 1", &result(1, Some(SearchNote::NothingFound))),
            "Season 1: 1 grabbed",
            "what it grabbed says enough"
        );
        assert_eq!(
            result_text("S01E02 Pilot", &result(0, Some(SearchNote::NothingFound))),
            "S01E02 Pilot: nothing found"
        );
        assert_eq!(
            result_text("Season 1", &result(0, Some(SearchNote::NoIndexerAnswered))),
            "Season 1: no indexer answered"
        );
        assert_eq!(
            result_text("The Office", &result(0, None)),
            "The Office: nothing new"
        );
    }

    #[test]
    fn an_episode_that_has_not_aired_is_here_or_has_no_number_has_no_search_and_a_waiting_one_is_busy()
     {
        let target = SeriesTarget::Episode(SeriesId::new(3), EpisodeId::new(1));
        let searching = HashMap::from([(target, SearchId::new(9))]);
        let mut unaired = view(2, 1, 2, EpisodeState::Unaired, true);
        unaired.aired = Some(Timestamp::from_secs(NOW.secs() + 100));
        let mut shown = detail(vec![view(1, 1, 1, EpisodeState::Wanted, true), unaired]);
        shown.specials = vec![special(3, 1, "Special", EpisodeState::Unmonitored)];
        let quality = Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        };
        let had = view(4, 1, 4, EpisodeState::Have(quality), true);
        shown.episodes.push(had);
        let show = Show::of(shown, NOW, &HashSet::new(), &searching);
        let search = |id: i64| show.episode(EpisodeId::new(id)).unwrap().1.search.clone();
        assert_eq!(
            search(1),
            Some(SearchButton {
                path: "/series/3/episode/1/search".to_owned(),
                label: "S01E01 Episode 1".to_owned(),
                quiet: true,
                waiting: Some(SearchId::new(9)),
            })
        );
        assert_eq!(search(1).unwrap().dom_id(), "search-series-3-episode-1");
        assert_eq!(search(2), None, "unaired");
        assert_eq!(search(3), None, "no number");
        assert_eq!(search(4), None, "here");
        assert_eq!(show.search.path, "/series/3/search");
        assert!(!show.search.quiet);
        assert_eq!(show.search.waiting, None);
        assert_eq!(show.search_of(target), search(1).as_ref());
    }

    #[test]
    fn a_title_sorts_without_its_article_and_in_any_case() {
        assert_eq!(sort_title("The Office"), "office");
        assert_eq!(sort_title("A Touch of Frost"), "touch of frost");
        assert_eq!(sort_title("An Idiot Abroad"), "idiot abroad");
        assert_eq!(
            sort_title("Theodosia"),
            "theodosia",
            "a word that begins The is no article"
        );
        assert_eq!(sort_title("Andor"), "andor");
        assert_eq!(sort_title("the  Wire "), "wire");
        assert_eq!(sort_title("The"), "the");
    }

    #[test]
    fn a_sort_is_read_from_the_address_and_each_header_links_to_the_next() {
        assert_eq!(Sort::parse(""), Sort::default());
        assert_eq!(Sort::parse("nonsense"), Sort::default());
        assert_eq!(Sort::parse("--title"), Sort::default());
        assert_eq!(
            Sort::parse("-next"),
            Sort {
                key: SortKey::Next,
                descending: true
            }
        );
        let by_title = Sort::default();
        assert_eq!(
            by_title.header("/base", SortKey::Title),
            Header {
                href: "/base/series?sort=-title".to_owned(),
                aria: "ascending"
            }
        );
        assert_eq!(
            by_title.header("", SortKey::Missing),
            Header {
                href: "/series?sort=-missing".to_owned(),
                aria: ""
            },
            "the most missing first, on a first click"
        );
        assert_eq!(
            Sort::parse("-missing").header("", SortKey::Missing),
            Header {
                href: "/series?sort=missing".to_owned(),
                aria: "descending"
            }
        );
    }

    #[test]
    fn the_count_of_a_search_says_how_many_shows_it_found() {
        assert_eq!(hits_count(0), "0 shows");
        assert_eq!(hits_count(1), "1 show");
        assert_eq!(hits_count(10), "10 shows");
    }

    #[test]
    fn a_title_has_its_year_when_it_has_one() {
        assert_eq!(heading("Severance", Some(2022)), "Severance (2022)");
        assert_eq!(heading("Severance", None), "Severance");
    }

    #[test]
    fn a_time_is_written_in_utc_to_the_minute() {
        let when = When::of(Timestamp::from_secs(1_700_000_000));
        assert_eq!(when.iso, "2023-11-14T22:13:20Z");
        assert_eq!(when.text, "2023-11-14 22:13 UTC");
        assert_eq!(when.secs, 1_700_000_000);
    }

    #[test]
    fn the_count_of_the_list_says_how_many_shows_there_are() {
        assert_eq!(count_text(0), "0 series");
        assert_eq!(count_text(1), "1 series");
        assert_eq!(count_text(12), "12 series");
    }

    #[test]
    fn a_form_names_one_of_the_resolutions_on_offer_and_nothing_else() {
        assert_eq!(resolution("any"), Some(ResolutionFilter::Any));
        assert_eq!(
            resolution("1080p"),
            Some(ResolutionFilter::Only(Resolution::R1080))
        );
        for choice in RESOLUTIONS {
            assert_eq!(
                choice.value.parse::<ResolutionFilter>().ok(),
                Some(choice.means),
                "{} is the filter's own spelling",
                choice.value
            );
            assert_eq!(resolution(choice.value), Some(choice.means));
        }
        for value in ["", "unknown", "1080", "Any", "4k", "1080p "] {
            assert_eq!(resolution(value), None, "{value:?}");
        }
    }

    #[test]
    fn a_form_names_one_of_the_monitors_on_offer_and_nothing_else() {
        assert_eq!(monitor("all"), Some(Monitor::All));
        assert_eq!(monitor("future"), Some(Monitor::Future));
        assert_eq!(monitor("none"), Some(Monitor::None));
        for choice in MONITORS {
            assert_eq!(monitor(choice.value), Some(choice.means));
        }
        for value in ["", "All", "everything", "some"] {
            assert_eq!(monitor(value), None, "{value:?}");
        }
    }

    #[test]
    fn a_season_counts_what_it_has_of_what_has_aired() {
        let quality = Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        };
        let aired = Some(Timestamp::from_secs(NOW.secs() - 100));
        let mut unaired = view(5, 1, 5, EpisodeState::Unaired, true);
        unaired.aired = Some(Timestamp::from_secs(NOW.secs() + 100));
        let episodes = vec![
            view(1, 1, 1, EpisodeState::Have(quality), true),
            view(2, 1, 2, EpisodeState::Wanted, true),
            view(3, 1, 3, EpisodeState::Unmonitored, false),
            view(
                4,
                1,
                4,
                EpisodeState::Grabbed(job("SABnzbd_nzo_aaaaaaaa")),
                true,
            ),
            unaired,
            EpisodeView {
                aired,
                ..view(6, 1, 6, EpisodeState::Have(quality), false)
            },
        ];
        let show = Show::of(detail(episodes), NOW, &HashSet::new(), &HashMap::new());
        let season = show.season(1).unwrap();
        assert_eq!(season.had, 2);
        assert_eq!(
            season.aired, 5,
            "two files, a wanted episode, a grabbed one and one nobody monitors"
        );
        assert_eq!(season.count(), "2/5");
        assert!(!season.monitored, "one episode is not monitored");
        assert_eq!(season.name, "Season 1");
    }

    #[test]
    fn a_season_with_nothing_to_do_is_folded() {
        let quality = Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        };
        let job = job("SABnzbd_nzo_aaaaaaaa");
        let folded = |states: Vec<EpisodeState>| {
            let episodes = states
                .into_iter()
                .enumerate()
                .map(|(at, state)| {
                    let number = u16::try_from(at).unwrap() + 1;
                    view(i64::from(number), 1, number, state, true)
                })
                .collect();
            Show::of(detail(episodes), NOW, &HashSet::new(), &HashMap::new()).seasons[0].folded
        };
        assert!(folded(vec![
            EpisodeState::Have(quality),
            EpisodeState::Unmonitored
        ]));
        for busy in [
            EpisodeState::Wanted,
            EpisodeState::Grabbed(job),
            EpisodeState::Unaired,
        ] {
            assert!(
                !folded(vec![EpisodeState::Have(quality), busy.clone()]),
                "{busy:?}"
            );
        }
    }

    #[test]
    fn season_zero_is_the_specials() {
        let show = Show::of(
            detail(vec![view(1, 0, 1, EpisodeState::Wanted, true)]),
            NOW,
            &HashSet::new(),
            &HashMap::new(),
        );
        assert_eq!(show.seasons[0].name, "Specials");
        assert!(show.seasons[0].search.is_some());
    }

    #[test]
    fn a_special_with_no_number_is_among_the_specials_and_counts_only_with_a_file() {
        let quality = Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        };
        let mut shown = detail(vec![view(1, 4, 1, EpisodeState::Wanted, true)]);
        shown.specials = vec![
            special(2, 4, "The Abominable Bride", EpisodeState::Unmonitored),
            special(3, 2, "Kept", EpisodeState::Have(quality)),
        ];
        let show = Show::of(shown, NOW, &HashSet::new(), &HashMap::new());
        let names: Vec<&str> = show.seasons.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Season 4", "Specials"], "the specials last");
        let specials = &show.seasons[1];
        assert!(
            specials.search.is_none(),
            "no button acts on season 0, which has none"
        );
        assert_eq!(
            specials
                .episodes
                .iter()
                .map(|e| (e.number, e.name.as_str()))
                .collect::<Vec<_>>(),
            [(None, "S04 The Abominable Bride"), (None, "S02 Kept")]
        );
        assert_eq!(
            specials.count(),
            "1/1",
            "the file counts, the unmonitored one not"
        );
        assert_eq!(show.season(4).unwrap().count(), "0/1");
        assert_eq!(show.count(), "1/2");
    }

    #[test]
    fn a_grabbed_episode_links_to_its_job_in_the_queue_or_in_history() {
        let running = job("SABnzbd_nzo_aaaaaaaa");
        let done = job("SABnzbd_nzo_bbbbbbbb");
        let finished = HashSet::from([done.clone()]);
        let at = |state: EpisodeState| State::of(&state, &finished, None);
        assert_eq!(
            at(EpisodeState::Grabbed(running)).job.as_deref(),
            Some("/queue#job-SABnzbd_nzo_aaaaaaaa")
        );
        assert_eq!(
            at(EpisodeState::Grabbed(done)).job.as_deref(),
            Some("/history#job-SABnzbd_nzo_bbbbbbbb")
        );
        for state in [
            EpisodeState::Unaired,
            EpisodeState::Unmonitored,
            EpisodeState::Wanted,
        ] {
            assert_eq!(at(state).job, None);
        }
    }

    #[test]
    fn a_state_says_its_word_and_a_file_its_quality() {
        let finished = HashSet::new();
        let quality = Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        };
        let have = State::of(&EpisodeState::Have(quality), &finished, None);
        assert_eq!((have.word, have.look), ("Have", "have"));
        assert_eq!(have.quality.as_deref(), Some("1080p WEB-DL"));
        for (state, word) in [
            (EpisodeState::Unaired, "Unaired"),
            (EpisodeState::Unmonitored, "Unmonitored"),
            (EpisodeState::Wanted, "Wanted"),
        ] {
            let seen = State::of(&state, &finished, None);
            assert_eq!(seen.word, word);
            assert_eq!(seen.quality, None);
            assert_eq!(seen.grab, None);
        }
        assert_eq!(
            State::of(
                &EpisodeState::Grabbed(job("SABnzbd_nzo_aaaaaaaa")),
                &finished,
                None
            )
            .grab,
            Some(Listed::Queue)
        );
    }

    #[test]
    fn a_wanted_row_says_why_its_last_grab_was_blocked_and_a_have_row_links_to_its_job() {
        let finished = HashSet::new();
        let quality = Quality {
            resolution: Resolution::R720,
            source: Source::Tv,
        };
        let settled = |outcome: GrabOutcome, in_history: bool| SettledGrab {
            nzo_id: job("SABnzbd_nzo_cccccccc"),
            outcome,
            in_history,
        };
        let blocked = settled(
            GrabOutcome::Blocked(BlockReason::NoVideo("S01E08".to_owned())),
            true,
        );
        let wanted = State::of(&EpisodeState::Wanted, &finished, Some(&blocked));
        assert_eq!(
            wanted.note,
            Some(Note {
                text: "no video for S01E08".to_owned(),
                href: Some("/history#job-SABnzbd_nzo_cccccccc".to_owned())
            })
        );
        assert_eq!(wanted.job, None);
        let gone = settled(GrabOutcome::Blocked(BlockReason::Removed), false);
        assert_eq!(
            State::of(&EpisodeState::Wanted, &finished, Some(&gone)).note,
            Some(Note {
                text: "removed".to_owned(),
                href: None
            })
        );
        for (kind, text) in [
            (Some(FailKind::Incomplete), "Missing articles"),
            (Some(FailKind::Script), "Script failed"),
            (None, "failed"),
        ] {
            let failed = settled(GrabOutcome::Blocked(BlockReason::Failed(kind)), true);
            let shown = State::of(&EpisodeState::Wanted, &finished, Some(&failed));
            assert_eq!(shown.note.unwrap().text, text);
        }
        let imported = settled(GrabOutcome::Imported, true);
        assert_eq!(
            State::of(&EpisodeState::Wanted, &finished, Some(&imported)).note,
            None,
            "an imported grab is no reason"
        );
        let have = State::of(&EpisodeState::Have(quality), &finished, Some(&imported));
        assert_eq!(
            have.job.as_deref(),
            Some("/history#job-SABnzbd_nzo_cccccccc")
        );
        assert_eq!(have.note, None);
        assert_eq!(
            State::of(
                &EpisodeState::Have(quality),
                &finished,
                Some(&settled(GrabOutcome::Imported, false))
            )
            .job,
            None,
            "a job no longer in history has no row to link to"
        );
        for other in [EpisodeState::Unmonitored, EpisodeState::Unaired] {
            let seen = State::of(&other, &finished, Some(&blocked));
            assert_eq!((seen.note, seen.job), (None, None), "{other:?}");
        }
    }

    #[test]
    fn the_poller_names_the_grabbed_rows_by_where_their_jobs_are_and_nothing_else() {
        let running = job("SABnzbd_nzo_aaaaaaaa");
        let done = job("SABnzbd_nzo_bbbbbbbb");
        let finished = HashSet::from([done.clone()]);
        let show = Show::of(
            detail(vec![
                view(1, 1, 1, EpisodeState::Grabbed(running.clone()), true),
                view(2, 1, 2, EpisodeState::Wanted, true),
                view(3, 2, 1, EpisodeState::Grabbed(done), true),
                view(4, 2, 2, EpisodeState::Grabbed(running), true),
            ]),
            NOW,
            &finished,
            &HashMap::new(),
        );
        assert_eq!(
            show.poll().as_deref(),
            Some("/series/3/grabbed?queue=4,1&history=3"),
            "the newest season's rows first, as the page has them"
        );
        let idle = Show::of(
            detail(vec![view(1, 1, 1, EpisodeState::Wanted, true)]),
            NOW,
            &finished,
            &HashMap::new(),
        );
        assert_eq!(idle.poll(), None);
    }

    #[test]
    fn a_show_finds_its_seasons_and_episodes_and_counts_all_of_them() {
        let detail = detail(vec![
            view(1, 1, 1, EpisodeState::Wanted, true),
            view(2, 1, 2, EpisodeState::Wanted, true),
            view(3, 2, 1, EpisodeState::Wanted, false),
        ]);
        let show = Show::of(detail, NOW, &HashSet::new(), &HashMap::new());
        assert_eq!(show.heading, "The Office (2005)");
        let chosen: Vec<&str> = show
            .resolutions()
            .filter(|(_, chosen)| *chosen)
            .map(|(choice, _)| choice.value)
            .collect();
        assert_eq!(chosen, ["1080p"]);
        assert_eq!(show.link, "https://www.tvmaze.com/shows/526");
        assert_eq!(
            show.count(),
            "0/3",
            "the episode of season 2 aired, though it is not monitored"
        );
        assert_eq!(
            show.seasons
                .iter()
                .map(|season| (season.number, season.episodes.len(), season.monitored))
                .collect::<Vec<_>>(),
            [(2, 1, false), (1, 2, true)],
            "the episodes in their seasons, the newest season first"
        );
        assert_eq!(show.season(2).map(|season| season.number), Some(2));
        assert!(show.season(3).is_none());
        let (season, episode) = show.episode(EpisodeId::new(3)).unwrap();
        assert_eq!((season.number, episode.number), (2, Some(1)));
        assert_eq!(episode.name, "S02E01 Episode 1");
        assert!(show.episode(EpisodeId::new(9)).is_none());
    }

    #[test]
    fn the_jobs_of_a_show_are_each_listed_once() {
        let pack = job("SABnzbd_nzo_aaaaaaaa");
        let other = job("SABnzbd_nzo_bbbbbbbb");
        let detail = detail(vec![
            view(1, 1, 1, EpisodeState::Grabbed(pack.clone()), true),
            view(2, 1, 2, EpisodeState::Grabbed(pack.clone()), true),
            view(3, 1, 3, EpisodeState::Wanted, true),
            view(4, 1, 4, EpisodeState::Grabbed(other.clone()), true),
        ]);
        assert_eq!(grabs(&detail), [pack, other]);
    }
}
