//! The Movies pages: the watched movies, the search that adds one, what is wanted and what comes
//! (`docs/features/plan.md`). They call the `Movies` service and hold no state of their own.
//!
//! ```text
//!   GET  /movies?sort=                   every movie, and /movies/wanted those that are wanted
//!   GET  /movies/upcoming                the days that come in the next 90
//!   GET  /movies/add?q=                  Movies::lookup ──► hits, each with its Add
//!   GET  /movies/{id}                    a movie
//!   GET  /movies/live?rows= | /movies/{id}/live?rows=   the poller of a page: what differs now
//!   POST /movies/add/{tmdb}              Movies::add ──► /movies/{id}
//!   POST /movies/{id}/remove | search | monitor | unmonitor | wish | replace | keep | undo/{replaced}
//! ```
//!
//! With no key of TMDB, Add goes to Settings, Movies, and a save from there comes back.

mod discovery;
pub mod model;
pub mod view;

use super::series::wish_of;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};
use fusenet_tv::choose::ResolutionFilter;

use super::notice::{Kind, with_notice};
use super::series::model::{Job, Jobs, resolution, upcoming_count, wanted_count, wish_label};
use super::settings::go;
use super::{Chrome, Visit};
use crate::domain::{
    Availability, MovieId, MovieState, Outcome, Phase, SearchId, SearchNote, Timestamp,
};
use crate::http::calendar;
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::movies::{AddMovie, MovieError, MovieView, TmdbError, UPCOMING_DAYS};
use model::{Hit, Movie, Shown, Sort};

/// Which of the Movies pages a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `/movies`.
    List,
    /// `/movies/add`.
    Add,
    Discover(Option<crate::movies::Source>),
    /// `/movies/wanted`.
    Wanted,
    /// `/movies/upcoming`.
    Upcoming,
    /// Recent searches and grabs.
    Activity(MovieId),
    /// `/movies/{id}`.
    Movie(MovieId),
    /// `/movies/live`, `/movies/wanted/live` and `/movies/{id}/live`: what the poller of a page
    /// asks, not a page.
    Live(Polled),
}

/// The page whose poller asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polled {
    List,
    Wanted,
    Movie(MovieId),
}

impl Polled {
    /// Where it asks.
    fn path(self) -> String {
        match self {
            Self::List => "/movies/live".to_owned(),
            Self::Wanted => "/movies/wanted/live".to_owned(),
            Self::Movie(id) => format!("/movies/{id}/live"),
        }
    }
}

impl Place {
    /// Whether it is a page a visitor can be sent to, and not a piece of one.
    pub fn is_page(self) -> bool {
        !matches!(self, Self::Live(_))
    }
}

/// What `rest`, the path below `/movies/`, is.
pub fn place(rest: &str) -> Option<Place> {
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["add"] => Some(Place::Add),
        ["discover"] => Some(Place::Discover(None)),
        ["discover", path @ ..] => {
            discovery::source(path).map(|source| Place::Discover(Some(source)))
        }
        ["wanted"] => Some(Place::Wanted),
        ["upcoming"] => Some(Place::Upcoming),
        ["live"] => Some(Place::Live(Polled::List)),
        ["wanted", "live"] => Some(Place::Live(Polled::Wanted)),
        [id] => movie_id(id).map(Place::Movie),
        [id, "activity"] => movie_id(id).map(Place::Activity),
        [id, "live"] => movie_id(id).map(|id| Place::Live(Polled::Movie(id))),
        _ => None,
    }
}

/// What a button of the pages asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Watch the movie TMDB knows as this, as the row's choices say.
    Add(u32),
    Follow(fusenet_tv::tmdb::Group, bool),
    ImportWatchlist,
    ClearWatchlist,
    /// Stop watching the movie. Its file stays.
    Remove(MovieId),
    /// Ask the watcher to search for it now.
    Search(MovieId),
    /// Monitor it, or stop.
    Monitor(MovieId, bool),
    /// Want it in what the form says from now on: a resolution, and whether a lower one is taken.
    Wish(MovieId),
    Availability(MovieId),
    /// Ask for another file in the place of the one it has, or keep that one.
    Replace(MovieId, bool),
    /// Put the previous video back during its week in retention.
    Undo(MovieId, i64),
    Media(MovieId),
}

/// The action a path under `/movies/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let parts: Vec<&str> = path.strip_prefix("/movies/")?.split('/').collect();
    match parts.as_slice() {
        ["add", tmdb] => plain_number(tmdb).map(Action::Add),
        [id, "undo", replaced] => Some(Action::Undo(movie_id(id)?, plain_number(replaced)?)),
        ["discover", "import"] => Some(Action::ImportWatchlist),
        ["discover", "clear"] => Some(Action::ClearWatchlist),
        ["discover", kind, id, verb @ ("follow" | "unfollow")] => {
            let group = fusenet_tv::tmdb::Group::of(kind, plain_number(id)?)?;
            Some(Action::Follow(group, *verb == "follow"))
        }
        [id, verb] => {
            let id = movie_id(id)?;
            match *verb {
                "remove" => Some(Action::Remove(id)),
                "search" => Some(Action::Search(id)),
                "monitor" => Some(Action::Monitor(id, true)),
                "unmonitor" => Some(Action::Monitor(id, false)),
                "wish" => Some(Action::Wish(id)),
                "availability" => Some(Action::Availability(id)),
                "media" => Some(Action::Media(id)),
                "replace" => Some(Action::Replace(id, true)),
                "keep" => Some(Action::Replace(id, false)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A number as a link writes it: digits alone, with no zero before them.
fn plain_number<T: std::str::FromStr>(text: &str) -> Option<T> {
    let plain = text.bytes().all(|b| b.is_ascii_digit()) && !text.starts_with('0');
    plain.then(|| text.parse().ok()).flatten()
}

fn movie_id(text: &str) -> Option<MovieId> {
    plain_number(text).map(MovieId::new)
}

fn words(error: &MovieError) -> String {
    match error {
        MovieError::Tmdb(error) => error.plain().to_string(),
        other => other.to_string(),
    }
}

/// A refusal: a sentence, with the status that says whose it is.
pub(in crate::http::ui) fn refused(error: &MovieError) -> Response<Body> {
    let status = match error {
        MovieError::NotFound | MovieError::Tmdb(TmdbError::NotFound) => StatusCode::NOT_FOUND,
        MovieError::LibraryAway(_) => StatusCode::SERVICE_UNAVAILABLE,
        MovieError::Already(_)
        | MovieError::NoIndexer
        | MovieError::LibraryChanged
        | MovieError::Fetching => StatusCode::CONFLICT,
        MovieError::Tmdb(_) => StatusCode::BAD_GATEWAY,
        MovieError::Store(crate::store::StoreError::ImportPending) => {
            return reply::message(StatusCode::CONFLICT, "Manual import pending");
        }
        MovieError::Config(_) | MovieError::Store(_) => {
            tracing::warn!(%error, "a page of Movies could not do what it was asked");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Movies could not be changed. Try again.",
            );
        }
    };
    reply::message(status, words(error))
}

fn read_failed(error: &MovieError) -> Response<Body> {
    tracing::warn!(%error, "the Movies page could not be read");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Movies could not be read. Try again.",
    )
}

fn now(visit: &Visit) -> Timestamp {
    visit.app.movies().clock().now()
}

/// The movies as a page draws them, with the word of each job that fetches one.
async fn draw(visit: &Visit, views: Vec<MovieView>) -> Result<Vec<Movie>, MovieError> {
    let mut jobs = Jobs::new();
    let grabbed: Vec<_> = views
        .iter()
        .filter_map(|view| match &view.state {
            MovieState::Grabbed(job) => Some(job.clone()),
            _ => view.better.clone(),
        })
        .collect();
    if !grabbed.is_empty() {
        let queue = visit.app.hub().refresh().await;
        for id in grabbed {
            let over = match queue.state.row(&id) {
                Some(_) => None,
                None => visit.app.store().job(&id).await?.map(|row| row.phase),
            };
            let job = match over {
                Some(Phase::Finished(outcome)) => {
                    Job::over(matches!(outcome, Outcome::Failed { .. }))
                }
                _ => Job::queued(&id, &queue.state),
            };
            jobs.insert(id, job);
        }
    }
    let now = now(visit);
    Ok(views
        .into_iter()
        .map(|view| Movie::of(view, now, &jobs))
        .collect())
}

/// A page.
pub async fn page(visit: &Visit, chrome: &Chrome, place: Place) -> Response<Body> {
    let page = match place {
        Place::List => list(visit, chrome).await,
        Place::Wanted if visit.params.get("cutoff") == Some("1") => {
            return super::cutoff::page(visit, chrome, crate::store::LibraryKind::Movies).await;
        }
        Place::Wanted => wanted(visit, chrome).await,
        Place::Upcoming => upcoming(visit, chrome).await,
        Place::Add => add_page(visit, chrome).await,
        Place::Discover(source) => discovery::page(visit, chrome, source).await,
        Place::Activity(id) => {
            return super::activity::page(
                visit,
                chrome,
                crate::store::LibraryKind::Movies,
                id.get(),
            )
            .await;
        }
        Place::Movie(id) => match movie_page(visit, chrome, id).await {
            Ok(Some(page)) => Ok(page),
            Ok(None) => Ok(super::not_found(chrome)),
            Err(error) => Err(error),
        },
        Place::Live(page) => live(visit, page).await,
    };
    page.unwrap_or_else(|error| read_failed(&error))
}

async fn list(visit: &Visit, chrome: &Chrome) -> Result<Response<Body>, MovieError> {
    let mut movies = draw(visit, visit.app.movies().list().await?).await?;
    let sort = Sort::parse(visit.params.get("sort").unwrap_or_default());
    sort.apply(&mut movies);
    if visit.params.get("view") == Some("posters") {
        let count = model::count_text(movies.len());
        let cards = movies
            .into_iter()
            .map(|movie| super::media::Card {
                id: movie.id.get(),
                title: movie.heading,
                status: movie.state.word.to_owned(),
            })
            .collect();
        return Ok(super::media::gallery(
            visit,
            chrome,
            crate::store::LibraryKind::Movies,
            cards,
            count,
            sort.value(),
        )
        .await?);
    }
    Ok(fragment(&view::ListPage {
        chrome,
        name: "Movies",
        tabs: view::tabs(&visit.base, "Movies"),
        headers: Some(view::Headers::of(&visit.base, sort)),
        count: model::count_text(movies.len()),
        poller: view::poller(Polled::List, &movies),
        movies,
    }))
}

/// How many of `views` are wanted now, in words.
fn wanted_text(views: &[MovieView]) -> String {
    let wanted = views.iter().filter(|view| view.state == MovieState::Wanted);
    wanted_count(u32::try_from(wanted.count()).unwrap_or(u32::MAX))
}

/// The movies that are out, monitored, not here and not being fetched, the one that came out last
/// first.
async fn wanted(visit: &Visit, chrome: &Chrome) -> Result<Response<Body>, MovieError> {
    let mut views = visit.app.movies().list().await?;
    views.retain(|view| view.state == MovieState::Wanted);
    let count = wanted_text(&views);
    let mut movies = draw(visit, views).await?;
    model::newest_first(&mut movies);
    Ok(fragment(&view::ListPage {
        chrome,
        name: "Wanted",
        tabs: view::tabs(&visit.base, "Wanted"),
        headers: None,
        count,
        poller: view::poller(Polled::Wanted, &movies),
        movies,
    }))
}

async fn upcoming(visit: &Visit, chrome: &Chrome) -> Result<Response<Body>, MovieError> {
    let views = visit.app.movies().list().await?;
    let now = now(visit);
    let until = Timestamp::from_secs(now.secs() + UPCOMING_DAYS * 86_400);
    let rows = model::coming(&views, now, until);
    Ok(fragment(&view::UpcomingPage {
        chrome,
        tabs: view::tabs(&visit.base, "Upcoming"),
        count: upcoming_count(rows.len(), UPCOMING_DAYS),
        rows,
        calendar: calendar::link(visit),
    }))
}

/// `/movies/add`: the search, and what TMDB finds. With no key it goes where the key is entered.
async fn add_page(visit: &Visit, chrome: &Chrome) -> Result<Response<Body>, MovieError> {
    let movies = visit.app.movies();
    if !movies.has_key() {
        return Ok(go(visit, NO_KEY));
    }
    let q = visit.params.get("q").unwrap_or_default().trim().to_owned();
    let (hits, error) = if q.is_empty() {
        (None, None)
    } else {
        match movies.lookup(&q).await {
            Ok(found) => {
                let watched = visit.app.store().movies_by_tmdb().await?;
                let hits = found.into_iter().map(|hit| {
                    let id = watched.get(&hit.id).copied();
                    Hit::of(hit, id)
                });
                (Some(hits.collect()), None)
            }
            Err(error) => (None, Some(words(&error))),
        }
    };
    let mut page = view::AddPage::new(chrome, q, hits, error);
    page.roots = visit
        .app
        .store()
        .roots_of(crate::store::LibraryKind::Movies)
        .await?;
    if visit.htmx && visit.params.get("from") == Some("search") {
        return Ok(super::search::titles::films(&page));
    }
    Ok(fragment(&page))
}

/// Where Add goes when there is no key of TMDB.
const NO_KEY: &str = "/settings/movies?then=add";

async fn movie_page(
    visit: &Visit,
    chrome: &Chrome,
    id: MovieId,
) -> Result<Option<Response<Body>>, MovieError> {
    let profiles = visit.app.store().release_profiles().await?;
    let root = visit
        .app
        .store()
        .title_root(crate::store::LibraryKind::Movies, id.get())
        .await?;
    let details = visit.app.store().movie_details(id).await?;
    Ok(open(visit, id).await?.map(|movie| {
        fragment(&view::MoviePage {
            root,
            details,
            profiles,
            chrome,
            poller: view::poller(Polled::Movie(id), [&movie]),
            movie: &movie,
        })
    }))
}

async fn open(visit: &Visit, id: MovieId) -> Result<Option<Movie>, MovieError> {
    let view = visit.app.movies().detail(id).await?;
    let mut movie = draw(visit, view.into_iter().collect()).await?.pop();
    if let Some(movie) = &mut movie {
        previous(visit, movie).await?;
    }
    Ok(movie)
}

async fn previous(visit: &Visit, movie: &mut Movie) -> Result<(), MovieError> {
    if movie.replacing == Some(false) {
        let since = now(visit)
            .secs()
            .saturating_sub(crate::collect::replaced::KEPT_SECS);
        movie.undo = visit
            .app
            .store()
            .upgrades(crate::store::LibraryKind::Movies, movie.id.get(), since)
            .await?
            .into_iter()
            .next()
            .map(super::series::model::Undo::of);
    }
    Ok(())
}

/// What the poller of `page` asks: the rows of the page that may change (`Movie::may_change`), and
/// the search that was `asked` for since. While each is as the page has it the answer is 204. Else it is what differs and the poller,
/// out of band, and a notice of what each search that is over came to. A row whose movie is no longer
/// wanted stays on Wanted and says what it is now.
async fn live(visit: &Visit, page: Polled) -> Result<Response<Body>, MovieError> {
    let mut shown: Vec<Shown> = visit.params.list("rows").filter_map(Shown::read).collect();
    let asked = visit.params.get("asked").and_then(read_asked);
    if let Some((id, search)) = asked
        && let Some(row) = shown.iter_mut().find(|row| row.id == id)
    {
        row.search = Some(search);
    }
    let movies = visit.app.movies();
    let mut views = match page {
        Polled::Movie(id) => movies.detail(id).await?.into_iter().collect(),
        Polled::List => {
            movies
                .these(shown.iter().map(|row| row.id).collect())
                .await?
        }
        // It says how many are wanted.
        Polled::Wanted => movies.list().await?,
    };
    let wanted = (page == Polled::Wanted).then(|| wanted_text(&views));
    let find = |id: MovieId| shown.iter().find(|row| row.id == id);
    views.retain(|view| find(view.movie.id).is_some());
    let mut known = draw(visit, views).await?;
    if let Polled::Movie(_) = page
        && let Some(movie) = known.first_mut()
    {
        previous(visit, movie).await?;
    }
    let rows: Vec<&Movie> = known
        .iter()
        .filter(|movie| find(movie.id).is_none_or(|row| *row != movie.shown()))
        .collect();
    let gone: Vec<MovieId> = shown
        .iter()
        .map(|row| row.id)
        .filter(|id| !known.iter().any(|movie| movie.id == *id))
        .collect();
    if rows.is_empty() && gone.is_empty() && asked.is_none() {
        return Ok(reply::empty(StatusCode::NO_CONTENT));
    }
    let answer = fragment(&view::Live {
        base: &visit.base,
        rows,
        gone,
        is_page: matches!(page, Polled::Movie(_)),
        wanted,
        poller: view::poller(page, &known),
    });
    let mut said = Vec::new();
    let mut kind = Kind::Ok;
    for row in &shown {
        let Some(movie) = known.iter().find(|movie| movie.id == row.id) else {
            continue;
        };
        let Some(search) = row.search.filter(|id| movie.waiting != Some(*id)) else {
            continue;
        };
        if let Some((_, Some(result))) = visit.app.store().movie_search_row(search).await? {
            said.push(model::result_text(&movie.title, &result));
            if result.note.is_some_and(SearchNote::is_failure) {
                kind = Kind::Error;
            }
        }
    }
    Ok(match said.is_empty() {
        true => answer,
        false => with_notice(answer, kind, &said.join(". ")),
    })
}

/// The movie and the search of it that a poller names as `asked`: `12.5`.
fn read_asked(text: &str) -> Option<(MovieId, SearchId)> {
    let (movie, search) = text.split_once('.')?;
    Some((movie_id(movie)?, SearchId::new(plain_number(search)?)))
}

fn fragment(template: &impl askama::Template) -> Response<Body> {
    reply::html(StatusCode::OK, render(template))
}

/// A button.
pub async fn run(
    visit: &Visit,
    _chrome: &Chrome,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    let movies = visit.app.movies();
    let done = match action {
        Action::Add(tmdb) => add(visit, tmdb, fields).await,
        Action::ImportWatchlist => {
            let Some(how) = choices(fields) else {
                return not_valid();
            };
            let Some(entries) = fusenet_tv::watchlist::read(field(fields, "watchlist")) else {
                return reply::text(StatusCode::BAD_REQUEST, "Invalid watchlist");
            };
            movies
                .import_watchlist(entries, how)
                .await
                .map(|()| go(visit, "/movies/discover"))
        }
        Action::ClearWatchlist => visit
            .app
            .store()
            .clear_watchlist()
            .await
            .map(|()| go(visit, "/movies/discover"))
            .map_err(MovieError::from),
        Action::Follow(group, true) => {
            let all = match field(fields, "mode") {
                "all" => true,
                "new" => false,
                _ => return not_valid(),
            };
            let Some(how) = choices(fields) else {
                return not_valid();
            };
            movies
                .follow(group, all, how)
                .await
                .map(|()| go(visit, "/movies/discover"))
        }
        Action::Follow(group, false) => movies
            .unfollow(group)
            .await
            .map(|()| go(visit, "/movies/discover")),
        Action::Remove(id) => match movies.remove(id).await {
            Ok(()) | Err(MovieError::NotFound) => {
                visit.app.hub().show_left().await;
                Ok(go(visit, "/movies"))
            }
            Err(error) => Err(error),
        },
        Action::Search(id) => search(visit, id).await,
        Action::Monitor(id, on) => match movies.set_monitored(id, on).await {
            Ok(()) => Ok(go(visit, &format!("/movies/{id}"))),
            Err(error) => Err(error),
        },
        Action::Availability(id) => {
            let Some(when) = Availability::parse(field(fields, "availability")) else {
                return not_valid();
            };
            movies
                .set_availability(id, when)
                .await
                .map(|()| go(visit, &format!("/movies/{id}")))
        }
        Action::Wish(id) => wish(visit, id, fields).await,
        Action::Media(id) => {
            let path = visit
                .app
                .store()
                .movie(id)
                .await
                .ok()
                .flatten()
                .and_then(|row| row.file)
                .map(|file| file.path);
            return super::tracks::details(visit, movies.library(), id.get(), path).await;
        }
        Action::Replace(id, on) => replace(visit, id, on).await,
        Action::Undo(id, replaced) => match movies.undo_upgrade(id, replaced).await {
            Ok(true) => file_reply(visit, id, None).await,
            Ok(false) => return super::series::unavailable(),
            Err(error) => Err(error),
        },
    };
    done.unwrap_or_else(|error| refused(&error))
}

fn not_valid() -> Response<Body> {
    reply::text(StatusCode::BAD_REQUEST, "the form is not valid")
}

async fn add(
    visit: &Visit,
    tmdb: u32,
    fields: &[(String, String)],
) -> Result<Response<Body>, MovieError> {
    let Some(how) = choices(fields) else {
        return Ok(not_valid());
    };
    let root =
        match super::media::selected_root(visit, fields, crate::store::LibraryKind::Movies).await {
            Ok(found) => found,
            Err(response) => return Ok(response),
        };
    match visit.app.movies().add_in(tmdb, how, root).await {
        Ok(id) | Err(MovieError::Already(id)) => Ok(go(visit, &format!("/movies/{id}"))),
        Err(MovieError::Tmdb(TmdbError::NoKey)) => Ok(go(visit, NO_KEY)),
        Err(error) => Err(error),
    }
}

fn choices(fields: &[(String, String)]) -> Option<AddMovie> {
    let resolution = match field(fields, "resolution") {
        "" => ResolutionFilter::Any,
        value => resolution(value)?,
    };
    let availability = match field(fields, "availability") {
        "" => Availability::default(),
        value => Availability::parse(value)?,
    };
    Some(AddMovie {
        availability,
        wish: wish_of(resolution, fields)?,
        monitored: true,
    })
}

/// Asks for a search of the movie, and answers with its button, which is busy while the search waits.
/// The event wakes the page's poller, which finds the search over and draws the button again.
async fn search(visit: &Visit, id: MovieId) -> Result<Response<Body>, MovieError> {
    let movie = open(visit, id).await?.ok_or(MovieError::NotFound)?;
    let Some(mut button) = movie.search else {
        return Err(MovieError::NotFound);
    };
    let search = visit.app.movies().ask_search(id).await?;
    if !visit.htmx {
        return Ok(go(visit, &format!("/movies/{id}")));
    }
    button.waiting = true;
    let mut answer = fragment(&view::SearchFragment {
        base: &visit.base,
        button: &button,
        search: format!("{id}.{search}"),
    });
    let headers = answer.headers_mut();
    headers.insert(
        "hx-trigger-after-swap",
        HeaderValue::from_static(view::ASKED),
    );
    Ok(answer)
}

/// Asks for another file in the place of the one the movie has, or keeps that one, and answers with
/// what the page says of it. The event wakes the page's poller, which says
/// what the search came to.
async fn replace(visit: &Visit, id: MovieId, on: bool) -> Result<Response<Body>, MovieError> {
    let movies = visit.app.movies();
    let search = if on {
        Some(movies.replace(id).await?)
    } else {
        movies.keep(id).await?;
        None
    };
    file_reply(visit, id, search).await
}

async fn file_reply(
    visit: &Visit,
    id: MovieId,
    search: Option<SearchId>,
) -> Result<Response<Body>, MovieError> {
    if !visit.htmx {
        return Ok(go(visit, &format!("/movies/{id}")));
    }
    let movie = open(visit, id).await?.ok_or(MovieError::NotFound)?;
    let on = search.is_some();
    let search = search.map(|search| format!("{id}.{search}"));
    let mut answer = fragment(&view::ReplaceFragment {
        base: &visit.base,
        movie: &movie,
        poller: view::poller(Polled::Movie(id), [&movie]),
        search: search.unwrap_or_default(),
    });
    if on {
        let asked = HeaderValue::from_static(view::ASKED);
        answer.headers_mut().insert("hx-trigger-after-swap", asked);
    }
    Ok(answer)
}

/// What the resolution of a movie's page and its tick ask. The page shows the choice already, so the
/// answer changes nothing on it and says that it was taken.
async fn wish(
    visit: &Visit,
    id: MovieId,
    fields: &[(String, String)],
) -> Result<Response<Body>, MovieError> {
    if !field(fields, "profile_action").is_empty() {
        return Ok(super::profiles::edit(
            visit,
            crate::store::LibraryKind::Movies,
            id.get(),
            fields,
        )
        .await);
    }
    let Some(resolution) = resolution(field(fields, "resolution")) else {
        return Ok(not_valid());
    };
    let Some(wish) = wish_of(resolution, fields) else {
        return Ok(reply::text(
            StatusCode::BAD_REQUEST,
            "Invalid release rules",
        ));
    };
    visit.app.movies().set_wish(id, wish.clone()).await?;
    if !visit.htmx {
        return Ok(go(visit, &format!("/movies/{id}")));
    }
    let said = format!("Resolution: {}", wish_label(wish));
    let answer = reply::empty(StatusCode::NO_CONTENT);
    Ok(with_notice(answer, Kind::Ok, &said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_below_movies_is_one_place() {
        let seven = MovieId::new(7);
        for (path, is) in [
            ("add", Some(Place::Add)),
            ("wanted", Some(Place::Wanted)),
            ("upcoming", Some(Place::Upcoming)),
            ("7", Some(Place::Movie(seven))),
            ("live", Some(Place::Live(Polled::List))),
            ("wanted/live", Some(Place::Live(Polled::Wanted))),
            ("7/live", Some(Place::Live(Polled::Movie(seven)))),
            ("07", None),
            ("x", None),
            ("-7", None),
            ("+7", None),
            ("", None),
            ("7/remove", None),
            ("add/live", None),
        ] {
            assert_eq!(place(path), is, "{path}");
        }
    }

    #[test]
    fn each_button_posts_to_one_path() {
        let seven = MovieId::new(7);
        for (path, asks) in [
            ("/movies/add/603", Some(Action::Add(603))),
            ("/movies/7/remove", Some(Action::Remove(seven))),
            ("/movies/7/search", Some(Action::Search(seven))),
            ("/movies/7/monitor", Some(Action::Monitor(seven, true))),
            ("/movies/7/unmonitor", Some(Action::Monitor(seven, false))),
            ("/movies/7/wish", Some(Action::Wish(seven))),
            ("/movies/7/replace", Some(Action::Replace(seven, true))),
            ("/movies/7/keep", Some(Action::Replace(seven, false))),
            ("/movies/7", None),
            ("/movies/7/delete", None),
            ("/movies/add/x", None),
            ("/movies/x/search", None),
            ("/series/7/search", None),
        ] {
            assert_eq!(parse(path), asks, "{path}");
        }
    }
}
