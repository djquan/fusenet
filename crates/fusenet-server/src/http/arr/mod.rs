//! The part of Sonarr's and Radarr's API that Seerr speaks, below `/sonarr/api/v3` and
//! `/radarr/api/v3` (row 17 of the dispatch table, the full key): a request that is approved in Seerr
//! is a watched show or movie here. The rules are those of [`Series`](crate::series::Series) and
//! [`Movies`](crate::movies::Movies); this reads what Seerr sends and writes what it reads.
//!
//! ```text
//!   Seerr ──► system/status, qualityProfile, rootfolder, tag     the test of the connection
//!         ──► series/lookup?term=tvdb:N, POST or PUT series ──►  Series::by_tvdb, request, ask_seasons
//!         ──► movie/lookup?term=tmdb:N, POST or PUT movie ────►  Movies::by_tmdb, request
//!         ──► command, queue ─────────────────────────────────►  ask_search, the live grabs
//!         ──► series, movie, and DELETE of one ───────────────►  what is here, remove
//! ```
//!
//! Seerr takes a 404 of a show or a movie as gone, and any other failure as still there. So what is not
//! watched is a 404, and what could not be read is never one, nor an empty list.

mod movies;
mod profile;
mod queue;
mod series;

use std::path::Path;

use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::body::Params;
use super::ctx::Ctx;
use super::date::iso8601;
use super::{prowlarr, reply};
use crate::app::AppState;
use crate::collect::Library;
use crate::domain::Timestamp;
use crate::movies::{MovieError, TmdbError};
use crate::series::{SeriesError, TvmazeError};
use crate::store::{LibraryKind, Root, StoreError};

/// The app that is spoken for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arr {
    Sonarr,
    Radarr,
}

impl Arr {
    fn name(self) -> &'static str {
        match self {
            Self::Sonarr => "Sonarr",
            Self::Radarr => "Radarr",
        }
    }

    /// The version it says it is. Seerr reads the first number: it asks a Sonarr below 4 for
    /// language profiles.
    fn version(self) -> &'static str {
        match self {
            Self::Sonarr => "4.0.0.0",
            Self::Radarr => "5.0.0.0",
        }
    }

    /// Its path below fusenet's base, which is the URL Base of the server in Seerr.
    fn base(self) -> &'static str {
        match self {
            Self::Sonarr => "/sonarr",
            Self::Radarr => "/radarr",
        }
    }

    /// What it calls a show or a movie, in a path.
    fn title(self) -> &'static str {
        match self {
            Self::Sonarr => "series",
            Self::Radarr => "movie",
        }
    }

    fn kind(self) -> LibraryKind {
        match self {
            Self::Sonarr => LibraryKind::Series,
            Self::Radarr => LibraryKind::Movies,
        }
    }

    fn library(self, app: &AppState) -> Library {
        match self {
            Self::Sonarr => app.series().library(),
            Self::Radarr => app.movies().library(),
        }
    }
}

/// Why a request was not done.
#[derive(Debug)]
enum Refusal {
    /// There is no such thing here: 404, which Seerr takes as gone.
    Gone(String),
    /// A field that cannot be had, as Sonarr's validation says it.
    Field(&'static str, String),
    /// Anything else, with a sentence.
    Failed(StatusCode, String),
}

impl Refusal {
    fn of_store(error: &dyn std::error::Error) -> Self {
        tracing::warn!(%error, "a request of Seerr could not be answered");
        Self::Failed(
            StatusCode::INTERNAL_SERVER_ERROR,
            "fusenet could not read or change its data.".to_owned(),
        )
    }

    fn sentence(&self) -> &str {
        match self {
            Self::Gone(text) | Self::Field(_, text) | Self::Failed(_, text) => text,
        }
    }

    fn into_response(self) -> Response<Body> {
        match self {
            Self::Gone(text) => prowlarr::message(StatusCode::NOT_FOUND, &text),
            Self::Failed(status, text) => prowlarr::message(status, &text),
            Self::Field(field, text) => reply::json(
                StatusCode::BAD_REQUEST,
                &json!([{ "propertyName": field, "errorMessage": text, "severity": "error" }]),
            ),
        }
    }
}

impl From<StoreError> for Refusal {
    fn from(error: StoreError) -> Self {
        Self::of_store(&error)
    }
}

impl From<SeriesError> for Refusal {
    fn from(error: SeriesError) -> Self {
        match &error {
            SeriesError::NotFound => Self::Gone("fusenet does not watch this show.".to_owned()),
            SeriesError::Tvmaze(TvmazeError::NotFound) => {
                Self::Gone("TVmaze has no show with this TheTVDB id.".to_owned())
            }
            SeriesError::Tvmaze(said) => {
                Self::Failed(StatusCode::SERVICE_UNAVAILABLE, said.plain().to_string())
            }
            SeriesError::LibraryAway(_) => {
                Self::Failed(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
            }
            SeriesError::NoSuchSeason(_) => Self::Field("Seasons", error.to_string()),
            SeriesError::Already(_)
            | SeriesError::TwoShows(..)
            | SeriesError::NotATitle
            | SeriesError::NoCategory
            | SeriesError::NoIndexer
            | SeriesError::LibraryChanged
            | SeriesError::Fetching => Self::Failed(StatusCode::CONFLICT, error.to_string()),
            SeriesError::Config(_) | SeriesError::Store(_) => Self::of_store(&error),
        }
    }
}

impl From<MovieError> for Refusal {
    fn from(error: MovieError) -> Self {
        match &error {
            MovieError::NotFound => Self::Gone("fusenet does not watch this movie.".to_owned()),
            MovieError::Tmdb(TmdbError::NotFound) => {
                Self::Gone("TMDB has no movie with this id.".to_owned())
            }
            MovieError::Tmdb(TmdbError::NoKey) => Self::Failed(
                StatusCode::SERVICE_UNAVAILABLE,
                "fusenet has no TMDB API key. Set one in its Settings, Movies.".to_owned(),
            ),
            MovieError::Tmdb(TmdbError::KeyRefused) => Self::Failed(
                StatusCode::SERVICE_UNAVAILABLE,
                "TMDB refused fusenet's API key. Set another in its Settings, Movies.".to_owned(),
            ),
            MovieError::Tmdb(said) => {
                Self::Failed(StatusCode::SERVICE_UNAVAILABLE, said.plain().to_string())
            }
            MovieError::LibraryAway(_) => {
                Self::Failed(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
            }
            MovieError::Already(_)
            | MovieError::NoIndexer
            | MovieError::LibraryChanged
            | MovieError::Fetching => Self::Failed(StatusCode::CONFLICT, error.to_string()),
            MovieError::Config(_) | MovieError::Store(_) => Self::of_store(&error),
        }
    }
}

type Answer = Result<Response<Body>, Refusal>;

/// What a path below `/api/v3/` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Status,
    Profiles,
    Folders,
    Queue,
    Tags,
    Tag(i64),
    Command,
    /// The shows, or the movies.
    Titles,
    Title(i64),
    Lookup,
    Episodes,
    MonitorEpisodes,
}

impl Endpoint {
    /// ASP.NET takes a path in any case, and Seerr asks for `qualityProfile`.
    fn of(arr: Arr, path: &str) -> Option<Self> {
        let path = path.to_ascii_lowercase();
        let parts: Vec<&str> = path.split('/').collect();
        let number = |text: &str| text.parse::<i64>().ok().filter(|id| *id > 0);
        Some(match parts.as_slice() {
            ["system", "status"] => Self::Status,
            ["qualityprofile"] => Self::Profiles,
            ["rootfolder"] => Self::Folders,
            ["queue"] => Self::Queue,
            ["tag"] => Self::Tags,
            ["tag", id] => Self::Tag(number(id)?),
            ["command"] => Self::Command,
            [title] if *title == arr.title() => Self::Titles,
            [title, "lookup"] if *title == arr.title() => Self::Lookup,
            [title, id] if *title == arr.title() => Self::Title(number(id)?),
            ["episode"] if arr == Arr::Sonarr => Self::Episodes,
            ["episode", "monitor"] if arr == Arr::Sonarr => Self::MonitorEpisodes,
            _ => return None,
        })
    }

    fn allow(self) -> &'static str {
        match self {
            Self::Status
            | Self::Profiles
            | Self::Folders
            | Self::Queue
            | Self::Lookup
            | Self::Episodes => "GET, HEAD",
            Self::Tags => "GET, HEAD, POST",
            Self::Tag(_) | Self::MonitorEpisodes => "PUT",
            Self::Command => "POST",
            Self::Titles => "GET, HEAD, POST, PUT",
            Self::Title(_) => "GET, HEAD, PUT, DELETE",
        }
    }
}

/// The page of a show or a movie, which Seerr links to by the `titleSlug` it was given: the number of
/// the show here. The page asks who is there itself.
pub fn page(ctx: &Ctx, arr: Arr) -> Option<Response<Body>> {
    let slug = (ctx.request.path())
        .strip_prefix(arr.base())?
        .strip_prefix('/')?
        .strip_prefix(arr.title())?
        .strip_prefix('/')?;
    let id: u32 = slug.parse().ok()?;
    let section = match arr {
        Arr::Sonarr => "series",
        Arr::Radarr => "movies",
    };
    Some(reply::redirect(&ctx.at(&format!("/{section}/{id}"))))
}

/// Everything below `/sonarr` and `/radarr` that is no such page. The caller has the full key.
pub async fn handle(mut ctx: Ctx, arr: Arr) -> Response<Body> {
    let path = ctx.request.path().to_owned();
    let below = (path.strip_prefix(arr.base()))
        .and_then(|rest| rest.strip_prefix("/api/v3/"))
        .and_then(|rest| Endpoint::of(arr, rest.trim_end_matches('/')));
    let Some(endpoint) = below else {
        return prowlarr::message(StatusCode::NOT_FOUND, "NotFound");
    };
    let method = match ctx.request.head.method.clone() {
        Method::HEAD => Method::GET,
        method => method,
    };
    if !endpoint.allow().split(", ").any(|one| one == method) {
        return prowlarr::not_allowed(endpoint.allow());
    }
    let body = if method == Method::POST || method == Method::PUT {
        match ctx.json().await {
            Ok(body) => body,
            Err(refusal) => return refusal,
        }
    } else {
        Value::Null
    };
    if endpoint == Endpoint::Status {
        let app = prowlarr::system::App {
            name: arr.name(),
            version: arr.version(),
            base: arr.base(),
        };
        return prowlarr::system::status(&ctx, app).await;
    }
    let (app, params) = (ctx.app, ctx.request.params);
    let answer = match arr {
        Arr::Sonarr => series::answer(&app, &method, endpoint, &params, body).await,
        Arr::Radarr => movies::answer(&app, &method, endpoint, &params, body).await,
    };
    answer.unwrap_or_else(|refusal| {
        // Seerr asks for what is gone every day, by the numbers it kept.
        if !(matches!(refusal, Refusal::Gone(_)) && matches!(endpoint, Endpoint::Title(_))) {
            let (api, reason, path) = (arr.name(), refusal.sentence(), cut(&path));
            tracing::warn!("a request through {api}'s API was refused: {reason} ({method} {path})");
        }
        refusal.into_response()
    })
}

/// What both apps answer the same way.
async fn shared(
    app: &AppState,
    arr: Arr,
    method: &Method,
    endpoint: Endpoint,
    params: &Params,
    body: Value,
) -> Answer {
    match endpoint {
        Endpoint::Profiles => Ok(reply::json(StatusCode::OK, &profile::list())),
        Endpoint::Folders => folders(app, arr).await,
        Endpoint::Queue => {
            let with_episode = params
                .get("includeEpisode")
                .is_some_and(|value| value.eq_ignore_ascii_case("true"));
            queue::answer(app, arr, with_episode).await
        }
        Endpoint::Tags if method == Method::GET => Ok(reply::json(StatusCode::OK, &json!([]))),
        Endpoint::Tags => tag(1, StatusCode::CREATED, body),
        Endpoint::Tag(id) => tag(id, StatusCode::ACCEPTED, body),
        _ => Err(Refusal::Gone("NotFound".to_owned())),
    }
}

/// fusenet has no tags: one that is written is said back and not kept, so that Seerr's "Tag
/// Requests" fails no request.
fn tag(id: i64, status: StatusCode, body: Value) -> Answer {
    #[derive(Deserialize)]
    struct Tag {
        label: String,
    }
    let Tag { label } = read(body)?;
    Ok(reply::json(status, &json!({ "id": id, "label": label })))
}

/// Keep id 1 for the category. Removing a root cannot change another root's id.
async fn folders(app: &AppState, arr: Arr) -> Answer {
    let default = arr.library(app);
    let mut rows = vec![folder(app, 1, &default).await?];
    for root in app.store().roots_of(arr.kind()).await? {
        let library = default.clone().at(Some(&root.path));
        rows.push(folder(app, root.id.saturating_add(1), &library).await?);
    }
    Ok(reply::json(StatusCode::OK, &Value::Array(rows)))
}

async fn folder(app: &AppState, id: i64, library: &Library) -> Result<Value, Refusal> {
    let accessible = library.is_there(app.store()).await?;
    let root = library.root().to_owned();
    let path = root.display().to_string();
    let space = move || {
        let there = root.ancestors().find_map(|dir| fs4::statvfs(dir).ok())?;
        Some((there.available_space(), there.total_space()))
    };
    let space = if accessible {
        let space = tokio::task::spawn_blocking(space).await;
        space.ok().flatten().unwrap_or_default()
    } else {
        (0, 0)
    };
    Ok(json!({
        "id": id,
        "path": path,
        "accessible": accessible,
        "freeSpace": space.0,
        "totalSpace": space.1,
        "unmappedFolders": [],
    }))
}

/// A new title can use any registered folder for its kind. A PUT cannot move files.
async fn check_folder(
    app: &AppState,
    arr: Arr,
    asked: Option<&str>,
    current: Option<i64>,
) -> Result<Option<Root>, Refusal> {
    let Some(path) = asked.filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let library = arr.library(app);
    let library = if let Some(id) = current {
        library.for_title(app.store(), id).await?
    } else {
        library
    };
    if Path::new(path) == library.root() {
        return Ok(None);
    }
    if current.is_none()
        && let Some(root) = app
            .store()
            .roots_of(arr.kind())
            .await?
            .into_iter()
            .find(|root| Path::new(&root.path) == Path::new(path))
    {
        return Ok(Some(root));
    }
    Err(Refusal::Field(
        "RootFolderPath",
        format!(
            "fusenet keeps its {} in {}, not in {}. Choose that root folder.",
            match arr {
                Arr::Sonarr => "shows",
                Arr::Radarr => "movies",
            },
            library.root().display(),
            cut(path)
        ),
    ))
}

/// A PUT may send back a lookup that predates a change of external id.
fn check_identity(
    path: Option<i64>,
    body: Option<i64>,
    external: Option<u32>,
    current: u32,
) -> Result<(), Refusal> {
    if path.zip(body).is_some_and(|(path, body)| path != body)
        || external.is_some_and(|sent| sent != current)
    {
        return Err(Refusal::Failed(
            StatusCode::CONFLICT,
            "The ids in the request do not match the stored title.".to_owned(),
        ));
    }
    Ok(())
}

fn unknown_profile(id: Option<i64>) -> Refusal {
    let named = id.map_or_else(|| "none".to_owned(), |id| id.to_string());
    Refusal::Field(
        "QualityProfileId",
        format!("fusenet has no quality profile {named}. Choose one of its own."),
    )
}

/// A command, as the apps answer one that was taken.
fn commanded(name: &str) -> Response<Body> {
    let now = iso8601(Timestamp::now().secs());
    reply::json(
        StatusCode::CREATED,
        &json!({
            "id": 1,
            "name": name,
            "commandName": name,
            "body": {},
            "priority": "normal",
            "status": "queued",
            "result": "unknown",
            "queued": now,
            "trigger": "manual",
        }),
    )
}

/// What a client sent, short enough for a sentence and on one line of the log.
fn cut(text: &str) -> String {
    const LONGEST: usize = 200;
    let mut cut: String = text.chars().take(LONGEST).collect();
    let is_whole = cut.len() == text.len();
    cut = cut.replace(char::is_control, " ");
    if !is_whole {
        cut.push_str("...");
    }
    cut
}

fn unknown_command(name: &str) -> Refusal {
    Refusal::Field(
        "Name",
        format!("fusenet does not know the command {}.", cut(name)),
    )
}

fn read<T: DeserializeOwned>(body: Value) -> Result<T, Refusal> {
    serde_json::from_value(body).map_err(|error| {
        Refusal::Failed(
            StatusCode::BAD_REQUEST,
            format!("The body cannot be read: {}.", cut(&error.to_string())),
        )
    })
}

/// `N` of a lookup's `<kind>:N`.
fn id_of(term: &str, kind: &str) -> Option<u32> {
    let (named, id) = term.trim().split_once(':')?;
    named
        .eq_ignore_ascii_case(kind)
        .then(|| id.trim().parse().ok())?
}

/// A number the query gives `name`.
fn number(params: &Params, name: &str) -> Result<Option<u32>, Refusal> {
    let Some(value) = params.get(name).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    value
        .parse()
        .map(Some)
        .map_err(|_| Refusal::Failed(StatusCode::BAD_REQUEST, format!("{name} is a number.")))
}

/// Notes what a DELETE did, as Seerr says it removed the files.
fn removed(title: &str, params: &Params) {
    let files = params
        .get("deleteFiles")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"));
    if files {
        tracing::info!(
            "{title} is not watched any more, as Seerr asked. Its files were to be deleted, and stay in the library"
        );
    } else {
        tracing::info!("{title} is not watched any more, as Seerr asked");
    }
}
