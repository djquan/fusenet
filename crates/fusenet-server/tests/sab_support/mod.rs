//! What the SABnzbd mapping's tests share: the keys, a `Settings` and the facts around it.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::Duration;

use fusenet_config::Settings;
use fusenet_server::http::key::{Credentials, KeyLevel, KeySource};
use fusenet_server::http::sab::{DiskSpace, Facts, StatusInput, Warning, WarningKind};

pub const FULL: &str = "0123456789abcdef0123456789abcdef";
pub const NZB: &str = "fedcba9876543210fedcba9876543210";
pub const FEED: &str = "feedfeedfeedfeedfeedfeedfeedfeed";
pub const PASSWORD: &str = "hunter2";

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
}

impl World {
    pub fn new(config: &str) -> Self {
        Self {
            settings: settings(config),
            status: StatusInput {
                uptime: Duration::from_secs(4 * 60 + 9),
                pid: 4242,
                paused: false,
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
            },
        }
    }

    pub fn facts(&self) -> Facts<'_> {
        Facts {
            settings: &self.settings,
            api_key: FULL,
            nzb_key: NZB,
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
