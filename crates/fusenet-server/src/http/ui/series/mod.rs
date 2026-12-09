//! The Series pages: the watched shows, a search of TVmaze to add one, and a show with its
//! seasons and episodes. They call the `Series` service and hold no state of their own.
//!
//! ```text
//!   GET  /series                         the library folder, or the shows
//!   GET  /series/add?q=                  Series::lookup ──► a table of hits, each with its Add
//!   GET  /series/{id}                    Series::detail ──► seasons, episodes, the state of each
//!   GET  /series/{id}/episode/{eid}      one row of a season, which a grabbed row asks for again
//!   POST /series/library                 Series::set_library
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

use std::collections::HashSet;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

use super::notice::{Kind, with_notice};
use super::{Chrome, Visit};
use crate::domain::{AddHow, EpisodeId, SeriesId, SeriesTarget};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::series::{SeriesError, TvmazeError};
use model::{Hit, Line, Show, count_text};

/// A page or a fragment of the section, by its path below `/series/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `/series`.
    List,
    /// `/series/add`.
    Add,
    /// `/series/{id}`.
    Show(SeriesId),
    /// `/series/{id}/episode/{eid}`: a row of a season, not a page.
    Episode(SeriesId, EpisodeId),
}

/// What `rest`, the path below `/series/`, is.
pub fn place(rest: &str) -> Option<Place> {
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["add"] => Some(Place::Add),
        [id] => show_id(id).map(Place::Show),
        [id, "episode", episode] => Some(Place::Episode(show_id(id)?, episode_id(episode)?)),
        _ => None,
    }
}

/// The part of a show a button is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Show,
    /// A season of the show, by its number: 0 is the specials.
    Season(u16),
    Episode(EpisodeId),
}

/// A show, or a season or an episode of it. The service knows an episode by its own id, so the
/// show is here to say which page the button was on: an episode that is not the show's is not
/// found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub show: SeriesId,
    pub part: Part,
}

impl Target {
    fn of_service(self) -> SeriesTarget {
        match self.part {
            Part::Show => SeriesTarget::Show(self.show),
            Part::Season(number) => SeriesTarget::Season(self.show, number),
            Part::Episode(id) => SeriesTarget::Episode(id),
        }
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
    Search(Target),
    /// Monitor the target, or stop.
    Monitor(Target, bool),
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

    fn on(self, target: Target) -> Action {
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

/// Whether `path` is the form that sets the library folder.
pub fn is_library(path: &str) -> bool {
    path == "/series/library"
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
        [id, verb] => {
            let target = Target {
                show: show_id(id)?,
                part: Part::Show,
            };
            Some(Verb::of(verb)?.on(target))
        }
        [id, "season", season, verb] => {
            let target = Target {
                show: show_id(id)?,
                part: Part::Season(u16::try_from(number(season)?).ok()?),
            };
            Some(Verb::of(verb)?.on(target))
        }
        [id, "episode", episode, verb] => {
            let target = Target {
                show: show_id(id)?,
                part: Part::Episode(episode_id(episode)?),
            };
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
    Ok(Some(Show::of(detail, series.clock().now(), &finished)))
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
    reply::html(
        status,
        render(&view::ListPage {
            chrome,
            library,
            typed,
            error,
            shows: shows.into_iter().map(Line::of).collect(),
            count,
        }),
    )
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
            Ok(hits) => (Some(hits.into_iter().map(Hit::of).collect()), None),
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

/// A row of a season, as a grabbed row asks for it again. A row that is gone, because the show
/// or the episode is, is answered with nothing, which takes it away and ends the asking.
pub async fn episode_row(visit: &Visit, show: SeriesId, id: EpisodeId) -> Response<Body> {
    match load(visit, show).await {
        Ok(found) => match found.as_ref().and_then(|show| show.episode(id)) {
            Some((season, episode)) => fragment(&view::EpisodeFragment {
                base: &visit.base,
                season,
                episode,
            }),
            None if visit.htmx => reply::html(StatusCode::OK, String::new()),
            None => reply::message(StatusCode::NOT_FOUND, SeriesError::NotFound.to_string()),
        },
        Err(error) => read_failed(&error),
    }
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

/// The part of `show` a target names, or the refusal that nothing of the show is.
fn found(show: &Show, target: Target) -> Result<String, Response<Body>> {
    let gone = || refused(&SeriesError::NotFound);
    match target.part {
        Part::Show => Ok(show.title.clone()),
        Part::Season(number) => show
            .season(number)
            .map(|season| season.name.clone())
            .ok_or_else(gone),
        Part::Episode(id) => show
            .episode(id)
            .map(|(_, episode)| episode.name.clone())
            .ok_or_else(gone),
    }
}

/// The show a target is on, with the name of the part it is about, or the answer that says why
/// not.
async fn open(visit: &Visit, target: Target) -> Result<(Show, String), Response<Body>> {
    let show = match load(visit, target.show).await {
        Ok(Some(show)) => show,
        Ok(None) => return Err(refused(&SeriesError::NotFound)),
        Err(error) => return Err(read_failed(&error)),
    };
    let name = found(&show, target)?;
    Ok((show, name))
}

async fn search(visit: &Visit, target: Target) -> Response<Body> {
    let (_, name) = match open(visit, target).await {
        Ok(opened) => opened,
        Err(refusal) => return refusal,
    };
    match visit.app.series().ask_search(target.of_service()).await {
        Ok(()) if visit.htmx => with_notice(
            reply::empty(StatusCode::OK),
            Kind::Ok,
            &format!("Searching for {name}."),
        ),
        Ok(()) => reply::redirect(&visit.at(&format!("/series/{}", target.show))),
        Err(error) => refused(&error),
    }
}

async fn monitor(visit: &Visit, target: Target, on: bool) -> Response<Body> {
    if let Err(refusal) = open(visit, target).await {
        return refusal;
    }
    if let Err(error) = visit
        .app
        .series()
        .set_monitored(target.of_service(), on)
        .await
    {
        return refused(&error);
    }
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{}", target.show)));
    }
    let show = match load(visit, target.show).await {
        Ok(Some(show)) => show,
        Ok(None) => return refused(&SeriesError::NotFound),
        Err(error) => return read_failed(&error),
    };
    let base = visit.base.as_str();
    match target.part {
        Part::Show => fragment(&view::ShowFragment { base, show: &show }),
        Part::Season(number) => match show.season(number) {
            Some(season) => fragment(&view::SeasonFragment { base, season }),
            None => refused(&SeriesError::NotFound),
        },
        Part::Episode(id) => match show.episode(id) {
            Some((season, episode)) => fragment(&view::EpisodeFragment {
                base,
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

    fn target(show: i64, part: Part) -> Target {
        Target {
            show: SeriesId::new(show),
            part,
        }
    }

    #[test]
    fn a_path_below_series_is_a_page_or_a_row_and_nothing_else() {
        assert_eq!(place("add"), Some(Place::Add));
        assert_eq!(place("7"), Some(Place::Show(SeriesId::new(7))));
        assert_eq!(
            place("7/episode/12"),
            Some(Place::Episode(SeriesId::new(7), EpisodeId::new(12)))
        );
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
            "7/episodes/1",
            "7/season/1",
            "7/episode/1/search",
            "99999999999999999999",
        ] {
            assert_eq!(place(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn each_button_of_the_pages_names_one_action() {
        let show = |part| target(7, part);
        for (path, action) in [
            ("/series/add/526", Action::Add(526)),
            ("/series/7/remove", Action::Remove(SeriesId::new(7))),
            ("/series/7/search", Action::Search(show(Part::Show))),
            ("/series/7/monitor", Action::Monitor(show(Part::Show), true)),
            (
                "/series/7/unmonitor",
                Action::Monitor(show(Part::Show), false),
            ),
            (
                "/series/7/season/2/search",
                Action::Search(show(Part::Season(2))),
            ),
            (
                "/series/7/season/0/monitor",
                Action::Monitor(show(Part::Season(0)), true),
            ),
            (
                "/series/7/episode/12/unmonitor",
                Action::Monitor(show(Part::Episode(EpisodeId::new(12))), false),
            ),
            (
                "/series/7/episode/12/search",
                Action::Search(show(Part::Episode(EpisodeId::new(12)))),
            ),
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
        assert!(is_library("/series/library"));
        assert!(!is_library("/series/library/"));
    }
}
