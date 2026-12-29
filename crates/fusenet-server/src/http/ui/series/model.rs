//! The Series pages as they show: what the service reads (`ShowSummary`, `ShowDetail`, a TVmaze
//! hit) turned into the lines, seasons and cells a template prints. Everything here is a pure
//! function of what it is given, so a page, a fragment a button answers with and the tests all
//! say the same thing.
//!
//! ```text
//!   Series::list   ──► Line                      one row of /series
//!   Series::lookup ──► Hit                       one row of the results of /series/add
//!   Series::detail ──► Show ─► Season ─► Episode  /series/{id}, a season, one row of it
//!                      └────► Group ───► Episode  a show of /series/wanted, with what it wants
//!   Series::upcoming ──► AcrossLine              one row of /series/upcoming
//! ```

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};

use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::profile::Profile;
use fusenet_tv::tvmaze::ShowHit;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{AirDate, Resolution, Scheme};

use crate::add::name::display_release;
use crate::domain::{
    BlockReason, EpisodeId, EpisodeState, GrabOutcome, Monitor, NzoId, Priority, SearchId,
    SearchNote, SeriesId, SeriesTarget, Timestamp, TitleId, TitleSource, counts_as_aired,
};
use crate::http::date::iso8601;
use crate::http::ui::fmt::{PathBreaks, path_breaks};
use crate::http::ui::queue::model::QueueState;
use crate::series::{EpisodeView, ShowDetail, ShowSummary, SpecialView, Standing, TitleView};
use crate::store::{AcrossRow, LastSearch, SearchResult, SeriesRow, SettledGrab};

use super::live::{Digest, name_rows, name_searches};

/// Where a show is on TVmaze, by its id there.
const TVMAZE_SHOW: &str = "https://www.tvmaze.com/shows/";

/// Where TVmaze is, for the credit its data asks for.
pub const TVMAZE: &str = "https://www.tvmaze.com/";

/// A retained release on either title page. The button sends row numbers only.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Undo {
    pub id: i64,
    pub path: String,
    pub label: String,
    pub until: When,
}

impl Undo {
    pub(crate) fn of(pair: crate::store::Upgrade) -> Self {
        use crate::store::Owner;
        let item = match pair.owner {
            Owner::Movie(id) => format!("/movies/{id}"),
            Owner::Episode(show, id) => format!("/series/{show}/episode/{id}"),
        };
        let until = pair
            .moved
            .secs()
            .saturating_add(crate::collect::replaced::KEPT_SECS);
        Self {
            id: pair.id,
            path: format!("{item}/undo/{}", pair.id),
            label: pair
                .release
                .as_deref()
                .map(display_release)
                // A path separator is a password delimiter only in release names.
                .unwrap_or_else(|| pair.old.path.display().to_string()),
            until: When::of(Timestamp::from_secs(until)),
        }
    }
}

/// An instant as a `<time>` writes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct When {
    /// Seconds since 1970, which the page's script writes in the visitor's own time. The start of the
    /// day in UTC when only a day is known.
    pub secs: i64,
    /// Whether it is a moment, and not a day, which is the same day everywhere.
    pub timed: bool,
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
            timed: true,
            iso,
            text,
        }
    }

    /// When an episode airs: the day alone when TVmaze gives it no time.
    pub fn of_air(aired: Option<Timestamp>, only_day: Option<AirDate>) -> Option<Self> {
        match only_day {
            Some(day) => Some(Self {
                secs: day.unix(),
                timed: false,
                iso: day.to_string(),
                text: day.to_string(),
            }),
            None => aired.map(Self::of),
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
        ResolutionFilter::Custom(_) => resolution_label(filter.base().clone()),
        ResolutionFilter::Profile(profile) => profile.label().to_owned(),
        ResolutionFilter::Only(resolution) => resolution.to_string(),
    }
}

/// How what a show is wanted in reads in a notice.
pub fn wish_label(wish: Wish) -> String {
    let resolution = resolution_label(wish.resolution);
    if wish.upgrade {
        format!("up to {resolution}")
    } else {
        resolution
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
            next: When::of_air(show.next_air, show.next_day),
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
    pub(super) fn value(self) -> String {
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

/// An episode of Upcoming, which lists episodes across shows.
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
}

impl AcrossLine {
    pub fn of(row: AcrossRow) -> Self {
        Self {
            id: row.id,
            show: row.series,
            heading: heading(&row.show, row.year),
            code: code(row.season, row.number),
            title: row.title,
            aired: When::of_air(row.aired, row.only_day),
        }
    }
}

/// `S01E02`.
fn code(season: u16, number: u16) -> String {
    format!("S{season:02}E{number:02}")
}

/// How many episodes are wanted, as the list's count line says it.
pub fn wanted_count(episodes: u32) -> String {
    format!("{episodes} wanted")
}

/// How many episodes air soon, as the list's count line says it, which says how soon.
pub fn upcoming_count(episodes: usize, days: i64) -> String {
    format!("{episodes} in {days} days")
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

const fn profile(p: Profile) -> Choice<ResolutionFilter> {
    choice(p.key(), p.label(), ResolutionFilter::Profile(p))
}

/// The resolutions a show can be wanted in, in the order the select lists them. `Any` is first
/// and the default.
pub const RESOLUTIONS: [Choice<ResolutionFilter>; 11] = [
    choice("any", "Any", ResolutionFilter::Any),
    profile(Profile::Efficient),
    profile(Profile::Balanced),
    profile(Profile::High),
    profile(Profile::Uhd),
    profile(Profile::Maximum),
    choice("2160p", "2160p", ResolutionFilter::Only(Resolution::R2160)),
    choice("1080p", "1080p", ResolutionFilter::Only(Resolution::R1080)),
    choice("720p", "720p", ResolutionFilter::Only(Resolution::R720)),
    choice("576p", "576p", ResolutionFilter::Only(Resolution::R576)),
    choice("480p", "480p", ResolutionFilter::Only(Resolution::R480)),
];

/// How the releases of a show number its episodes, in the order the select lists them.
pub const NUMBERINGS: [Choice<Scheme>; 3] = [
    choice("seasons", "By season", Scheme::Seasons),
    choice("daily", "By air date", Scheme::Daily),
    choice("absolute", "By absolute number", Scheme::Absolute),
];

/// Which episodes a new show monitors, in the order the select lists them. `All` is the default.
pub const MONITORS: [Choice<Monitor>; 3] = [
    choice("all", "All", Monitor::All),
    choice("future", "Future", Monitor::Future),
    choice("none", "None", Monitor::None),
];

/// What the choice of `choices` that a form posts as `value` means, if one is.
fn chosen<T: Clone>(choices: &[Choice<T>], value: &str) -> Option<T> {
    choices
        .iter()
        .find(|choice| choice.value == value)
        .map(|choice| choice.means.clone())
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

/// Another title of a show, as its page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    pub id: TitleId,
    pub title: String,
    /// Who says it.
    pub source: &'static str,
    /// When a release that has it is the show.
    pub matches: &'static str,
}

impl Title {
    pub fn of(title: TitleView) -> Self {
        Self {
            id: title.id,
            title: title.title,
            source: match title.source {
                TitleSource::Tvmaze => "TVmaze",
                TitleSource::Person => "Added",
            },
            matches: match title.standing {
                Standing::Alone => "Always",
                Standing::WithId => "With ID",
                Standing::Never => "Never",
            },
        }
    }
}

/// The job that fetches an episode, as the page that lists it says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// The Queue's word for it, or History's: `Queued`, `Downloading`, `Completed`.
    pub word: &'static str,
    /// The kind of chip the word is (`chip--run`).
    pub look: &'static str,
    /// Why it stands still, when the Queue says why.
    pub note: String,
    /// Whether History now lists the job.
    finished: bool,
}

/// The jobs that fetch the episodes of a page.
pub type Jobs = HashMap<NzoId, Job>;

impl Job {
    const QUEUED: Self = Self {
        word: "Queued",
        look: "wait",
        note: String::new(),
        finished: false,
    };

    /// The job `id` as `queue` lists it. A job the queue does not have yet is `Queued`.
    pub fn queued(id: &NzoId, queue: &QueueState) -> Self {
        let Some(row) = queue.row(id) else {
            return Self::QUEUED;
        };
        let word = row.status_label();
        let waits_for_a_resume =
            word == "Queued" && queue.controls.paused && row.fixed.priority != Priority::Force;
        Self {
            word,
            look: match row.look() {
                "paused" => "hold",
                look => look,
            },
            note: match row.note() {
                note if note.is_empty() && waits_for_a_resume => "queue paused".to_owned(),
                note => note,
            },
            finished: false,
        }
    }

    /// The row of the job `id` on the page that lists it.
    pub(in crate::http::ui) fn row(&self, id: &NzoId) -> String {
        if self.finished {
            crate::http::ui::history::job_link(id)
        } else {
            format!("/queue#job-{id}")
        }
    }

    /// Why it stands still, when the Queue says why.
    pub(in crate::http::ui) fn notes(&self) -> Vec<Note> {
        (!self.note.is_empty())
            .then(|| Note::plain(self.note.clone()))
            .into_iter()
            .collect()
    }

    /// A job that is in history, and that the watcher has not settled yet.
    pub fn over(failed: bool) -> Self {
        Self {
            word: if failed { "Failed" } else { "Completed" },
            look: if failed { "bad" } else { "post" },
            note: String::new(),
            finished: true,
        }
    }
}

/// The job `id` of `jobs`. One that no page lists yet is queued.
pub(in crate::http::ui) fn job_of(jobs: &Jobs, id: &NzoId) -> Job {
    jobs.get(id).cloned().unwrap_or(Job::QUEUED)
}

/// What an episode is, as its cell says it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct State {
    /// The word: `Unaired`, `Unmonitored`, `Wanted`, `Have`, or for one that is being fetched the
    /// word of its job. Empty for a special nobody can monitor.
    pub word: &'static str,
    /// The class of the word: `have`, `wanted`, `coming`, `unaired` or `off`.
    pub look: &'static str,
    /// The kind of chip the word is. Empty for one that is as quiet as a fact.
    pub chip: &'static str,
    /// Where the job of an episode that is being fetched or is here is listed, at its row.
    pub job: Option<String>,
    /// What a file the episode has is: its resolution and its source, which may be nothing.
    pub quality: Option<(String, String)>,
    /// Another file for an episode that has one: the job that fetches it, or that it is asked for.
    pub next: Option<Next>,
    /// Why it is not here.
    pub notes: Vec<Note>,
}

/// Another file for an episode that has one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Next {
    /// The word of the job that fetches it, or `Replacing` while a person's ask has none.
    pub word: &'static str,
    /// The kind of chip the word is.
    pub chip: &'static str,
    /// Where the job is listed, at its row.
    pub job: Option<String>,
}

/// Why an episode is not here: why its last grab was blocked, why its job stands still, or what
/// became of the last search for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Note {
    /// `no video for S01E08`, `removed`, or for a job that failed the words History has for it:
    /// `Missing articles`. Of a search, `Not found` or `No indexer answered`.
    pub text: String,
    /// The job's row in History, while it is there.
    pub href: Option<String>,
    /// When it was, for a search.
    pub at: Option<When>,
}

impl Note {
    fn plain(text: String) -> Self {
        Self {
            text,
            href: None,
            at: None,
        }
    }

    /// What the last search for an episode that is not here came to. One that grabbed it says
    /// nothing: what became of the grab is said.
    fn of_search(search: &LastSearch) -> Option<Self> {
        let text = search.result.note?.said()?;
        Some(Self {
            at: Some(When::of(search.at)),
            ..Self::plain(text.to_owned())
        })
    }
}

/// The row in History of a settled grab's job, while it is there.
fn history_row(last: &SettledGrab) -> Option<String> {
    last.in_history
        .then(|| crate::http::ui::history::job_link(&last.nzo_id))
}

/// Why a release was blocked, in History's words when its job failed (D24).
fn reason_text(reason: &BlockReason) -> String {
    match reason {
        BlockReason::Failed(Some(kind)) => kind.headline().to_owned(),
        BlockReason::Removed | BlockReason::Failed(None) | BlockReason::NoVideo(_) => {
            reason.to_string()
        }
    }
}

impl State {
    /// `last` is the grab the watcher settled last: what a Have row links to if it brought the file, and why an episode is
    /// wanted again. `search` is the last search for it.
    fn of(
        state: &EpisodeState,
        jobs: &Jobs,
        last: Option<&SettledGrab>,
        search: Option<&LastSearch>,
    ) -> Self {
        let quiet = |word, look| Self {
            word,
            look,
            chip: "",
            job: None,
            quality: None,
            next: None,
            notes: Vec::new(),
        };
        let missing = || {
            let blocked = last.and_then(|last| match &last.outcome {
                GrabOutcome::Blocked(reason) => Some(Note {
                    href: history_row(last),
                    ..Note::plain(reason_text(reason))
                }),
                GrabOutcome::Imported => None,
            });
            blocked
                .into_iter()
                .chain(search.and_then(Note::of_search))
                .collect()
        };
        match state {
            EpisodeState::Unaired => quiet("Unaired", "unaired"),
            EpisodeState::Unmonitored => Self {
                notes: missing(),
                ..quiet("Unmonitored", "off")
            },
            EpisodeState::Wanted => Self {
                chip: "wait",
                notes: missing(),
                ..quiet("Wanted", "wanted")
            },
            EpisodeState::Grabbed(id) => {
                let job = job_of(jobs, id);
                Self {
                    chip: job.look,
                    job: Some(job.row(id)),
                    notes: job.notes(),
                    ..quiet(job.word, "coming")
                }
            }
            EpisodeState::Have(quality) => Self {
                chip: "done",
                job: last.filter(|last| last.brought).and_then(history_row),
                quality: Some({
                    let text = quality.to_string();
                    let (resolution, source) = text.split_once(' ').unwrap_or((&text, ""));
                    (resolution.to_owned(), source.to_owned())
                }),
                ..quiet("Have", "have")
            },
        }
    }
}

impl State {
    /// This state of an episode that has a file, with what brings another: the job `better`, or a
    /// person's ask, with what became of the last search for it once none waits.
    fn with_next(self, view: &EpisodeView, jobs: &Jobs, waiting: bool) -> Self {
        if let Some(id) = &view.better {
            let job = job_of(jobs, id);
            return Self {
                next: Some(Next {
                    word: job.word,
                    chip: job.look,
                    job: Some(job.row(id)),
                }),
                notes: job.notes(),
                ..self
            };
        }
        if !view.replacing() {
            return self;
        }
        let search = view.search.as_ref().filter(|_| !waiting);
        Self {
            next: Some(Next {
                word: "Replacing",
                chip: "wait",
                job: None,
            }),
            notes: search.and_then(Note::of_search).into_iter().collect(),
            ..self
        }
    }
}

/// The searches that wait, by what each looks for.
pub type Searching = HashMap<SeriesTarget, SearchId>;

/// A Search button: what it asks for, and whether a search of it waits, which makes it busy until
/// the page's poller finds it over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchButton {
    /// Where it posts: `/series/7/season/2/search`.
    pub path: String,
    /// What it searches for, as its label and its notice say: `Season 2`, `S01E02 Pilot`.
    pub label: String,
    /// Whether a search of it waits.
    pub waiting: bool,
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
            waiting: searching.contains_key(&target),
        }
    }

    /// The button's id, the same in each markup that replaces it, so that htmx keeps the focus
    /// on it: `search-series-7-season-2` for `/series/7/season/2/search`.
    pub fn dom_id(&self) -> String {
        let target = self.path.strip_suffix("/search").unwrap_or(&self.path);
        format!("search{}", target.replace('/', "-"))
    }
}

/// What a notice says a finished search came to, in episodes: `Season 1: 2 episodes grabbed`, `S01E02
/// Pilot: grabbed`, `S01E02 Pilot: nothing found` (the watcher's note), `The Office: nothing new`.
pub fn result_text(target: SeriesTarget, label: &str, result: &SearchResult) -> String {
    match (target, result.grabbed, result.note) {
        (_, 0, Some(note)) => format!("{label}: {}", note.as_str()),
        (_, 0, None) => format!("{label}: nothing new"),
        (SeriesTarget::Episode(..), _, _) => format!("{label}: grabbed"),
        (_, 1, _) => format!("{label}: 1 episode grabbed"),
        (_, grabbed, _) => format!("{label}: {grabbed} episodes grabbed"),
    }
}

/// Whether a search came to nothing because it could not be made.
pub fn is_failure(result: &SearchResult) -> bool {
    result.grabbed == 0 && result.note.is_some_and(SearchNote::is_failure)
}

/// One row of a season's table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    pub id: EpisodeId,
    pub show: SeriesId,
    /// `None` for a special TVmaze gives no number, which has no button: it is never wanted.
    pub number: Option<u16>,
    /// Its number over all the seasons, where its releases have that one and it is another.
    pub absolute: Option<u16>,
    pub title: String,
    /// `S01E02`. Empty for a special with no number.
    pub code: String,
    /// What a button of the row says it is for: `S01E02 Pilot`.
    pub name: String,
    pub aired: Option<When>,
    pub monitored: bool,
    pub state: State,
    /// Its Search: none for an episode that has not aired, is being fetched, is here, or has no
    /// number.
    pub search: Option<SearchButton>,
    /// What the Search page is asked for a special with no number, which no search of the watcher
    /// looks for: the show and the title, as a query string.
    pub by_name: Option<String>,
    /// Where its file is, below the library.
    pub file: Option<String>,
    /// Whether another file can be asked for in its place, or was: `Some(true)` once it was.
    pub replacing: Option<bool>,
    pub undo: Option<Undo>,
    /// Whether its Details are drawn open: in the answer to a button in them.
    pub open: bool,
    /// Whether it counts among the aired of its season (see `counts_as_aired`).
    counted: bool,
    /// Whether there is nothing to do for it: it is had, or it aired and is not looked for.
    idle: bool,
    /// Whether it is wanted now.
    wanted: bool,
    /// Whether a job fetches it now.
    pub coming: bool,
    /// When a search or the end of a job last had a say in what the row shows.
    moved: Option<Timestamp>,
}

impl Episode {
    fn of(
        show: &SeriesRow,
        view: EpisodeView,
        now: Timestamp,
        jobs: &Jobs,
        searching: &Searching,
    ) -> Self {
        let has = matches!(view.state, EpisodeState::Have(_));
        let coming = matches!(view.state, EpisodeState::Grabbed(_)) || view.better.is_some();
        let target = SeriesTarget::Episode(show.id, view.id);
        let state = State::of(&view.state, jobs, view.last.as_ref(), view.search.as_ref())
            .with_next(&view, jobs, searching.contains_key(&target));
        let code = code(view.season, view.number);
        let name = format!("{code} {}", view.title).trim_end().to_owned();
        let settled = view.last.as_ref().map(|last| last.settled);
        Self {
            id: view.id,
            show: show.id,
            number: Some(view.number),
            absolute: view.absolute.filter(|number| *number != view.number),
            search: (view.state != EpisodeState::Unaired && !has && !coming)
                .then(|| SearchButton::of(target, &name, searching)),
            replacing: (has && (view.better.is_none() || view.replacing()))
                .then_some(view.replacing()),
            undo: None,
            open: false,
            code,
            name,
            wanted: view.state == EpisodeState::Wanted,
            coming,
            by_name: None,
            moved: settled.max(view.search.map(|search| search.at)),
            counted: counts_as_aired(view.aired, true, has, now),
            idle: is_idle(&view.state) && state.next.is_none(),
            title: view.title,
            aired: When::of_air(view.aired, view.only_day),
            monitored: view.monitored,
            state,
            file: view.file.map(|path| path.display().to_string()),
        }
    }

    /// What the page shows of the row that can change by itself.
    pub fn digest(&self) -> Digest {
        Digest::of(&(&self.state, &self.undo))
    }

    /// Whether the row may be otherwise than a page that was read at `since` shows it, when that
    /// page did not name it as one a job fetches.
    pub fn moved_since(&self, since: Timestamp) -> bool {
        self.coming || self.moved.is_some_and(|at| at >= since)
    }

    /// The file's path, which may break after each `/` and nowhere else.
    pub fn file_breaks(&self) -> PathBreaks<'_> {
        path_breaks(self.file.as_deref().unwrap_or_default())
    }

    fn special(show: &SeriesRow, view: SpecialView, jobs: &Jobs) -> Self {
        let state = match view.state {
            // Nobody can monitor it, so that it is not monitored says nothing.
            EpisodeState::Unmonitored => State::default(),
            ref state => State::of(state, jobs, None, None),
        };
        let aired = view.state == EpisodeState::Unmonitored;
        Self {
            id: view.id,
            show: show.id,
            by_name: aired
                .then(|| [("q", format!("{} {}", show.title, view.title))])
                .and_then(|query| serde_urlencoded::to_string(query).ok()),
            number: None,
            absolute: None,
            code: String::new(),
            wanted: false,
            coming: false,
            moved: None,
            name: format!("S{:02} {}", view.season, view.title)
                .trim_end()
                .to_owned(),
            counted: matches!(view.state, EpisodeState::Have(_)),
            idle: is_idle(&view.state),
            title: view.title,
            aired: When::of_air(view.aired, view.only_day),
            monitored: false,
            state,
            search: None,
            file: None,
            replacing: None,
            undo: None,
            open: false,
        }
    }
}

/// Whether an episode in `state` leaves nothing to do: it is had, or it aired and is not looked
/// for. One that is wanted, grabbed or still to air is something to watch.
fn is_idle(state: &EpisodeState) -> bool {
    matches!(state, EpisodeState::Have(_) | EpisodeState::Unmonitored)
}

/// The most episodes of a show whose page has them all. A longer one, as a daily show or an anime is,
/// has the rows of its newest seasons up to this many, and those of a folded season once it is opened:
/// a phone takes seconds to draw a thousand.
const LONG_SHOW: usize = 200;

/// Folds the seasons of a long show that are past what its page has room for, and leaves the rows of
/// the folded ones for later. The first that is open stays so, however long it is.
fn shorten(seasons: &mut [Season]) {
    let rows: usize = seasons.iter().map(|season| season.episodes.len()).sum();
    if rows <= LONG_SHOW {
        return;
    }
    let mut sent = 0;
    for season in seasons {
        if !season.folded {
            let all = sent + season.episodes.len();
            season.folded = sent > 0 && all > LONG_SHOW;
            sent = if season.folded { sent } else { all };
        }
        season.later = season.folded;
    }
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
    /// Whether it is shown folded under its heading: nothing is to do for any of its episodes, or the
    /// seasons before it have the [`LONG_SHOW`] rows of a page.
    pub folded: bool,
    /// Whether the page is sent without its rows, which come once it is opened.
    pub later: bool,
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
            later: false,
            episodes,
        }
    }

    /// The numbers of its episodes, for a link to one whose row the page does not have.
    pub fn episode_ids(&self) -> String {
        let ids: Vec<String> = self.episodes.iter().map(|e| e.id.to_string()).collect();
        ids.join(" ")
    }

    /// The class of its table, which makes room for numbers of three digits or of two counts.
    pub fn numbers_class(&self) -> &'static str {
        if self
            .episodes
            .iter()
            .any(|episode| episode.absolute.is_some())
        {
            " episodes--counted"
        } else if self
            .episodes
            .iter()
            .any(|episode| episode.number > Some(99))
        {
            " episodes--long"
        } else {
            ""
        }
    }

    /// The count the heading shows: `3/10`. Nothing while none of it has aired.
    pub fn count(&self) -> String {
        match self.aired {
            0 => String::new(),
            aired => format!("{}/{aired}", self.had),
        }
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
    /// Whether a lower resolution is taken until that one is found.
    pub upgrade: bool,
    pub numbering: Scheme,
    pub scene: fusenet_tv::Scene,
    pub monitored: bool,
    pub had: usize,
    pub aired: usize,
    /// The show's page on TVmaze.
    pub link: String,
    pub tvmaze: u32,
    /// The Search of the whole show.
    pub search: SearchButton,
    pub seasons: Vec<Season>,
    /// When it was read.
    read: Timestamp,
    /// Its searches that wait.
    pub searching: Searching,
}

impl Show {
    pub fn release_seasons(&self, season: &Season) -> Vec<u16> {
        if !self.scene.maps_seasons() {
            return vec![season.number];
        }
        let mut releases: Vec<_> = season
            .episodes
            .iter()
            .filter_map(|ep| self.scene.source((season.number, ep.number?)))
            .map(|key| key.0)
            .collect();
        releases.sort_unstable();
        releases.dedup();
        releases
    }

    pub fn compare(&self, season: &u16) -> String {
        serde_urlencoded::to_string([
            ("q", self.title.clone()),
            ("cat", "5000".to_owned()),
            ("season", season.to_string()),
            ("compare", format!("show-{}", self.id)),
        ])
        .unwrap_or_default()
    }

    /// `jobs` holds the jobs that fetch its episodes, and `searching` the searches that wait.
    pub fn of(detail: ShowDetail, now: Timestamp, jobs: &Jobs, searching: &Searching) -> Self {
        let show = detail.show;
        let episodes = detail
            .episodes
            .into_iter()
            .map(|view| (view.season, Episode::of(&show, view, now, jobs, searching)));
        let specials = detail
            .specials
            .into_iter()
            .map(|view| (0, Episode::special(&show, view, jobs)));
        let mut seasons: Vec<Season> = by_season(episodes.chain(specials))
            .into_iter()
            .map(|(number, episodes)| Season::of(show.id, number, episodes, searching))
            .collect();
        shorten(&mut seasons);
        Self {
            id: show.id,
            search: SearchButton::of(SeriesTarget::Show(show.id), &show.title, searching),
            heading: heading(&show.title, show.year),
            title: show.title,
            network: show.network.unwrap_or_default(),
            status: show.status,
            resolution: show.resolution,
            upgrade: show.upgrade,
            numbering: show.numbering,
            scene: detail.scene,
            monitored: show.monitored,
            had: seasons.iter().map(|season| season.had).sum(),
            aired: seasons.iter().map(|season| season.aired).sum(),
            link: format!("{TVMAZE_SHOW}{}", show.tvmaze),
            tvmaze: show.tvmaze,
            seasons,
            read: now,
            searching: searching
                .iter()
                .filter(|(target, _)| target.series() == show.id)
                .map(|(target, id)| (*target, *id))
                .collect(),
        }
    }

    /// Has the page show the season `number` open, with its rows.
    pub fn open(&mut self, number: &str) {
        let mut seasons = self.seasons.iter_mut();
        if let Some(season) = seasons.find(|season| season.number.to_string() == number) {
            (season.folded, season.later) = (false, false);
        }
    }

    /// The count the facts show: `3/10`.
    pub fn count(&self) -> String {
        format!("{}/{}", self.had, self.aired)
    }

    /// The choices of the resolution select, each with whether it is the show's.
    pub fn resolutions(&self) -> impl Iterator<Item = (Choice<ResolutionFilter>, bool)> {
        RESOLUTIONS
            .map(|choice| {
                let selected = &choice.means == self.resolution.base();
                (choice, selected)
            })
            .into_iter()
    }

    /// The choices of the numbering select, each with whether it is the show's.
    pub fn numberings(&self) -> impl Iterator<Item = (Choice<Scheme>, bool)> {
        NUMBERINGS
            .map(|choice| (choice, choice.means == self.numbering))
            .into_iter()
    }

    /// Where the page's poller asks: since when it was read, the rows a job fetches, each with its
    /// digest, and the searches that wait
    /// (`/series/7/live?since=1766363700&rows=12.9f3a01c2&searches=5.7s2`).
    pub fn poll(&self) -> String {
        let rows = self.episodes().filter(|episode| episode.coming);
        format!(
            "/series/{}/live?since={}&rows={}&searches={}",
            self.id,
            self.read.secs(),
            name_rows(rows.map(|episode| (episode.id, episode.digest()))),
            name_searches(&self.searching)
        )
    }

    /// Whether something of the page can change by itself, so that its poller asks.
    pub fn is_moving(&self) -> bool {
        !self.searching.is_empty() || self.episodes().any(|episode| episode.coming)
    }

    /// The episodes it wants, the newest first.
    pub fn wants(&self) -> Vec<&Episode> {
        let mut wanted: Vec<&Episode> = self.episodes().filter(|episode| episode.wanted).collect();
        wanted.sort_by_key(|episode| {
            let aired = episode.aired.as_ref().map(|when| when.secs);
            Reverse((aired, episode.id))
        });
        wanted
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

/// How many episodes of a show Wanted lists: the rest are a link to its page.
pub const ROWS_A_SHOW: usize = 20;

/// The most episodes a show may want to be shown open: one that wants more is folded, so that it does
/// not bury those after it.
const OPEN_ROWS: usize = 5;

/// A show of Wanted, with the episodes it wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub show: SeriesId,
    pub heading: String,
    /// The Search of the whole show.
    pub search: SearchButton,
    /// How many episodes it wants.
    pub count: usize,
    pub rows: Vec<Episode>,
}

impl Group {
    pub fn of(show: &Show) -> Self {
        let wants = show.wants();
        Self {
            show: show.id,
            heading: show.heading.clone(),
            search: show.search.clone(),
            count: wants.len(),
            rows: wants.into_iter().take(ROWS_A_SHOW).cloned().collect(),
        }
    }

    /// How many episodes it wants that have no row.
    pub fn more(&self) -> usize {
        self.count.saturating_sub(self.rows.len())
    }

    /// Whether it is shown folded under its heading.
    pub fn folded(&self) -> bool {
        self.count > OPEN_ROWS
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

/// The jobs that fetch episodes of `shows`, each once.
pub fn fetching(shows: &[ShowDetail]) -> HashSet<NzoId> {
    shows
        .iter()
        .flat_map(|show| &show.episodes)
        .filter_map(|episode| match &episode.state {
            EpisodeState::Grabbed(job) => Some(job.clone()),
            _ => episode.better.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use fusenet_tv::{Quality, Resolution, Source};

    use super::*;
    use crate::add::name::display_release;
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
            upgrade: false,
            monitored: true,
            monitor_new: true,
            by_season: false,
            tvdb_kept: false,
            numbering: Scheme::Seasons,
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
            absolute: None,
            title: format!("Episode {number}"),
            aired: Some(Timestamp::from_secs(NOW.secs() - 100)),
            only_day: None,
            monitored,
            state,
            last: None,
            file: None,
            search: None,
            held: None,
            better: None,
        }
    }

    fn detail(episodes: Vec<EpisodeView>) -> ShowDetail {
        ShowDetail {
            scene: Default::default(),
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
            only_day: None,
            state,
        }
    }

    #[test]
    fn a_finished_search_says_how_many_episodes_it_grabbed_or_why_none() {
        let result = |grabbed, note| SearchResult { grabbed, note };
        let show = SeriesId::new(3);
        let season = SeriesTarget::Season(show, 1);
        let episode = SeriesTarget::Episode(show, EpisodeId::new(2));
        for (target, label, came_to, said) in [
            (
                season,
                "Season 1",
                result(6, None),
                "Season 1: 6 episodes grabbed",
            ),
            (
                season,
                "Season 1",
                result(1, Some(SearchNote::NothingFound)),
                "Season 1: 1 episode grabbed",
            ),
            (
                episode,
                "S01E02 Pilot",
                result(1, None),
                "S01E02 Pilot: grabbed",
            ),
            (
                episode,
                "S01E02 Pilot",
                result(0, Some(SearchNote::NothingFound)),
                "S01E02 Pilot: nothing found",
            ),
            (
                season,
                "Season 1",
                result(0, Some(SearchNote::NoIndexerAnswered)),
                "Season 1: no indexer answered",
            ),
            (
                SeriesTarget::Show(show),
                "The Office",
                result(0, None),
                "The Office: nothing new",
            ),
        ] {
            assert_eq!(result_text(target, label, &came_to), said);
        }
        assert!(is_failure(&result(0, Some(SearchNote::NoIndexerAnswered))));
        assert!(!is_failure(&result(0, Some(SearchNote::NothingFound))));
        assert!(!is_failure(&result(2, None)));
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
        let show = Show::of(shown, NOW, &Jobs::new(), &searching);
        let search = |id: i64| show.episode(EpisodeId::new(id)).unwrap().1.search.clone();
        assert_eq!(
            search(1),
            Some(SearchButton {
                path: "/series/3/episode/1/search".to_owned(),
                label: "S01E01 Episode 1".to_owned(),
                waiting: true,
            })
        );
        assert_eq!(search(1).unwrap().dom_id(), "search-series-3-episode-1");
        assert_eq!(search(2), None, "unaired");
        assert_eq!(search(3), None, "no number");
        assert_eq!(search(4), None, "here");
        assert_eq!(show.search.path, "/series/3/search");
        assert!(!show.search.waiting);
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
                Some(choice.means.clone()),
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
        let show = Show::of(detail(episodes), NOW, &Jobs::new(), &HashMap::new());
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
            Show::of(detail(episodes), NOW, &Jobs::new(), &HashMap::new()).seasons[0].folded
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
            &Jobs::new(),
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
        let show = Show::of(shown, NOW, &Jobs::new(), &HashMap::new());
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

    fn quality() -> Quality {
        Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        }
    }

    fn state(of: &EpisodeState) -> State {
        State::of(of, &Jobs::new(), None, None)
    }

    #[test]
    fn an_episode_that_is_fetched_says_the_word_of_its_job_and_links_to_it() {
        let running = job("SABnzbd_nzo_aaaaaaaa");
        let done = job("SABnzbd_nzo_bbbbbbbb");
        let jobs = Jobs::from([
            (
                running.clone(),
                Job {
                    word: "Downloading",
                    look: "run",
                    note: "queue paused".to_owned(),
                    finished: false,
                },
            ),
            (done.clone(), Job::over(false)),
        ]);
        let at = |job: NzoId| State::of(&EpisodeState::Grabbed(job), &jobs, None, None);
        let seen = at(running);
        assert_eq!((seen.word, seen.chip), ("Downloading", "run"));
        assert_eq!(seen.job.as_deref(), Some("/queue#job-SABnzbd_nzo_aaaaaaaa"));
        assert_eq!(seen.notes, [Note::plain("queue paused".to_owned())]);
        let seen = at(done);
        assert_eq!(seen.word, "Completed");
        assert_eq!(
            seen.job.as_deref(),
            Some("/history?job=SABnzbd_nzo_bbbbbbbb#job-SABnzbd_nzo_bbbbbbbb")
        );
        assert_eq!(Job::over(true).word, "Failed");
        let unlisted = at(job("SABnzbd_nzo_cccccccc"));
        assert_eq!(
            unlisted.word, "Queued",
            "the moment before the queue has it"
        );
        for other in [
            EpisodeState::Unaired,
            EpisodeState::Unmonitored,
            EpisodeState::Wanted,
        ] {
            assert_eq!(state(&other).job, None);
        }
    }

    #[test]
    fn a_state_says_its_word_and_a_file_its_quality() {
        let have = state(&EpisodeState::Have(quality()));
        assert_eq!((have.word, have.look), ("Have", "have"));
        assert_eq!(
            have.quality,
            Some(("1080p".to_owned(), "WEB-DL".to_owned()))
        );
        for (of, word) in [
            (EpisodeState::Unaired, "Unaired"),
            (EpisodeState::Unmonitored, "Unmonitored"),
            (EpisodeState::Wanted, "Wanted"),
        ] {
            let seen = state(&of);
            assert_eq!(seen.word, word);
            assert_eq!((seen.quality, seen.notes), (None, Vec::new()));
        }
    }

    #[test]
    fn a_missing_episode_says_why_its_last_grab_was_blocked_and_what_its_last_search_came_to() {
        let settled = |outcome: GrabOutcome, in_history: bool| SettledGrab {
            nzo_id: job("SABnzbd_nzo_cccccccc"),
            outcome,
            settled: NOW,
            in_history,
            brought: true,
        };
        let searched = |note| LastSearch {
            at: NOW,
            result: SearchResult { grabbed: 0, note },
        };
        let shown = |of: &EpisodeState, last: Option<&SettledGrab>, search| {
            State::of(of, &Jobs::new(), last, Some(&searched(search)))
        };
        let blocked = settled(
            GrabOutcome::Blocked(BlockReason::NoVideo("S01E08".to_owned())),
            true,
        );
        let why = Note {
            text: "no video for S01E08".to_owned(),
            href: Some("/history?job=SABnzbd_nzo_cccccccc#job-SABnzbd_nzo_cccccccc".to_owned()),
            at: None,
        };
        let not_found = Note {
            at: Some(When::of(NOW)),
            ..Note::plain("Not found".to_owned())
        };
        for missing in [EpisodeState::Wanted, EpisodeState::Unmonitored] {
            let seen = shown(&missing, Some(&blocked), Some(SearchNote::NothingFound));
            assert_eq!(seen.notes, [why.clone(), not_found.clone()], "{missing:?}");
            assert_eq!(seen.job, None);
        }
        for (note, said) in [
            (
                Some(SearchNote::NoIndexerAnswered),
                &["No indexer answered"][..],
            ),
            (Some(SearchNote::NothingWanted), &[]),
            (None, &[]),
        ] {
            let seen = shown(&EpisodeState::Wanted, None, note);
            let texts: Vec<&str> = seen.notes.iter().map(|note| note.text.as_str()).collect();
            assert_eq!(texts, said);
        }
        for (reason, in_history, text) in [
            (BlockReason::Removed, false, "removed"),
            (
                BlockReason::Failed(Some(FailKind::Incomplete)),
                true,
                "Missing articles",
            ),
            (
                BlockReason::Failed(Some(FailKind::Script)),
                true,
                "Script failed",
            ),
            (BlockReason::Failed(None), true, "failed"),
        ] {
            let last = settled(GrabOutcome::Blocked(reason), in_history);
            let seen = shown(&EpisodeState::Wanted, Some(&last), None);
            assert_eq!(seen.notes[0].text, text);
            assert_eq!(seen.notes[0].href.is_some(), in_history, "{text}");
        }
        let imported = settled(GrabOutcome::Imported, true);
        assert_eq!(
            shown(&EpisodeState::Wanted, Some(&imported), None).notes,
            [],
            "an imported grab is no reason"
        );
        let have = EpisodeState::Have(quality());
        let seen = shown(&have, Some(&imported), Some(SearchNote::NothingFound));
        assert_eq!(
            seen.job.as_deref(),
            Some("/history?job=SABnzbd_nzo_cccccccc#job-SABnzbd_nzo_cccccccc")
        );
        assert_eq!(seen.notes, []);
        let pruned = settled(GrabOutcome::Imported, false);
        assert_eq!(
            shown(&have, Some(&pruned), None).job,
            None,
            "a job no longer in history has no row to link to"
        );
        let other = SettledGrab {
            brought: false,
            ..imported
        };
        assert_eq!(
            shown(&have, Some(&other), None).job,
            None,
            "a job that did not bring the file"
        );
        let unaired = shown(
            &EpisodeState::Unaired,
            Some(&blocked),
            Some(SearchNote::NothingFound),
        );
        assert_eq!((unaired.notes, unaired.job), (Vec::new(), None));
    }

    #[test]
    fn the_poller_names_the_rows_a_job_fetches_and_the_searches_that_wait() {
        let running = job("SABnzbd_nzo_aaaaaaaa");
        let one = SeriesTarget::Season(SeriesId::new(3), 1);
        let other = SeriesTarget::Season(SeriesId::new(4), 1);
        let searching = HashMap::from([(one, SearchId::new(5)), (other, SearchId::new(6))]);
        let show = Show::of(
            detail(vec![
                view(1, 1, 1, EpisodeState::Grabbed(running.clone()), true),
                view(2, 1, 2, EpisodeState::Wanted, true),
            ]),
            NOW,
            &Jobs::new(),
            &searching,
        );
        let digest = name_rows([(EpisodeId::new(1), show.episodes().next().unwrap().digest())]);
        assert_eq!(
            show.poll(),
            format!("/series/3/live?since=1000000&rows={digest}&searches=5.3s1"),
            "and no search of another show"
        );
        assert!(show.is_moving());
        let idle = Show::of(
            detail(vec![view(1, 1, 1, EpisodeState::Wanted, true)]),
            NOW,
            &Jobs::new(),
            &HashMap::from([(other, SearchId::new(6))]),
        );
        assert!(!idle.is_moving());
    }

    #[test]
    fn a_row_moved_when_a_search_or_the_end_of_a_job_touched_it_since() {
        let mut searched = view(1, 1, 1, EpisodeState::Wanted, true);
        searched.search = Some(LastSearch {
            at: NOW,
            result: SearchResult {
                grabbed: 0,
                note: Some(SearchNote::NothingFound),
            },
        });
        let mut landed = view(2, 1, 2, EpisodeState::Have(quality()), true);
        landed.last = Some(SettledGrab {
            nzo_id: job("SABnzbd_nzo_cccccccc"),
            outcome: GrabOutcome::Imported,
            settled: NOW,
            in_history: true,
            brought: true,
        });
        let fetched = view(
            3,
            1,
            3,
            EpisodeState::Grabbed(job("SABnzbd_nzo_aaaaaaaa")),
            true,
        );
        let still = view(4, 1, 4, EpisodeState::Wanted, true);
        let show = Show::of(
            detail(vec![searched, landed, fetched, still]),
            NOW,
            &Jobs::new(),
            &HashMap::new(),
        );
        let moved = |since: i64| -> Vec<i64> {
            show.episodes()
                .filter(|episode| episode.moved_since(Timestamp::from_secs(since)))
                .map(|episode| episode.id.get())
                .collect()
        };
        assert_eq!(moved(NOW.secs()), [1, 2, 3], "of the same second too");
        assert_eq!(moved(NOW.secs() + 1), [3]);
    }

    #[test]
    fn a_show_of_wanted_lists_its_newest_wanted_episodes_and_folds_when_it_wants_many() {
        let wanting = |count: u16| {
            let mut episodes: Vec<EpisodeView> = (1..=count)
                .map(|number| {
                    let mut wanted = view(i64::from(number), 1, number, EpisodeState::Wanted, true);
                    wanted.aired =
                        Some(Timestamp::from_secs(NOW.secs() - 1000 + i64::from(number)));
                    wanted
                })
                .collect();
            episodes.push(view(500, 2, 1, EpisodeState::Have(quality()), true));
            Group::of(&Show::of(
                detail(episodes),
                NOW,
                &Jobs::new(),
                &HashMap::new(),
            ))
        };
        let few = wanting(5);
        let codes: Vec<&str> = few.rows.iter().map(|row| row.code.as_str()).collect();
        assert_eq!(codes, ["S01E05", "S01E04", "S01E03", "S01E02", "S01E01"]);
        assert_eq!((few.count, few.more(), few.folded()), (5, 0, false));
        assert_eq!(few.heading, "The Office (2005)");
        let many = wanting(98);
        assert!(many.folded());
        assert_eq!((many.count, many.rows.len()), (98, ROWS_A_SHOW));
        assert_eq!(many.more(), 98 - ROWS_A_SHOW);
    }

    #[test]
    fn a_show_finds_its_seasons_and_episodes_and_counts_all_of_them() {
        let detail = detail(vec![
            view(1, 1, 1, EpisodeState::Wanted, true),
            view(2, 1, 2, EpisodeState::Wanted, true),
            view(3, 2, 1, EpisodeState::Wanted, false),
        ]);
        let show = Show::of(detail, NOW, &Jobs::new(), &HashMap::new());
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
        assert_eq!(fetching(&[detail]), HashSet::from([pack, other]));
    }
}
