//! What the SABnzbd mapping's tests share: the keys, a `Settings` and the facts around it.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::Duration;

use fusenet_config::Settings;
use fusenet_server::domain::Timestamp;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{Credentials, KeyLevel, KeySource, Presented};
use fusenet_server::http::sab::{
    self, DiskSpace, Facts, Need, Plan, SabAnswer, SabParams, StatusInput, Warning, WarningKind,
};

pub const FULL: &str = "0123456789abcdef0123456789abcdef";
pub const NZB: &str = "fedcba9876543210fedcba9876543210";
pub const FEED: &str = "feedfeedfeedfeedfeedfeedfeedfeed";
pub const PASSWORD: &str = "hunter2";

/// The full key that `config_set_apikey_rotates` made, which the XML recordings carry.
pub const ROTATED: &str = "f9eae1f8e65743b9902492e3000457e8";

/// The keys the recordings ran with: both full keys anywhere, and the NZB key as `apikey=`.
pub struct RecordedKeys;

impl Credentials for RecordedKeys {
    fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        match (key, source) {
            (FULL | ROTATED, _) => Some(KeyLevel::Full),
            (NZB, KeySource::Param) => Some(KeyLevel::Nzb),
            _ => None,
        }
    }
}

/// The full key anywhere, the NZB key as `apikey=` only, the feed key as `apikey=` or
/// `X-Api-Key`: the grid of `http::key`.
pub struct Keys;

impl Credentials for Keys {
    fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        match (key, source) {
            (FULL, _) => Some(KeyLevel::Full),
            (NZB, KeySource::Param) => Some(KeyLevel::Nzb),
            (FEED, KeySource::Param | KeySource::Header) => Some(KeyLevel::Feed),
            _ => None,
        }
    }
}

/// Two news servers, one disabled, and three categories, one of them with every field set.
pub const CONFIG: &str = r#"
work_dir = "/data/incomplete"
rate_limit = "25MB/s"

[[server]]
name = "news"
host = "news.example.com"
username = "me"
password = "hunter2"
connections = 8
priority = 1

[[server]]
name = "backup"
host = "backup.example.com"
tls = false
enabled = false
connections = 2
priority = 3

[web]
url_base = "/fusenet"

[downloads]
complete_dir = "/data/complete"
bandwidth_max = "100MB/s"
no_dupes = "pause"
history_retention = "days:30"

[[category]]
name = "tv"
dir = "tv"
pp = 2
priority = "high"
script = "post.sh"

[[category]]
name = "movies"

[[category]]
name = "music"
dir = "/music"
priority = "force"
pp = 0
"#;

pub fn settings(text: &str) -> Settings {
    Settings::parse(text).unwrap()
}

/// Everything an answer reads, owned, so a test can change one part and borrow the rest.
pub struct World {
    pub settings: Settings,
    pub status: StatusInput,
    pub password_set: bool,
}

impl World {
    pub fn new(config: &str) -> Self {
        Self {
            settings: settings(config),
            password_set: false,
            status: StatusInput {
                scheduled_rate: None,
                uptime: Duration::from_secs(4 * 60 + 9),
                pid: 4242,
                paused: false,
                pause_left: None,
                download_disk: DiskSpace {
                    free: 47_770_000_000,
                    total: 49_040_000_000,
                },
                complete_disk: DiskSpace {
                    free: 600 * 1024,
                    total: 3 * 1024 * 1024 * 1024,
                },
                warnings: vec![
                    Warning {
                        kind: WarningKind::Warning,
                        text: "a login failed".to_owned(),
                        time: 1_796_424_384,
                        origin: "auth".to_owned(),
                    },
                    Warning {
                        kind: WarningKind::Error,
                        text: "a disk is full".to_owned(),
                        time: 1_796_424_400,
                        origin: "disk".to_owned(),
                    },
                ],
                ..StatusInput::default()
            },
        }
    }

    pub fn facts(&self) -> Facts<'_> {
        Facts {
            settings: &self.settings,
            api_key: FULL,
            nzb_key: NZB,
            password_set: self.password_set,
            work_dir: Path::new("/data/incomplete"),
            complete_dir: Path::new("/data/complete"),
            data_dir: Path::new("/data"),
            config_file: Path::new("/data/config.toml"),
            status: &self.status,
        }
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new(CONFIG)
    }
}

/// The answer of a request that needs nothing of the store: what `http/api.rs` does for
/// `fullstatus`, with the numbers the test chose, written in the output the request asked for as
/// the handler writes it. A request that needs the store panics here, because it is answered by
/// the function of its own mode, which its own test calls.
pub fn answer(
    params: &Params,
    presented: Presented,
    credentials: &dyn Credentials,
    facts: &Facts<'_>,
) -> SabAnswer {
    let answer = match sab::plan(params, presented, credentials, facts) {
        Plan::Answer(answer) => answer,
        Plan::Needs {
            need: Need::FullStatus { skip_dashboard },
            level,
        } => sab::status::full_status(facts, level, skip_dashboard),
        Plan::Needs {
            need: Need::Queue(query),
            ..
        } => sab::queue::answer(
            facts,
            &query,
            &sab::QueueView {
                rows: &[],
                live: &sab::LiveProgress::default(),
                now: Timestamp::from_secs(0),
            },
        ),
        Plan::Needs { need, .. } => panic!("{need:?} needs the store"),
    };
    answer.formatted(&SabParams::new(params))
}
