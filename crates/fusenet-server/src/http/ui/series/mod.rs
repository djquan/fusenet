//! The Series pages: the watched shows, a search of TVmaze to add one, and a show with its
//! seasons and episodes. They call the `Series` service and hold no state of their own.
//!
//! ```text
//!   GET  /series                         the shows
//!   GET  /series?sort=                   the shows, sorted by a header
//!   GET  /series/wanted?page=            Series::wanted ──► the shows that want episodes, with them
//!   GET  /series/upcoming                Series::upcoming ──► what airs in the next 14 days
//!   GET  /series/add?q=                  Series::lookup ──► a table of hits, each with its Add
//!   GET  /series/{id}                    Series::detail ──► seasons, episodes, the state of each
//!   GET  /series/{id}?season=            the same, with this season open
//!   GET  /series/{id}/live?since=&rows=&searches=&later=&open=   the poller of a show's page: what differs now
//!   GET  /series/wanted/live?show7=&searches=        the poller of Wanted, the same
//!   POST /series/add/{tvmaze}            Series::add ──► /series/{id}
//!   POST /series/{id}/remove | search | monitor | unmonitor | resolution | numbering | scene
//!   POST /series/{id}/title | title/{tid}/remove    another title of the show
//!   POST /series/{id}/season/{n}/search | monitor | unmonitor
//!   POST /series/{id}/episode/{eid}/search | monitor | unmonitor | replace | keep | undo/{replaced}
//! ```
//!
//! A button posts with htmx and gets the part of the page it changed: the show, the season or
//! the episode's row. A form that posts without htmx gets a redirect. A refusal is one sentence,
//! which the page's script shows as a notice: the sentences `SeriesError` and TVmaze's `Phrase`
//! already have.

pub mod live;
pub mod model;
pub mod view;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;

use super::notice::{Kind, with_notice};
use super::{Chrome, Visit};
use crate::domain::{
    AddHow, EpisodeId, Outcome, Phase, SearchId, SeriesId, SeriesTarget, Timestamp, TitleId,
};
use crate::http::calendar;
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::series::{SeriesError, ShowDetail, TvmazeError, UPCOMING_DAYS};
use crate::store::SearchRow;
use live::{Digest, Listed, Turned};
use model::{Episode, Group, Hit, Job, Jobs, Line, Show, Sort, count_text};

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
    /// Recent searches and grabs.
    Activity(SeriesId),
    /// `/series/{id}`.
    Show(SeriesId),
    /// `/series/{id}/live`: what the poller of a show's page asks, not a page.
    ShowLive(SeriesId),
    /// `/series/wanted/live`: what the poller of Wanted asks, not a page.
    WantedLive,
}

impl Place {
    /// Whether it is a page a visitor can be sent to, and not a piece of one.
    pub fn is_page(self) -> bool {
        matches!(
            self,
            Self::List
                | Self::Add
                | Self::Wanted
                | Self::Upcoming
                | Self::Show(_)
                | Self::Activity(_)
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
        ["wanted", "live"] => Some(Place::WantedLive),
        [id, "activity"] => show_id(id).map(Place::Activity),
        [id, "live"] => show_id(id).map(Place::ShowLive),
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
    /// Want the show in the resolution the form names from now on, with lower ones until it is found
    /// when the form says so.
    Resolution(SeriesId),
    /// Number the show as the form says from now on.
    Numbering(SeriesId),
    /// Set the release numbers that differ from TVmaze.
    Scene(SeriesId),
    /// Find the show by the title the form names too.
    AddTitle(SeriesId),
    /// Find the show by this other title of it no more.
    RemoveTitle(SeriesId, TitleId),
    /// Ask for another file in the place of the one the episode has, or keep that one.
    Replace(SeriesId, EpisodeId, bool),
    /// Put the previous video back during its week in retention.
    Undo(SeriesId, EpisodeId, i64),
    Media(SeriesId, EpisodeId),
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
        [id, "resolution"] => show_id(id).map(Action::Resolution),
        [id, "numbering"] => show_id(id).map(Action::Numbering),
        [id, "scene"] => show_id(id).map(Action::Scene),
        [id, "title"] => show_id(id).map(Action::AddTitle),
        [id, "title", title, "remove"] => {
            Some(Action::RemoveTitle(show_id(id)?, TitleId::new(row(title)?)))
        }
        [id, verb] => Some(Verb::of(verb)?.on(SeriesTarget::Show(show_id(id)?))),
        [id, "season", season, verb] => {
            let season = u16::try_from(number(season)?).ok()?;
            Some(Verb::of(verb)?.on(SeriesTarget::Season(show_id(id)?, season)))
        }
        [id, "episode", episode, "media"] => {
            Some(Action::Media(show_id(id)?, episode_id(episode)?))
        }
        [id, "episode", episode, "replace"] => {
            Some(Action::Replace(show_id(id)?, episode_id(episode)?, true))
        }
        [id, "episode", episode, "keep"] => {
            Some(Action::Replace(show_id(id)?, episode_id(episode)?, false))
        }
        [id, "episode", episode, "undo", replaced] => Some(Action::Undo(
            show_id(id)?,
            episode_id(episode)?,
            row(replaced)?,
        )),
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
pub(in crate::http::ui) fn refused(error: &SeriesError) -> Response<Body> {
    let status = match error {
        SeriesError::NotFound | SeriesError::Tvmaze(TvmazeError::NotFound) => StatusCode::NOT_FOUND,
        SeriesError::Already(_)
        | SeriesError::TwoShows(..)
        | SeriesError::NoIndexer
        | SeriesError::LibraryChanged
        | SeriesError::Fetching => StatusCode::CONFLICT,
        SeriesError::NotATitle => {
            return reply::text(StatusCode::BAD_REQUEST, "the form is not valid");
        }
        SeriesError::NoCategory | SeriesError::NoSuchSeason(_) => StatusCode::UNPROCESSABLE_ENTITY,
        SeriesError::LibraryAway(_) => StatusCode::SERVICE_UNAVAILABLE,
        SeriesError::Tvmaze(_) => StatusCode::BAD_GATEWAY,
        SeriesError::Store(crate::store::StoreError::ImportPending) => {
            return reply::message(StatusCode::CONFLICT, "Manual import pending");
        }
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
    let detail = visit.app.series().detail(id).await?;
    let Some(mut show) = draw(visit, detail.into_iter().collect()).await?.pop() else {
        return Ok(None);
    };
    let since = visit
        .app
        .series()
        .clock()
        .now()
        .secs()
        .saturating_sub(crate::collect::replaced::KEPT_SECS);
    let pairs = visit
        .app
        .store()
        .upgrades(crate::store::LibraryKind::Series, id.get(), since)
        .await?;
    if !pairs.is_empty() {
        let mut previous = HashMap::new();
        for pair in pairs {
            if let crate::store::Owner::Episode(_, episode) = pair.owner {
                previous.insert(episode, model::Undo::of(pair));
            }
        }
        for episode in show.seasons.iter_mut().flat_map(|s| &mut s.episodes) {
            episode.undo = previous.remove(&episode.id);
        }
    }
    Ok(Some(show))
}

/// The shows as a page draws them, with the word of each job that fetches an episode and the
/// searches that wait. The clock is read before the rest, so what moves after is seen by the next
/// look.
async fn draw(visit: &Visit, details: Vec<ShowDetail>) -> Result<Vec<Show>, SeriesError> {
    let now = visit.app.series().clock().now();
    let jobs = fetching(visit, &details).await?;
    let one = match details.as_slice() {
        [detail] => Some(detail.show.id),
        _ => None,
    };
    let searching = visit.app.store().waiting_series_searches(one).await?;
    Ok(details
        .into_iter()
        .map(|detail| Show::of(detail, now, &jobs, &searching))
        .collect())
}

/// The jobs that fetch an episode of `details`, in the words of the Queue or of History.
async fn fetching(visit: &Visit, details: &[ShowDetail]) -> Result<Jobs, SeriesError> {
    let ids = model::fetching(details);
    let mut jobs = Jobs::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(jobs);
    }
    let queue = visit.app.hub().refresh().await;
    for id in ids {
        let over = if queue.state.row(&id).is_some() {
            None
        } else {
            match visit.app.store().job(&id).await?.map(|row| row.phase) {
                Some(Phase::Finished(outcome)) => Some(outcome),
                _ => None,
            }
        };
        let job = match over {
            Some(outcome) => Job::over(matches!(outcome, Outcome::Failed { .. })),
            None => Job::queued(&id, &queue.state),
        };
        jobs.insert(id, job);
    }
    Ok(jobs)
}

fn read_failed(error: &SeriesError) -> Response<Body> {
    tracing::warn!(%error, "the Series page could not be read");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Series could not be read. Try again.",
    )
}

/// `/series`: the shows.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let shows = match visit.app.series().list().await {
        Ok(shows) => shows,
        Err(error) => return read_failed(&error),
    };
    let count = count_text(shows.len());
    let sort = Sort::parse(visit.params.get("sort").unwrap_or_default());
    let mut lines: Vec<Line> = shows.into_iter().map(Line::of).collect();
    sort.apply(&mut lines);
    if visit.params.get("view") == Some("posters") {
        let cards = lines
            .into_iter()
            .map(|show| super::media::Card {
                id: show.id.get(),
                title: show.heading,
                status: format!("{} · {}/{}", show.status, show.had, show.aired),
            })
            .collect();
        return super::media::gallery(
            visit,
            chrome,
            crate::store::LibraryKind::Series,
            cards,
            count,
            sort.value(),
        )
        .await
        .unwrap_or_else(|error| read_failed(&SeriesError::Store(error)));
    }
    reply::html(
        StatusCode::OK,
        render(&view::ListPage {
            chrome,
            tabs: view::tabs(&visit.base, "Shows"),
            headers: view::Headers::of(&visit.base, sort),
            shows: lines,
            count,
        }),
    )
}

/// How many shows a page of Wanted lists.
const WANTED_PER_PAGE: u32 = 20;

/// `/series/wanted`, at `?page=`: the watched shows with episodes that aired and have no file, each
/// with those episodes.
pub async fn wanted_page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    if visit.params.get("cutoff") == Some("1") {
        return super::cutoff::page(visit, chrome, crate::store::LibraryKind::Series).await;
    }
    let page = visit
        .params
        .get("page")
        .and_then(number)
        .and_then(|page| u32::try_from(page).ok())
        .unwrap_or(1)
        .max(1);
    let offset = (page - 1).saturating_mul(WANTED_PER_PAGE);
    let found = match visit.app.series().wanted(WANTED_PER_PAGE, offset).await {
        Ok(found) => found,
        Err(error) => return read_failed(&error),
    };
    let shows = match draw(visit, found.shows).await {
        Ok(shows) => shows,
        Err(error) => return read_failed(&error),
    };
    let groups: Vec<Group> = shows.iter().map(Group::of).collect();
    let listed = Listed {
        shows: groups
            .iter()
            .map(|group| (group.show, group.rows.iter().map(named).collect()))
            .collect(),
        coming: Vec::new(),
    };
    let searching = shows.into_iter().flat_map(|show| show.searching).collect();
    reply::html(
        StatusCode::OK,
        render(&view::WantedPage {
            chrome,
            tabs: view::tabs(&visit.base, "Wanted"),
            count: model::wanted_count(found.episodes),
            groups,
            poller: view::Poller::of_wanted(&listed, &searching),
            page,
            pages: found.shows_in_all.div_ceil(WANTED_PER_PAGE).max(1),
        }),
    )
}

/// `/series/upcoming`: the monitored episodes that air in the next days.
pub async fn upcoming_page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let rows = match visit.app.series().upcoming().await {
        Ok(rows) => rows,
        Err(error) => return read_failed(&error),
    };
    reply::html(
        StatusCode::OK,
        render(&view::UpcomingPage {
            chrome,
            tabs: view::tabs(&visit.base, "Upcoming"),
            count: model::upcoming_count(rows.len(), UPCOMING_DAYS),
            rows: rows.into_iter().map(model::AcrossLine::of).collect(),
            calendar: calendar::link(visit),
        }),
    )
}

/// `/series/add`: the search, and what TVmaze finds.
pub async fn add_page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let series = visit.app.series();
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
    let mut page = view::AddPage::new(chrome, q, hits, error);
    page.roots = match visit
        .app
        .store()
        .roots_of(crate::store::LibraryKind::Series)
        .await
    {
        Ok(roots) => roots,
        Err(error) => return read_failed(&error.into()),
    };
    if visit.htmx && visit.params.get("from") == Some("search") {
        return super::search::titles::shows(&page);
    }
    reply::html(StatusCode::OK, render(&page))
}

/// `/series/{id}`, or `None` for a show that is not watched.
pub async fn show_page(visit: &Visit, chrome: &Chrome, id: SeriesId) -> Option<Response<Body>> {
    let titles = match visit.app.series().titles(id).await {
        Ok(titles) => titles,
        Err(SeriesError::NotFound) => return None,
        Err(error) => return Some(read_failed(&error)),
    };
    let root = match visit
        .app
        .store()
        .title_root(crate::store::LibraryKind::Series, id.get())
        .await
    {
        Ok(found) => found,
        Err(error) => return Some(read_failed(&error.into())),
    };
    let details = match visit.app.store().series_details(id).await {
        Ok(details) => details,
        Err(error) => return Some(read_failed(&SeriesError::Store(error))),
    };
    match load(visit, id).await {
        Ok(Some(mut show)) => {
            if let Some(season) = visit.params.get("season") {
                show.open(season);
            }
            Some(reply::html(
                StatusCode::OK,
                render(&view::ShowPage {
                    root,
                    details,
                    profiles: match visit.app.store().release_profiles().await {
                        Ok(profiles) => profiles,
                        Err(error) => return Some(read_failed(&error.into())),
                    },
                    chrome,
                    show: &show,
                    titles: titles.into_iter().map(model::Title::of).collect(),
                }),
            ))
        }
        Ok(None) => None,
        Err(error) => Some(read_failed(&error)),
    }
}

/// An episode as a poller names it.
fn named(episode: &Episode) -> (EpisodeId, Digest) {
    (episode.id, episode.digest())
}

/// What the poller of a show's page asks: `since` when the page was read, the rows it shows a job
/// fetch and the searches it shows waiting. While each is as the page has it and nothing moved, the
/// answer is 204. Else it is what differs: the rows, those that are gone, the counts of their
/// seasons and the show, the Search buttons and the poller, out of band, and a notice of what each
/// search that is over came to. `later` are the seasons whose rows the page does not have, and `open`
/// those of them that were opened: their rows are in the answer whole, with a poller that follows them,
/// so that one look says what every row of the page is.
pub async fn show_live(visit: &Visit, id: SeriesId) -> Response<Body> {
    let shown: HashMap<EpisodeId, Digest> = visit
        .params
        .list("rows")
        .filter_map(live::read_row)
        .collect();
    let searches = live::Named::read(&visit.params);
    let since = visit
        .params
        .get("since")
        .and_then(number)
        .and_then(|secs| i64::try_from(secs).ok())
        .map_or(Timestamp::from_secs(i64::MAX), Timestamp::from_secs);
    let base = visit.base.as_str();
    let show = match load(visit, id).await {
        Ok(Some(show)) => show,
        Ok(None) => {
            return fragment(&view::PollerFragment {
                base,
                poller: view::Poller::over(),
            });
        }
        Err(error) => return read_failed(&error),
    };
    let turned = Turned::of(&searches, &show.searching);
    let targets = turned.targets();
    let rows: Vec<&Episode> = show
        .episodes()
        .filter(|episode| {
            let differs = match shown.get(&episode.id) {
                Some(digest) => *digest != episode.digest(),
                None => episode.moved_since(since),
            };
            differs || targets.contains(&SeriesTarget::Episode(id, episode.id))
        })
        .collect();
    let gone: Vec<EpisodeId> = shown
        .keys()
        .filter(|id| show.episode(**id).is_none())
        .copied()
        .collect();
    let named = |season: &model::Season, name: &str| {
        let mut numbers = visit.params.list(name);
        numbers.any(|number| number == season.number.to_string())
    };
    let opened: Vec<&model::Season> = (show.seasons.iter())
        .filter(|season| named(season, "open"))
        .collect();
    if rows.is_empty() && gone.is_empty() && opened.is_empty() && turned.is_none() {
        return reply::empty(StatusCode::NO_CONTENT);
    }
    let mut seasons = opened.clone();
    for (season, _) in rows.iter().filter_map(|row| show.episode(row.id)) {
        if !seasons.iter().any(|known| known.number == season.number) {
            seasons.push(season);
        }
    }
    let is_there = |row: &&Episode| {
        show.episode(row.id)
            .is_none_or(|(season, _)| !named(season, "later") && !named(season, "open"))
    };
    let answer = fragment(&view::ShowLive {
        base,
        show: &show,
        rows: rows.into_iter().filter(is_there).collect(),
        opened,
        gone,
        seasons,
        buttons: targets
            .iter()
            .filter(|target| !matches!(target, SeriesTarget::Episode(..)))
            .filter_map(|target| show.search_of(*target))
            .collect(),
    });
    with_results(visit, answer, &turned, std::slice::from_ref(&show)).await
}

/// What the poller of Wanted asks, which is what [`show_live`] is for a show's page. A row whose
/// episode is no longer wanted stays where it is and says what it is now, so that no row moves under
/// a finger; the counts are of what is wanted, and the next load leaves the row out.
pub async fn wanted_live(visit: &Visit) -> Response<Body> {
    let mut listed = Listed::read(&visit.params);
    let searches = live::Named::read(&visit.params);
    let waiting = match visit.app.store().waiting_series_searches(None).await {
        Ok(mut waiting) => {
            waiting.retain(|target, _| listed.has(target.series()));
            waiting
        }
        Err(error) => return read_failed(&error.into()),
    };
    let turned = Turned::of(&searches, &waiting);
    let targets = turned.targets();
    let mut details = Vec::new();
    let mut removed = Vec::new();
    for (id, _) in &listed.shows {
        let moves = listed.coming.contains(id) || targets.iter().any(|t| t.series() == *id);
        if !moves {
            continue;
        }
        match visit.app.series().detail(*id).await {
            Ok(Some(detail)) => details.push(detail),
            Ok(None) => removed.push(*id),
            Err(error) => return read_failed(&error),
        }
    }
    let shows = match draw(visit, details).await {
        Ok(shows) => shows,
        Err(error) => return read_failed(&error),
    };
    let mut rows = Vec::new();
    let mut gone = Vec::new();
    for show in &shows {
        let Some((_, shown)) = listed.shows.iter_mut().find(|(id, _)| *id == show.id) else {
            continue;
        };
        shown.retain_mut(|(id, digest)| {
            let Some((_, episode)) = show.episode(*id) else {
                gone.push(*id);
                return false;
            };
            if *digest != episode.digest() || targets.contains(&SeriesTarget::Episode(show.id, *id))
            {
                *digest = episode.digest();
                rows.push(episode);
            }
            true
        });
        let coming = shown
            .iter()
            .any(|(id, _)| show.episode(*id).is_some_and(|(_, episode)| episode.coming));
        listed.coming.retain(|id| *id != show.id);
        if coming {
            listed.coming.push(show.id);
        }
    }
    if rows.is_empty() && gone.is_empty() && removed.is_empty() && turned.is_none() {
        return reply::empty(StatusCode::NO_CONTENT);
    }
    listed.shows.retain(|(id, _)| !removed.contains(id));
    listed.coming.retain(|id| !removed.contains(id));
    let count = match visit.app.series().wanted(0, 0).await {
        Ok(found) => model::wanted_count(found.episodes),
        Err(error) => return read_failed(&error),
    };
    let answer = fragment(&view::WantedLive {
        base: &visit.base,
        groups: shows.iter().map(Group::of).collect(),
        rows,
        gone,
        removed,
        buttons: targets
            .iter()
            .filter(|target| matches!(target, SeriesTarget::Show(_)))
            .filter_map(|target| shows.iter().find(|show| show.id == target.series()))
            .map(|show| &show.search)
            .collect(),
        count,
        poller: view::Poller::of_wanted(&listed, &waiting),
    });
    with_results(visit, answer, &turned, &shows).await
}

/// `answer` with a notice of what the searches that are over came to, if there are any that a page
/// of `shows` can name. A search whose row is gone says nothing.
async fn with_results(
    visit: &Visit,
    answer: Response<Body>,
    turned: &Turned,
    shows: &[Show],
) -> Response<Body> {
    let mut said = Vec::new();
    let mut kind = Kind::Ok;
    for (id, target) in &turned.over {
        let result = match visit.app.store().series_search_row(*id).await {
            Ok(Some(SearchRow {
                target: of,
                result: Some(result),
            })) if of == *target => result,
            Ok(_) => continue,
            Err(error) => return read_failed(&error.into()),
        };
        let name = shows
            .iter()
            .find(|show| show.id == target.series())
            .and_then(|show| show.name_of(*target));
        if let Some(name) = name {
            said.push(model::result_text(*target, name, &result));
            if model::is_failure(&result) {
                kind = Kind::Error;
            }
        }
    }
    if said.is_empty() {
        answer
    } else {
        with_notice(answer, kind, &said.join(". "))
    }
}

fn fragment(template: &impl askama::Template) -> Response<Body> {
    reply::html(StatusCode::OK, render(template))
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
            Ok(()) | Err(SeriesError::NotFound) => {
                visit.app.hub().show_left().await;
                landed(visit, "/series")
            }
            Err(error) => refused(&error),
        },
        Action::Search(target) => search(visit, target, fields).await,
        Action::Monitor(target, on) => monitor(visit, target, on).await,
        Action::Resolution(id) => resolution(visit, id, fields).await,
        Action::Numbering(id) => numbering(visit, id, fields).await,
        Action::Scene(id) => scene(visit, id, fields).await,
        Action::AddTitle(id) => {
            let title = field(fields, "title");
            let done = visit.app.series().add_title(id, title).await;
            retitled(visit, id, done, true).await
        }
        Action::RemoveTitle(id, title) => {
            let done = visit.app.series().remove_title(id, title).await;
            retitled(visit, id, done, false).await
        }
        Action::Media(id, episode) => {
            let path = visit
                .app
                .store()
                .series_episodes(id)
                .await
                .ok()
                .flatten()
                .and_then(|rows| rows.episodes.into_iter().find(|row| row.id == episode))
                .and_then(|row| row.file)
                .map(|file| file.path);
            super::tracks::details(visit, visit.app.series().library(), id.get(), path).await
        }
        Action::Replace(id, episode, on) => replace(visit, id, episode, on, fields).await,
        Action::Undo(id, episode, replaced) => {
            match visit.app.series().undo_upgrade(id, episode, replaced).await {
                Ok(true) => file_reply(visit, id, episode, None).await,
                Ok(false) => unavailable(),
                Err(error) => refused(&error),
            }
        }
    }
}

pub(super) fn unavailable() -> Response<Body> {
    reply::message(
        StatusCode::CONFLICT,
        "Upgrade changed or no longer available".to_owned(),
    )
}

/// Both detail pages and both add forms use the same release preferences.
pub(super) fn wish_of(resolution: ResolutionFilter, fields: &[(String, String)]) -> Option<Wish> {
    let read = |key, default| match field(fields, key) {
        "" => Some(default),
        value => value.parse::<u32>().ok(),
    };
    let minimum = match field(fields, "minimum") {
        "" => 0,
        value => value.parse().ok()?,
    };
    let score_cutoff = match field(fields, "score_cutoff") {
        "" => None,
        value => Some(value.parse().ok()?),
    };
    let smaller = match field(fields, "smaller") {
        "" => false,
        "1" => true,
        _ => return None,
    };
    let prefs = fusenet_tv::preferences::Preferences::read(|key| field(fields, key), smaller)?;
    let rules = fusenet_tv::formats::Rules::read(
        read("window", 14)?.try_into().ok()?,
        read("delay", 0)?.try_into().ok()?,
        read("min_size", 0)?,
        read("max_size", 0)?,
        minimum,
        field(fields, "formats"),
    )?
    .with_score_cutoff(score_cutoff)
    .with_preferences(prefs);
    Some(Wish {
        upgrade: resolution != ResolutionFilter::Any && !field(fields, "upgrade").is_empty(),
        resolution: resolution.with_rules(rules),
    })
}

/// What the resolution of a show's page and its tick ask. The page shows the choice already, so the
/// answer changes nothing on it and says that it was taken.
async fn resolution(visit: &Visit, id: SeriesId, fields: &[(String, String)]) -> Response<Body> {
    if !field(fields, "profile_action").is_empty() {
        return super::profiles::edit(visit, crate::store::LibraryKind::Series, id.get(), fields)
            .await;
    }
    let Some(resolution) = model::resolution(field(fields, "resolution")) else {
        return reply::text(StatusCode::BAD_REQUEST, "the form is not valid");
    };
    let Some(wish) = wish_of(resolution, fields) else {
        return reply::text(StatusCode::BAD_REQUEST, "Invalid release rules");
    };
    if let Err(error) = visit.app.series().set_wish(id, wish.clone()).await {
        return refused(&error);
    }
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{id}")));
    }
    let said = format!("Resolution: {}", model::wish_label(wish));
    with_notice(reply::empty(StatusCode::NO_CONTENT), Kind::Ok, &said)
}

/// Answers a button of the other titles of a show with the titles it has now.
async fn retitled(
    visit: &Visit,
    id: SeriesId,
    done: Result<(), SeriesError>,
    added: bool,
) -> Response<Body> {
    let titles = match done {
        Ok(()) if !visit.htmx => return reply::redirect(&visit.at(&format!("/series/{id}"))),
        Ok(()) => visit.app.series().titles(id).await,
        Err(error) => Err(error),
    };
    match titles {
        Ok(titles) => fragment(&view::TitlesFragment {
            base: &visit.base,
            show: id,
            titles: titles.into_iter().map(model::Title::of).collect(),
            added,
        }),
        Err(error) => refused(&error),
    }
}

async fn scene(visit: &Visit, id: SeriesId, fields: &[(String, String)]) -> Response<Body> {
    use crate::store::SceneSaved;
    let Some((_, text)) = fields.iter().find(|(field, _)| field == "scene") else {
        return reply::text(StatusCode::BAD_REQUEST, "the form is not valid");
    };
    let scene = match text.parse::<fusenet_tv::Scene>() {
        Ok(scene) => scene,
        Err(error) => return reply::message(StatusCode::BAD_REQUEST, error.to_string()),
    };
    match visit.app.store().set_series_scene(id, scene).await {
        Ok(SceneSaved::Saved) => reply::redirect(&visit.at(&format!("/series/{id}"))),
        Ok(SceneSaved::Fetching) => refused(&SeriesError::Fetching),
        Ok(SceneSaved::NoShow) => refused(&SeriesError::NotFound),
        Ok(SceneSaved::NoEpisode(season, number)) => reply::message(
            StatusCode::BAD_REQUEST,
            format!("No listed episode S{season:02}E{number:02}"),
        ),
        Err(error) => refused(&SeriesError::Store(error)),
    }
}

/// What the numbering of a show's page asks. The answer is its seasons, whose episodes say the numbers
/// that its releases have.
async fn numbering(visit: &Visit, id: SeriesId, fields: &[(String, String)]) -> Response<Body> {
    let wanted = field(fields, "numbering");
    let Some(choice) = (model::NUMBERINGS.iter()).find(|choice| choice.value == wanted) else {
        return reply::text(StatusCode::BAD_REQUEST, "the form is not valid");
    };
    if let Err(error) = visit.app.series().set_numbering(id, choice.means).await {
        return refused(&error);
    }
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{id}")));
    }
    let show = match open(visit, id).await {
        Ok(show) => show,
        Err(refusal) => return refusal,
    };
    let base = visit.base.as_str();
    let said = format!("Numbering: {}", choice.label);
    let seasons = fragment(&view::ShowFragment { base, show: &show });
    with_notice(seasons, Kind::Ok, &said)
}

async fn add(visit: &Visit, tvmaze: u32, fields: &[(String, String)]) -> Response<Body> {
    let (Some(resolution), Some(monitor)) = (
        chosen(
            fields,
            "resolution",
            ResolutionFilter::Any,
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
    let Some(wish) = wish_of(resolution, fields) else {
        return reply::text(StatusCode::BAD_REQUEST, "Invalid release rules");
    };
    let root =
        match super::media::selected_root(visit, fields, crate::store::LibraryKind::Series).await {
            Ok(found) => found,
            Err(response) => return response,
        };
    match visit
        .app
        .series()
        .add_in(tvmaze, AddHow { wish, monitor }, root)
        .await
    {
        Ok(id) | Err(SeriesError::Already(id)) => landed(visit, &format!("/series/{id}")),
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

/// Asks for the search of a target the show has a Search for, and answers with its button, which is
/// busy while the search waits. The event wakes the page's poller once the answer is on the page,
/// which names the search to it: it finds it over, however soon that was, and draws the button again.
async fn search(
    visit: &Visit,
    target: SeriesTarget,
    fields: &[(String, String)],
) -> Response<Body> {
    let show = match open(visit, target.series()).await {
        Ok(show) => show,
        Err(refusal) => return refusal,
    };
    let Some(button) = show.search_of(target) else {
        return refused(&SeriesError::NotFound);
    };
    let search = match visit.app.series().ask_search(target).await {
        Ok(search) => search,
        Err(error) => return refused(&error),
    };
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{}", target.series())));
    }
    let button = model::SearchButton {
        waiting: true,
        ..button.clone()
    };
    asked_for(fragment(&view::SearchFragment {
        base: &visit.base,
        button: &button,
        asked: asked_with(fields, Some(search), target),
    }))
}

/// The searches asked for on a page, as its form named them, and `search` of `target`.
fn asked_with(
    fields: &[(String, String)],
    search: Option<SearchId>,
    target: SeriesTarget,
) -> String {
    let before = field(fields, "asked").split(',');
    let named = before.filter_map(live::read_search);
    let named = named.chain(search.map(|search| (search, target)));
    let named: Vec<String> = named
        .map(|(id, target)| live::name_search(id, target))
        .collect();
    named.join(",")
}

/// `answer`, which wakes the page's poller once it is on the page.
fn asked_for(mut answer: Response<Body>) -> Response<Body> {
    answer.headers_mut().insert(
        "hx-trigger-after-swap",
        HeaderValue::from_static(view::ASKED),
    );
    answer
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
            // The page may not have had its rows, and then its poller does not know them.
            Some(season) => asked_for(fragment(&view::SeasonFragment {
                base,
                show: &show,
                season,
            })),
            None => refused(&SeriesError::NotFound),
        },
        SeriesTarget::Episode(_, id) => match show.episode(id) {
            Some((season, episode)) => fragment(&view::EpisodeFragment {
                base,
                show: &show,
                season,
                episode,
                asked: None,
            }),
            None => refused(&SeriesError::NotFound),
        },
    }
}

/// Asks for another file in the place of the one the episode has, or keeps that one, and answers
/// with the episode's row, whose Details stay open. The event wakes the page's poller, which says what
/// the search came to: the answer names the search, so that the poller leaves the row as it is while
/// it waits.
async fn replace(
    visit: &Visit,
    id: SeriesId,
    episode: EpisodeId,
    on: bool,
    fields: &[(String, String)],
) -> Response<Body> {
    let series = visit.app.series();
    let done = if on {
        series.replace(id, episode).await
    } else {
        series.keep(id, episode).await
    };
    if let Err(error) = done {
        return refused(&error);
    }
    file_reply(visit, id, episode, Some(fields)).await
}

async fn file_reply(
    visit: &Visit,
    id: SeriesId,
    episode: EpisodeId,
    fields: Option<&[(String, String)]>,
) -> Response<Body> {
    if !visit.htmx {
        return reply::redirect(&visit.at(&format!("/series/{id}")));
    }
    let show = match open(visit, id).await {
        Ok(show) => show,
        Err(refusal) => return refusal,
    };
    let Some((season, episode)) = show.episode(episode) else {
        return refused(&SeriesError::NotFound);
    };
    let mut episode = episode.clone();
    episode.open = true;
    let target = SeriesTarget::Episode(id, episode.id);
    let search = show.searching.get(&target).copied();
    let answer = fragment(&view::EpisodeFragment {
        base: &visit.base,
        show: &show,
        season,
        episode: &episode,
        asked: fields.map(|fields| asked_with(fields, search, target)),
    });
    if fields.is_some() {
        asked_for(answer)
    } else {
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_below_series_is_a_page_or_a_row_and_nothing_else() {
        assert_eq!(place("add"), Some(Place::Add));
        assert_eq!(place("7"), Some(Place::Show(SeriesId::new(7))));
        assert_eq!(place("7/live"), Some(Place::ShowLive(SeriesId::new(7))));
        assert_eq!(place("wanted/live"), Some(Place::WantedLive));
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
            "7/season/1/search",
            "7/search",
            "upcoming/live",
            "7/remove",
            "0/live",
            "7/live/1",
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
            ("/series/7/resolution", Action::Resolution(SeriesId::new(7))),
            ("/series/7/numbering", Action::Numbering(SeriesId::new(7))),
            ("/series/7/title", Action::AddTitle(SeriesId::new(7))),
            (
                "/series/7/title/4/remove",
                Action::RemoveTitle(SeriesId::new(7), TitleId::new(4)),
            ),
            (
                "/series/7/episode/12/replace",
                Action::Replace(SeriesId::new(7), EpisodeId::new(12), true),
            ),
            (
                "/series/7/episode/12/keep",
                Action::Replace(SeriesId::new(7), EpisodeId::new(12), false),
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
            "/series/7/season/2/resolution",
            "/series/7/season/2/numbering",
            "/series/7/title/0/remove",
            "/series/7/title/4",
            "/series/7/title/4/add",
            "/series/7/episode/0/search",
            "/series/7/replace",
            "/series/7/season/2/replace",
            "/series/7/episode/0/replace",
            "/series/7/episode/12/remove",
            "/series/7/episode/12/search/now",
            "/history/7/search",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }
}
