//! A client for The Movie Database, and the step that stores what it returns.
//!
//! The lookup is not wired yet: search and show refuse, and the parsers return nothing the
//! fixtures describe. The tests name the sentences and the rows a later change has to produce.

use std::fmt;

use fusenet_config::{ConfigFile, Secret};
use reqwest::Url;

use crate::domain::media::{MonitorKind, SeriesDetail};
use crate::outbound::{Outbound, Purpose, Timeouts};
use crate::plain::Phrase;
use crate::redact::Redactor;
use crate::store::Store;

/// What a missing series is called. The client does not say it yet.
#[allow(dead_code)]
const NO_SERIES: &str = "The Movie Database has no series with that id.";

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
    origin: String,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A client for `https://api.themoviedb.org` that logs through `redactor`.
    pub fn open(redactor: Redactor, key: &str) -> Result<Self, Error> {
        let _ = (redactor, Timeouts::default());
        Self::assemble(key, "https://api.themoviedb.org/")
    }

    /// A client aimed at `origin`, for a test whose listener [`Purpose::Media`] refuses.
    #[cfg(test)]
    fn pointing_at(http: Outbound, key: &str, origin: &str) -> Result<Self, Error> {
        let _ = http;
        Self::assemble(key, origin)
    }

    fn assemble(key: &str, origin: &str) -> Result<Self, Error> {
        if key.is_empty() || key.chars().any(char::is_control) {
            return Err(Error::plain("No TMDB API key is set."));
        }
        Ok(Self {
            origin: origin.to_owned(),
        })
    }

    /// Series whose name matches `name`. A blank name, or one over 200 characters, is refused
    /// before a call. The lookup itself is not implemented.
    pub async fn search(&self, name: &str) -> Result<Vec<TvHit>, Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::plain("A series name is required."));
        }
        if name.chars().count() > 200 {
            return Err(Error::plain("A series name is at most 200 characters."));
        }
        let _ = self;
        Err(Error::plain("not implemented"))
    }

    /// The series `tmdb_id`. Not implemented.
    pub async fn show(&self, tmdb_id: u32) -> Result<TvShow, Error> {
        let _ = (self, tmdb_id);
        Err(Error::plain("not implemented"))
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
pub async fn lookup_and_add(
    client: &Client,
    store: &Store,
    name: &str,
    place: &LibraryPlace,
) -> Result<Lookup, Error> {
    let _ = (store, place);
    let _hits = client.search(name).await?;
    Err(Error::plain("not implemented"))
}

/// Fetches `tmdb_id` and stores it.
pub async fn add_by_id(
    client: &Client,
    store: &Store,
    tmdb_id: u32,
    place: &LibraryPlace,
) -> Result<SeriesDetail, Error> {
    let _ = (store, place);
    let _show = client.show(tmdb_id).await?;
    Err(Error::plain("not implemented"))
}

fn parse_search(_body: &[u8]) -> Result<Vec<TvHit>, Error> {
    Err(Error::plain("not implemented"))
}

fn plan_show(_id: u32, _body: &[u8]) -> Result<(String, Vec<u32>), Error> {
    Err(Error::plain("not implemented"))
}

fn parse_season(number: u32, _body: &[u8]) -> Result<TvSeason, Error> {
    Ok(TvSeason {
        number,
        episodes: Vec::new(),
    })
}

fn sort_title(title: &str) -> String {
    title.to_owned()
}

fn folder_name(title: &str) -> Result<String, Error> {
    Ok(title.to_owned())
}

fn air_date_secs(_text: &str) -> Option<i64> {
    None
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
