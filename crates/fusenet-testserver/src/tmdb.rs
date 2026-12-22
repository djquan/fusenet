//! A fake TMDB: a real HTTP server on a real socket that answers version 3 of its API, a search
//! of movies, a movie and its release dates, in TMDB's own JSON, asks for a key as it does, and
//! misbehaves on request.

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
        }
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

/// How a [`TmdbServer`] starts.
#[derive(Debug, Clone)]
pub struct TmdbConfig {
    /// The key it takes.
    pub api_key: String,
    /// What TMDB knows.
    pub movies: Vec<FakeMovie>,
    /// What is wrong at the start.
    pub faults: HttpFaults,
}

impl TmdbConfig {
    /// A TMDB that takes `api_key`, knows `movies` and has no faults.
    pub fn new(api_key: impl Into<String>, movies: Vec<FakeMovie>) -> Self {
        Self {
            api_key: api_key.into(),
            movies,
            faults: HttpFaults::default(),
        }
    }
}

struct Movies {
    api_key: String,
    movies: RwLock<Arc<Vec<FakeMovie>>>,
}

/// A fake TMDB on `127.0.0.1` at a port the system picks.
///
/// It serves `GET /3/search/movie?query=` (with `year`, `primary_release_year` and `page`),
/// `GET /3/movie/{id}` (with the dates under `release_dates` for
/// `?append_to_response=release_dates`), `GET /3/movie/{id}/release_dates` and
/// `GET /3/authentication`, each for its `api_key` alone, and is subject to the [`HttpFaults`].
pub struct TmdbServer {
    fake: Fake<Movies>,
}

impl TmdbServer {
    /// Binds a port and starts serving.
    pub async fn start(config: TmdbConfig) -> io::Result<Self> {
        let movies = Movies {
            api_key: config.api_key,
            movies: RwLock::new(Arc::new(config.movies)),
        };
        let fake = Fake::start(movies, config.faults).await?;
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

impl Service for Movies {
    fn answer(&self, _origin: &str, asked: &Asked) -> Response<Body> {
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
        let mut document = movie_json(movie);
        let appended = asked.param("append_to_response").unwrap_or_default();
        if appended.split(',').any(|name| name == "release_dates") {
            document["release_dates"] = dates_json(movie);
        }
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
        "poster_path": null,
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
        ("belongs_to_collection", Value::Null),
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
