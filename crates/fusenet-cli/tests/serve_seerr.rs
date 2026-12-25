//! The part of Sonarr's and Radarr's API that Seerr speaks, through the real binary, with a fake TVmaze,
//! TMDB, indexer and news server behind it. [`Seerr`] makes the calls of Seerr 3.5.2 in its order and
//! judges the answers as it does (`server/api/servarr`, `lib/scanners`, `lib/availabilitySync.ts`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fusenet_testserver::{
    FakeMovie, FakeShow, Faults, HttpFaults, IndexerConfig, IndexerServer, Release, ReleaseKind,
    TmdbConfig, TmdbServer, TvmazeConfig, TvmazeServer,
};
use serde_json::{Value, json};
use support::Scratch;
use support::serve::{Req, Resp};
use support::stack::{Make, Stack};

const DAY: i64 = 86_400;
const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";
const TMDB_KEY: &str = "00112233445566778899aabbccddeeff";
/// Only a hang trips it.
const PATIENCE: Duration = Duration::from_secs(120);

/// TheTVDB's ids of the shows.
const HARBOR: u32 = 81_000;
const DESK: u32 = 81_001;
const KUMO: u32 = 81_002;
/// The profile "1080p".
const PROFILE: i64 = 4;

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_secs()).unwrap()
}

/// The day `days` from now, as TMDB writes it.
fn day(days: i64) -> String {
    rusqlite::Connection::open_in_memory()
        .unwrap()
        .query_row("SELECT date('now', ?1 || ' days')", [days], |row| {
            row.get(0)
        })
        .unwrap()
}

/// What TVmaze knows: a show of three seasons that ended and one that airs, a talk show whose
/// seasons are years, an anime, and a show TVmaze has no TheTVDB id of.
fn shows() -> Vec<FakeShow> {
    let ago = |days: i64| Some(now() - days * DAY);
    vec![
        FakeShow::new(900, "Harbor Lights", Some("2019-01-01"))
            .tvdb(HARBOR)
            .network("NBC")
            .episode(1, 1, "Dawn", ago(900))
            .episode(1, 2, "Noon", ago(893))
            .episode(2, 1, "Dusk", ago(500))
            .special(2, "The Making Of", ago(499))
            .episode(3, 1, "Night", ago(300))
            .episode(4, 1, "Fog", ago(3))
            .episode(4, 2, "Storm", ago(-4)),
        FakeShow::new(901, "Night Desk", Some("2023-01-01"))
            .tvdb(DESK)
            .kind("Talk Show")
            .episode(2023, 1, "One", ago(700))
            .episode(2024, 1, "Two", ago(400)),
        FakeShow::new(902, "Kumo", Some("2020-01-01"))
            .tvdb(KUMO)
            .episode(1, 1, "Ame", ago(800))
            .episode(1, 2, "Kaze", ago(793)),
        FakeShow::new(903, "Harbor Unnumbered", Some("2018-01-01")).episode(1, 1, "One", ago(800)),
    ]
}

fn movies() -> Vec<FakeMovie> {
    let film = |id, title: &str, cinemas, home| {
        FakeMovie::new(id, title, Some(&day(cinemas)))
            .release("US", ReleaseKind::Theatrical, day(cinemas))
            .release("US", ReleaseKind::Digital, day(home))
    };
    vec![
        film(603, "Quiet Harbor", -200, -100).imdb("tt9000001"),
        film(604, "Low Tide", -3, 30),
    ]
}

struct World {
    stack: Stack,
    tvmaze: TvmazeServer,
    tmdb: TmdbServer,
    indexer: IndexerServer,
    library: Scratch,
}

/// The files of the news server, by their number in it.
const FILES: [(&str, usize); 5] = [
    ("Harbor.Lights.S01E01.1080p.WEB.h264-FUSE.mkv", 300_000),
    ("Harbor.Lights.S01E02.1080p.WEB.h264-FUSE.mkv", 300_000),
    ("Harbor.Lights.S02E01.1080p.WEB.h264-FUSE.mkv", 300_000),
    ("Harbor.Lights.S03E01.1080p.WEB.h264-FUSE.mkv", 300_000),
    ("Quiet.Harbor.1080p.WEB-DL.H264-FUSE.mkv", 300_000),
];

impl World {
    async fn start(name: &str) -> Self {
        Self::with(name, true, &[]).await
    }

    async fn with(name: &str, tmdb_key: bool, args: &[&str]) -> Self {
        let tvmaze = TvmazeServer::start(TvmazeConfig::new(shows()))
            .await
            .unwrap();
        let tmdb = TmdbServer::start(TmdbConfig::new(TMDB_KEY, movies()))
            .await
            .unwrap();
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        let library = Scratch::new(&format!("{name}-library"));
        for folder in ["tv", "films"] {
            std::fs::create_dir_all(library.root.join(folder)).unwrap();
        }
        let key = if tmdb_key {
            format!("api_key = \"{TMDB_KEY}\"\n")
        } else {
            String::new()
        };
        let stack = Stack::start(
            name,
            Make {
                files: FILES.to_vec(),
                part_size: 100_000,
                args: args.iter().map(|&arg| arg.to_owned()).collect(),
                downloads: format!(
                    "\n[series]\nmetadata_url = \"{}\"\n\n[movies]\nmetadata_url = \"{}\"\n{key}\n\
                     [[category]]\nname = \"series\"\ndir = \"{root}/tv\"\n\n\
                     [[category]]\nname = \"films\"\ndir = \"{root}/films\"\n\n\
                     [[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\n\
                     api_key = \"{INDEXER_KEY}\"\nallow_private = true\n",
                    tvmaze.url(),
                    tmdb.url(),
                    indexer.url(),
                    root = library.root.display(),
                ),
                ..Make::default()
            },
        )
        .await;
        Self {
            stack,
            tvmaze,
            tmdb,
            indexer,
            library,
        }
    }

    fn folder(&self, name: &str) -> String {
        self.library.root.join(name).display().to_string()
    }

    /// The NZB of these files of the news server.
    fn nzb_of(&self, files: &[usize]) -> Vec<u8> {
        let nzb = &self.stack.nzb;
        let (start, end) = (nzb.find(" <file ").unwrap(), nzb.rfind("</nzb>").unwrap());
        let blocks: Vec<&str> = nzb[start..end].split_inclusive(" </file>\n").collect();
        let blocks: String = files.iter().map(|&file| blocks[file]).collect();
        format!("{}{blocks}{}", &nzb[..start], &nzb[end..]).into_bytes()
    }

    /// The indexer lists season 1 of Harbor Lights as a pack, the first episodes of seasons 2 and 3,
    /// and Quiet Harbor.
    fn list_releases(&self) {
        let posted = now() - DAY;
        let title = "Harbor.Lights.S01.1080p.WEB.h264-FUSE";
        let mut pack = Release::new(title, "pack1", posted, 600_000, self.nzb_of(&[0, 1]));
        pack.item.ids.tvdb = Some(HARBOR);
        pack.item.attrs = vec![("season".to_owned(), "S01".to_owned())];
        let title = format!("Quiet.Harbor.{}.1080p.WEB-DL.H264-FUSE", &day(-200)[..4]);
        let mut film = Release::new(&title, "film", posted, 300_000, self.nzb_of(&[4]));
        film.item.categories = vec![2000];
        film.item.ids.tmdb = Some(603);
        let episode = |season, file| {
            let nzb = self.nzb_of(&[file]);
            Release::episode("Harbor.Lights", HARBOR, season, 1, posted, nzb)
        };
        self.indexer
            .set_releases(vec![pack, episode(2, 2), episode(3, 3), film]);
    }

    /// The news server answers no article until [`let_go`](Self::let_go).
    fn hold(&self) {
        let ids = (0..self.stack.source.file_count()).flat_map(|file| {
            let parts = 1..=self.stack.source.part_count(file).unwrap();
            parts.map(move |part| (file, part))
        });
        self.stack.news.set_faults(Faults {
            hold: ids
                .map(|(file, part)| self.stack.source.message_id(file, part))
                .collect(),
            ..Faults::default()
        });
    }

    fn let_go(&self) {
        self.stack.news.set_faults(Faults::default());
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.stack.serve.data_dir().join("fusenet.db")).unwrap()
    }

    /// One number of the SQL `query`.
    fn count(&self, query: &str) -> i64 {
        self.db().query_row(query, [], |row| row.get(0)).unwrap()
    }

    fn sonarr(&self) -> Seerr<'_> {
        Seerr {
            world: self,
            base: "/sonarr/api/v3",
        }
    }

    fn radarr(&self) -> Seerr<'_> {
        Seerr {
            world: self,
            base: "/radarr/api/v3",
        }
    }
}

/// A request of Seerr as it stores it.
#[derive(Clone)]
struct Ask {
    profile: i64,
    folder: String,
    series_type: &'static str,
    new_items: &'static str,
    search: bool,
}

/// Seerr, as the client of one of its servers.
#[derive(Clone, Copy)]
struct Seerr<'a> {
    world: &'a World,
    base: &'static str,
}

fn value(answer: &Resp) -> Value {
    serde_json::from_str(&answer.text())
        .unwrap_or_else(|error| panic!("{error}: {} {}", answer.status, answer.text()))
}

impl Seerr<'_> {
    /// A call as axios makes it: the key in the query, JSON, and the name of the container as host.
    async fn call(&self, method: &'static str, path: &str, body: Option<&Value>) -> Resp {
        let and = if path.contains('?') { '&' } else { '?' };
        let key = self.world.stack.key();
        let mut request = Req::get(&format!("{}{path}{and}apikey={key}", self.base))
            .method(method)
            .host("fusenet:7272")
            .header("Accept", "application/json");
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string().into_bytes());
        }
        self.world.stack.serve.send(&request).await
    }

    /// What axios takes for an answer: a 2xx.
    async fn ok(&self, method: &'static str, path: &str, body: Option<&Value>) -> Value {
        let answer = self.call(method, path, body).await;
        assert!(
            (200..300).contains(&answer.status),
            "{method} {path}: {} {}",
            answer.status,
            answer.text()
        );
        value(&answer)
    }

    async fn get(&self, path: &str) -> Value {
        self.ok("GET", path, None).await
    }

    fn ask(&self) -> Ask {
        let shows = self.base.starts_with("/sonarr");
        Ask {
            profile: PROFILE,
            folder: self.world.folder(if shows { "tv" } else { "films" }),
            series_type: "standard",
            new_items: "all",
            search: true,
        }
    }

    /// `SonarrAPI.addSeries`.
    async fn add_series(&self, tvdb: u32, seasons: &[i64], ask: &Ask) -> Result<Value, Resp> {
        let found = self
            .call("GET", &format!("/series/lookup?term=tvdb:{tvdb}"), None)
            .await;
        if found.status != 200 {
            return Err(found);
        }
        let mut series = value(&found)[0].clone();
        if series
            .get("id")
            .and_then(Value::as_i64)
            .is_some_and(|id| id != 0)
        {
            return self.put_series(series, seasons, ask).await;
        }
        let list: Vec<Value> = series["seasons"]
            .as_array_mut()
            .unwrap()
            .iter()
            .map(|season| {
                let number = &season["seasonNumber"];
                json!({
                    "seasonNumber": number,
                    "monitored": seasons.contains(&number.as_i64().unwrap()),
                })
            })
            .collect();
        let body = json!({
            "tvdbId": tvdb,
            "title": "The title TMDB has",
            "qualityProfileId": ask.profile,
            "seasons": list,
            "tags": [],
            "seasonFolder": true,
            "monitored": true,
            "monitorNewItems": ask.new_items,
            "rootFolderPath": ask.folder,
            "seriesType": ask.series_type,
            "addOptions": {
                "ignoreEpisodesWithFiles": true,
                "searchForMissingEpisodes": ask.search,
            },
        });
        let created = self.call("POST", "/series", Some(&body)).await;
        if !(200..300).contains(&created.status) {
            return Err(created);
        }
        let created = value(&created);
        assert!(created["id"].as_i64().unwrap() > 0);
        Ok(created)
    }

    /// The half of it for a series that has an id: the whole object goes back, changed.
    async fn put_series(
        &self,
        mut series: Value,
        seasons: &[i64],
        ask: &Ask,
    ) -> Result<Value, Resp> {
        series["monitored"] = json!(true);
        for season in series["seasons"].as_array_mut().unwrap() {
            if seasons.contains(&season["seasonNumber"].as_i64().unwrap()) {
                season["monitored"] = json!(true);
            }
        }
        let updated = self.call("PUT", "/series", Some(&series)).await;
        if !(200..300).contains(&updated.status) {
            return Err(updated);
        }
        let updated = value(&updated);
        let id = updated["id"].as_i64().unwrap();
        let episodes = self.get(&format!("/episode?seriesId={id}")).await;
        let unmonitored: Vec<&Value> = episodes
            .as_array()
            .unwrap()
            .iter()
            .filter(|episode| {
                seasons.contains(&episode["seasonNumber"].as_i64().unwrap())
                    && !episode["monitored"].as_bool().unwrap()
            })
            .map(|episode| &episode["id"])
            .collect();
        if !unmonitored.is_empty() {
            let body = json!({ "episodeIds": unmonitored, "monitored": true });
            self.ok("PUT", "/episode/monitor", Some(&body)).await;
        }
        if ask.search {
            let body = json!({ "name": "MissingEpisodeSearch", "seriesId": id });
            self.ok("POST", "/command", Some(&body)).await;
        }
        Ok(updated)
    }

    /// `RadarrAPI.addMovie`.
    async fn add_movie(&self, tmdb: u32, ask: &Ask) -> Result<Value, Resp> {
        let found = self
            .call("GET", &format!("/movie/lookup?term=tmdb:{tmdb}"), None)
            .await;
        if found.status != 200 {
            return Err(found);
        }
        let mut movie = value(&found)[0].clone();
        if movie["hasFile"].as_bool().unwrap() {
            return Ok(movie);
        }
        let options = json!({
            "title": "The title TMDB has",
            "qualityProfileId": ask.profile,
            "profileId": ask.profile,
            "titleSlug": tmdb.to_string(),
            "minimumAvailability": "released",
            "tmdbId": tmdb,
            "year": 2020,
            "tags": [],
            "rootFolderPath": ask.folder,
            "monitored": true,
            "addOptions": { "searchForMovie": ask.search },
        });
        let (method, body) = match movie.get("id").and_then(Value::as_i64) {
            Some(id) if movie["monitored"].as_bool().unwrap() => {
                self.search_movie(&movie, id, ask).await;
                return Ok(movie);
            }
            Some(_) => {
                for (name, value) in options.as_object().unwrap() {
                    movie[name] = value.clone();
                }
                ("PUT", movie)
            }
            None => ("POST", options),
        };
        let answer = self.call(method, "/movie", Some(&body)).await;
        if !(200..300).contains(&answer.status) {
            return Err(answer);
        }
        let movie = value(&answer);
        let id = movie["id"].as_i64().unwrap();
        if method == "PUT" {
            assert!(movie["monitored"].as_bool().unwrap());
            self.search_movie(&movie, id, ask).await;
        }
        Ok(movie)
    }

    async fn search_movie(&self, movie: &Value, id: i64, ask: &Ask) {
        if ask.search && movie["isAvailable"].as_bool().unwrap() {
            let body = json!({ "name": "MoviesSearch", "movieIds": [id] });
            self.ok("POST", "/command", Some(&body)).await;
        }
    }

    /// `DownloadTracker`: the queue, once a minute.
    async fn queue(&self) -> Vec<Value> {
        let refresh = json!({ "name": "RefreshMonitoredDownloads" });
        self.ok("POST", "/command", Some(&refresh)).await;
        let queue = self.get("/queue?includeEpisode=true").await;
        queue["records"].as_array().unwrap().clone()
    }

    async fn queue_until(&self, is: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let started = Instant::now();
        loop {
            let queue = self.queue().await;
            if is(&queue) {
                return queue;
            }
            assert!(started.elapsed() < PATIENCE, "{queue:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// What the scanner makes of each season of the show, by its number.
    async fn scan(&self, tvdb: u32) -> BTreeMap<i64, &'static str> {
        let all = self.get("/series").await;
        let show = all
            .as_array()
            .unwrap()
            .iter()
            .find(|show| show["tvdbId"] == tvdb)
            .unwrap_or_else(|| panic!("{tvdb} is not in {all}"));
        seasons(show)
    }
}

/// `processSonarrSeries` and `processShow`, for a season that Seerr has nothing of.
fn seasons(show: &Value) -> BTreeMap<i64, &'static str> {
    let judge = |season: &Value| {
        let files = season["statistics"]["episodeFileCount"].as_i64().unwrap();
        let total = season["statistics"]["totalEpisodeCount"].as_i64().unwrap();
        if files > 0 && files == total {
            "available"
        } else if files > 0 {
            "partial"
        } else if season["monitored"].as_bool().unwrap() {
            "processing"
        } else {
            "unknown"
        }
    };
    let seasons = show["seasons"].as_array().unwrap().iter();
    seasons
        .map(|season| (season["seasonNumber"].as_i64().unwrap(), judge(season)))
        .collect()
}

fn refused(answer: Result<Value, Resp>) -> (u16, String) {
    match answer {
        Ok(done) => panic!("done: {done}"),
        Err(refusal) => (refusal.status, refusal.text()),
    }
}

#[tokio::test]
async fn the_test_of_a_connection_finds_what_seerr_asks_for() {
    let world = World::start("seerr-test").await;
    for (seerr, app, major, folder) in [
        (world.sonarr(), "Sonarr", "4", "tv"),
        (world.radarr(), "Radarr", "5", "films"),
    ] {
        let status = seerr.get("/system/status").await;
        assert_eq!(status["appName"], app);
        assert_eq!(status["instanceName"], "fusenet");
        assert_eq!(status["urlBase"], format!("/{}", app.to_lowercase()));
        let version = status["version"].as_str().unwrap();
        assert_eq!(version.split('.').next(), Some(major));
        let profiles = seerr.get("/qualityProfile").await;
        let profiles: Vec<(i64, &str)> = profiles
            .as_array()
            .unwrap()
            .iter()
            .map(|one| (one["id"].as_i64().unwrap(), one["name"].as_str().unwrap()))
            .collect();
        assert_eq!(profiles.len(), 21);
        assert_eq!(profiles[11], (12, "Efficient"));
        assert_eq!(profiles[13], (14, "Balanced"));
        assert_eq!(profiles[15], (16, "High quality"));
        assert_eq!(profiles[17], (18, "4K"));
        assert_eq!(profiles[19], (20, "Maximum"));
        assert_eq!(profiles[..2], [(1, "Any"), (2, "2160p")]);
        assert_eq!(profiles[3..5], [(4, "1080p"), (5, "1080p or lower")]);
        let folders = seerr.get("/rootfolder").await;
        let [root] = folders.as_array().unwrap().as_slice() else {
            panic!("{folders}");
        };
        assert_eq!(root["path"], world.folder(folder));
        assert_eq!(root["accessible"], true);
        assert!(root["id"].as_i64().unwrap() > 0);
        assert!(root["freeSpace"].as_u64().unwrap() <= root["totalSpace"].as_u64().unwrap());
        assert!(root["totalSpace"].as_u64().unwrap() > 0);

        // "Tag Requests" makes one for who asked, and wants its id.
        assert_eq!(seerr.get("/tag").await, json!([]));
        let label = json!({ "label": "1-ana" });
        let tag = seerr.ok("POST", "/tag", Some(&label)).await;
        assert!(tag["id"].as_i64().unwrap() > 0 && tag["label"] == "1-ana");
        let renamed = json!({ "id": 1, "label": "1-ben" });
        assert_eq!(seerr.ok("PUT", "/tag/1", Some(&renamed)).await, renamed);
        assert_eq!(seerr.get("/tag").await, json!([]));
        assert_eq!(seerr.queue().await, Vec::<Value>::new());
    }
}

#[tokio::test]
async fn the_api_is_reached_with_the_full_key_alone_and_never_answers_with_a_page() {
    let world = World::with("seerr-key", true, &["-v"]).await;
    let serve = &world.stack.serve;
    let full = world.stack.key();
    let paths = ["/sonarr/api/v3/system/status", "/radarr/api/v3/movie"];
    for path in paths {
        for key in ["", "?apikey=wrong-key-0123456789", "?apikey="] {
            assert_eq!(
                serve.get(&format!("{path}{key}")).await.status,
                401,
                "{key}"
            );
        }
        for name in ["nzb_key", "feed_key", "calendar_key"] {
            let key = serve.key(name);
            let asked = serve.get(&format!("{path}?apikey={key}")).await;
            assert_eq!(asked.status, 401, "{name}");
        }
        let header = Req::get(path).header("X-Api-Key", &full);
        assert_eq!(serve.send(&header).await.status, 200);
    }
    for path in [
        "/sonarr",
        "/sonarr/",
        "/sonarr/api/v3",
        "/sonarr/api/v3/movie",
        "/sonarr/api/v3/languageprofile",
        "/sonarr/api/v3/series/x",
        "/sonarr/login",
        "/radarr/api/v3/series",
        "/radarr/api/v3/episode",
        "/radarr/api/v1/system/status",
    ] {
        let page = Req::get(path)
            .header("X-Api-Key", &full)
            .header("Accept", "text/html,*/*");
        let answer = serve.send(&page).await;
        assert_eq!(answer.status, 404, "{path}");
        assert_eq!(value(&answer)["message"], "NotFound", "{path}");
        let stranger = Req::get(path).header("Accept", "text/html,*/*");
        let answer = serve.send(&stranger).await;
        assert_eq!((answer.status, answer.text().as_str()), (401, ""), "{path}");
    }
    let sonarr = world.sonarr();
    for (method, path, allow) in [
        ("DELETE", "/series", "GET, HEAD, POST, PUT"),
        ("POST", "/queue", "GET, HEAD"),
        ("GET", "/command", "POST"),
        ("GET", "/episode/monitor", "PUT"),
    ] {
        let answer = sonarr.call(method, path, None).await;
        assert_eq!(answer.status, 405, "{method} {path}");
        assert_eq!(answer.header("allow"), Some(allow));
        assert!(value(&answer)["message"].is_string());
    }
    let backup = json!({ "name": "Backup" });
    let answer = sonarr.call("POST", "/command", Some(&backup)).await;
    assert_eq!(answer.status, 400);
    let not_json = Req::post(&format!("/sonarr/api/v3/series?apikey={full}")).body(b"<x>".to_vec());
    assert_eq!(serve.send(&not_json).await.status, 400);

    let log = serve.log();
    assert!(log.contains("/sonarr/api/v3/system/status?apikey=***"));
    assert!(!log.contains(&full) && !log.contains("wrong-key-0123456789"));
}

#[tokio::test]
async fn a_link_of_seerr_leads_to_the_page_of_the_show_and_the_movie() {
    let world = World::start("seerr-link").await;
    let (sonarr, radarr) = (world.sonarr(), world.radarr());
    let show = sonarr.add_series(HARBOR, &[1], &sonarr.ask()).await;
    let movie = radarr.add_movie(603, &radarr.ask()).await;
    for (path, page, title) in [
        ("/sonarr/series", "/series", show.unwrap()),
        ("/radarr/movie", "/movies", movie.unwrap()),
    ] {
        let slug = title["titleSlug"].as_str().unwrap();
        let answer = world.stack.serve.get(&format!("{path}/{slug}")).await;
        assert_eq!(answer.status, 303);
        let to = format!("{page}/{}", title["id"]);
        assert_eq!(answer.header("location"), Some(to.as_str()));
    }
}

/// A sequence as Seerr makes it: two seasons are asked for, then a third, and each is fetched, seen
/// in the queue, filed, scanned and removed.
#[tokio::test]
async fn seasons_that_are_asked_for_are_fetched_and_reported_until_the_show_is_removed() {
    let world = World::start("seerr-show").await;
    world.hold();
    world.list_releases();
    let sonarr = world.sonarr();

    let asked = sonarr
        .add_series(HARBOR, &[1, 2], &sonarr.ask())
        .await
        .unwrap();
    assert_eq!(asked["tvdbId"], HARBOR);
    assert_eq!(asked["title"], "Harbor Lights");
    assert_eq!(asked["qualityProfileId"], PROFILE);
    assert_eq!(asked["seriesType"], "standard");
    assert_eq!(asked["monitorNewItems"], "all");
    let id = asked["id"].as_i64().unwrap();
    let processing = BTreeMap::from([
        (1, "processing"),
        (2, "processing"),
        (3, "unknown"),
        (4, "unknown"),
    ]);
    assert_eq!(seasons(&asked), processing);
    assert_eq!(sonarr.scan(HARBOR).await, processing);
    let lookups = world.tvmaze.requests();
    assert!(lookups.contains(&format!("/lookup/shows?thetvdb={HARBOR}")));
    assert!(
        !lookups.iter().any(|asked| asked.contains("/search")),
        "a show is found by its number: {lookups:?}"
    );

    // The pack is a row for each of its episodes, with one download.
    let queue = sonarr
        .queue_until(|queue| {
            queue.len() == 3 && queue.iter().any(|row| row["status"] == "downloading")
        })
        .await;
    let place = |row: &Value| {
        let episode = &row["episode"];
        let number = |name: &str| episode[name].as_i64().unwrap();
        (number("seasonNumber"), number("episodeNumber"))
    };
    let of = |season| queue.iter().filter(move |row| place(row).0 == season);
    let mut pack: Vec<_> = of(1).map(place).collect();
    pack.sort_unstable();
    assert_eq!(pack, [(1, 1), (1, 2)]);
    let downloads: Vec<&Value> = of(1).map(|row| &row["downloadId"]).collect();
    assert_eq!(downloads[0], downloads[1]);
    assert_ne!(downloads[0], &of(2).next().unwrap()["downloadId"]);
    for row in &queue {
        assert_eq!(row["seriesId"], id);
        assert_eq!(row["protocol"], "usenet");
        assert!(
            row["title"]
                .as_str()
                .unwrap()
                .starts_with("Harbor.Lights.S0")
        );
        let size = |name: &str| row[name].as_u64().unwrap();
        assert!(size("size") > 0 && size("sizeleft") <= size("size"));
        assert!(["downloading", "queued"].contains(&row["status"].as_str().unwrap()));
    }
    assert!(
        queue
            .iter()
            .map(|row| row["id"].as_i64())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == 3,
        "a row has a number of its own"
    );

    // Another person asks for a third season. The first two stay as they are.
    let third = sonarr
        .add_series(HARBOR, &[3], &sonarr.ask())
        .await
        .unwrap();
    assert_eq!(third["id"], id);
    assert_eq!(
        sonarr.scan(HARBOR).await,
        BTreeMap::from([
            (1, "processing"),
            (2, "processing"),
            (3, "processing"),
            (4, "unknown")
        ])
    );
    sonarr.queue_until(|queue| queue.len() == 4).await;

    world.let_go();
    sonarr.queue_until(<[Value]>::is_empty).await;
    let there = BTreeMap::from([
        (1, "available"),
        (2, "available"),
        (3, "available"),
        (4, "unknown"),
    ]);
    assert_eq!(
        sonarr.scan(HARBOR).await,
        there,
        "a special counts for no season"
    );
    let by_id = sonarr.get(&format!("/series/{id}")).await;
    assert_eq!(by_id["statistics"]["episodeFileCount"], 4);
    assert_eq!(by_id["statistics"]["seasonCount"], 4);
    assert!(by_id["statistics"]["sizeOnDisk"].as_u64().unwrap() >= 4 * 300_000);
    let episodes = sonarr.get(&format!("/episode?seriesId={id}")).await;
    let dawn = &episodes[0];
    assert_eq!(
        (&dawn["title"], &dawn["hasFile"]),
        (&json!("Dawn"), &json!(true))
    );
    assert_eq!(episodes.as_array().unwrap().len(), 6);
    assert_eq!(
        world.count("SELECT count(*) FROM job"),
        3,
        "each was fetched once"
    );

    // Asked for again, it is there: nothing changes and nothing is fetched.
    sonarr
        .add_series(HARBOR, &[1, 2, 3], &sonarr.ask())
        .await
        .unwrap();
    assert_eq!(sonarr.scan(HARBOR).await, there);

    // "Remove from Sonarr": the show goes and its files stay.
    let files = files_in(&PathBuf::from(world.folder("tv")));
    assert_eq!(files.len(), 4, "{files:?}");
    let path = format!("/series/{id}?deleteFiles=true&addImportExclusion=false");
    let removals = world.tvmaze.requests().len();
    let found = sonarr
        .get(&format!("/series/lookup?term=tvdb:{HARBOR}"))
        .await;
    assert_eq!(found[0]["id"], id);
    assert_eq!(
        world.tvmaze.requests().len(),
        removals,
        "a watched show is known"
    );
    sonarr.ok("DELETE", &path, None).await;
    assert_eq!(files_in(&PathBuf::from(world.folder("tv"))), files);
    assert!(world.stack.serve.log().contains("stay in the library"));
    assert_eq!(sonarr.call("DELETE", &path, None).await.status, 404);
    assert_eq!(
        sonarr
            .call("GET", &format!("/series/{id}"), None)
            .await
            .status,
        404
    );
    assert_eq!(sonarr.get("/series").await, json!([]));
    assert_eq!(
        sonarr.get(&format!("/series?tvdbId={HARBOR}")).await,
        json!([])
    );

    // Asked for once more, its files are found.
    let again = sonarr
        .add_series(HARBOR, &[1], &sonarr.ask())
        .await
        .unwrap();
    assert_ne!(again["id"], id, "a number is given once");
    assert_eq!(seasons(&again)[&1], "available");
}

fn files_in(folder: &std::path::Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().is_some_and(|name| name == ".fusenet") {
            continue;
        }
        if path.is_dir() {
            found.extend(files_in(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn a_movie_that_is_asked_for_is_fetched_and_reported_until_it_is_removed() {
    let world = World::start("seerr-movie").await;
    world.hold();
    world.list_releases();
    let radarr = world.radarr();
    let asked = radarr.add_movie(603, &radarr.ask()).await.unwrap();
    let id = asked["id"].as_i64().unwrap();
    assert_eq!(asked["tmdbId"], 603);
    assert_eq!(asked["qualityProfileId"], PROFILE);
    for (name, is) in [
        ("monitored", true),
        ("isAvailable", true),
        ("hasFile", false),
    ] {
        assert_eq!(asked[name], is, "{name}");
    }
    let queue = radarr
        .queue_until(|queue| queue.iter().any(|row| row["status"] == "downloading"))
        .await;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0]["movieId"], id);
    assert!(queue[0].get("episode").is_none());
    assert_eq!(world.sonarr().queue().await, Vec::<Value>::new());
    radarr.add_movie(603, &radarr.ask()).await.unwrap();

    world.let_go();
    radarr.queue_until(<[Value]>::is_empty).await;
    let there = radarr.get(&format!("/movie/{id}")).await;
    assert_eq!(there["hasFile"], true);
    assert_eq!(there["movieFile"]["movieId"], id);
    assert!(there["movieFile"]["size"].as_u64().unwrap() >= 300_000);
    assert!(PathBuf::from(there["movieFile"]["path"].as_str().unwrap()).is_file());
    assert_eq!(world.count("SELECT count(*) FROM job"), 1);
    let again = radarr.add_movie(603, &radarr.ask()).await.unwrap();
    assert_eq!(
        (&again["id"], &again["hasFile"]),
        (&json!(id), &json!(true))
    );

    // One in cinemas is taken and waits: Seerr has no search made for it.
    let waits = radarr.add_movie(604, &radarr.ask()).await.unwrap();
    assert_eq!(waits["isAvailable"], false);
    assert_eq!(waits["status"], "inCinemas");
    let all = radarr.get("/movie").await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    let one = radarr.get("/movie?tmdbId=604").await;
    assert_eq!(
        one,
        json!([radarr.get(&format!("/movie/{}", waits["id"])).await])
    );
    assert_eq!(radarr.get("/movie?tmdbId=999").await, json!([]));

    // A person stopped looking for it. Asked for again, it is looked for in what it was
    // wanted in: the profile of a request is for a title that is new here.
    let waits_id = waits["id"].as_i64().unwrap();
    world
        .db()
        .execute("UPDATE movie SET monitored = 0 WHERE id = ?1", [waits_id])
        .unwrap();
    let any = Ask {
        profile: 1,
        ..radarr.ask()
    };
    let back = radarr.add_movie(604, &any).await.unwrap();
    assert_eq!(
        (&back["id"], &back["monitored"]),
        (&json!(waits_id), &json!(true))
    );
    assert_eq!(back["qualityProfileId"], PROFILE);

    let file = PathBuf::from(there["movieFile"]["path"].as_str().unwrap());
    let path = format!("/movie/{id}?deleteFiles=true&addImportExclusion=false");
    radarr.ok("DELETE", &path, None).await;
    assert!(file.is_file());
    assert_eq!(
        radarr
            .call("GET", &format!("/movie/{id}"), None)
            .await
            .status,
        404
    );
    assert_eq!(radarr.call("DELETE", &path, None).await.status, 404);
}

#[tokio::test]
async fn two_who_ask_at_once_both_get_theirs() {
    let world = World::start("seerr-twice").await;
    let (sonarr, radarr) = (world.sonarr(), world.radarr());
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    let (one, two) = tokio::join!(
        sonarr.add_series(HARBOR, &[1], &quiet),
        sonarr.add_series(HARBOR, &[2], &quiet),
    );
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_eq!(one["id"], two["id"]);
    let is = sonarr.scan(HARBOR).await;
    assert_eq!(
        (is[&1], is[&2], is[&3]),
        ("processing", "processing", "unknown")
    );

    // Both read the show before either wrote: the second must not take back what the first asked.
    let found = sonarr
        .get(&format!("/series/lookup?term=tvdb:{HARBOR}"))
        .await;
    sonarr
        .put_series(found[0].clone(), &[3], &quiet)
        .await
        .unwrap();
    sonarr
        .put_series(found[0].clone(), &[4], &quiet)
        .await
        .unwrap();
    let is = sonarr.scan(HARBOR).await;
    assert!(is.values().all(|season| *season == "processing"), "{is:?}");

    let ask = Ask {
        search: false,
        ..radarr.ask()
    };
    let (one, two) = tokio::join!(radarr.add_movie(603, &ask), radarr.add_movie(603, &ask));
    assert_eq!(one.unwrap()["id"], two.unwrap()["id"]);
    assert_eq!(radarr.get("/movie").await.as_array().unwrap().len(), 1);
}

/// A person who stopped a show stopped its seasons too. A request for another watches that one alone.
#[tokio::test]
async fn a_show_that_a_person_stopped_comes_back_for_the_seasons_asked_for() {
    let world = World::start("seerr-stopped").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    sonarr.add_series(HARBOR, &[1, 2], &quiet).await.unwrap();
    world
        .db()
        .execute("UPDATE series SET monitored = 0", [])
        .unwrap();
    let unknown = |is: &BTreeMap<i64, &'static str>| is.values().all(|season| *season == "unknown");
    assert!(unknown(&sonarr.scan(HARBOR).await), "nobody looks for it");
    let back = sonarr.add_series(HARBOR, &[3], &quiet).await.unwrap();
    assert_eq!(back["monitored"], true);
    let is = sonarr.scan(HARBOR).await;
    assert_eq!(
        (is[&1], is[&2], is[&3]),
        ("unknown", "unknown", "processing")
    );

    // One episode of a season is stopped, and the season asked for: all of it is.
    world
        .db()
        .execute("UPDATE episode SET monitored = 0 WHERE season = 4", [])
        .unwrap();
    world
        .db()
        .execute(
            "UPDATE episode SET monitored = 1 WHERE season = 4 AND number = 2",
            [],
        )
        .unwrap();
    sonarr.add_series(HARBOR, &[4], &quiet).await.unwrap();
    let left = "SELECT count(*) FROM episode WHERE season = 4 AND monitored = 0";
    assert_eq!(world.count(left), 0);
}

#[tokio::test]
async fn what_cannot_be_done_is_said_in_a_sentence_and_nothing_is_stored() {
    let world = World::with("seerr-refused", false, &[]).await;
    let (sonarr, radarr) = (world.sonarr(), world.radarr());
    let says = |(status, text): (u16, String), is: u16, part: &str| {
        assert_eq!(status, is, "{text}");
        assert!(text.contains(part), "{text}");
    };
    let elsewhere = Ask {
        folder: "/media/tv".to_owned(),
        ..sonarr.ask()
    };
    let answer = sonarr.add_series(HARBOR, &[1], &elsewhere).await;
    says(refused(answer), 400, &world.folder("tv"));
    let slash = Ask {
        folder: format!("{}/", world.folder("tv")),
        ..sonarr.ask()
    };
    let kumo = sonarr.add_series(KUMO, &[1], &slash).await.unwrap();
    world.db().execute("DELETE FROM series", []).unwrap();
    let unknown = Ask {
        profile: 77,
        ..sonarr.ask()
    };
    says(
        refused(sonarr.add_series(HARBOR, &[1], &unknown).await),
        400,
        "quality profile 77",
    );
    let answer = sonarr.add_series(12_345, &[1], &sonarr.ask()).await;
    says(
        refused(answer),
        404,
        "TVmaze has no show with this TheTVDB id.",
    );

    // TheTVDB calls it season 1, and TVmaze 2023.
    let answer = sonarr.add_series(DESK, &[1], &sonarr.ask()).await;
    says(refused(answer), 400, "seasons 2023 to 2024");

    // TVmaze is down: that is no 404, which would mean that there is no such show.
    world.tvmaze.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    let answer = sonarr.add_series(HARBOR, &[1], &sonarr.ask()).await;
    says(refused(answer), 503, "TVmaze");
    world.tvmaze.set_faults(HttpFaults::default());

    // The disk of the library is not mounted.
    let (tv, away) = (world.folder("tv"), world.folder("away"));
    std::fs::rename(&tv, &away).unwrap();
    let answer = sonarr.add_series(HARBOR, &[1], &sonarr.ask()).await;
    says(refused(answer), 503, "is not there");
    assert_eq!(sonarr.get("/rootfolder").await[0]["accessible"], false);
    std::fs::rename(&away, &tv).unwrap();

    says(
        refused(radarr.add_movie(603, &radarr.ask()).await),
        503,
        "no TMDB API key",
    );
    assert_eq!(world.tmdb.requests(), Vec::<String>::new());
    let log = world.stack.serve.log();
    assert!(
        log.contains("a request through Radarr's API was refused: fusenet has no TMDB API key")
    );

    assert_eq!(world.count("SELECT count(*) FROM series"), 0);
    assert_eq!(world.count("SELECT count(*) FROM movie"), 0);
    drop(kumo);
}

/// Seerr takes a show that answers 404 as gone, and one that answers any other error as still there. An
/// empty list tells it that nothing is.
#[tokio::test]
async fn what_cannot_be_read_is_an_error_and_neither_gone_nor_an_empty_list() {
    let world = World::start("seerr-error").await;
    let (sonarr, radarr) = (world.sonarr(), world.radarr());
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    let show = sonarr.add_series(HARBOR, &[1], &quiet).await.unwrap()["id"].clone();
    let ask = Ask {
        search: false,
        ..radarr.ask()
    };
    let movie = radarr.add_movie(604, &ask).await.unwrap()["id"].clone();
    world
        .db()
        .execute_batch("ALTER TABLE series RENAME TO s1; ALTER TABLE movie RENAME TO m1;")
        .unwrap();
    for (seerr, paths) in [
        (
            sonarr,
            [
                "/series".to_owned(),
                format!("/series/{show}"),
                format!("/series?tvdbId={HARBOR}"),
            ],
        ),
        (
            radarr,
            [
                "/movie".to_owned(),
                format!("/movie/{movie}"),
                "/movie?tmdbId=604".to_owned(),
            ],
        ),
    ] {
        for path in paths {
            let answer = seerr.call("GET", &path, None).await;
            assert_eq!(answer.status, 500, "{path}: {}", answer.text());
            assert!(!answer.text().contains("SQL") && !answer.text().contains("404"));
        }
    }
}

/// The numbers Seerr kept may be another server's: what is here under one says which show it is.
#[tokio::test]
async fn a_number_of_another_server_is_a_404_or_a_show_that_says_which_it_is() {
    let world = World::start("seerr-other").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    let kumo = sonarr.add_series(KUMO, &[1], &quiet).await.unwrap();
    let id = kumo["id"].as_i64().unwrap();
    assert_eq!(sonarr.get(&format!("/series/{id}")).await["tvdbId"], KUMO);
    let other = sonarr
        .call("GET", &format!("/series/{}", id + 40), None)
        .await;
    assert_eq!(other.status, 404);
    let search = json!({ "name": "MissingEpisodeSearch", "seriesId": id + 40 });
    assert_eq!(
        sonarr.call("POST", "/command", Some(&search)).await.status,
        404
    );

    // A show TVmaze has no TheTVDB id of cannot be asked for, and is not listed.
    world
        .db()
        .execute("UPDATE series SET tvdb = NULL", [])
        .unwrap();
    assert_eq!(sonarr.get("/series").await, json!([]));
    assert_eq!(sonarr.get(&format!("/series/{id}")).await["tvdbId"], 0);
    let hits = sonarr.get("/series/lookup?term=harbor").await;
    let hits = hits.as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["tvdbId"], HARBOR);
    assert!(hits[0].get("id").is_none());

    // TVmaze knows the number since: the show is found, and has it from now on.
    let found = sonarr
        .get(&format!("/series/lookup?term=tvdb:{KUMO}"))
        .await;
    assert_eq!(
        (&found[0]["id"], &found[0]["tvdbId"]),
        (&json!(id), &json!(KUMO))
    );
    assert_eq!(sonarr.get("/series").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_anime_is_numbered_as_seerr_says_and_a_talk_show_as_tvmaze_does() {
    let world = World::start("seerr-types").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    let anime = Ask {
        series_type: "anime",
        new_items: "none",
        ..quiet.clone()
    };
    let kumo = sonarr.add_series(KUMO, &[1], &anime).await.unwrap();
    assert_eq!(
        (&kumo["seriesType"], &kumo["monitorNewItems"]),
        (&json!("anime"), &json!("none"))
    );
    let episodes = sonarr
        .get(&format!("/episode?seriesId={}", kumo["id"]))
        .await;
    assert_eq!(episodes[1]["absoluteEpisodeNumber"], 2);

    // Seerr calls every show that is no anime "standard".
    let desk = sonarr.add_series(DESK, &[2024], &quiet).await.unwrap();
    assert_eq!(desk["seriesType"], "daily");
    assert_eq!(
        seasons(&desk),
        BTreeMap::from([(2023, "unknown"), (2024, "processing")])
    );
}

/// What is monitored of the show: whether it is watched, and each numbered episode of each season.
type On = (bool, BTreeMap<i64, Vec<bool>>);

impl World {
    fn on(&self) -> On {
        let db = self.db();
        let watched = db
            .query_row("SELECT monitored FROM series", [], |row| row.get(0))
            .unwrap();
        let mut seasons: BTreeMap<i64, Vec<bool>> = BTreeMap::new();
        let mut rows = db
            .prepare("SELECT season, monitored FROM episode WHERE number IS NOT NULL ORDER BY season, number")
            .unwrap();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let season = seasons.entry(row.get(0).unwrap()).or_default();
            season.push(row.get(1).unwrap());
        }
        (watched, seasons)
    }

    fn run(&self, sql: &str) {
        let db = self.db();
        db.busy_timeout(Duration::from_secs(20)).unwrap();
        db.execute_batch(sql).unwrap();
    }

    fn wish(&self) -> String {
        self.db()
            .query_row(
                "SELECT resolution || upgrade || monitor_new FROM series",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }
}

/// What a person changes on the pages.
fn by_hand(draw: u64) -> String {
    let (what, season, bit) = (draw % 5, draw / 5 % 4 + 1, draw / 20 % 2);
    match what {
        0 => format!("UPDATE series SET monitored = {bit}"),
        1 => format!("UPDATE episode SET monitored = {bit} WHERE season = {season}"),
        2 | 3 => {
            let number = draw / 40 % 2 + 1;
            format!(
                "UPDATE episode SET monitored = {bit} WHERE season = {season} AND number = {number}"
            )
        }
        _ => format!("UPDATE series SET resolution = '720p', upgrade = {bit}"),
    }
}

/// Requests and a person's changes in 400 random orders: after each request the seasons it names are on
/// whole, and the rest is as the person left it (off, if he had stopped the show).
#[tokio::test]
async fn requests_and_a_persons_changes_in_any_order_leave_what_he_chose() {
    let world = World::start("seerr-random").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    sonarr.add_series(HARBOR, &[1], &quiet).await.unwrap();
    let seed = std::env::var("SEERR_SEED").ok();
    let seed = seed.map(|seed| seed.parse().expect("a number over 0"));
    let mut state: u64 = seed.unwrap_or(0x2545_f491_4f6c_dd1d);
    let mut draw = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state >> 11
    };
    for step in 0..400 {
        for _ in 0..draw() % 4 {
            world.run(&by_hand(draw()));
        }
        let mask = draw() % 15 + 1;
        let seasons: Vec<i64> = (1..=4).filter(|n| mask >> (n - 1) & 1 == 1).collect();
        let old = sonarr
            .get(&format!("/series/lookup?term=tvdb:{HARBOR}"))
            .await;
        let was = world.on();
        // The last figure is `monitor_new`: a show that comes back takes no season that starts later.
        let mut wish = world.wish();
        if !was.0 {
            wish.replace_range(wish.len() - 1.., "0");
        }
        sonarr
            .put_series(old[0].clone(), &seasons, &quiet)
            .await
            .unwrap();
        let mut expected = was.1.clone();
        for (season, on) in &mut expected {
            if seasons.contains(season) {
                on.fill(true);
            } else if !was.0 {
                on.fill(false);
            }
        }
        assert_eq!(
            (world.on(), world.wish()),
            ((true, expected), wish),
            "{step}: {seasons:?} were asked for, and it was {was:?}"
        );
    }
}

/// Six people at once, on a show nobody watches yet.
#[tokio::test]
async fn six_who_ask_at_once_get_what_they_asked_for_and_no_more() {
    let world = World::start("seerr-all").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    for _ in 0..8 {
        let ask = |seasons: &'static [i64]| sonarr.add_series(HARBOR, seasons, &quiet);
        let (a, b, c, d, e, f) = tokio::join!(
            ask(&[1]),
            ask(&[3]),
            ask(&[1, 3]),
            ask(&[3]),
            ask(&[1]),
            ask(&[4])
        );
        for one in [a, b, c, d, e, f] {
            one.unwrap();
        }
        assert_eq!(world.count("SELECT count(*) FROM series"), 1);
        let is = world.on().1;
        assert_eq!(is[&2], [false], "{is:?}");
        for season in [1, 3, 4] {
            assert!(is[&season].iter().all(|on| *on), "{is:?}");
        }
        world.run("DELETE FROM series");
    }
}

/// What Seerr makes of a show while its release is blocked and while its library is away.
#[tokio::test]
async fn a_season_is_not_deleted_when_its_library_is_away_nor_available_when_it_is_blocked() {
    let world = World::start("seerr-states").await;
    let sonarr = world.sonarr();
    world.list_releases();
    let missing = (0..world.stack.source.part_count(2).unwrap())
        .map(|part| world.stack.source.message_id(2, part + 1))
        .collect();
    world.stack.news.set_faults(Faults {
        missing,
        ..Faults::default()
    });
    let ask = sonarr.ask();
    let id = sonarr.add_series(HARBOR, &[1, 2, 4], &ask).await.unwrap()["id"].clone();
    let started = Instant::now();
    while world.count("SELECT count(*) FROM episode WHERE file IS NOT NULL") < 2
        || world.count("SELECT count(*) FROM series_block") < 1
    {
        assert!(started.elapsed() < PATIENCE);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let expected = BTreeMap::from([
        (1, "available"),
        (2, "processing"),
        (3, "unknown"),
        (4, "processing"),
    ]);
    assert_eq!(sonarr.scan(HARBOR).await, expected, "one is blocked");
    let (tv, away) = (world.folder("tv"), world.folder("away"));
    std::fs::rename(&tv, &away).unwrap();
    assert_eq!(sonarr.scan(HARBOR).await, expected, "the library is away");
    let one = sonarr.get(&format!("/series/{id}")).await;
    assert_eq!(one["statistics"]["episodeFileCount"], 2);
    std::fs::rename(&away, &tv).unwrap();
}

/// The person took the show with "None" and season 4 by hand. Somebody asks for season 4.
#[tokio::test]
async fn an_asked_season_that_was_on_already_brings_its_new_episodes() {
    let world = World::start("seerr-was-on").await;
    let sonarr = world.sonarr();
    let ask = sonarr.ask();
    let id = sonarr.add_series(HARBOR, &[4], &ask).await.unwrap()["id"].clone();
    // As Monitor::None and the season's toggle leave it.
    world.run("UPDATE series SET by_season = 0, monitor_new = 0");
    sonarr.add_series(HARBOR, &[4], &ask).await.unwrap();
    let mut all = shows();
    all[0] = all[0].clone().episode(4, 3, "Calm", Some(now() + 9 * DAY));
    world.tvmaze.set_shows(all);
    world.run("UPDATE series SET refreshed = 0");
    let search = json!({ "name": "MissingEpisodeSearch", "seriesId": id });
    sonarr.ok("POST", "/command", Some(&search)).await;
    let started = Instant::now();
    while world.count("SELECT count(*) FROM episode WHERE season = 4") < 3 {
        assert!(started.elapsed() < PATIENCE);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(world.on().1[&4], [true, true, true]);
}

/// The profile of the server in Seerr is for a movie that is new here.
#[tokio::test]
async fn a_movie_a_person_stopped_comes_back_in_the_wish_he_gave_it() {
    let world = World::start("seerr-movie-wish").await;
    let radarr = world.radarr();
    let ask = Ask {
        search: false,
        ..radarr.ask()
    };
    radarr.add_movie(604, &ask).await.unwrap();
    world.run("UPDATE movie SET resolution = '2160p', upgrade = 1, monitored = 0");
    radarr.add_movie(604, &ask).await.unwrap();
    let wish: String = world
        .db()
        .query_row(
            "SELECT resolution || upgrade || monitored FROM movie",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(wish, "2160p11", "the wish of a person stands");
}

/// A refresh can move a TheTVDB id between the lookup and the PUT.
#[tokio::test]
async fn a_copy_from_before_the_tvdb_id_moved_cannot_change_the_old_show() {
    let world = World::start("seerr-old-tvdb").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    let mut old = sonarr.add_series(HARBOR, &[1], &quiet).await.unwrap();
    world.run("UPDATE series SET tvdb = NULL");
    old["monitored"] = json!(false);
    let answer = sonarr.call("PUT", "/series", Some(&old)).await;
    assert_eq!(answer.status, 409, "{}", answer.text());
    assert_eq!(world.count("SELECT monitored FROM series"), 1);
}

#[tokio::test]
async fn a_movie_update_must_name_the_same_movie_in_the_path_and_the_body() {
    let world = World::start("seerr-wrong-movie").await;
    let radarr = world.radarr();
    let quiet = Ask {
        search: false,
        ..radarr.ask()
    };
    let movie = radarr.add_movie(604, &quiet).await.unwrap();
    let id = movie["id"].as_i64().unwrap();
    for body in [
        json!({ "id": id + 1, "monitored": false }),
        json!({ "id": id, "tmdbId": 603, "monitored": false }),
    ] {
        let answer = radarr
            .call("PUT", &format!("/movie/{id}"), Some(&body))
            .await;
        assert_eq!(answer.status, 409, "{}", answer.text());
        assert_eq!(world.count("SELECT monitored FROM movie"), 1);
    }
}

/// Seerr read the show, a person chose another resolution, and Seerr sends back what it read.
#[tokio::test]
async fn an_old_copy_of_a_show_does_not_take_back_the_wish_of_a_person() {
    let world = World::start("seerr-old-copy").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    sonarr.add_series(HARBOR, &[1], &quiet).await.unwrap();
    let old = sonarr
        .get(&format!("/series/lookup?term=tvdb:{HARBOR}"))
        .await;
    world.run("UPDATE series SET resolution = '2160p', upgrade = 1");
    let wish = world.wish();
    sonarr
        .put_series(old[0].clone(), &[2], &quiet)
        .await
        .unwrap();
    assert_eq!(world.wish(), wish);
}

/// A person had a season on. Asked for in Seerr, it brings its new episodes, and another that he had on
/// and nobody asked for does not.
#[tokio::test]
async fn a_season_that_only_a_person_had_on_is_told_from_one_that_is_asked_for() {
    let world = World::start("seerr-by-hand").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    let show = sonarr.add_series(HARBOR, &[1], &quiet).await.unwrap();
    // As a version before migration 022 left the toggles of seasons 3 and 4, and as single episodes
    // that are picked leave them now.
    world.run(
        "DELETE FROM series_asked; UPDATE series SET by_season = 0, monitor_new = 0; \
         UPDATE episode SET monitored = season IN (3, 4)",
    );
    let found = sonarr
        .get(&format!("/series/lookup?term=tvdb:{HARBOR}"))
        .await;
    assert!(
        seasons(&found[0]).values().all(|is| *is == "unknown"),
        "none was asked for"
    );
    assert_eq!(sonarr.scan(HARBOR).await[&3], "processing");
    sonarr.add_series(HARBOR, &[4], &quiet).await.unwrap();
    let asked = "SELECT group_concat(season) FROM series_asked";
    let asked: String = world.db().query_row(asked, [], |row| row.get(0)).unwrap();
    assert_eq!(asked, "4");
    assert_eq!(world.on().1[&3], [true], "what he had on stays");
    drop(show);
}

#[tokio::test]
async fn a_folder_name_of_any_length_is_cut_where_it_is_said() {
    let world = World::start("seerr-long").await;
    let sonarr = world.sonarr();
    let long = Ask {
        folder: format!("/{}", "é".repeat(5_000)),
        ..sonarr.ask()
    };
    let (status, text) = refused(sonarr.add_series(HARBOR, &[1], &long).await);
    assert_eq!(status, 400);
    assert!(
        text.contains(&format!("not in /{}...", "é".repeat(199))),
        "{text}"
    );
    assert!(!world.stack.serve.log().contains(&"é".repeat(200)));
}

/// Requests, looks at the queue and a person's clicks while Seerr monitors episodes by their numbers.
#[tokio::test]
async fn episodes_monitored_at_once_with_requests_are_all_on_and_no_other_is() {
    let world = World::start("seerr-monitor").await;
    let sonarr = world.sonarr();
    let quiet = Ask {
        search: false,
        ..sonarr.ask()
    };
    for round in 0..25 {
        sonarr.add_series(HARBOR, &[1], &quiet).await.unwrap();
        let four: Vec<i64> = {
            let db = world.db();
            let mut of = db
                .prepare("SELECT id FROM episode WHERE season = 4 AND number IS NOT NULL")
                .unwrap();
            let ids = of.query_map([], |row| row.get(0)).unwrap();
            ids.map(Result::unwrap).collect()
        };
        let on = json!({ "episodeIds": four, "monitored": true });
        let by_id = format!("/episode?seriesId={}", world.count("SELECT id FROM series"));
        let (three, one, a, b, seen, all) = tokio::join!(
            sonarr.add_series(HARBOR, &[3], &quiet),
            sonarr.add_series(HARBOR, &[1, 3], &quiet),
            sonarr.ok("PUT", "/episode/monitor", Some(&on)),
            sonarr.ok("PUT", "/episode/monitor", Some(&on)),
            sonarr.get(&by_id),
            sonarr.get("/series"),
        );
        three.unwrap();
        one.unwrap();
        assert_eq!((&a, &b), (&json!({}), &json!({})));
        assert_eq!(seen.as_array().unwrap().len(), 6);
        assert_eq!(all.as_array().unwrap().len(), 1);
        let is = world.on().1;
        let whole = |season: i64| is[&season].iter().all(|on| *on);
        assert!(whole(1) && whole(3) && whole(4), "{round}: {is:?}");
        assert_eq!(is[&2], [false], "{round}");
        world.run("DELETE FROM series");
    }
}

/// What a client sends in a field of another kind is as long in the log as it likes.
#[tokio::test]
async fn a_body_that_cannot_be_read_is_not_written_whole_to_the_log() {
    let world = World::start("seerr-field").await;
    let body = json!({ "tvdbId": "x".repeat(200_000) });
    let answer = world.sonarr().call("POST", "/series", Some(&body)).await;
    assert_eq!(answer.status, 400);
    assert!(!world.stack.serve.log().contains(&"x".repeat(1_000)));
}

#[tokio::test]
async fn seerr_can_choose_an_extra_library_and_reads_it_back_on_every_resource() {
    let w = World::start("seerr-extra-roots").await;
    support::ui::set_password(&w.stack);
    let visit = support::ui::Visit::of(&w.stack).await;
    let sonarr = w.sonarr();
    let radarr = w.radarr();
    let tv = w.folder("extra-tv");
    let films = w.folder("extra-films");
    for (client, source, folder, id) in [(sonarr, "series", &tv, 2), (radarr, "movies", &films, 3)]
    {
        std::fs::create_dir_all(folder).unwrap();
        let add = visit
            .htmx(&w.stack, "/settings/library/roots")
            .form(&[("source", source), ("path", folder)]);
        let result = w.stack.serve.send(&add).await;
        assert!((200..400).contains(&result.status), "{}", result.text());
        let roots = client.get("/rootfolder").await;
        assert_eq!(roots.as_array().unwrap().len(), 2, "{roots}");
        assert_eq!(roots[0]["id"], 1);
        assert_eq!(roots[0]["path"], client.ask().folder);
        assert_eq!(roots[1]["id"], id);
        assert_eq!(roots[1]["path"], *folder);
        assert_eq!(roots[1]["accessible"], true);
    }
    let mut ask = Ask {
        folder: films.clone(),
        ..sonarr.ask()
    };
    assert_eq!(
        sonarr
            .add_series(HARBOR, &[1], &ask)
            .await
            .unwrap_err()
            .status,
        400
    );
    ask.folder.clone_from(&tv);
    let show = sonarr.add_series(HARBOR, &[1], &ask).await.unwrap();
    ask.folder.clone_from(&films);
    let film = radarr.add_movie(603, &ask).await.unwrap();
    for (client, path, term, root, mut item) in [
        (sonarr, "/series", "tvdb:81000", tv, show),
        (radarr, "/movie", "tmdb:603", films, film),
    ] {
        assert_eq!(item["rootFolderPath"], root);
        assert!(
            item["path"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{root}/"))
        );
        let one = format!("{path}/{}", item["id"]);
        assert_eq!(client.get(&one).await["rootFolderPath"], root);
        assert_eq!(client.get(path).await[0]["rootFolderPath"], root);
        assert_eq!(
            client.get(&format!("{path}/lookup?term={term}")).await[0]["rootFolderPath"],
            root
        );
        assert_eq!(
            client.ok("PUT", path, Some(&item)).await["rootFolderPath"],
            root
        );
        item["rootFolderPath"] = json!(client.ask().folder);
        assert_eq!(client.call("PUT", path, Some(&item)).await.status, 400);
        assert_eq!(client.get(&one).await["rootFolderPath"], root);
    }
}

#[tokio::test]
async fn radarr_updates_the_release_window_and_monitoring_together() {
    let world = World::start("seerr-movie-window").await;
    let radarr = world.radarr();
    let quiet = Ask {
        search: false,
        ..radarr.ask()
    };
    let mut movie = radarr.add_movie(604, &quiet).await.unwrap();
    world.run(
        "CREATE TRIGGER prevent_early_grab BEFORE UPDATE ON movie
        WHEN NEW.availability = 'announced' AND NEW.monitored = 1
        BEGIN SELECT RAISE(ABORT, 'watcher would start searching'); END;",
    );
    movie["minimumAvailability"] = json!("announced");
    movie["monitored"] = json!(false);
    let answer = radarr.call("PUT", "/movie", Some(&movie)).await;
    assert_eq!(answer.status, 202, "{}", answer.text());
    assert_eq!(
        world.count("SELECT count(*) FROM movie WHERE availability='announced' AND monitored=0"),
        1
    );
}
