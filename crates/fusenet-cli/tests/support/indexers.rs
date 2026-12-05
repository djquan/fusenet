//! A running `fusenet serve` with a fake Newznab indexer behind it, and a news server behind
//! that, for the tests of the per-indexer feeds and the download proxy. The indexer lists
//! episodes of one show, and each downloads the NZB of the news server's files, so a grab
//! really completes.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_newznab::{Caps, Feed, read_caps, read_feed};
use fusenet_testserver::{IndexerConfig, IndexerFaults, IndexerServer, dated_episodes};

use super::serve::{Req, Resp};
use super::stack::{Make, Stack};

pub const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";

/// The newest release's date, a fixed day in 2023.
pub const NEWEST: i64 = 1_700_000_000;

/// What the world is made of.
#[derive(Default)]
pub struct Opts {
    /// More keys of the `[[indexer]]` table, one per line.
    pub indexer_config: String,
    pub faults: IndexerFaults,
    /// The caps the indexer answers, or the fake's default.
    pub caps: Option<Caps>,
    /// How many episodes it lists. 5 when 0.
    pub releases: usize,
    /// Leave `allow_private` off, so the indexer on loopback may not be reached.
    pub public: bool,
    pub make: Make,
}

pub struct World {
    pub stack: Stack,
    pub indexer: IndexerServer,
}

impl World {
    pub async fn start(name: &str, opts: Opts) -> Self {
        let mut config = IndexerConfig::new(INDEXER_KEY, Vec::new());
        if let Some(caps) = opts.caps {
            config.caps = caps;
        }
        let indexer = IndexerServer::start(config).await.unwrap();
        let mut make = opts.make;
        make.files = vec![("a.bin", 3000)];
        make.part_size = 1000;
        make.downloads.push_str(&format!(
            "\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\napi_key = \"{INDEXER_KEY}\"\nallow_private = {}\n{}\n",
            indexer.url(),
            !opts.public,
            opts.indexer_config
        ));
        let stack = Stack::start(name, make).await;
        let count = if opts.releases == 0 { 5 } else { opts.releases };
        indexer.set_releases(dated_episodes(
            "Show",
            81189,
            count,
            NEWEST,
            3600,
            stack.nzb.as_bytes(),
        ));
        indexer.set_faults(opts.faults);
        Self { stack, indexer }
    }

    pub fn feed_key(&self) -> String {
        self.stack.serve.key("feed_key")
    }

    pub fn full_key(&self) -> String {
        self.stack.serve.key("api_key")
    }

    /// A request to `path` of the server with the feed key as `apikey`.
    pub async fn get(&self, path: &str) -> Resp {
        let joiner = if path.contains('?') { '&' } else { '?' };
        self.stack
            .serve
            .get(&format!("{path}{joiner}apikey={}", self.feed_key()))
            .await
    }

    /// `/3/api?{query}` with the feed key.
    pub async fn feed(&self, query: &str) -> Resp {
        self.get(&format!("/3/api?{query}")).await
    }

    /// The items of `/3/api?{query}`, read as an app reads them.
    pub async fn items(&self, query: &str) -> Feed {
        let response = self.feed(query).await;
        assert_eq!(response.status, 200, "{}", response.text());
        read_feed(&response.body).unwrap_or_else(|error| panic!("{error}: {}", response.text()))
    }

    pub async fn caps(&self, path: &str) -> Caps {
        let response = self.get(path).await;
        assert_eq!(response.status, 200, "{}", response.text());
        read_caps(&response.body).unwrap()
    }

    /// The parameter of an item's link, decoded.
    pub fn link_param(link: &str, name: &str) -> String {
        let (_, query) = link.split_once('?').unwrap();
        let pairs: Vec<(String, String)> = serde_urlencoded_pairs(query);
        pairs
            .into_iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
            .unwrap_or_else(|| panic!("no {name} in {link}"))
    }

    /// The path and query of a link, for a request to this server.
    pub fn local(link: &str) -> String {
        let rest = link.strip_prefix("http://").unwrap();
        rest[rest.find('/').unwrap()..].to_owned()
    }

    /// A read-only connection to the server's database.
    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open_with_flags(
            self.stack.serve.data_dir().join("fusenet.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    /// How many rows `table` has.
    pub fn rows(&self, table: &str) -> i64 {
        self.db()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    /// How many requests of the indexer were downloads.
    pub fn downloads_seen(&self) -> usize {
        use fusenet_testserver::SeenKind;
        self.indexer
            .requests()
            .iter()
            .filter(|seen| matches!(seen.kind, SeenKind::Download { .. }))
            .count()
    }

    /// How many requests of the indexer were searches.
    pub fn searches_seen(&self) -> usize {
        use fusenet_testserver::SeenKind;
        self.indexer
            .requests()
            .iter()
            .filter(|seen| matches!(seen.kind, SeenKind::Search(_)))
            .count()
    }

    /// Everything the server, the indexer and the files hold that a test may search for a
    /// secret: the log, the standard streams and the database with its log.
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

fn serde_urlencoded_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            Some((name.to_owned(), decode(value)))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' if at + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[at + 1..at + 3]).unwrap();
                out.push(u8::from_str_radix(hex, 16).unwrap());
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A request to the server with no `apikey`.
pub fn bare(path: &str) -> Req {
    Req::get(path)
}
