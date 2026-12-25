//! A fake TVmaze: a real HTTP server on a real socket that answers a show search, a show with
//! its episodes and a lookup by TheTVDB id in TVmaze's own JSON, and misbehaves on request.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, PoisonError, RwLock};

use axum::body::Body;
use axum::http::{Method, Response, StatusCode, header};
use fusenet_newznab::civil_from_days;
use serde_json::{Value, json};

use crate::web::{Asked, Fake, HttpFaults, Service, json_reply, reply};

const SECONDS_PER_DAY: i64 = 86_400;
const DEFAULT_UPDATED: i64 = 1_700_000_000;
const EPISODE_RUNTIME: u32 = 60;

#[derive(Debug, Clone)]
struct FakeEpisode {
    season: u32,
    number: Option<u32>,
    title: String,
    airstamp: Option<i64>,
    timed: bool,
    /// The day it airs where it airs, when that is not the day of `airstamp` in UTC.
    airdate: Option<String>,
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
    kind: String,
    genres: Vec<String>,
    days: Vec<String>,
    /// The other titles, each with the country it is of.
    titles: Vec<(String, Option<String>)>,
    episodes: Vec<FakeEpisode>,
    actor: Option<String>,
}

impl FakeShow {
    #[must_use]
    pub fn actor(mut self, name: &str) -> Self {
        self.actor = Some(name.to_owned());
        self
    }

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
            kind: "Scripted".to_owned(),
            genres: Vec::new(),
            days: Vec::new(),
            titles: Vec::new(),
            episodes: Vec::new(),
            actor: None,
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

    /// `Scripted` unless set; `Talk Show`, `News`, `Animation` and so on.
    #[must_use]
    pub fn kind(mut self, kind: impl Into<String>) -> Self {
        self.kind = kind.into();
        self
    }

    /// The genres, such as `Comedy` and `Anime`. None unless set.
    #[must_use]
    pub fn genres(mut self, genres: &[&str]) -> Self {
        self.genres = genres.iter().map(|&genre| genre.to_owned()).collect();
        self
    }

    /// The days of the week it airs on, such as `Monday`. None unless set.
    #[must_use]
    pub fn days(mut self, days: &[&str]) -> Self {
        self.days = days.iter().map(|&day| day.to_owned()).collect();
        self
    }

    /// Another title, as people of the country with this ISO 3166 code know the show, or, for
    /// `None`, those of its own country. Only `/shows/{id}/akas` lists it.
    #[must_use]
    pub fn title(mut self, name: impl Into<String>, country: Option<&str>) -> Self {
        self.titles.push((name.into(), country.map(str::to_owned)));
        self
    }

    /// The day the episode added last airs where it airs, like `2024-01-15`, which for an evening
    /// in America is the day before that of its `airstamp`.
    #[must_use]
    pub fn on(mut self, airdate: impl Into<String>) -> Self {
        if let Some(episode) = self.episodes.last_mut() {
            episode.airdate = Some(airdate.into());
        }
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
            timed: true,
            airdate: None,
        });
        self
    }

    /// The episode added last has no time of day, as TVmaze lists what is streamed: its `airtime`
    /// is empty, and its `airstamp` a moment of the day all the same.
    #[must_use]
    pub fn untimed(mut self) -> Self {
        if let Some(episode) = self.episodes.last_mut() {
            episode.timed = false;
        }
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
            timed: true,
            airdate: None,
        });
        self
    }
}

/// How a [`TvmazeServer`] starts.
#[derive(Debug, Clone)]
pub struct TvmazeConfig {
    /// What TVmaze knows.
    pub shows: Vec<FakeShow>,
    /// What is wrong at the start.
    pub faults: HttpFaults,
}

impl TvmazeConfig {
    /// A TVmaze that knows `shows` and has no faults.
    pub fn new(shows: Vec<FakeShow>) -> Self {
        Self {
            shows,
            faults: HttpFaults::default(),
        }
    }
}

/// A fake TVmaze on `127.0.0.1` at a port the system picks.
///
/// It serves `GET /search/shows?q=`, `GET /shows/{id}` (with the episodes under
/// `_embedded` for `?embed=episodes`), `GET /shows/{id}/episodes`, `GET /shows/{id}/akas` (the other
/// titles) and `GET /lookup/shows?thetvdb=`, which answers `301` to the show's own address, as `api.tvmaze.com` does. As there, a special
/// is listed only by `/shows/{id}/episodes?specials=1`, never embedded. A search finds the shows
/// whose name holds every word of `q`, best score first. Every route is subject to the
/// [`HttpFaults`].
pub struct TvmazeServer {
    fake: Fake<Shows>,
}

/// What TVmaze knows.
struct Shows(RwLock<Arc<Vec<FakeShow>>>);

impl TvmazeServer {
    /// Binds a port and starts serving.
    pub async fn start(config: TvmazeConfig) -> io::Result<Self> {
        let shows = Shows(RwLock::new(Arc::new(config.shows)));
        let fake = Fake::start(shows, config.faults).await?;
        Ok(Self { fake })
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.fake.addr()
    }

    /// `http://127.0.0.1:PORT`, which is what `[series] metadata_url` points at.
    pub fn url(&self) -> String {
        self.fake.url()
    }

    /// Replaces what TVmaze knows. The next request sees the new shows.
    pub fn set_shows(&self, shows: Vec<FakeShow>) {
        let slot = &self.fake.service().0;
        *slot.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(shows);
    }

    /// Replaces the faults. The next request sees the new set, with its own `too_many` count.
    pub fn set_faults(&self, faults: HttpFaults) {
        self.fake.set_faults(faults);
    }

    /// The path and query of every request received so far, in order, whatever it was answered
    /// with.
    pub fn requests(&self) -> Vec<String> {
        self.fake.requests()
    }

    /// Stops listening, wakes a request that is held, and waits until the server has stopped.
    pub async fn shutdown(self) {
        self.fake.shutdown().await;
    }
}

impl Service for Shows {
    fn answer(&self, origin: &str, asked: &Asked) -> Response<Body> {
        if asked.method != Method::GET {
            return self.error(405);
        }
        let shows = Arc::clone(&self.0.read().unwrap_or_else(PoisonError::into_inner));
        match asked.path.as_str() {
            "/search/shows" => match asked.param("q") {
                Some(q) => json_reply(200, &search(&shows, q)),
                None => self.error(400),
            },
            "/lookup/shows" => {
                let found = asked
                    .param("thetvdb")
                    .and_then(|text| text.parse::<u32>().ok())
                    .and_then(|tvdb| shows.iter().find(|show| show.tvdb == Some(tvdb)));
                match found {
                    Some(show) => {
                        let location = format!("{origin}/shows/{}", show.id);
                        reply(301, &[(header::LOCATION, &location)], Vec::new())
                    }
                    None => self.error(404),
                }
            }
            path => {
                let rest = path.strip_prefix("/shows/").unwrap_or_default();
                let (id, part) = match rest.split_once('/') {
                    Some((id, part @ ("episodes" | "akas"))) => (id, part),
                    Some(_) => ("", ""),
                    None => (rest, ""),
                };
                let found = id
                    .parse::<u32>()
                    .ok()
                    .and_then(|id| shows.iter().find(|show| show.id == id));
                match found {
                    Some(show) if part == "episodes" => json_reply(
                        200,
                        &episodes_json(show, asked.param("specials") == Some("1")),
                    ),
                    Some(show) if part == "akas" => json_reply(200, &titles_json(show)),
                    Some(show) => {
                        let mut document = show_json(show);
                        if asked.param("embed") == Some("cast") {
                            document["_embedded"] = json!({"cast":show.actor.iter().map(|name| json!({"person":{"name":name}})).collect::<Vec<_>>()});
                        }
                        if asked.param("embed") == Some("episodes") {
                            document["_embedded"] =
                                json!({ "episodes": episodes_json(show, false) });
                        }
                        json_reply(200, &document)
                    }
                    None => self.error(404),
                }
            }
        }
    }

    fn error(&self, status: u16) -> Response<Body> {
        let name = StatusCode::from_u16(status)
            .ok()
            .and_then(|code| code.canonical_reason())
            .unwrap_or_default();
        json_reply(
            status,
            &json!({ "name": name, "code": 0, "message": "", "status": status }),
        )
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

fn titles_json(show: &FakeShow) -> Value {
    let titles = show.titles.iter();
    let titles =
        titles.map(|(name, of)| json!({ "name": name, "country": country(of.as_deref()) }));
    Value::Array(titles.collect())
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
        "type": show.kind,
        "language": "English",
        "genres": show.genres,
        "status": show.status,
        "runtime": EPISODE_RUNTIME,
        "averageRuntime": EPISODE_RUNTIME,
        "premiered": show.premiered,
        "ended": show.ended,
        "officialSite": null,
        "schedule": { "time": "21:00", "days": show.days },
        "rating": { "average": null },
        "weight": 50,
        "network": channel(1, &show.network),
        "webChannel": channel(2, &show.web_channel),
        "dvdCountry": null,
        "externals": { "tvrage": null, "thetvdb": show.tvdb, "imdb": null },
        "image": show.actor.as_ref().map(|_| json!({"medium":"https://static.tvmaze.com/uploads/images/medium_portrait/1/27.jpg"})),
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
                        let date = episode.airdate.clone().unwrap_or(date);
                        let time = if episode.timed { time } else { String::new() };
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
