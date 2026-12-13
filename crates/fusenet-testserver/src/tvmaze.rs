//! A fake TVmaze: a real HTTP server on a real socket that answers a show search, a show with
//! its episodes and a lookup by TheTVDB id in TVmaze's own JSON, and misbehaves on request.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use fusenet_newznab::civil_from_days;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const SECONDS_PER_DAY: i64 = 86_400;
const DEFAULT_UPDATED: i64 = 1_700_000_000;
const EPISODE_RUNTIME: u32 = 60;

#[derive(Debug, Clone)]
struct FakeEpisode {
    season: u32,
    number: Option<u32>,
    title: String,
    airstamp: Option<i64>,
}

/// A show as the fake TVmaze lists it.
#[derive(Debug, Clone)]
pub struct FakeShow {
    id: u32,
    name: String,
    premiered: Option<String>,
    ended: Option<String>,
    status: String,
    network: Option<String>,
    web_channel: Option<String>,
    country: Option<String>,
    tvdb: Option<u32>,
    updated: i64,
    episodes: Vec<FakeEpisode>,
}

impl FakeShow {
    /// A running show with no network, no TheTVDB id and no episodes. `premiered` is a date
    /// like `2013-09-24`, or `None` for a show that has not been dated.
    pub fn new(id: u32, name: impl Into<String>, premiered: Option<&str>) -> Self {
        Self {
            id,
            name: name.into(),
            premiered: premiered.map(str::to_owned),
            ended: None,
            status: "Running".to_owned(),
            network: None,
            web_channel: None,
            country: Some("US".to_owned()),
            tvdb: None,
            updated: DEFAULT_UPDATED,
            episodes: Vec::new(),
        }
    }

    /// The show's id on TheTVDB, which `/lookup/shows?thetvdb=` finds it by.
    #[must_use]
    pub fn tvdb(mut self, id: u32) -> Self {
        self.tvdb = Some(id);
        self
    }

    /// `Running`, `Ended`, `To Be Determined` or `In Development`.
    #[must_use]
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = status.into();
        self
    }

    /// The date the show ended, like `2021-03-01`.
    #[must_use]
    pub fn ended(mut self, date: impl Into<String>) -> Self {
        self.ended = Some(date.into());
        self
    }

    /// The network that airs the show.
    #[must_use]
    pub fn network(mut self, name: impl Into<String>) -> Self {
        self.network = Some(name.into());
        self
    }

    /// The streaming service that releases the show.
    #[must_use]
    pub fn web_channel(mut self, name: impl Into<String>) -> Self {
        self.web_channel = Some(name.into());
        self
    }

    /// The country of the network and the web channel, as ISO 3166 writes it (`GB`), or `None`
    /// for a channel TVmaze gives no country (a worldwide streaming service). `US` unless set.
    #[must_use]
    pub fn country(mut self, code: Option<&str>) -> Self {
        self.country = code.map(str::to_owned);
        self
    }

    /// When TVmaze last changed the show, in seconds since 1970. A client compares it with
    /// what it stored.
    #[must_use]
    pub fn updated(mut self, seconds: i64) -> Self {
        self.updated = seconds;
        self
    }

    /// A regular episode. `airstamp` is when it airs in seconds since 1970, or `None` for an
    /// episode that has no date yet.
    #[must_use]
    pub fn episode(
        mut self,
        season: u32,
        number: u32,
        title: impl Into<String>,
        airstamp: Option<i64>,
    ) -> Self {
        self.episodes.push(FakeEpisode {
            season,
            number: Some(number),
            title: title.into(),
            airstamp,
        });
        self
    }

    /// A special: it has no number, and its type is `significant_special`. Only
    /// `/shows/{id}/episodes?specials=1` lists it.
    #[must_use]
    pub fn special(mut self, season: u32, title: impl Into<String>, airstamp: Option<i64>) -> Self {
        self.episodes.push(FakeEpisode {
            season,
            number: None,
            title: title.into(),
            airstamp,
        });
        self
    }
}

/// What goes wrong. Everything defaults to "nothing", and [`TvmazeServer::set_faults`] swaps the
/// whole set while the server runs; the next request sees it.
#[derive(Debug, Clone, Default)]
pub struct TvmazeFaults {
    /// The next this many requests are answered `429`. Each one counts down, so the count a
    /// test set is what a client had to retry through.
    pub too_many: u32,
    /// Every request is answered `500`, once `too_many` is spent.
    pub error: bool,
    /// Requests are recorded as they arrive and then not answered until
    /// [`TvmazeServer::set_faults`] gives a set without this. A test holds a client in the
    /// middle of a call this way.
    pub hold: bool,
}

/// How a [`TvmazeServer`] starts.
#[derive(Debug, Clone)]
pub struct TvmazeConfig {
    /// What TVmaze knows.
    pub shows: Vec<FakeShow>,
    /// What is wrong at the start.
    pub faults: TvmazeFaults,
}

impl TvmazeConfig {
    /// A TVmaze that knows `shows` and has no faults.
    pub fn new(shows: Vec<FakeShow>) -> Self {
        Self {
            shows,
            faults: TvmazeFaults::default(),
        }
    }
}

struct Shared {
    origin: String,
    shows: RwLock<Arc<Vec<FakeShow>>>,
    faults: Mutex<TvmazeFaults>,
    seen: Mutex<Vec<String>>,
    stopped: watch::Receiver<bool>,
}

impl Shared {
    fn shows(&self) -> Arc<Vec<FakeShow>> {
        let guard = self.shows.read().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&guard)
    }

    fn held(&self) -> bool {
        self.faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .hold
    }

    /// Waits while the faults hold requests, unless the server is told to stop first.
    async fn hold(&self) {
        let mut stopped = self.stopped.clone();
        while self.held() && !*stopped.borrow() {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(10)) => {}
                _ = stopped.wait_for(|stop| *stop) => {}
            }
        }
    }

    /// The status a fault answers the request with, spending one `too_many`.
    fn failure(&self) -> Option<u16> {
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        if faults.too_many > 0 {
            faults.too_many -= 1;
            return Some(429);
        }
        faults.error.then_some(500)
    }
}

/// A fake TVmaze on `127.0.0.1` at a port the system picks.
///
/// It serves `GET /search/shows?q=`, `GET /shows/{id}` (with the episodes under
/// `_embedded` for `?embed=episodes`), `GET /shows/{id}/episodes` and `GET /lookup/shows?thetvdb=`,
/// which answers `301` to the show's own address, as `api.tvmaze.com` does. As there, a special
/// is listed only by `/shows/{id}/episodes?specials=1`, never embedded. A search finds the shows
/// whose name holds every word of `q`, best score first. Every route is subject to the
/// [`TvmazeFaults`].
pub struct TvmazeServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    serving: JoinHandle<()>,
}

impl TvmazeServer {
    /// Binds a port and starts serving.
    pub async fn start(config: TvmazeConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let (stop, stopped) = watch::channel(false);
        let shared = Arc::new(Shared {
            origin: format!("http://{addr}"),
            shows: RwLock::new(Arc::new(config.shows)),
            faults: Mutex::new(config.faults),
            seen: Mutex::new(Vec::new()),
            stopped: stopped.clone(),
        });
        let router = Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&shared));
        let mut graceful = stopped;
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = graceful.wait_for(|stop| *stop).await;
                })
                .await;
        });
        Ok(Self {
            addr,
            shared,
            stop,
            serving,
        })
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:PORT`, which is what `[series] metadata_url` points at.
    pub fn url(&self) -> String {
        self.shared.origin.clone()
    }

    /// Replaces what TVmaze knows. The next request sees the new shows.
    pub fn set_shows(&self, shows: Vec<FakeShow>) {
        let mut slot = self
            .shared
            .shows
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = Arc::new(shows);
    }

    /// Replaces the faults. The next request sees the new set, with its own `too_many` count.
    pub fn set_faults(&self, faults: TvmazeFaults) {
        *self
            .shared
            .faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = faults;
    }

    /// The path and query of every request received so far, in order, whatever it was answered
    /// with.
    pub fn requests(&self) -> Vec<String> {
        self.shared
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops listening, wakes a request that is held, and waits until the server has stopped.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.serving.await;
    }
}

async fn handle(State(shared): State<Arc<Shared>>, request: Request<Body>) -> Response<Body> {
    let uri = request.uri();
    let target = uri
        .path_and_query()
        .map_or_else(|| uri.path().to_owned(), ToString::to_string);
    shared
        .seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(target);
    if request.method() != Method::GET {
        return error(405);
    }
    shared.hold().await;
    if let Some(status) = shared.failure() {
        return error(status);
    }
    let query: Vec<(String, String)> =
        serde_urlencoded::from_str(uri.query().unwrap_or_default()).unwrap_or_default();
    let param = |name: &str| {
        query
            .iter()
            .rev()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.as_str())
    };
    let shows = shared.shows();
    match uri.path() {
        "/search/shows" => match param("q") {
            Some(q) => json_reply(200, &search(&shows, q)),
            None => error(400),
        },
        "/lookup/shows" => {
            let found = param("thetvdb")
                .and_then(|text| text.parse::<u32>().ok())
                .and_then(|tvdb| shows.iter().find(|show| show.tvdb == Some(tvdb)));
            match found {
                Some(show) => {
                    let location = format!("{}/shows/{}", shared.origin, show.id);
                    reply(301, &[(header::LOCATION, &location)], Vec::new())
                }
                None => error(404),
            }
        }
        path => {
            let (id, list) = match path
                .strip_prefix("/shows/")
                .map(|rest| rest.split_once('/'))
            {
                Some(Some((id, "episodes"))) => (Some(id), true),
                Some(None) => (path.strip_prefix("/shows/"), false),
                Some(Some(_)) | None => (None, false),
            };
            let found = id
                .and_then(|id| id.parse::<u32>().ok())
                .and_then(|id| shows.iter().find(|show| show.id == id));
            match found {
                Some(show) if list => {
                    json_reply(200, &episodes_json(show, param("specials") == Some("1")))
                }
                Some(show) => {
                    let mut document = show_json(show);
                    if param("embed") == Some("episodes") {
                        document["_embedded"] = json!({ "episodes": episodes_json(show, false) });
                    }
                    json_reply(200, &document)
                }
                None => error(404),
            }
        }
    }
}

/// The shows whose name holds every word of `q`, best score first.
fn search(shows: &[FakeShow], q: &str) -> Value {
    let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    let mut hits: Vec<(f64, &FakeShow)> = if words.is_empty() {
        Vec::new()
    } else {
        shows
            .iter()
            .filter(|show| {
                let name = show.name.to_lowercase();
                words.iter().all(|word| name.contains(word.as_str()))
            })
            .map(|show| (score(&show.name, &words), show))
            .collect()
    };
    hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    Value::Array(
        hits.into_iter()
            .map(|(score, show)| json!({ "score": score, "show": show_json(show) }))
            .collect(),
    )
}

/// 1 for the exact name, and below that how much of the name the words are.
fn score(name: &str, words: &[String]) -> f64 {
    let name = name.to_lowercase();
    if words.join(" ") == name {
        return 1.0;
    }
    let asked: usize = words.iter().map(|word| word.chars().count()).sum();
    let all = name.chars().count().max(1);
    let share = asked as f64 / all as f64;
    share.min(0.99)
}

fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

/// A country as TVmaze writes one: its name, its ISO 3166 code and its time zone.
fn country(code: Option<&str>) -> Value {
    match code {
        None => Value::Null,
        Some("US") => {
            json!({ "name": "United States", "code": "US", "timezone": "America/New_York" })
        }
        Some("GB") => {
            json!({ "name": "United Kingdom", "code": "GB", "timezone": "Europe/London" })
        }
        Some(code) => json!({ "name": code, "code": code, "timezone": "UTC" }),
    }
}

fn show_json(show: &FakeShow) -> Value {
    let slug = slug(&show.name);
    let channel = |id: u32, name: &Option<String>| {
        name.as_ref().map_or(Value::Null, |name| {
            json!({
                "id": id,
                "name": name,
                "country": country(show.country.as_deref()),
                "officialSite": null,
            })
        })
    };
    json!({
        "id": show.id,
        "url": format!("https://www.tvmaze.com/shows/{}/{slug}", show.id),
        "name": show.name,
        "type": "Scripted",
        "language": "English",
        "genres": [],
        "status": show.status,
        "runtime": EPISODE_RUNTIME,
        "averageRuntime": EPISODE_RUNTIME,
        "premiered": show.premiered,
        "ended": show.ended,
        "officialSite": null,
        "schedule": { "time": "21:00", "days": [] },
        "rating": { "average": null },
        "weight": 50,
        "network": channel(1, &show.network),
        "webChannel": channel(2, &show.web_channel),
        "dvdCountry": null,
        "externals": { "tvrage": null, "thetvdb": show.tvdb, "imdb": null },
        "image": null,
        "summary": format!("<p>{} is a show.</p>", show.name),
        "updated": show.updated,
        "_links": { "self": { "href": format!("https://api.tvmaze.com/shows/{}", show.id) } },
    })
}

/// The show's episodes in TVmaze's JSON, with its specials when `specials` says. An episode's id
/// is its place among all the show's episodes, specials too, so it is the same in every list.
fn episodes_json(show: &FakeShow, specials: bool) -> Value {
    let show_slug = slug(&show.name);
    Value::Array(
        show.episodes
            .iter()
            .enumerate()
            .filter(|(_, episode)| specials || episode.number.is_some())
            .map(|(position, episode)| {
                let id = u64::from(show.id) * 1_000_000 + position as u64 + 1;
                let (airdate, airtime, airstamp) = episode.airstamp.map_or_else(
                    || (String::new(), String::new(), Value::Null),
                    |seconds| {
                        let (date, time, stamp) = civil(seconds);
                        (date, time, Value::String(stamp))
                    },
                );
                let label = match episode.number {
                    Some(number) => format!("{}x{number:02}", episode.season),
                    None => format!("{}x-special", episode.season),
                };
                json!({
                    "id": id,
                    "url": format!(
                        "https://www.tvmaze.com/episodes/{id}/{show_slug}-{label}-{}",
                        slug(&episode.title)
                    ),
                    "name": episode.title,
                    "season": episode.season,
                    "number": episode.number,
                    "type": if episode.number.is_some() { "regular" } else { "significant_special" },
                    "airdate": airdate,
                    "airtime": airtime,
                    "airstamp": airstamp,
                    "runtime": EPISODE_RUNTIME,
                    "rating": { "average": null },
                    "image": null,
                    "summary": null,
                    "_links": {
                        "self": { "href": format!("https://api.tvmaze.com/episodes/{id}") },
                        "show": {
                            "href": format!("https://api.tvmaze.com/shows/{}", show.id),
                            "name": show.name,
                        },
                    },
                })
            })
            .collect(),
    )
}

/// `2013-09-25`, `00:00` and `2013-09-25T00:00:00+00:00` for a moment in UTC.
fn civil(seconds: i64) -> (String, String, String) {
    let (year, month, day) = civil_from_days(seconds.div_euclid(SECONDS_PER_DAY));
    let of_day = seconds.rem_euclid(SECONDS_PER_DAY);
    let (hour, minute, second) = (of_day / 3600, of_day % 3600 / 60, of_day % 60);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{hour:02}:{minute:02}"),
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00"),
    )
}

fn error(status: u16) -> Response<Body> {
    let name = StatusCode::from_u16(status)
        .ok()
        .and_then(|code| code.canonical_reason())
        .unwrap_or_default();
    json_reply(
        status,
        &json!({ "name": name, "code": 0, "message": "", "status": status }),
    )
}

fn json_reply(status: u16, document: &Value) -> Response<Body> {
    reply(
        status,
        &[(header::CONTENT_TYPE, "application/json; charset=UTF-8")],
        document.to_string().into_bytes(),
    )
}

fn reply(status: u16, headers: &[(HeaderName, &str)], body: Vec<u8>) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(value) {
            response.headers_mut().insert(name.clone(), value);
        }
    }
    response
}
