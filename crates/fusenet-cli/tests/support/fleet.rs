//! A running `fusenet serve` with several fake Newznab indexers behind it and a news server
//! behind that, for the tests of the aggregate feed and of `/api/v1/search`. Each indexer lists
//! the episodes of its own show (or of a show another one lists too, for the fold), with dates
//! `step` seconds apart, and every release downloads the news server's files, so a grab
//! completes.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_newznab::{Caps, Feed, read_feed};
use fusenet_testserver::{
    IndexerConfig, IndexerFaults, IndexerServer, SeenKind, SeenRequest, dated_episodes,
};

use super::indexers::{NEWEST, World};
use super::serve::{Req, Resp};
use super::stack::{Make, Stack};

/// One fake indexer.
#[derive(Clone)]
pub struct Spec {
    pub id: u16,
    pub priority: u8,
    pub show: &'static str,
    pub tvdb: u32,
    pub count: usize,
    pub newest: i64,
    pub step: i64,
    pub caps: Option<Caps>,
    pub faults: IndexerFaults,
    /// More keys of its `[[indexer]]` table, one per line.
    pub config: String,
}

impl Spec {
    /// An indexer that lists 5 episodes of `show`, one an hour from `NEWEST`.
    pub fn new(id: u16, show: &'static str, tvdb: u32) -> Self {
        Self {
            id,
            priority: 25,
            show,
            tvdb,
            count: 5,
            newest: NEWEST,
            step: 3600,
            caps: None,
            faults: IndexerFaults::default(),
            config: String::new(),
        }
    }

    pub fn dates(mut self, count: usize, newest: i64, step: i64) -> Self {
        (self.count, self.newest, self.step) = (count, newest, step);
        self
    }

    pub fn priority(mut self, priority: u8) -> Self {
        self.priority = priority;
        self
    }

    pub fn caps(mut self, caps: Caps) -> Self {
        self.caps = Some(caps);
        self
    }

    pub fn faults(mut self, faults: IndexerFaults) -> Self {
        self.faults = faults;
        self
    }

    pub fn config(mut self, config: &str) -> Self {
        self.config.push_str(config);
        self.config.push('\n');
        self
    }

    pub fn key(&self) -> String {
        format!("fleetkey-{}-0123456789abcdef0123456789abcdef", self.id)
    }

    pub fn name(&self) -> String {
        format!("Fake {}", self.id)
    }

    /// The title of episode `number` (1 is the newest), as `dated_episodes` writes it.
    pub fn title(&self, number: usize) -> String {
        format!("{}.S01E{number:02}.1080p.WEB.h264-FUSE", self.show)
    }

    /// The guid of episode `number`.
    pub fn guid(&self, number: usize) -> String {
        format!("tvdb{}s1e{number}", self.tvdb)
    }

    /// When episode `number` was posted.
    pub fn date(&self, number: usize) -> i64 {
        self.newest - self.step * i64::try_from(number - 1).unwrap()
    }
}

pub struct Fleet {
    pub stack: Stack,
    pub specs: Vec<Spec>,
    pub indexers: Vec<IndexerServer>,
}

impl Fleet {
    pub async fn start(name: &str, specs: Vec<Spec>) -> Self {
        Self::start_with(name, specs, Make::default()).await
    }

    pub async fn start_with(name: &str, specs: Vec<Spec>, mut make: Make) -> Self {
        let mut indexers = Vec::new();
        for spec in &specs {
            let mut config = IndexerConfig::new(spec.key(), Vec::new());
            if let Some(caps) = &spec.caps {
                config.caps = caps.clone();
            }
            let indexer = IndexerServer::start(config).await.unwrap();
            make.downloads.push_str(&format!(
                "\n[[indexer]]\nid = {}\nname = \"{}\"\nurl = \"{}\"\napi_key = \"{}\"\n\
                 allow_private = true\npriority = {}\n{}\n",
                spec.id,
                spec.name(),
                indexer.url(),
                spec.key(),
                spec.priority,
                spec.config
            ));
            indexers.push(indexer);
        }
        make.files = vec![("a.bin", 3000)];
        make.part_size = 1000;
        let stack = Stack::start(name, make).await;
        for (spec, indexer) in specs.iter().zip(&indexers) {
            indexer.set_releases(dated_episodes(
                spec.show,
                spec.tvdb,
                spec.count,
                spec.newest,
                spec.step,
                stack.nzb.as_bytes(),
            ));
            indexer.set_faults(spec.faults.clone());
        }
        Self {
            stack,
            specs,
            indexers,
        }
    }

    pub fn feed_key(&self) -> String {
        self.stack.serve.key("feed_key")
    }

    pub fn full_key(&self) -> String {
        self.stack.serve.key("api_key")
    }

    pub fn indexer(&self, id: u16) -> &IndexerServer {
        let at = self.specs.iter().position(|spec| spec.id == id).unwrap();
        &self.indexers[at]
    }

    pub fn spec(&self, id: u16) -> &Spec {
        self.specs.iter().find(|spec| spec.id == id).unwrap()
    }

    /// A request to `path` of the server with the feed key as `apikey`.
    pub async fn get(&self, path: &str) -> Resp {
        let joiner = if path.contains('?') { '&' } else { '?' };
        self.stack
            .serve
            .get(&format!("{path}{joiner}apikey={}", self.feed_key()))
            .await
    }

    /// `/newznab/api?{query}` with the feed key.
    pub async fn aggregate(&self, query: &str) -> Resp {
        self.get(&format!("/newznab/api?{query}")).await
    }

    /// The feed of `/newznab/api?{query}`, read as an app reads it.
    pub async fn items(&self, query: &str) -> Feed {
        let response = self.aggregate(query).await;
        assert_eq!(response.status, 200, "{}", response.text());
        read_feed(&response.body).unwrap_or_else(|error| panic!("{error}: {}", response.text()))
    }

    /// The searches an indexer was asked, in order.
    pub fn searches(&self, id: u16) -> Vec<SeenRequest> {
        self.indexer(id)
            .requests()
            .into_iter()
            .filter(|seen| matches!(seen.kind, SeenKind::Search(_)))
            .collect()
    }

    /// The offsets an indexer's searches asked for, in order.
    pub fn offsets(&self, id: u16) -> Vec<u32> {
        self.searches(id)
            .iter()
            .map(|seen| {
                seen.param("offset")
                    .map_or(0, |offset| offset.parse().unwrap())
            })
            .collect()
    }

    /// A request to the server with the full key as `X-Api-Key`, as Prowlarr's clients send it.
    pub async fn api(&self, path: &str) -> Resp {
        self.stack
            .serve
            .send(&Req::get(path).header("X-Api-Key", &self.full_key()))
            .await
    }

    /// `GET /api/v1/search?{query}`, read as a list of releases.
    pub async fn search(&self, query: &str) -> Vec<serde_json::Value> {
        let response = self.api(&format!("/api/v1/search?{query}")).await;
        assert_eq!(response.status, 200, "{}", response.text());
        serde_json::from_slice(&response.body).unwrap()
    }

    /// A POST of `body`, which a test writes as it likes, to `path`, with the full key.
    pub async fn post(&self, path: &str, body: &str) -> Resp {
        self.stack
            .serve
            .send(
                &Req::post(path)
                    .header("X-Api-Key", &self.full_key())
                    .header("Content-Type", "application/json")
                    .body(body.as_bytes().to_vec()),
            )
            .await
    }

    /// `POST /api/v1/search` for one release.
    pub async fn grab(&self, indexer: u16, guid: &str) -> Resp {
        let body = serde_json::json!({"guid": guid, "indexerId": indexer});
        self.post("/api/v1/search", &body.to_string()).await
    }

    /// The id of a `release` row.
    pub fn release_id(&self, indexer: u16, guid: &str) -> i64 {
        self.db()
            .query_row(
                "SELECT id FROM release WHERE indexer_id = ?1 AND guid = ?2",
                rusqlite::params![indexer, guid],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// The ids of the jobs that name a release by its title, oldest first.
    pub fn jobs_named(&self, title: &str) -> Vec<String> {
        let db = self.db();
        let mut statement = db
            .prepare("SELECT nzo_id FROM job WHERE release_title = ?1 ORDER BY id")
            .unwrap();
        statement
            .query_map([title], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// How many jobs there are in all, in any stage.
    pub fn jobs(&self) -> i64 {
        self.db()
            .query_row("SELECT COUNT(*) FROM job", [], |row| row.get(0))
            .unwrap()
    }

    pub fn downloads(&self, id: u16) -> usize {
        self.indexer(id)
            .requests()
            .iter()
            .filter(|seen| matches!(seen.kind, SeenKind::Download { .. }))
            .count()
    }

    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open_with_flags(
            self.stack.serve.data_dir().join("fusenet.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    /// The indexer a feed link points at: `/{id}/download` in `http://host/{id}/download?...`.
    pub fn indexer_of(link: &str) -> u16 {
        let path = World::local(link);
        path.trim_start_matches('/')
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// Everything the server, the indexers and the files hold that a test may search for a
    /// secret.
    pub fn everything_stored(&self) -> String {
        let serve = &self.stack.serve;
        let dir = serve.data_dir();
        let mut text = format!(
            "{}\n{}\n{}\n",
            serve.log(),
            serve.stdout_text(),
            serve.stderr_text()
        );
        for name in ["fusenet.db", "fusenet.db-wal"] {
            if let Ok(bytes) = std::fs::read(dir.join(name)) {
                text.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
        text
    }
}
