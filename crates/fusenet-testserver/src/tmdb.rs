//! A fake TMDB: a real HTTP server on a real socket that answers version 3 of its API, a search
//! of movies, a movie and its release dates, a show and its seasons, and a show by its TheTVDB
//! id, in TMDB's own JSON, asks for a key as it does, and misbehaves on request.

use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, PoisonError, RwLock};

use axum::body::Body;
use axum::http::{Method, Response};
use serde_json::{Value, json};

use crate::web::{Asked, Fake, HttpFaults, Service, json_reply};

/// How many hits a page of a search has, as on TMDB.
const PAGE: usize = 20;

/// The kinds of release, as TMDB numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseKind {
    Premiere = 1,
    LimitedTheatrical = 2,
    Theatrical = 3,
    Digital = 4,
    Physical = 5,
    Tv = 6,
}

#[derive(Debug, Clone)]
struct FakeRelease {
    kind: ReleaseKind,
    day: String,
}

/// A movie as the fake TMDB lists it.
#[derive(Debug, Clone)]
pub struct FakeMovie {
    id: u32,
    title: String,
    original_title: String,
    original_language: String,
    release_date: Option<String>,
    status: String,
    runtime: u32,
    imdb: Option<String>,
    popularity: f64,
    releases: BTreeMap<String, Vec<FakeRelease>>,
    collection: Option<(u32, String)>,
    list: Option<(u32, String)>,
    actor: Option<(u32, String)>,
    director: Option<(u32, String)>,
    poster: Option<String>,
}

impl FakeMovie {
    /// A released movie with no IMDb id and no release dates of any country. `release_date` is
    /// its primary date like `1999-03-31`, or `None` for a movie that has none.
    pub fn new(id: u32, title: impl Into<String>, release_date: Option<&str>) -> Self {
        let title = title.into();
        Self {
            id,
            original_title: title.clone(),
            original_language: "en".to_owned(),
            title,
            release_date: release_date.map(str::to_owned),
            status: "Released".to_owned(),
            runtime: 100,
            imdb: None,
            popularity: 1.0,
            releases: BTreeMap::new(),
            collection: None,
            list: None,
            actor: None,
            director: None,
            poster: None,
        }
    }

    #[must_use]
    pub fn collection(mut self, id: u32, name: &str) -> Self {
        self.collection = Some((id, name.to_owned()));
        self
    }

    #[must_use]
    pub fn list(mut self, id: u32, name: &str) -> Self {
        self.list = Some((id, name.to_owned()));
        self
    }

    #[must_use]
    pub fn poster(mut self, path: &str) -> Self {
        self.poster = Some(path.to_owned());
        self
    }

    #[must_use]
    pub fn actor(mut self, id: u32, name: &str) -> Self {
        self.actor = Some((id, name.to_owned()));
        self
    }

    #[must_use]
    pub fn director(mut self, id: u32, name: &str) -> Self {
        self.director = Some((id, name.to_owned()));
        self
    }

    /// The title in the movie's own language.
    #[must_use]
    pub fn original_title(mut self, title: impl Into<String>) -> Self {
        self.original_title = title.into();
        self
    }

    /// The movie's own language, `en` unless this says another.
    #[must_use]
    pub fn original_language(mut self, language: impl Into<String>) -> Self {
        self.original_language = language.into();
        self
    }

    /// `Rumored`, `Planned`, `In Production`, `Post Production`, `Released` or `Canceled`.
    #[must_use]
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = status.into();
        self
    }

    /// Its id on IMDb, with the `tt`.
    #[must_use]
    pub fn imdb(mut self, id: impl Into<String>) -> Self {
        self.imdb = Some(id.into());
        self
    }

    /// Its length in minutes.
    #[must_use]
    pub fn runtime(mut self, minutes: u32) -> Self {
        self.runtime = minutes;
        self
    }

    /// How popular it is, which orders the hits of a search, the most popular first.
    #[must_use]
    pub fn popularity(mut self, popularity: f64) -> Self {
        self.popularity = popularity;
        self
    }

    /// A release in a country (`US`) on a day like `1999-03-31`.
    #[must_use]
    pub fn release(mut self, country: &str, kind: ReleaseKind, day: impl Into<String>) -> Self {
        self.releases
            .entry(country.to_owned())
            .or_default()
            .push(FakeRelease {
                kind,
                day: day.into(),
            });
        self
    }
}

#[derive(Debug, Clone)]
struct FakeSeason {
    number: u32,
    first_day: Option<String>,
    episodes: u32,
}

/// A show as the fake TMDB lists it.
#[derive(Debug, Clone)]
pub struct TmdbShow {
    id: u32,
    name: String,
    first_air_date: Option<String>,
    status: String,
    tvdb: Option<u32>,
    seasons: Vec<FakeSeason>,
}

impl TmdbShow {
    /// A returning show with no TheTVDB id and no season. `first_air_date` is like `2013-09-24`,
    /// or `None` for a show that has none.
    pub fn new(id: u32, name: impl Into<String>, first_air_date: Option<&str>) -> Self {
        Self {
            id,
            name: name.into(),
            first_air_date: first_air_date.map(str::to_owned),
            status: "Returning Series".to_owned(),
            tvdb: None,
            seasons: Vec::new(),
        }
    }

    /// `Returning Series`, `Planned`, `In Production`, `Ended`, `Canceled` or `Pilot`.
    #[must_use]
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = status.into();
        self
    }

    /// Its id on TheTVDB, which `/3/find/{id}?external_source=tvdb_id` finds it by.
    #[must_use]
    pub fn tvdb(mut self, id: u32) -> Self {
        self.tvdb = Some(id);
        self
    }

    /// A season of this many episodes (0 is the specials) that starts on a day like
    /// `2013-09-24`, or on no day known yet.
    #[must_use]
    pub fn season(mut self, number: u32, first_day: Option<&str>, episodes: u32) -> Self {
        self.seasons.push(FakeSeason {
            number,
            first_day: first_day.map(str::to_owned),
            episodes,
        });
        self
    }
}

/// How a [`TmdbServer`] starts.
#[derive(Debug, Clone)]
pub struct TmdbConfig {
    /// The key it takes.
    pub api_key: String,
    /// What TMDB knows.
    pub movies: Vec<FakeMovie>,
    /// The shows it knows.
    pub shows: Vec<TmdbShow>,
    /// What is wrong at the start.
    pub faults: HttpFaults,
}

impl TmdbConfig {
    /// A TMDB that takes `api_key`, knows `movies` and no show, and has no faults.
    pub fn new(api_key: impl Into<String>, movies: Vec<FakeMovie>) -> Self {
        Self {
            api_key: api_key.into(),
            movies,
            shows: Vec::new(),
            faults: HttpFaults::default(),
        }
    }

    /// The same TMDB, which knows `shows` too.
    #[must_use]
    pub fn shows(mut self, shows: Vec<TmdbShow>) -> Self {
        self.shows = shows;
        self
    }
}

struct Tmdb {
    api_key: String,
    movies: RwLock<Arc<Vec<FakeMovie>>>,
    shows: Vec<TmdbShow>,
}

/// A fake TMDB on `127.0.0.1` at a port the system picks.
///
/// It serves `GET /3/search/movie?query=` (with `year`, `primary_release_year` and `page`),
/// `GET /3/movie/{id}`, `GET /3/movie/{id}/release_dates`, `GET /3/tv/{id}`,
/// `GET /3/find/{id}?external_source=tvdb_id` and `GET /3/authentication`, each for its `api_key`
/// alone, and is subject to the [`HttpFaults`]. A movie and a show take `append_to_response`: the
/// dates of a movie, the ids of both, and the parts that say nothing here (credits, videos, ...),
/// which are empty as TMDB writes them empty.
pub struct TmdbServer {
    fake: Fake<Tmdb>,
}

impl TmdbServer {
    /// Binds a port and starts serving.
    pub async fn start(config: TmdbConfig) -> io::Result<Self> {
        let tmdb = Tmdb {
            api_key: config.api_key,
            movies: RwLock::new(Arc::new(config.movies)),
            shows: config.shows,
        };
        let fake = Fake::start(tmdb, config.faults).await?;
        Ok(Self { fake })
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.fake.addr()
    }

    /// `http://127.0.0.1:PORT`, which is what `[movies] metadata_url` points at.
    pub fn url(&self) -> String {
        self.fake.url()
    }

    /// Replaces what TMDB knows. The next request sees the new movies.
    pub fn set_movies(&self, movies: Vec<FakeMovie>) {
        let slot = &self.fake.service().movies;
        *slot.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(movies);
    }

    /// Replaces the faults. The next request sees the new set.
    pub fn set_faults(&self, faults: HttpFaults) {
        self.fake.set_faults(faults);
    }

    /// The path and query of every request received so far, in order, the key of each with it.
    pub fn requests(&self) -> Vec<String> {
        self.fake.requests()
    }

    /// Stops listening, wakes a request that is held, and waits until the server has stopped.
    pub async fn shutdown(self) {
        self.fake.shutdown().await;
    }
}

impl Service for Tmdb {
    fn answer(&self, _origin: &str, asked: &Asked) -> Response<Body> {
        if asked.path == "/t/p/w342/rain.jpg" && asked.param("api_key").is_none() {
            let mut image = Response::new(Body::from(vec![0xff, 0xd8, 0xff, 0xd9]));
            image.headers_mut().insert(
                "content-type",
                axum::http::HeaderValue::from_static("image/jpeg"),
            );
            return image;
        }
        if asked.param("api_key") != Some(self.api_key.as_str()) {
            return self.error(401);
        }
        if asked.method != Method::GET {
            return self.error(405);
        }
        let movies = Arc::clone(&self.movies.read().unwrap_or_else(PoisonError::into_inner));
        let path = asked.path.strip_prefix("/3/").unwrap_or_default();
        if path == "authentication" {
            return json_reply(
                200,
                &json!({ "success": true, "status_code": 1, "status_message": "Success." }),
            );
        }
        if path == "search/movie" {
            return json_reply(200, &search(&movies, asked));
        }
        if let Some(document) = discovery(&movies, path, asked) {
            return json_reply(200, &document);
        }
        if let Some(id) = path.strip_prefix("find/") {
            return json_reply(200, &found(&self.shows, &movies, id, asked));
        }
        if let Some(id) = path.strip_prefix("tv/") {
            let id = id.parse::<u32>().ok();
            let show = id.and_then(|id| self.shows.iter().find(|show| show.id == id));
            return show.map_or_else(
                || self.error(404),
                |show| {
                    let document = with_parts(show_json(show), asked, |part| show_part(show, part));
                    json_reply(200, &document)
                },
            );
        }
        let rest = path.strip_prefix("movie/").unwrap_or_default();
        let (id, dates) = match rest.split_once('/') {
            Some((id, "release_dates")) => (id, true),
            Some(_) => ("", false),
            None => (rest, false),
        };
        let found = id
            .parse::<u32>()
            .ok()
            .and_then(|id| movies.iter().find(|movie| movie.id == id));
        let Some(movie) = found else {
            return self.error(404);
        };
        if dates {
            let mut document = dates_json(movie);
            document["id"] = json!(movie.id);
            return json_reply(200, &document);
        }
        let document = with_parts(movie_json(movie), asked, |part| movie_part(movie, part));
        json_reply(200, &document)
    }

    /// TMDB's own words and codes for what it refuses.
    fn error(&self, status: u16) -> Response<Body> {
        let (code, message) = match status {
            401 => (7, "Invalid API key: You must be granted a valid key."),
            404 => (34, "The resource you requested could not be found."),
            405 => (4, "This service doesn't support that format."),
            429 => (
                25,
                "Your request count (#) is over the allowed limit of (40).",
            ),
            _ => (11, "Internal error: Something went wrong, contact TMDB."),
        };
        json_reply(
            status,
            &json!({ "success": false, "status_code": code, "status_message": message }),
        )
    }
}

fn discovery(movies: &[FakeMovie], path: &str, asked: &Asked) -> Option<Value> {
    let parts: Vec<_> = path.split('/').collect();
    let hits = |except: Option<u32>| {
        movies
            .iter()
            .filter(|movie| Some(movie.id) != except)
            .map(hit_json)
            .collect::<Vec<_>>()
    };
    let (kind, number) = match parts.as_slice() {
        ["movie", "popular" | "top_rated" | "upcoming"] => {
            return Some(json!({"results": hits(None)}));
        }
        ["movie", id, "recommendations"] => {
            return Some(json!({"results": hits(Some(id.parse().ok()?))}));
        }
        [kind @ ("collection" | "list" | "person"), id] => (*kind, *id),
        _ => return None,
    };
    let id = number.parse::<u32>().ok()?;
    let mut name = None;
    let mut items = Vec::new();
    let mut crew = Vec::new();
    for movie in movies {
        if kind == "person"
            && let Some((_, title)) = movie.director.as_ref().filter(|(n, _)| *n == id)
        {
            name = Some(title);
            let mut credit = hit_json(movie);
            credit["job"] = json!("Director");
            crew.push(credit);
        }
        let source = match kind {
            "collection" => &movie.collection,
            "list" => &movie.list,
            _ => &movie.actor,
        };
        if let Some((_, title)) = source.as_ref().filter(|(n, _)| *n == id) {
            name = Some(title);
            items.push(hit_json(movie));
        }
    }
    let name = name?;
    Some(match kind {
        "collection" => json!({"id": id, "name": name, "parts": items}),
        "list" => {
            let page = asked.param("page").unwrap_or("1").parse::<usize>().ok()?;
            let start = page.saturating_sub(1).saturating_mul(PAGE);
            json!({"id": id, "name": name, "item_count": items.len(),
                "items": items.iter().skip(start).take(PAGE).collect::<Vec<_>>()})
        }
        _ if asked.param("append_to_response") == Some("movie_credits") => {
            json!({"id": id, "name": name, "movie_credits": {"cast": items, "crew": crew}})
        }
        _ => json!({"id": id, "name": name}),
    })
}

/// `document` with each part that `append_to_response` names and `part` knows.
fn with_parts(mut document: Value, asked: &Asked, part: impl Fn(&str) -> Option<Value>) -> Value {
    let appended = asked.param("append_to_response").unwrap_or_default();
    for name in appended.split(',') {
        if let Some(part) = part(name) {
            document[name] = part;
        }
    }
    document
}

fn movie_part(movie: &FakeMovie, name: &str) -> Option<Value> {
    match name {
        "release_dates" => Some(dates_json(movie)),
        "credits" => Some(json!({
            "cast": movie.actor.iter().map(|(id,name)| json!({"id":id, "name":name})).collect::<Vec<_>>(),
            "crew": movie.director.iter().map(|(id,name)| json!({"id":id, "name":name, "job":"Director"})).collect::<Vec<_>>(),
        })),
        "external_ids" => Some(json!({
            "imdb_id": movie.imdb,
            "wikidata_id": null,
            "facebook_id": null,
            "instagram_id": null,
            "twitter_id": null,
        })),
        "keywords" => Some(json!({ "keywords": [] })),
        _ => empty_part(name),
    }
}

fn show_part(show: &TmdbShow, name: &str) -> Option<Value> {
    match name {
        "external_ids" => Some(json!({
            "imdb_id": null,
            "freebase_mid": null,
            "freebase_id": null,
            "tvdb_id": show.tvdb,
            "tvrage_id": null,
            "wikidata_id": null,
            "facebook_id": null,
            "instagram_id": null,
            "twitter_id": null,
        })),
        "keywords" | "content_ratings" => Some(json!({ "results": [] })),
        "aggregate_credits" => empty_part("credits"),
        _ => empty_part(name),
    }
}

/// The parts a movie and a show have alike, of a title nobody has filled in.
fn empty_part(name: &str) -> Option<Value> {
    match name {
        "credits" => Some(json!({ "cast": [], "crew": [] })),
        "videos" => Some(json!({ "results": [] })),
        "watch/providers" => Some(json!({ "results": {} })),
        _ => None,
    }
}

/// A movie by its IMDb ID or a show by its TVDB ID.
fn found(shows: &[TmdbShow], movies: &[FakeMovie], id: &str, asked: &Asked) -> Value {
    let films: Vec<_> = movies
        .iter()
        .filter(|movie| {
            asked.param("external_source") == Some("imdb_id") && movie.imdb.as_deref() == Some(id)
        })
        .map(hit_json)
        .collect();
    let id = id.parse::<u32>().ok();
    let by_tvdb = asked.param("external_source") == Some("tvdb_id") && id.is_some();
    let hits: Vec<Value> = shows
        .iter()
        .filter(|show| by_tvdb && show.tvdb == id)
        .map(show_hit_json)
        .collect();
    json!({
        "movie_results": films,
        "person_results": [],
        "tv_results": hits,
        "tv_episode_results": [],
        "tv_season_results": [],
    })
}

/// The fields a hit of `/find` and a show both have.
fn show_hit_json(show: &TmdbShow) -> Value {
    json!({
        "adult": false,
        "backdrop_path": null,
        "first_air_date": show.first_air_date.clone().unwrap_or_default(),
        "genre_ids": [],
        "id": show.id,
        "media_type": "tv",
        "name": show.name,
        "origin_country": ["US"],
        "original_language": "en",
        "original_name": show.name,
        "overview": format!("{} is a show.", show.name),
        "popularity": 1.0,
        "poster_path": null,
        "vote_average": 0.0,
        "vote_count": 0,
    })
}

fn show_json(show: &TmdbShow) -> Value {
    let mut document = show_hit_json(show);
    if let Some(fields) = document.as_object_mut() {
        fields.remove("genre_ids");
        fields.remove("media_type");
    }
    let regular = || show.seasons.iter().filter(|season| season.number != 0);
    let seasons: Vec<Value> = show
        .seasons
        .iter()
        .map(|season| {
            let name = match season.number {
                0 => "Specials".to_owned(),
                number => format!("Season {number}"),
            };
            json!({
                "air_date": season.first_day,
                "episode_count": season.episodes,
                "id": u64::from(show.id) * 1000 + u64::from(season.number),
                "name": name,
                "overview": "",
                "poster_path": null,
                "season_number": season.number,
                "vote_average": 0.0,
            })
        })
        .collect();
    for (name, value) in [
        ("created_by", json!([])),
        ("episode_run_time", json!([])),
        ("genres", json!([])),
        ("homepage", json!("")),
        ("in_production", json!(show.status == "Returning Series")),
        ("languages", json!(["en"])),
        (
            "last_air_date",
            json!(regular().filter_map(|s| s.first_day.as_ref()).max()),
        ),
        ("last_episode_to_air", Value::Null),
        ("networks", json!([])),
        ("next_episode_to_air", Value::Null),
        (
            "number_of_episodes",
            json!(regular().map(|s| u64::from(s.episodes)).sum::<u64>()),
        ),
        ("number_of_seasons", json!(regular().count())),
        ("production_companies", json!([])),
        ("production_countries", json!([])),
        ("seasons", json!(seasons)),
        ("spoken_languages", json!([])),
        ("status", json!(show.status)),
        ("tagline", json!("")),
        ("type", json!("Scripted")),
    ] {
        document[name] = value;
    }
    document
}

/// The page of a search that `asked` names: the movies whose title or original title holds every
/// word of `query`, of the year when one is given, the most popular first.
fn search(movies: &[FakeMovie], asked: &Asked) -> Value {
    let query = asked.param("query").unwrap_or_default().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let year = asked
        .param("primary_release_year")
        .or_else(|| asked.param("year"));
    let holds = |title: &str| {
        let title = title.to_lowercase();
        words.iter().all(|word| title.contains(word))
    };
    let mut hits: Vec<&FakeMovie> = movies
        .iter()
        .filter(|movie| !words.is_empty() && (holds(&movie.title) || holds(&movie.original_title)))
        .filter(|movie| {
            year.is_none_or(|year| {
                let date = movie.release_date.as_deref();
                date.is_some_and(|date| date.starts_with(year))
            })
        })
        .collect();
    hits.sort_by(|a, b| b.popularity.total_cmp(&a.popularity).then(a.id.cmp(&b.id)));
    let page = asked
        .param("page")
        .and_then(|page| page.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let shown: Vec<Value> = hits
        .iter()
        .skip((page - 1) * PAGE)
        .take(PAGE)
        .map(|movie| hit_json(movie))
        .collect();
    json!({
        "page": page,
        "results": shown,
        "total_pages": hits.len().div_ceil(PAGE).max(1),
        "total_results": hits.len(),
    })
}

/// The fields a hit of a search and a movie both have.
fn hit_json(movie: &FakeMovie) -> Value {
    json!({
        "adult": false,
        "backdrop_path": null,
        "genre_ids": [],
        "id": movie.id,
        "original_language": movie.original_language,
        "original_title": movie.original_title,
        "overview": format!("{} is a movie.", movie.title),
        "popularity": movie.popularity,
        "poster_path": movie.poster,
        "release_date": movie.release_date.clone().unwrap_or_default(),
        "title": movie.title,
        "video": false,
        "vote_average": 0.0,
        "vote_count": 0,
    })
}

fn movie_json(movie: &FakeMovie) -> Value {
    let mut document = hit_json(movie);
    if let Some(fields) = document.as_object_mut() {
        fields.remove("genre_ids");
        fields.insert("genres".to_owned(), json!([]));
    }
    for (name, value) in [
        (
            "belongs_to_collection",
            json!(
                movie
                    .collection
                    .as_ref()
                    .map(|(id, name)| json!({"id":id,"name":name}))
            ),
        ),
        ("budget", json!(0)),
        ("homepage", json!("")),
        ("imdb_id", json!(movie.imdb)),
        ("origin_country", json!(["US"])),
        ("production_companies", json!([])),
        ("production_countries", json!([])),
        ("revenue", json!(0)),
        ("runtime", json!(movie.runtime)),
        ("spoken_languages", json!([])),
        ("status", json!(movie.status)),
        ("tagline", json!("")),
    ] {
        document[name] = value;
    }
    document
}

fn dates_json(movie: &FakeMovie) -> Value {
    let countries: Vec<Value> = movie
        .releases
        .iter()
        .map(|(country, releases)| {
            let dates: Vec<Value> = releases
                .iter()
                .map(|release| {
                    json!({
                        "certification": "",
                        "descriptors": [],
                        "iso_639_1": "",
                        "note": "",
                        "release_date": format!("{}T00:00:00.000Z", release.day),
                        "type": release.kind as u8,
                    })
                })
                .collect();
            json!({ "iso_3166_1": country, "release_dates": dates })
        })
        .collect();
    json!({ "results": countries })
}
