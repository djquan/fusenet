//! The Series pages: the watched shows, a search of TVmaze to add one, and a show with its
//! seasons and episodes. They call the `Series` service and hold no state of their own.
//!
//! ```text
//!   GET  /series                         the library folder, or the shows
//!   GET  /series?sort=                   the shows, sorted by a header
//!   GET  /series/wanted?page=            Series::wanted ──► every show's aired episodes with no file
//!   GET  /series/upcoming                Series::upcoming ──► what airs in the next 14 days
//!   GET  /series/add?q=                  Series::lookup ──► a table of hits, each with its Add
//!   GET  /series/{id}                    Series::detail ──► seasons, episodes, the state of each
//!   GET  /series/{id}/grabbed?queue=&history=   the page's poller: the grabbed rows that changed
//!   GET  /series/{id}[/season/{n}|/episode/{eid}]/search?id=   a busy Search: has its search run
//!   POST /series                         Series::set_library, the library form
//!   POST /series/add/{tvmaze}            Series::add ──► /series/{id}
//!   POST /series/{id}/remove | search | monitor | unmonitor
//!   POST /series/{id}/season/{n}/search | monitor | unmonitor
//!   POST /series/{id}/episode/{eid}/search | monitor | unmonitor
//! ```
//!
//! A button posts with htmx and gets the part of the page it changed: the show, the season or
//! the episode's row. A form that posts without htmx gets a redirect. A refusal is one sentence,
//! which the page's script shows as a notice: the sentences `SeriesError` and TVmaze's `Phrase`
//! already have.

pub mod model;
pub mod view;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

use super::notice::{Kind, with_notice};
use super::{Chrome, Visit};
use crate::domain::{AddHow, EpisodeId, NzoId, SearchId, SeriesId, SeriesTarget};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::series::{SeriesError, TvmazeError};
use crate::store::{AcrossRow, EpisodeGrab, SearchRow};
use model::{Hit, Line, Listed, Show, Sort, count_text};

/// A page or a fragment of the section, by its path below `/series/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `/series`.
    List,
    /// `/series/add`.
    Add,
    /// `/series/wanted`.
    Wanted,
    /// `/series/upcoming`.
    Upcoming,
    /// `/series/{id}`.
    Show(SeriesId),
    /// `/series/{id}/grabbed`: what the poller of a show's page asks, not a page.
    Grabbed(SeriesId),
    /// `/series/{id}[/season/{n}|/episode/{eid}]/search?id=`: what a busy Search button asks,
    /// not a page.
    Search(SeriesTarget),
}

impl Place {
    /// Whether it is a page a visitor can be sent to, and not a piece of one.
    pub fn is_page(self) -> bool {
        matches!(
            self,
            Self::List | Self::Add | Self::Wanted | Self::Upcoming | Self::Show(_)
        )
    }
}

/// What `rest`, the path below `/series/`, is.
pub fn place(rest: &str) -> Option<Place> {
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["add"] => Some(Place::Add),
        ["wanted"] => Some(Place::Wanted),
        ["upcoming"] => Some(Place::Upcoming),
        [id] => show_id(id).map(Place::Show),
        [id, "grabbed"] => show_id(id).map(Place::Grabbed),
        [id, "search"] => show_id(id).map(|id| Place::Search(SeriesTarget::Show(id))),
        [id, "season", season, "search"] => Some(Place::Search(SeriesTarget::Season(
            show_id(id)?,
            u16::try_from(number(season)?).ok()?,
        ))),
        [id, "episode", episode, "search"] => Some(Place::Search(SeriesTarget::Episode(
            show_id(id)?,
            episode_id(episode)?,
        ))),
        _ => None,
    }
}

/// What a button of the pages asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Watch the show TVmaze knows as this, as the row's choices say.
    Add(u32),
    /// Stop watching the show. Its files stay.
    Remove(SeriesId),
    /// Ask the watcher to search for what the target still wants.
    Search(SeriesTarget),
    /// Monitor the target, or stop.
    Monitor(SeriesTarget, bool),
}

#[derive(Clone, Copy)]
enum Verb {
    Search,
    Monitor(bool),
}

impl Verb {
    fn of(text: &str) -> Option<Self> {
        match text {
            "search" => Some(Self::Search),
            "monitor" => Some(Self::Monitor(true)),
            "unmonitor" => Some(Self::Monitor(false)),
            _ => None,
        }
    }

    fn on(self, target: SeriesTarget) -> Action {
        match self {
            Self::Search => Action::Search(target),
            Self::Monitor(on) => Action::Monitor(target, on),
        }
    }
}

fn number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn row(text: &str) -> Option<i64> {
    number(text)
        .and_then(|number| i64::try_from(number).ok())
        .filter(|id| *id > 0)
}

fn show_id(text: &str) -> Option<SeriesId> {
    row(text).map(SeriesId::new)
}

fn episode_id(text: &str) -> Option<EpisodeId> {
    row(text).map(EpisodeId::new)
}

/// Whether `path` is the form that sets the library folder: the page it is on, so that a
/// refusal answered there keeps an address a reload finds.
pub fn is_library(path: &str) -> bool {
    path == "/series"
}

/// The action a path under `/series/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/series/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["add", tvmaze] => number(tvmaze)
            .and_then(|id| u32::try_from(id).ok())
            .filter(|id| *id > 0)
            .map(Action::Add),
        [id, "remove"] => show_id(id).map(Action::Remove),
        [id, verb] => Some(Verb::of(verb)?.on(SeriesTarget::Show(show_id(id)?))),
        [id, "season", season, verb] => {
            let season = u16::try_from(number(season)?).ok()?;
            Some(Verb::of(verb)?.on(SeriesTarget::Season(show_id(id)?, season)))
        }
        [id, "episode", episode, verb] => {
            let target = SeriesTarget::Episode(show_id(id)?, episode_id(episode)?);
            Some(Verb::of(verb)?.on(target))
        }
        _ => None,
    }
}

/// The sentence for a failure of the service: TVmaze's, in the words the page already has for an
/// indexer that fails the same way, and the service's own otherwise.
fn words(error: &SeriesError) -> String {
    match error {
        SeriesError::Tvmaze(error) => error.plain().to_string(),
        other => other.to_string(),
    }
}

/// A refusal: a sentence, with the status that says whose it is.
fn refused(error: &SeriesError) -> Response<Body> {
    let status = match error {
        SeriesError::NotFound | SeriesError::Tvmaze(TvmazeError::NotFound) => StatusCode::NOT_FOUND,
        SeriesError::Already(_) | SeriesError::NoLibrary => StatusCode::CONFLICT,
        SeriesError::LibraryPath | SeriesError::Library(_) => StatusCode::UNPROCESSABLE_ENTITY,
        SeriesError::Tvmaze(_) => StatusCode::BAD_GATEWAY,
        SeriesError::Config(_) | SeriesError::Store(_) => {
            tracing::warn!(%error, "a page of Series could not do what it was asked");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Series could not be changed. Try again.",
            );
        }
    };
    reply::message(status, words(error))
}

/// Where a button goes next: the page for htmx, which follows `HX-Redirect` with a whole load, and
/// a redirect for a form that posts without it.
fn landed(visit: &Visit, path: &str) -> Response<Body> {
    let to = visit.at(path);
    if visit.htmx {
        let mut response = reply::empty(StatusCode::OK);
        if let Ok(location) = HeaderValue::from_str(&to) {
            response.headers_mut().insert("hx-redirect", location);
        }
        response
    } else {
        reply::redirect(&to)
    }
}

/// The show with its seasons and the state of each episode, or `None` when none is watched
/// under `id`.
async fn load(visit: &Visit, id: SeriesId) -> Result<Option<Show>, SeriesError> {
    let series = visit.app.series();
    let Some(detail) = series.detail(id).await? else {
        return Ok(None);
    };
    let mut finished = HashSet::new();
    for job in model::grabs(&detail) {
        if let Some(row) = visit.app.store().job(&job).await?
            && row.in_history()
        {
            finished.insert(job);
        }
    }
    let searching = visit.app.store().waiting_series_searches(Some(id)).await?;
    Ok(Some(Show::of(
        detail,
        series.clock().now(),
        &finished,
        &searching,
    )))
}

fn read_failed(error: &SeriesError) -> Response<Body> {
    tracing::warn!(%error, "the Series page could not be read");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Series could not be read. Try again.",
    )
}

/// `/series`: the library folder form until a folder is set, and the shows.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    list(visit, chrome, None).await
}

/// What a library form that was refused was sent with, and why it was refused.
struct Refusal {
    typed: String,
    why: String,
}

async fn list(visit: &Visit, chrome: &Chrome, refusal: Option<Refusal>) -> Response<Body> {
    let series = visit.app.series();
    let shows = match series.list().await {
        Ok(shows) => shows,
        Err(error) => return read_failed(&error),
    };
    let library = series
        .library()
        .map(|folder| folder.to_string_lossy().into_owned());
    let (status, typed, error) = match refusal {
        Some(Refusal { typed, why }) => (StatusCode::UNPROCESSABLE_ENTITY, typed, Some(why)),
        None => (StatusCode::OK, library.clone().unwrap_or_default(), None),
    };
    let count = count_text(shows.len());
    let sort = Sort::parse(visit.params.get("sort").unwrap_or_default());
    let mut lines: Vec<Line> = shows.into_iter().map(Line::of).collect();
    sort.apply(&mut lines);
    reply::html(
        status,
        render(&view::ListPage {
            chrome,
            tabs: view::tabs(&visit.base, "Shows"),
            headers: view::Headers::of(&visit.base, sort),
            library,
            typed,
            error,
            shows: lines,
            count,
        }),
    )
}

/// How many episodes a page of Wanted lists.
const WANTED_PER_PAGE: u32 = 100;

/// `/series/wanted`, at `?page=`: every watched show's episodes that aired and have no file.
pub async fn wanted_page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let page = visit
        .params
        .get("page")
        .and_then(number)
        .and_then(|page| u32::try_from(page).ok())
        .unwrap_or(1)
        .max(1);
    let series = visit.app.series();
    let offset = (page - 1).saturating_mul(WANTED_PER_PAGE);
    let (rows, total) = match series.wanted(WANTED_PER_PAGE, offset).await {
        Ok(found) => found,
        Err(error) => return read_failed(&error),
    };
    let rows = match across(visit, rows).await {
        Ok(rows) => rows,
        Err(error) => return read_failed(&error),
    };
    reply::html(
        StatusCode::OK,
        render(&view::WantedPage {
            chrome,
            tabs: view::tabs(&visit.base, "Wanted"),
            library: series.library().is_some(),
            count: model::episodes_count(total, "wanted"),
            rows,
            page,
            pages: total.div_ceil(WANTED_PER_PAGE).max(1),
        }),
    )
}

/// `/series/upcoming`: the monitored episodes that air in the next days.
pub async fn upcoming_page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let series = visit.app.series();
    let rows = match series.upcoming().await {
        Ok(rows) => rows,
        Err(error) => return read_failed(&error),
    };
    let rows = match across(visit, rows).await {
        Ok(rows) => rows,
        Err(error) => return read_failed(&error),
    };
    reply::html(
        StatusCode::OK,
        render(&view::UpcomingPage {
            chrome,
            tabs: view::tabs(&visit.base, "Upcoming"),
            library: series.library().is_some(),
            count: model::episodes_count(u32::try_from(rows.len()).unwrap_or(u32::MAX), "upcoming"),
            rows,
        }),
    )
}

/// The lines of episodes across shows, with where each grabbed one's job is and the searches
/// that wait.
async fn across(
    visit: &Visit,
    rows: Vec<AcrossRow>,
) -> Result<Vec<model::AcrossLine>, SeriesError> {
    let store = visit.app.store();
    let mut finished = HashSet::new();
    let jobs: HashSet<&NzoId> = rows.iter().filter_map(|row| row.live.as_ref()).collect();
    for job in jobs {
        if store.job(job).await?.is_some_and(|row| row.in_history()) {
            finished.insert(job.clone());
        }
    }
    let searching = store.waiting_series_searches(None).await?;
    let now = visit.app.series().clock().now();
    Ok(rows
        .into_iter()
        .map(|row| model::AcrossLine::of(row, now, &finished, &searching))
        .collect())
}

/// `/series/add`: the search, and what TVmaze finds. With no library nothing can be added, so
/// the visitor is sent where the library is set.
pub async fn add_page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let series = visit.app.series();
    if series.library().is_none() {
        return reply::redirect(&visit.at("/series"));
    }
    let q = visit.params.get("q").unwrap_or_default().trim().to_owned();
    let (hits, error) = if q.is_empty() {
        (None, None)
    } else {
        match series.lookup(&q).await {
            Ok(found) => {
                let mut hits = Vec::with_capacity(found.len());
                for hit in found {
                    let watched = match visit.app.store().series_by_tvmaze(hit.show.id).await {
                        Ok(watched) => watched.map(|row| row.id),
                        Err(error) => return read_failed(&error.into()),
                    };
                    hits.push(Hit::of(hit, watched));
                }
                (Some(hits), None)
            }
            Err(error) => (None, Some(words(&error))),
        }
    };
    reply::html(
        StatusCode::OK,
        render(&view::AddPage::new(chrome, q, hits, error)),
    )
}

/// `/series/{id}`, or `None` for a show that is not watched.
pub async fn show_page(visit: &Visit, chrome: &Chrome, id: SeriesId) -> Option<Response<Body>> {
    match load(visit, id).await {
        Ok(Some(show)) => Some(reply::html(
            StatusCode::OK,
            render(&view::ShowPage {
                chrome,
                show: &show,
            }),
        )),
        Ok(None) => None,
        Err(error) => Some(read_failed(&error)),
    }
}

/// The most rows one ask of a poller names that are read: a page names its grabbed rows, and an
/// address is no longer than a request line may be.
const POLLED_ROWS: usize = 2_000;

/// What the poller of a show's page asks: the rows it shows as grabbed, by where their jobs are
/// listed. While each is grabbed still, by a job listed where it was, the answer is 204 and
/// nothing changes. Once one is not, the answer sends the rows that changed, those that are
/// gone, their seasons' headings, the show's facts and the poller, out of band. The read is of
/// the rows named, and the whole show is read only once something changed.
pub async fn grabbed(visit: &Visit, show: SeriesId) -> Response<Body> {
    let named: Vec<(EpisodeId, Listed)> = [Listed::Queue, Listed::History]
        .into_iter()
        .flat_map(|listed| {
            visit
                .params
                .list(listed.key())
                .filter_map(episode_id)
                .map(move |id| (id, listed))
        })
        .take(POLLED_ROWS)
        .collect();
    if named.is_empty() {
        return reply::empty(StatusCode::NO_CONTENT);
    }
    let changed = match changed(visit, show, &named).await {
        Ok(changed) => changed,
        Err(error) => return read_failed(&error),
    };
    if changed.is_empty() {
        return reply::empty(StatusCode::NO_CONTENT);
    }
    let found = match load(visit, show).await {
        Ok(found) => found,
        Err(error) => return read_failed(&error),
    };
    let base = visit.base.as_str();
    let Some(show) = found else {
        return fragment(&view::GrabbedAnswer {
            base,
            show: None,
            rows: Vec::new(),
            gone: Vec::new(),
            heads: Vec::new(),
        });
    };
    let mut rows = Vec::new();
    let mut gone = Vec::new();
    let mut heads: Vec<&model::Season> = Vec::new();
    for id in changed {
        match show.episode(id) {
            Some((season, episode)) => {
                rows.push(episode);
                if !heads.iter().any(|head| head.number == season.number) {
                    heads.push(season);
                }
            }
            None => gone.push(id),
        }
    }
    fragment(&view::GrabbedAnswer {
        base,
        show: Some(&show),
        rows,
        gone,
        heads,
    })
}

/// Of the rows a poller `named`, the ones that are no longer grabbed by a job listed where the
/// page said, in the order named.
async fn changed(
    visit: &Visit,
    show: SeriesId,
    named: &[(EpisodeId, Listed)],
) -> Result<Vec<EpisodeId>, SeriesError> {
    let store = visit.app.store();
    let now: HashMap<EpisodeId, EpisodeGrab> = store
        .series_episode_grabs(show, named.iter().map(|(id, _)| *id).collect())
        .await?
        .into_iter()
        .map(|grab| (grab.id, grab))
        .collect();
    let mut places: HashMap<NzoId, Listed> = HashMap::new();
    let mut changed = Vec::new();
    for &(id, was) in named {
        let still = match now.get(&id) {
            Some(EpisodeGrab {
                has_file: false,
                live: Some(job),
                ..
            }) => {
                let listed = match places.get(job) {
                    Some(listed) => *listed,
                    None => {
                        let in_history = store.job(job).await?.is_some_and(|row| row.in_history());
                        let listed = if in_history {
                            Listed::History
                        } else {
                            Listed::Queue
                        };
                        places.insert(job.clone(), listed);
                        listed
                    }
                };
                listed == was
            }
            _ => false,
        };
        if !still {
            changed.push(id);
        }
    }
    Ok(changed)
}

fn fragment(template: &impl askama::Template) -> Response<Body> {
    reply::html(StatusCode::OK, render(template))
}

/// The form of the library folder.
pub async fn save_library(
    visit: &Visit,
    chrome: &Chrome,
    fields: &[(String, String)],
) -> Response<Body> {
    let typed = field(fields, "library").trim().to_owned();
    match visit.app.series().set_library(PathBuf::from(&typed)).await {
        Ok(()) => reply::redirect(&visit.at("/series")),
        Err(error @ (SeriesError::LibraryPath | SeriesError::Library(_))) => {
            let why = error.to_string();
            list(visit, chrome, Some(Refusal { typed, why })).await
        }
        Err(error) => refused(&error),
    }
}

/// What a field of the add form names, or the default when the form left it out. `None` for a
/// value that is none of the choices on offer.
fn chosen<T>(
    fields: &[(String, String)],
    name: &str,
    default: T,
    read: fn(&str) -> Option<T>,
) -> Option<T> {
    match field(fields, name) {
        "" => Some(default),
        value => read(value),
    }
}

/// Does what a button of the pages asks, for a request that has passed the gate.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    match action {
        Action::Add(tvmaze) => add(visit, tvmaze, fields).await,
        Action::Remove(id) => match visit.app.series().remove(id).await {
            Ok(()) | Err(SeriesError::NotFound) => landed(visit, "/series"),
            Err(error) => refused(&error),
        },
        Action::Search(target) => search(visit, target).await,
        Action::Monitor(target, on) => monitor(visit, target, on).await,
    }
}

async fn add(visit: &Visit, tvmaze: u32, fields: &[(String, String)]) -> Response<Body> {
    let (Some(resolution), Some(monitor)) = (
        chosen(
            fields,
            "resolution",
            fusenet_tv::choose::ResolutionFilter::Any,
            model::resolution,
        ),
        chosen(
            fields,
            "monitor",
            crate::domain::Monitor::All,
            model::monitor,
        ),
    ) else {
        return reply::text(StatusCode::BAD_REQUEST, "the form is not valid");
    };
    match visit
        .app
        .series()
        .add(
            tvmaze,
            AddHow {
                resolution,
                monitor,
            },
        )
        .await
    {
        Ok(id) | Err(SeriesError::Already(id)) => landed(visit, &format!("/series/{id}")),
        Err(SeriesError::NoLibrary) => landed(visit, "/series"),
        Err(error) => refused(&error),
    }
}

/// The show a target is on, or the answer that says why not.
async fn open(visit: &Visit, show: SeriesId) -> Result<Show, Response<Body>> {
    match load(visit, show).await {
        Ok(Some(show)) => Ok(show),
        Ok(None) => Err(refused(&SeriesError::NotFound)),
        Err(error) => Err(read_failed(&error)),
    }
}

/// Asks for the search of a target the show has a Search for, and answers with its button,
/// busy while the search waits.
async fn search(visit: &Visit, target: SeriesTarget) -> Response<Body> {
    let show = match open(visit, target.series()).await {
        Ok(show) => show,
        Err(refusal) => return refusal,
    };
    let Some(button) = show.search_of(target) else {
        return refused(&SeriesError::NotFound);
    };
    if let Err(error) = visit.app.series().ask_search(target).await {
        return refused(&error);
    }
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{}", target.series())));
    }
    let searching = match visit
        .app
        .store()
        .waiting_series_searches(Some(target.series()))
        .await
    {
        Ok(searching) => searching,
        Err(error) => return read_failed(&error.into()),
    };
    let button = model::SearchButton {
        waiting: searching.get(&target).copied(),
        ..button.clone()
    };
    fragment(&view::SearchFragment {
        base: &visit.base,
        button: &button,
    })
}

/// What a busy Search button asks every two seconds: whether the search `?id=` of its target
/// has run. While it waits the answer is 204. Once it finished, the answer is the button again
/// and a notice of what it came to; once it is gone, the button again and nothing to say. A
/// target the show has no Search for any more is answered with nothing, which takes the button
/// away.
pub async fn search_state(visit: &Visit, target: SeriesTarget) -> Response<Body> {
    let asked = visit.params.get("id").and_then(row).map(SearchId::new);
    let found = match asked {
        Some(id) => visit.app.store().series_search_row(id).await,
        None => Ok(None),
    };
    let found = match found {
        Ok(found) => found.filter(|row| row.target == target),
        Err(error) => return read_failed(&error.into()),
    };
    let result = match found {
        Some(SearchRow { result: None, .. }) => return reply::empty(StatusCode::NO_CONTENT),
        Some(SearchRow { result, .. }) => result,
        None => None,
    };
    let show = match load(visit, target.series()).await {
        Ok(show) => show,
        Err(error) => return read_failed(&error),
    };
    let Some(button) = show.as_ref().and_then(|show| show.search_of(target)) else {
        return reply::html(StatusCode::OK, String::new());
    };
    let answer = fragment(&view::SearchFragment {
        base: &visit.base,
        button,
    });
    match result {
        Some(result) => with_notice(
            answer,
            Kind::Ok,
            &model::result_text(&button.label, &result),
        ),
        None => answer,
    }
}

/// Monitors the target or stops, and answers with the part of the page it changed. The service
/// refuses what the show does not have, so the show is read once, after.
async fn monitor(visit: &Visit, target: SeriesTarget, on: bool) -> Response<Body> {
    if let Err(error) = visit.app.series().set_monitored(target, on).await {
        return refused(&error);
    }
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{}", target.series())));
    }
    let show = match open(visit, target.series()).await {
        Ok(show) => show,
        Err(refusal) => return refusal,
    };
    let base = visit.base.as_str();
    match target {
        SeriesTarget::Show(_) => fragment(&view::ShowFragment { base, show: &show }),
        SeriesTarget::Season(_, number) => match show.season(number) {
            Some(season) => fragment(&view::SeasonFragment {
                base,
                show: &show,
                season,
            }),
            None => refused(&SeriesError::NotFound),
        },
        SeriesTarget::Episode(_, id) => match show.episode(id) {
            Some((season, episode)) => fragment(&view::EpisodeFragment {
                base,
                show: &show,
                season,
                episode,
            }),
            None => refused(&SeriesError::NotFound),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_below_series_is_a_page_or_a_row_and_nothing_else() {
        assert_eq!(place("add"), Some(Place::Add));
        assert_eq!(place("7"), Some(Place::Show(SeriesId::new(7))));
        assert_eq!(place("7/grabbed"), Some(Place::Grabbed(SeriesId::new(7))));
        for rest in [
            "",
            "0",
            "-1",
            "x",
            "7x",
            "Add",
            "add/1",
            "library",
            "7/",
            "7/episode",
            "7/episode/",
            "7/episode/0",
            "7/episode/x",
            "7/episode/12",
            "7/episodes/1",
            "7/season/x/search",
            "7/episode/0/search",
            "7/remove",
            "0/grabbed",
            "7/grabbed/1",
            "7/season/1",
            "99999999999999999999",
        ] {
            assert_eq!(place(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn each_button_of_the_pages_names_one_action() {
        let show = SeriesTarget::Show(SeriesId::new(7));
        let season = |number| SeriesTarget::Season(SeriesId::new(7), number);
        let episode = SeriesTarget::Episode(SeriesId::new(7), EpisodeId::new(12));
        for (path, action) in [
            ("/series/add/526", Action::Add(526)),
            ("/series/7/remove", Action::Remove(SeriesId::new(7))),
            ("/series/7/search", Action::Search(show)),
            ("/series/7/monitor", Action::Monitor(show, true)),
            ("/series/7/unmonitor", Action::Monitor(show, false)),
            ("/series/7/season/2/search", Action::Search(season(2))),
            (
                "/series/7/season/0/monitor",
                Action::Monitor(season(0), true),
            ),
            (
                "/series/7/episode/12/unmonitor",
                Action::Monitor(episode, false),
            ),
            ("/series/7/episode/12/search", Action::Search(episode)),
        ] {
            assert_eq!(parse(path), Some(action), "{path}");
        }
    }

    #[test]
    fn a_path_that_is_no_button_names_no_action() {
        for path in [
            "/series",
            "/series/",
            "/series/add",
            "/series/add/",
            "/series/add/0",
            "/series/add/x",
            "/series/add/4294967296",
            "/series/library",
            "/series/7",
            "/series/0/search",
            "/series/x/search",
            "/series/7/Search",
            "/series/7/explode",
            "/series/7/remove/now",
            "/series/7/season",
            "/series/7/season/x/search",
            "/series/7/season/65536/search",
            "/series/7/season/2",
            "/series/7/season/2/remove",
            "/series/7/episode/0/search",
            "/series/7/episode/12/remove",
            "/series/7/episode/12/search/now",
            "/history/7/search",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
        assert!(is_library("/series"));
        assert!(!is_library("/series/"));
        assert!(!is_library("/series/library"));
    }
}
