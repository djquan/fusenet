//! A client for The Movie Database, and the step that stores what it returns.
//!
//! The key goes out as the `api_key` query parameter of API v3. The outbound client cannot set a
//! header, so the v4 bearer token is not used. [`Purpose::Media`] reaches only
//! `api.themoviedb.org` over https, which is why a test that serves these fixtures points a
//! client of [`Purpose::App`] at its own listener: a metadata client refuses that listener before
//! it connects.
//!
//! [`Client::open`] waits 10 seconds to connect, 20 seconds between reads, and 60 seconds for the
//! whole call. A search asks for one page. A series asks for the show, then for each season whose
//! `episode_count` is not zero. A season numbered 0 is the specials. A second store of a series
//! that is already there refreshes episode titles and air dates and leaves the title, the folder
//! and every monitored flag that was already stored.

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use fusenet_config::{ConfigFile, Secret};
use reqwest::Url;
use serde::Deserialize;

use crate::config_edit::RelativeDir;
use crate::domain::media::{MonitorKind, NewEpisode, NewSeason, NewSeries, SeriesDetail};
use crate::outbound::{BodyCap, Outbound, Purpose, Timeouts};
use crate::plain::Phrase;
use crate::redact::Redactor;
use crate::store::{Store, StoreError};

const NO_SERIES: &str = "The Movie Database has no series with that id.";
const NO_SEASON: &str = "The Movie Database has no episodes for that season.";
const ORIGIN: &str = "https://api.themoviedb.org/";
const LANGUAGE: &str = "en-US";
const SEARCH_LIMIT: usize = 20;

/// One series a search returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvHit {
    /// The TMDB id.
    pub tmdb_id: u32,
    /// The name.
    pub name: String,
    /// The year of `first_air_date`, when that date has one.
    pub year: Option<i32>,
}

/// A series with the seasons and episodes a lookup stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvShow {
    /// The TMDB id.
    pub tmdb_id: u32,
    /// The name.
    pub name: String,
    /// Seasons that have at least one episode, in number order. Season 0 is the specials.
    pub seasons: Vec<TvSeason>,
}

/// One season of a [`TvShow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvSeason {
    /// The season number.
    pub number: u32,
    /// Episodes, in number order.
    pub episodes: Vec<TvEpisode>,
}

/// One episode of a [`TvSeason`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvEpisode {
    /// The episode number inside the season.
    pub episode_number: u32,
    /// The name, or `TBA` when the answer has none.
    pub title: String,
    /// Midnight UTC of the air date, or none when the date is missing or not a date.
    pub air_date_secs: Option<i64>,
}

/// Where a new series is filed, and the clock a future monitor is judged against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryPlace {
    /// The root folder.
    pub root_folder_id: i64,
    /// The quality profile.
    pub profile_id: i64,
    /// How a series that is not already stored monitors its episodes.
    pub monitor: MonitorKind,
    /// When the series is added, as seconds since the Unix epoch.
    pub added_secs: i64,
    /// The clock. An episode airing at this second has already aired.
    pub now_secs: i64,
}

/// What a lookup by name did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// One series matched, and it is in the library.
    Added(SeriesDetail),
    /// More than one series matched. Nothing was written.
    Choose(Vec<TvHit>),
}

/// A metadata call failed. [`Display`] is a sentence, and neither it nor [`Debug`] holds the key.
#[derive(Debug)]
pub enum Error {
    Phrase(Phrase),
    Plain(String),
}

impl Error {
    fn plain(sentence: impl Into<String>) -> Self {
        Self::Plain(sentence.into())
    }

    /// The sentence [`Display`] writes.
    pub fn sentence(&self) -> String {
        match self {
            Self::Phrase(phrase) => phrase.to_string(),
            Self::Plain(text) => text.clone(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.sentence())
    }
}

impl std::error::Error for Error {}

/// The Movie Database client. [`Debug`] names the origin and not the key.
pub struct Client {
    http: Outbound,
    key: String,
    origin: Url,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("origin", &self.origin.as_str())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A client for `https://api.themoviedb.org` that logs through `redactor`.
    ///
    /// `key` is sent as `api_key`. An empty key, or one with a control character, is refused
    /// before a call. Pass the server's redactor so a log line blanks the key by value as well
    /// as by the `api_key` name.
    pub fn open(redactor: Redactor, key: &str) -> Result<Self, Error> {
        let http = Outbound::with_timeouts(
            Purpose::Media,
            redactor,
            Timeouts {
                connect: Duration::from_secs(10),
                idle: Duration::from_secs(20),
                total: Duration::from_secs(60),
            },
        )
        .map_err(|_| Error::plain("The Movie Database client could not be built."))?;
        Self::assemble(http, key, ORIGIN)
    }

    /// A client of `http` aimed at `origin`, for a test whose listener [`Purpose::Media`] refuses.
    #[cfg(test)]
    fn pointing_at(http: Outbound, key: &str, origin: &str) -> Result<Self, Error> {
        Self::assemble(http, key, origin)
    }

    fn assemble(http: Outbound, key: &str, origin: &str) -> Result<Self, Error> {
        if key.is_empty() || key.chars().any(char::is_control) {
            return Err(Error::plain("No TMDB API key is set."));
        }
        let origin = Url::parse(origin)
            .map_err(|_| Error::plain("The Movie Database address could not be built."))?;
        Ok(Self {
            http,
            key: key.to_owned(),
            origin,
        })
    }

    /// Series whose name matches `name`, at most 20. A blank name, or one over 200 characters,
    /// is refused before a call. An empty page is an empty list, not an error.
    pub async fn search(&self, name: &str) -> Result<Vec<TvHit>, Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::plain("A series name is required."));
        }
        if name.chars().count() > 200 {
            return Err(Error::plain("A series name is at most 200 characters."));
        }
        let body = self
            .get_json("3/search/tv", &[("query", name)], None)
            .await?;
        parse_search(&body)
    }

    /// The series `tmdb_id`, with each season that has episodes.
    pub async fn show(&self, tmdb_id: u32) -> Result<TvShow, Error> {
        let body = self
            .get_json(&format!("3/tv/{tmdb_id}"), &[], Some(NO_SERIES))
            .await?;
        let (name, numbers) = plan_show(tmdb_id, &body)?;
        let mut seasons = Vec::with_capacity(numbers.len());
        for number in numbers {
            let body = self
                .get_json(
                    &format!("3/tv/{tmdb_id}/season/{number}"),
                    &[],
                    Some(NO_SEASON),
                )
                .await?;
            seasons.push(parse_season(number, &body)?);
        }
        Ok(TvShow {
            tmdb_id,
            name,
            seasons,
        })
    }

    async fn get_json(
        &self,
        path: &str,
        query: &[(&str, &str)],
        missing: Option<&'static str>,
    ) -> Result<Vec<u8>, Error> {
        let mut url = self
            .origin
            .join(path)
            .map_err(|_| Error::plain("The Movie Database address could not be built."))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("api_key", &self.key);
            pairs.append_pair("language", LANGUAGE);
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
        }
        let reply = self
            .http
            .get(url.as_str(), BodyCap::Metadata)
            .await
            .map_err(|error| Error::Phrase(error.plain("The Movie Database")))?;
        if reply.status.is_success() {
            return Ok(reply.body);
        }
        let status = reply.status.as_u16();
        if status == 401 || status == 403 {
            return Err(Error::Phrase(Phrase::KeyRefused { text: None }));
        }
        if status == 429 {
            return Err(Error::plain(
                "The Movie Database says its request limit is reached.",
            ));
        }
        if status == 404
            && let Some(sentence) = missing
        {
            return Err(Error::plain(sentence));
        }
        Err(Error::Phrase(Phrase::Answered {
            what: "The Movie Database".to_owned(),
            text: safe_status_message(&reply.body, &self.key),
            status,
        }))
    }
}

/// The key [`ConfigFile::tmdb_api_key`] resolved, or a sentence when it is missing or unreadable.
pub fn key_from(file: &ConfigFile) -> Result<Secret, Error> {
    match file.tmdb_api_key() {
        Ok(Some(secret)) => Ok(secret),
        Ok(None) => Err(Error::plain("No TMDB API key is set.")),
        Err(error) => Err(Error::plain(error.to_string())),
    }
}

/// Searches for `name` and stores the one series it finds.
///
/// No match is an error. Two or more matches are [`Lookup::Choose`] and write nothing. One match
/// is fetched and stored. A series already stored for that id is refreshed.
pub async fn lookup_and_add(
    client: &Client,
    store: &Store,
    name: &str,
    place: &LibraryPlace,
) -> Result<Lookup, Error> {
    let hits = client.search(name).await?;
    match hits.len() {
        0 => Err(Error::plain("No series matches that name.")),
        1 => {
            let show = client.show(hits[0].tmdb_id).await?;
            Ok(Lookup::Added(
                store_show(client, store, &show, place).await?,
            ))
        }
        _ => Ok(Lookup::Choose(hits)),
    }
}

/// Fetches `tmdb_id` and stores it, or refreshes it when the library already has it.
pub async fn add_by_id(
    client: &Client,
    store: &Store,
    tmdb_id: u32,
    place: &LibraryPlace,
) -> Result<SeriesDetail, Error> {
    let show = client.show(tmdb_id).await?;
    store_show(client, store, &show, place).await
}

async fn store_show(
    client: &Client,
    store: &Store,
    show: &TvShow,
    place: &LibraryPlace,
) -> Result<SeriesDetail, Error> {
    let stored = store
        .series_by_tmdb(show.tmdb_id)
        .await
        .map_err(|error| store_err(error, &client.key))?;
    if let Some(existing) = stored {
        return refresh(client, store, show, existing.series.monitor, place.now_secs).await;
    }
    let seasons = seasons_for(show, place.monitor, place.now_secs);
    let added = store
        .add_series(NewSeries {
            tmdb_id: show.tmdb_id,
            title: show.name.clone(),
            sort_title: sort_title(&show.name),
            root_folder_id: place.root_folder_id,
            path_relative: folder_name(&show.name)?,
            profile_id: place.profile_id,
            monitor: place.monitor,
            added_secs: place.added_secs,
            seasons,
        })
        .await;
    match added {
        Ok(detail) => Ok(detail),
        Err(error) => match store
            .series_by_tmdb(show.tmdb_id)
            .await
            .map_err(|again| store_err(again, &client.key))?
        {
            Some(existing) => {
                refresh(client, store, show, existing.series.monitor, place.now_secs).await
            }
            None => Err(store_err(error, &client.key)),
        },
    }
}

async fn refresh(
    client: &Client,
    store: &Store,
    show: &TvShow,
    monitor: MonitorKind,
    now_secs: i64,
) -> Result<SeriesDetail, Error> {
    store
        .refresh_series(show.tmdb_id, seasons_for(show, monitor, now_secs))
        .await
        .map_err(|error| store_err(error, &client.key))
}

fn seasons_for(show: &TvShow, monitor: MonitorKind, now_secs: i64) -> Vec<NewSeason> {
    show.seasons
        .iter()
        .map(|season| {
            let episodes = season
                .episodes
                .iter()
                .map(|episode| NewEpisode {
                    episode_number: episode.episode_number,
                    title: episode.title.clone(),
                    air_date_secs: episode.air_date_secs,
                    monitored: monitor.monitors_episode(episode.air_date_secs, now_secs),
                })
                .collect::<Vec<_>>();
            let monitored = episodes.iter().any(|episode| episode.monitored);
            NewSeason {
                number: season.number,
                monitored,
                episodes,
            }
        })
        .collect()
}

fn store_err(error: StoreError, key: &str) -> Error {
    let text = error.to_string();
    if !key.is_empty() && text.contains(key) {
        Error::plain("The library could not store the series.")
    } else {
        Error::plain(text)
    }
}

fn folder_name(title: &str) -> Result<String, Error> {
    let cleaned: String = title
        .chars()
        .filter(|c| *c != '/' && *c != '\\' && !c.is_control())
        .collect();
    match RelativeDir::new(cleaned.trim()) {
        Some(dir) => Ok(dir.as_str().to_owned()),
        None => Err(Error::plain("The series name is not a folder name.")),
    }
}

fn sort_title(title: &str) -> String {
    let lower = title.trim().to_lowercase();
    for article in ["the ", "an ", "a "] {
        if let Some(rest) = lower.strip_prefix(article)
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    lower
}

fn unreadable() -> Error {
    Error::Phrase(Phrase::Unreadable {
        what: "The Movie Database".to_owned(),
    })
}

fn fit_u32(value: i64) -> Option<u32> {
    u32::try_from(value).ok()
}

fn parse_search(body: &[u8]) -> Result<Vec<TvHit>, Error> {
    let page: SearchPage = serde_json::from_slice(body).map_err(|_| unreadable())?;
    let mut hits = Vec::new();
    for row in page.results {
        if hits.len() == SEARCH_LIMIT {
            break;
        }
        let Some(tmdb_id) = fit_u32(row.id).filter(|id| *id > 0) else {
            continue;
        };
        let Some(name) = row.name else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        hits.push(TvHit {
            tmdb_id,
            name: name.to_owned(),
            year: year_of(row.first_air_date.as_deref()),
        });
    }
    Ok(hits)
}

fn plan_show(id: u32, body: &[u8]) -> Result<(String, Vec<u32>), Error> {
    let row: ShowRow = serde_json::from_slice(body).map_err(|_| unreadable())?;
    if row.id != i64::from(id) {
        return Err(Error::plain(
            "The Movie Database answered for a different series.",
        ));
    }
    let name = row.name.unwrap_or_default();
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::plain(
            "The Movie Database sent a series with no name.",
        ));
    }
    let mut numbers = Vec::new();
    let mut seen = BTreeSet::new();
    for season in row.seasons {
        let Some(number) = fit_u32(season.season_number) else {
            return Err(Error::plain(
                "The Movie Database sent a season number this library cannot store.",
            ));
        };
        if !seen.insert(number) {
            return Err(Error::plain("The Movie Database listed a season twice."));
        }
        if season.episode_count > 0 {
            numbers.push(number);
        }
    }
    numbers.sort_unstable();
    Ok((name.to_owned(), numbers))
}

fn parse_season(number: u32, body: &[u8]) -> Result<TvSeason, Error> {
    let row: SeasonRow = serde_json::from_slice(body).map_err(|_| unreadable())?;
    let Some(found) = fit_u32(row.season_number) else {
        return Err(Error::plain(
            "The Movie Database sent a season number this library cannot store.",
        ));
    };
    if found != number {
        return Err(Error::plain(
            "The Movie Database answered for a different season.",
        ));
    }
    let mut episodes = Vec::new();
    let mut seen = BTreeSet::new();
    for episode in row.episodes {
        let Some(episode_number) = fit_u32(episode.episode_number) else {
            return Err(Error::plain(
                "The Movie Database sent an episode number this library cannot store.",
            ));
        };
        if !seen.insert(episode_number) {
            return Err(Error::plain("The Movie Database listed an episode twice."));
        }
        let title = episode.name.unwrap_or_default();
        let title = title.trim();
        let title = if title.is_empty() { "TBA" } else { title };
        episodes.push(TvEpisode {
            episode_number,
            title: title.to_owned(),
            air_date_secs: episode.air_date.as_deref().and_then(air_date_secs),
        });
    }
    episodes.sort_by_key(|episode| episode.episode_number);
    Ok(TvSeason { number, episodes })
}

fn year_of(text: Option<&str>) -> Option<i32> {
    let text = text?;
    let (year, rest) = text.split_at_checked(4)?;
    if !rest.is_empty() && !rest.starts_with('-') {
        return None;
    }
    let year = year.parse().ok()?;
    (1000..=9999).contains(&year).then_some(year)
}

/// Midnight UTC of a `YYYY-MM-DD` date, or none when `text` is not one.
fn air_date_secs(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = std::str::from_utf8(&bytes[0..4]).ok()?.parse().ok()?;
    let month: u32 = std::str::from_utf8(&bytes[5..7]).ok()?.parse().ok()?;
    let day: u32 = std::str::from_utf8(&bytes[8..10]).ok()?.parse().ok()?;
    if day == 0 || day > days_in_month(year, month) {
        return None;
    }
    days_from_civil(year, month, day).checked_mul(86_400)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap(year: i32) -> bool {
    let year = i64::from(year);
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Days since the Unix epoch for a civil date. Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let month = i64::from(month);
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * shifted + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn safe_status_message(body: &[u8], key: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let text = value.get("status_message")?.as_str()?.trim();
    if text.is_empty()
        || text.chars().count() > 200
        || text.chars().any(char::is_control)
        || (!key.is_empty() && text.contains(key))
    {
        return None;
    }
    Some(text.to_owned())
}

#[derive(Deserialize)]
struct SearchPage {
    results: Vec<SearchRow>,
}

#[derive(Deserialize)]
struct SearchRow {
    id: i64,
    name: Option<String>,
    #[serde(default)]
    first_air_date: Option<String>,
}

#[derive(Deserialize)]
struct ShowRow {
    id: i64,
    name: Option<String>,
    #[serde(default)]
    seasons: Vec<SeasonStub>,
}

#[derive(Deserialize)]
struct SeasonStub {
    season_number: i64,
    #[serde(default)]
    episode_count: u64,
}

#[derive(Deserialize)]
struct SeasonRow {
    season_number: i64,
    #[serde(default)]
    episodes: Vec<EpisodeRow>,
}

#[derive(Deserialize)]
struct EpisodeRow {
    episode_number: i64,
    name: Option<String>,
    #[serde(default)]
    air_date: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::outbound::{BodyCap, Error as OutboundError, Refusal};
    use crate::store::testing::TempDir;
    use crate::store::{DataDirLock, Store};

    const KEY: &str = "tmdb-secret-key-value";
    const WRONG: &str = "wrong-tmdb-key-value";
    const PILOT: i64 = 1_302_998_400;

    const SEARCH: &[u8] = include_bytes!("../../../../fixtures/media/tmdb-tv-search.json");
    const DETAILS: &[u8] = include_bytes!("../../../../fixtures/media/tmdb-tv-details.json");
    const SEASON_0: &[u8] = include_bytes!("../../../../fixtures/media/tmdb-tv-season-0.json");
    const SEASON_1: &[u8] = include_bytes!("../../../../fixtures/media/tmdb-tv-season-1.json");

    fn hides(error: &Error) {
        let shown = format!("{error} {error:?} {}", error.sentence());
        assert!(!shown.contains(KEY), "{shown}");
        assert!(!shown.contains(WRONG), "{shown}");
        assert_eq!(error.sentence(), error.to_string());
    }

    #[test]
    fn the_fixtures_parse_into_the_series_they_describe() {
        let hits = parse_search(SEARCH).unwrap();
        assert_eq!(
            hits,
            vec![
                TvHit {
                    tmdb_id: 424242,
                    name: "The Fixture".to_owned(),
                    year: Some(2011),
                },
                TvHit {
                    tmdb_id: 424243,
                    name: "Fixture Nights".to_owned(),
                    year: None,
                },
            ]
        );
        let (name, numbers) = plan_show(424242, DETAILS).unwrap();
        assert_eq!(name, "The Fixture");
        assert_eq!(numbers, vec![0, 1]);
        let specials = parse_season(0, SEASON_0).unwrap();
        let season = parse_season(1, SEASON_1).unwrap();
        assert_eq!(specials.episodes[0].title, "Before");
        assert_eq!(specials.episodes[0].air_date_secs, Some(1_293_840_000));
        assert_eq!(season.episodes[0].title, "Pilot");
        assert_eq!(season.episodes[0].air_date_secs, Some(PILOT));
        assert_eq!(season.episodes[1].title, "TBA");
        assert_eq!(season.episodes[1].air_date_secs, None);
        assert_eq!(season.episodes[2].title, "Later");
        assert_eq!(season.episodes[2].air_date_secs, Some(4_070_908_800));
    }

    #[test]
    fn dates_titles_and_a_bad_answer_stay_inside_the_rules() {
        assert_eq!(air_date_secs("1970-01-01"), Some(0));
        assert_eq!(air_date_secs("2000-02-29"), Some(951_782_400));
        assert_eq!(air_date_secs("2011-02-29"), None);
        assert_eq!(air_date_secs("not-a-date"), None);
        assert_eq!(air_date_secs(""), None);
        assert_eq!(sort_title("The Fixture"), "fixture");
        assert_eq!(sort_title("An Episode"), "episode");
        assert_eq!(sort_title("A Show"), "show");
        assert_eq!(folder_name("The Fixture").unwrap(), "The Fixture");
        assert!(folder_name("..").is_err());
        assert!(folder_name("/").is_err());

        let mut hits = Vec::new();
        for id in 1..=25 {
            hits.push(format!(
                r#"{{"id":{id},"name":"Show {id}","first_air_date":"2011-01-01"}}"#
            ));
        }
        let body = format!(r#"{{"results":[{}]}}"#, hits.join(","));
        assert_eq!(parse_search(body.as_bytes()).unwrap().len(), 20);

        let bad = format!(r#"{{"results":"nope {KEY}"}}"#);
        hides(&parse_search(bad.as_bytes()).unwrap_err());
        let duplicated = br#"{"id":424242,"name":"The Fixture","seasons":[
            {"season_number":1,"episode_count":1},
            {"season_number":1,"episode_count":1}
        ]}"#;
        hides(&plan_show(424242, duplicated).unwrap_err());
        let undated = br#"{"season_number":1,"episodes":[
            {"episode_number":1,"name":"Pilot","air_date":"not-a-date"}
        ]}"#;
        let season = parse_season(1, undated).unwrap();
        assert_eq!(season.episodes[0].air_date_secs, None);
    }

    struct Stub {
        origin: String,
        season1: Arc<Mutex<Vec<u8>>>,
        seen: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Stub {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let season1 = Arc::new(Mutex::new(SEASON_1.to_vec()));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let state = State {
                season1: Arc::clone(&season1),
                seen: Arc::clone(&seen),
            };
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let state = state.clone();
                    tokio::spawn(async move {
                        let Some((path, query)) = read_request(&mut stream).await else {
                            return;
                        };
                        let (status, body) = state.answer(&path, &query);
                        let _ = write_response(&mut stream, status, &body).await;
                    });
                }
            });
            Self {
                origin: format!("http://127.0.0.1:{port}/"),
                season1,
                seen,
                task,
            }
        }

        fn client(&self) -> Client {
            self.client_with(KEY)
        }

        fn client_with(&self, key: &str) -> Client {
            let http = Outbound::new(Purpose::App, Redactor::new()).unwrap();
            Client::pointing_at(http, key, &self.origin).unwrap()
        }

        fn seen(&self) -> Vec<String> {
            self.seen.lock().unwrap().clone()
        }

        fn set_season1(&self, body: &str) {
            *self.season1.lock().unwrap() = body.as_bytes().to_vec();
        }
    }

    impl Drop for Stub {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    #[derive(Clone)]
    struct State {
        season1: Arc<Mutex<Vec<u8>>>,
        seen: Arc<Mutex<Vec<String>>>,
    }

    impl State {
        fn answer(&self, path: &str, query: &str) -> (u16, Vec<u8>) {
            self.seen.lock().unwrap().push(format!("{path}?{query}"));
            let pairs = form(query);
            let sent = pairs
                .iter()
                .find(|(name, _)| name == "api_key")
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            if sent != KEY {
                let body = format!(
                    r#"{{"status_code":7,"status_message":"Invalid API key: {sent}. {KEY}"}}"#
                );
                return (401, body.into_bytes());
            }
            match path {
                "/3/search/tv" => (200, search_body(&pairs)),
                "/3/tv/424242" => (200, DETAILS.to_vec()),
                "/3/tv/424242/season/0" => (200, SEASON_0.to_vec()),
                "/3/tv/424242/season/1" => (200, self.season1.lock().unwrap().clone()),
                "/3/tv/7" => (
                    500,
                    format!(r#"{{"status_message":"nope {KEY}"}}"#).into_bytes(),
                ),
                "/3/tv/8" => (500, br#"{"status_message":"database offline"}"#.to_vec()),
                "/3/tv/9" => (200, format!("not-json {KEY}").into_bytes()),
                "/3/tv/10" => (404, Vec::new()),
                "/3/tv/11" => (429, Vec::new()),
                _ => (404, Vec::new()),
            }
        }
    }

    fn search_body(pairs: &[(String, String)]) -> Vec<u8> {
        let query = pairs
            .iter()
            .find(|(name, _)| name == "query")
            .map(|(_, value)| value.as_str())
            .unwrap_or("");
        match query {
            "Only" => {
                br#"{"page":1,"results":[{"id":424242,"name":"The Fixture","first_air_date":"2011-04-17","overview":"extra"}]}"#.to_vec()
            }
            "Fixture" | "The Fixture" => SEARCH.to_vec(),
            _ => br#"{"page":1,"results":[]}"#.to_vec(),
        }
    }

    fn form(query: &str) -> Vec<(String, String)> {
        let Ok(url) = Url::parse(&format!("http://127.0.0.1/?{query}")) else {
            return Vec::new();
        };
        url.query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect()
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String)> {
        let mut buf = Vec::new();
        let mut tmp = [0; 1024];
        loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|window| window == b"\r\n\r\n") || buf.len() > 16 * 1024 {
                break;
            }
        }
        let text = String::from_utf8(buf).ok()?;
        let target = text.lines().next()?.split_whitespace().nth(1)?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Some((path.to_owned(), query.to_owned()))
    }

    async fn write_response(
        stream: &mut tokio::net::TcpStream,
        status: u16,
        body: &[u8],
    ) -> std::io::Result<()> {
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            404 => "Not Found",
            429 => "Too Many Requests",
            _ => "Error",
        };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body).await
    }

    async fn library() -> (TempDir, Store, i64, i64) {
        let dir = TempDir::new("tmdb");
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        let root = store.add_root_folder(Path::new("/media/tv")).await.unwrap();
        let profile = store.add_default_quality_profile().await.unwrap();
        (dir, store, root.id, profile.id)
    }

    fn place(root: i64, profile: i64, monitor: MonitorKind) -> LibraryPlace {
        LibraryPlace {
            root_folder_id: root,
            profile_id: profile,
            monitor,
            added_secs: PILOT,
            now_secs: PILOT,
        }
    }

    fn titled<'a>(detail: &'a SeriesDetail, title: &str) -> &'a crate::domain::media::Episode {
        detail
            .episodes
            .iter()
            .find(|episode| episode.title == title)
            .unwrap_or_else(|| panic!("missing {title}"))
    }

    fn asked_for_language_and_key(seen: &[String]) {
        assert!(!seen.is_empty());
        for line in seen {
            assert!(line.contains("language=en-US"), "{line}");
            assert!(line.contains(&format!("api_key={KEY}")), "{line}");
            assert!(
                !line.split('?').next().unwrap_or("").contains(KEY),
                "{line}"
            );
            assert!(!line.contains("/season/2"), "{line}");
        }
    }

    #[tokio::test]
    async fn one_hit_is_stored_and_a_future_monitor_keeps_only_what_has_not_aired() {
        let stub = Stub::start().await;
        let (_dir, store, root, profile) = library().await;
        let added = lookup_and_add(
            &stub.client(),
            &store,
            "Only",
            &place(root, profile, MonitorKind::Future),
        )
        .await
        .unwrap();
        let Lookup::Added(detail) = added else {
            panic!("expected one series");
        };
        assert_eq!(detail.series.tmdb_id, 424242);
        assert_eq!(detail.series.title, "The Fixture");
        assert_eq!(detail.series.sort_title, "fixture");
        assert_eq!(detail.series.path_relative, "The Fixture");
        assert_eq!(detail.series.monitor, MonitorKind::Future);
        assert_eq!(
            detail
                .seasons
                .iter()
                .map(|season| (season.number, season.monitored))
                .collect::<Vec<_>>(),
            vec![(0, false), (1, true)]
        );
        assert!(!titled(&detail, "Before").monitored);
        assert!(!titled(&detail, "Pilot").monitored);
        assert!(!titled(&detail, "TBA").monitored);
        assert!(titled(&detail, "Later").monitored);
        assert_eq!(titled(&detail, "Pilot").air_date_secs, Some(PILOT));
        asked_for_language_and_key(&stub.seen());
        assert!(!format!("{:?}", stub.client()).contains(KEY));
    }

    #[tokio::test]
    async fn an_all_monitor_stores_every_episode_and_a_second_id_refreshes_it() {
        let stub = Stub::start().await;
        let (_dir, store, root, profile) = library().await;
        let place = place(root, profile, MonitorKind::All);
        let detail = add_by_id(&stub.client(), &store, 424242, &place)
            .await
            .unwrap();
        assert!(detail.episodes.iter().all(|episode| episode.monitored));
        assert!(detail.seasons.iter().all(|season| season.monitored));
        store
            .set_episode_monitor(titled(&detail, "Pilot").id, false)
            .await
            .unwrap();
        stub.set_season1(
            r#"{"id":9001,"season_number":1,"episodes":[
                {"episode_number":1,"name":"Pilot","air_date":"2099-01-01"},
                {"episode_number":2,"name":null,"air_date":null},
                {"episode_number":3,"name":"Later","air_date":"2099-01-01"},
                {"episode_number":4,"name":"Extra","air_date":"2011-04-17"}
            ]}"#,
        );
        let refreshed = add_by_id(&stub.client(), &store, 424242, &place)
            .await
            .unwrap();
        assert_eq!(refreshed.series.id, detail.series.id);
        assert_eq!(refreshed.series.title, "The Fixture");
        assert_eq!(refreshed.series.path_relative, "The Fixture");
        let pilot = titled(&refreshed, "Pilot");
        assert!(!pilot.monitored);
        assert_eq!(pilot.air_date_secs, Some(4_070_908_800));
        assert!(titled(&refreshed, "Extra").monitored);
        assert_eq!(titled(&refreshed, "Extra").air_date_secs, Some(PILOT));
        assert_eq!(refreshed.episodes.len(), 5);
        let again = add_by_id(&stub.client(), &store, 424242, &place)
            .await
            .unwrap();
        assert_eq!(again.episodes.len(), 5);
        assert!(!titled(&again, "Pilot").monitored);
        assert_eq!(store.list_series().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn two_hits_ask_the_caller_to_choose_and_write_nothing() {
        let stub = Stub::start().await;
        let (_dir, store, root, profile) = library().await;
        let lookup = lookup_and_add(
            &stub.client(),
            &store,
            "The Fixture",
            &place(root, profile, MonitorKind::All),
        )
        .await
        .unwrap();
        let Lookup::Choose(hits) = lookup else {
            panic!("expected a choice");
        };
        assert_eq!(hits.len(), 2);
        assert!(store.list_series().await.unwrap().is_empty());
        let error = lookup_and_add(
            &stub.client(),
            &store,
            "Nope",
            &place(root, profile, MonitorKind::All),
        )
        .await
        .unwrap_err();
        assert_eq!(error.sentence(), "No series matches that name.");
        hides(&error);
    }

    #[tokio::test]
    async fn a_blank_or_long_name_is_refused_before_a_call() {
        let stub = Stub::start().await;
        let (_dir, store, root, profile) = library().await;
        let where_ = place(root, profile, MonitorKind::None);
        let blank = lookup_and_add(&stub.client(), &store, "  ", &where_)
            .await
            .unwrap_err();
        assert_eq!(blank.sentence(), "A series name is required.");
        let long = lookup_and_add(&stub.client(), &store, &"n".repeat(201), &where_)
            .await
            .unwrap_err();
        assert_eq!(long.sentence(), "A series name is at most 200 characters.");
        assert!(stub.seen().is_empty());
    }

    #[tokio::test]
    async fn an_error_answer_is_a_sentence_and_the_key_is_not_in_it() {
        let stub = Stub::start().await;
        let client = stub.client();
        let echoed = client.show(7).await.unwrap_err();
        hides(&echoed);
        assert_eq!(
            echoed.sentence(),
            "The Movie Database answered with an error (HTTP 500)."
        );
        let offline = client.show(8).await.unwrap_err();
        hides(&offline);
        assert_eq!(
            offline.sentence(),
            "The Movie Database answered with an error: database offline."
        );
        let broken = client.show(9).await.unwrap_err();
        hides(&broken);
        assert_eq!(
            broken.sentence(),
            "The Movie Database sent an answer that cannot be read."
        );
        let missing = client.show(10).await.unwrap_err();
        hides(&missing);
        assert_eq!(missing.sentence(), NO_SERIES);
        let limited = client.show(11).await.unwrap_err();
        hides(&limited);
        assert_eq!(
            limited.sentence(),
            "The Movie Database says its request limit is reached."
        );
        let wrong = stub.client_with(WRONG).show(424242).await.unwrap_err();
        hides(&wrong);
        assert_eq!(wrong.sentence(), "The API key was refused.");
        assert!(
            stub.seen()
                .iter()
                .any(|line| line.contains(&format!("api_key={WRONG}")))
        );
    }

    #[tokio::test]
    async fn a_metadata_client_does_not_reach_the_stub_or_carry_the_key_in_the_refusal() {
        let stub = Stub::start().await;
        let http = Outbound::new(Purpose::Media, Redactor::new()).unwrap();
        for url in [
            format!("{}3/tv/424242?api_key={KEY}", stub.origin),
            format!(
                "http://localhost:{}/3/tv/1?api_key={KEY}",
                stub.origin
                    .trim_start_matches("http://127.0.0.1:")
                    .trim_end_matches('/')
            ),
            format!("https://example.com/3/tv/1?api_key={KEY}"),
            format!("http://api.themoviedb.org/3/tv/1?api_key={KEY}"),
        ] {
            let error = http.get(&url, BodyCap::Metadata).await.unwrap_err();
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains(KEY), "{url}: {shown}");
            match &url {
                text if text.starts_with("http://api.themoviedb.org") => {
                    assert!(
                        matches!(error, OutboundError::Refused(Refusal::NotHttps)),
                        "{url}: {error}"
                    );
                }
                _ => {
                    assert!(
                        matches!(error, OutboundError::Refused(Refusal::OnlyHost { .. })),
                        "{url}: {error}"
                    );
                }
            }
        }
        assert!(stub.seen().is_empty());
    }

    #[tokio::test]
    async fn key_from_reads_the_media_key_and_names_it_when_it_is_missing() {
        let dir = TempDir::new("tmdb-key");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[media]\ntmdb_api_key = \"tmdb-secret-key-value\"\n").unwrap();
        let env = fusenet_config::Env::fixed(Some("/h".into()), None, None);
        let file = ConfigFile::open(&path, env.clone()).unwrap();
        assert_eq!(key_from(&file).unwrap().expose(), KEY);
        std::fs::write(&path, "").unwrap();
        let file = ConfigFile::open(&path, env).unwrap();
        let error = key_from(&file).unwrap_err();
        assert_eq!(error.sentence(), "No TMDB API key is set.");
        hides(&error);
    }

    #[tokio::test]
    #[ignore = "live: FUSENET_TMDB_API_KEY=<key> cargo test -p fusenet-server --lib media::tmdb::tests::a_real_tmdb_search_finds_a_known_series -- --ignored --nocapture"]
    async fn a_real_tmdb_search_finds_a_known_series() {
        let key = std::env::var("FUSENET_TMDB_API_KEY").expect("set FUSENET_TMDB_API_KEY");
        let client = Client::open(Redactor::new(), &key).unwrap();
        let hits = client.search("Game of Thrones").await.unwrap();
        let hit = hits
            .iter()
            .find(|hit| hit.tmdb_id == 1399)
            .expect("TMDB id 1399");
        assert_eq!(hit.year, Some(2011));
        let show = client.show(1399).await.unwrap();
        assert!(show.seasons.iter().any(|season| {
            season.number == 1
                && season
                    .episodes
                    .iter()
                    .any(|episode| episode.episode_number == 1)
        }));
        let shown = format!("{client:?} {hits:?} {show:?}");
        assert!(!shown.contains(&key));
    }
}
