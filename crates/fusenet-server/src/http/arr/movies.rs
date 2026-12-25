//! Radarr's side: the movies.

use std::path::Path;

use axum::http::{Method, StatusCode};
use fusenet_tv::AirDate;
use fusenet_tv::title::key;
use fusenet_tv::tmdb::Movie;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Answer, Arr, Endpoint, Refusal, check_folder, commanded, id_of, number, profile, read, removed,
    shared, unknown_command, unknown_profile,
};
use crate::app::AppState;
use crate::domain::{MovieId, ReleaseDates, Timestamp};
use crate::http::body::Params;
use crate::http::date::{UNSET, iso8601};
use crate::http::reply;
use crate::movies::{AddMovie, Found, MovieView};

/// What is read of the movie that Seerr posts, or sends back whole after it changed it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MovieSent {
    id: Option<i64>,
    tmdb_id: Option<u32>,
    quality_profile_id: Option<i64>,
    root_folder_path: Option<String>,
    monitored: Option<bool>,
    minimum_availability: Option<crate::domain::Availability>,
}

pub(super) async fn answer(
    app: &AppState,
    method: &Method,
    endpoint: Endpoint,
    params: &Params,
    body: Value,
) -> Answer {
    match endpoint {
        Endpoint::Titles if method == Method::GET => list(app, params).await,
        Endpoint::Titles if method == Method::POST => add(app, read(body)?).await,
        Endpoint::Titles => update(app, None, read(body)?).await,
        Endpoint::Title(id) if method == Method::GET => {
            one(app, MovieId::new(id), StatusCode::OK).await
        }
        Endpoint::Title(id) if method == Method::PUT => update(app, Some(id), read(body)?).await,
        Endpoint::Title(id) => remove(app, MovieId::new(id), params).await,
        Endpoint::Lookup => lookup(app, params.get("term").unwrap_or_default()).await,
        Endpoint::Command => command(app, &read(body)?).await,
        _ => shared(app, Arr::Radarr, method, endpoint, params, body).await,
    }
}

async fn list(app: &AppState, params: &Params) -> Answer {
    let movies = app.movies();
    let found = match number(params, "tmdbId")? {
        None => movies.list().await?,
        Some(tmdb) => match movies.watched_as(tmdb).await? {
            Some(id) => movies.these(vec![id]).await?,
            None => Vec::new(),
        },
    };
    let roots = app.store().title_roots(Arr::Radarr.kind()).await?;
    let (library, now) = (movies.library(), movies.clock().now());
    let found: Value = found
        .iter()
        .map(|view| {
            watched(
                view,
                roots
                    .get(&view.movie.id.get())
                    .map_or(library.root(), |path| Path::new(&**path)),
                now,
            )
        })
        .collect();
    Ok(reply::json(StatusCode::OK, &found))
}

async fn view(app: &AppState, id: MovieId) -> Result<MovieView, Refusal> {
    let view = app.movies().detail(id).await?;
    view.ok_or_else(|| Refusal::Gone(format!("Movie with ID {id} does not exist")))
}

async fn resource(app: &AppState, id: MovieId) -> Result<Value, Refusal> {
    let movies = app.movies();
    let (library, now) = (movies.library(), movies.clock().now());
    let library = library.for_title(app.store(), id.get()).await?;
    Ok(watched(&view(app, id).await?, library.root(), now))
}

async fn one(app: &AppState, id: MovieId, status: StatusCode) -> Answer {
    Ok(reply::json(status, &resource(app, id).await?))
}

async fn lookup(app: &AppState, term: &str) -> Answer {
    let tmdb = id_of(term, "tmdb").ok_or_else(|| {
        Refusal::Field(
            "Term",
            "A movie is looked up as tmdb: and its TMDB id.".to_owned(),
        )
    })?;
    let found = match app.movies().by_tmdb(tmdb).await? {
        Found::Watched(id) => resource(app, id).await?,
        Found::Unwatched(movie) => unwatched(&movie, app.movies().clock().now()),
    };
    Ok(reply::json(StatusCode::OK, &json!([found])))
}

async fn add(app: &AppState, sent: MovieSent) -> Answer {
    let tmdb = sent.tmdb_id.filter(|id| *id > 0);
    let tmdb = tmdb
        .ok_or_else(|| Refusal::Field("TmdbId", "A movie is added by its TMDB id.".to_owned()))?;
    let root = check_folder(app, Arr::Radarr, sent.root_folder_path.as_deref(), None).await?;
    let wish = profile::wish(sent.quality_profile_id)
        .ok_or_else(|| unknown_profile(sent.quality_profile_id))?;
    let how = AddMovie {
        availability: sent.minimum_availability.unwrap_or_default(),
        wish,
        monitored: sent.monitored.unwrap_or(true),
    };
    let (id, is_new) = app.movies().request_in(tmdb, how, root).await?;
    let status = if is_new {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    one(app, id, status).await
}

/// The movie that a lookup gave Seerr, monitored again. What it is wanted in stays, as a person may have
/// chosen it: the profile of the server in Seerr is for a movie that is new here.
async fn update(app: &AppState, path: Option<i64>, sent: MovieSent) -> Answer {
    let id = MovieId::new(path.or(sent.id).unwrap_or_default());
    let movie = view(app, id).await?.movie;
    super::check_identity(path, sent.id, sent.tmdb_id, movie.tmdb)?;
    check_folder(
        app,
        Arr::Radarr,
        sent.root_folder_path.as_deref(),
        Some(id.get()),
    )
    .await?;
    if let Some(when) = sent
        .minimum_availability
        .filter(|when| *when != movie.dates.availability)
    {
        app.movies().set_availability(id, when).await?;
    }
    if let Some(on) = sent.monitored.filter(|on| *on != movie.monitored) {
        app.movies().set_monitored(id, on).await?;
    }
    one(app, id, StatusCode::ACCEPTED).await
}

async fn remove(app: &AppState, id: MovieId, params: &Params) -> Answer {
    let title = view(app, id).await?.movie.title;
    app.movies().remove(id).await?;
    app.hub().show_left().await;
    removed(&title, params);
    Ok(reply::json(StatusCode::OK, &json!({})))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    name: String,
    #[serde(default)]
    movie_ids: Vec<i64>,
}

async fn command(app: &AppState, sent: &Command) -> Answer {
    match sent.name.to_ascii_lowercase().as_str() {
        // The queue is read as it is at each look.
        "refreshmonitoreddownloads" => {}
        "moviessearch" => {
            for id in &sent.movie_ids {
                app.movies().ask_search(MovieId::new(*id)).await?;
            }
        }
        _ => return Err(unknown_command(&sent.name)),
    }
    Ok(commanded(&sent.name))
}

fn watched(view: &MovieView, library: &Path, now: Timestamp) -> Value {
    let movie = &view.movie;
    let path = library.join(&movie.folder).display().to_string();
    let id = movie.id.get();
    let mut resource = json!({
        "id": id,
        // Where Seerr links to: the page of the movie, by `super::page`.
        "titleSlug": movie.id.to_string(),
        "folderName": path,
        "path": path,
        "rootFolderPath": library.display().to_string(),
        "folder": movie.folder,
        "monitored": movie.monitored,
        "qualityProfileId": profile::of(&movie.wish),
        "profileId": profile::of(&movie.wish),
        "hasFile": movie.file.is_some(),
        "added": iso8601(movie.added.secs()),
        "sizeOnDisk": movie.file.as_ref().map_or(0, |file| file.size),
    });
    if let Some(file) = &movie.file {
        resource["movieFileId"] = json!(id);
        resource["movieFile"] = json!({
            "id": id,
            "movieId": id,
            "relativePath": file.path.strip_prefix(&movie.folder).unwrap_or(&file.path).display().to_string(),
            "path": library.join(&file.path).display().to_string(),
            "size": file.size,
            "dateAdded": iso8601(view.held.and_then(|held| held.first).unwrap_or(movie.added.secs())),
            "qualityCutoffNotMet": false,
        });
    }
    let said = Said {
        title: &movie.title,
        original: movie.original.as_deref(),
        year: movie.year,
        runtime: movie.runtime,
        tmdb: movie.tmdb,
        imdb: movie.imdb.as_deref(),
        dates: movie.dates,
    };
    said.write(&mut resource, now);
    resource
}

/// A movie that is not watched: it has no `id`, by which Seerr knows to add it.
fn unwatched(movie: &Movie, now: Timestamp) -> Value {
    let day = |day: Option<AirDate>| day.map(|day| Timestamp::from_secs(day.unix()));
    let mut resource = json!({
        "titleSlug": movie.id.to_string(),
        "folderName": "",
        "path": "",
        "monitored": false,
        "qualityProfileId": 0,
        "profileId": 0,
        "hasFile": false,
        "added": UNSET,
        "sizeOnDisk": 0,
    });
    let said = Said {
        title: &movie.title,
        original: movie.original.as_deref(),
        year: movie.year,
        runtime: movie.runtime,
        tmdb: movie.id,
        imdb: movie.imdb.as_deref(),
        dates: ReleaseDates {
            availability: Default::default(),
            cinemas: day(movie.cinemas),
            digital: day(movie.digital),
            physical: day(movie.physical),
        },
    };
    said.write(&mut resource, now);
    resource
}

/// What TMDB says of a movie, watched or not.
struct Said<'a> {
    title: &'a str,
    original: Option<&'a str>,
    year: Option<u16>,
    runtime: Option<u16>,
    tmdb: u32,
    imdb: Option<&'a str>,
    dates: ReleaseDates,
}

impl Said<'_> {
    fn write(&self, resource: &mut Value, now: Timestamp) {
        let is_past = |day: Option<Timestamp>| day.is_some_and(|day| day <= now);
        let available = is_past(self.dates.sought_from());
        let status = if is_past(self.dates.released()) {
            "released"
        } else if is_past(self.dates.cinemas) {
            "inCinemas"
        } else {
            "announced"
        };
        let mut fields = json!({
            "title": self.title,
            "originalTitle": self.original.unwrap_or(self.title),
            "sortTitle": self.title.to_lowercase(),
            "cleanTitle": key(self.title),
            "status": status,
            "overview": "",
            "images": [],
            "year": self.year.unwrap_or_default(),
            "minimumAvailability": self.dates.availability.name(),
            "isAvailable": available,
            "runtime": self.runtime.unwrap_or_default(),
            "imdbId": self.imdb.unwrap_or_default(),
            "tmdbId": self.tmdb,
            "genres": [],
            "tags": [],
            "ratings": {},
        });
        for (name, day) in [
            ("inCinemas", self.dates.cinemas),
            ("digitalRelease", self.dates.digital),
            ("physicalRelease", self.dates.physical),
        ] {
            if let Some(day) = day {
                fields[name] = json!(iso8601(day.secs()));
            }
        }
        if let (Value::Object(into), Value::Object(fields)) = (resource, fields) {
            into.extend(fields);
        }
    }
}
