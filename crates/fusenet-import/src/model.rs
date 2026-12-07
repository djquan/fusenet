//! What an importer finds in its source, in fusenet's terms, before it is compared with the config.

use fusenet_config::{AppKind, LimitsUnit, NoDupes, Priority, Secret, WebSecret};

/// What sort of thing an item is, for the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A `[[server]]`.
    Server,
    /// A `[[category]]`.
    Category,
    /// An `[[indexer]]`.
    Indexer,
    /// An `[[app]]`.
    App,
    /// A key of `[web]`.
    Key,
    /// The password of the web UI.
    Password,
    /// A folder, a limit or another single setting.
    Setting,
    /// A part of the source that fusenet has no place for.
    Other,
}

impl Kind {
    /// How the report names it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Category => "category",
            Self::Indexer => "indexer",
            Self::App => "app",
            Self::Key => "key",
            Self::Password => "password",
            Self::Setting => "setting",
            Self::Other => "other",
        }
    }
}

/// A news server.
#[derive(Debug, Clone)]
pub struct ServerIntent {
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub tls: bool,
    pub username: Option<String>,
    pub password: Option<Secret>,
    pub connections: u16,
    pub priority: u8,
    pub enabled: bool,
}

/// A category.
#[derive(Debug, Clone)]
pub struct CategoryIntent {
    pub name: String,
    pub dir: Option<String>,
    pub pp: Option<u8>,
    pub priority: Priority,
    /// `None` leaves `script` out, which is the default of the category.
    pub script: Option<String>,
    pub newznab: Vec<u32>,
}

/// A Newznab indexer.
#[derive(Debug, Clone)]
pub struct IndexerIntent {
    /// The number the source gave it, when it is one fusenet can hold.
    pub wanted_id: Option<u16>,
    pub name: String,
    pub url: String,
    pub api_path: String,
    pub api_key: Option<Secret>,
    pub enabled: bool,
    pub allow_private: bool,
    pub priority: u8,
    pub query_limit: Option<u32>,
    pub grab_limit: Option<u32>,
    pub limits_unit: LimitsUnit,
    pub timeout_secs: Option<u32>,
    pub additional_parameters: String,
}

/// An app that gets indexers from the importer's source.
#[derive(Debug, Clone)]
pub struct AppIntent {
    pub name: String,
    pub kind: AppKind,
    pub url: String,
    pub api_key: Option<Secret>,
    pub fusenet_url: String,
    pub category: String,
    pub sync_full: bool,
}

/// A setting that is one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    /// `work_dir`.
    WorkDir(String),
    /// `[downloads] complete_dir`.
    CompleteDir(String),
    /// `[downloads] watch_dir`.
    WatchDir(String),
    /// `[downloads] scripts_dir`.
    ScriptsDir(String),
    /// `rate_limit`, a number of bytes a second.
    RateLimit(u64),
    /// `[downloads] bandwidth_max`, a number of bytes a second.
    BandwidthMax(u64),
    /// `[downloads] download_free`, a number of bytes.
    DownloadFree(u64),
    /// `[downloads] permissions`.
    Permissions(String),
    /// `[downloads] no_dupes`.
    NoDupes(NoDupes),
    /// `[downloads] history_retention`.
    HistoryRetention(String),
}

impl Setting {
    /// How the file writes the value.
    pub fn text(&self) -> String {
        match self {
            Self::WorkDir(text)
            | Self::CompleteDir(text)
            | Self::WatchDir(text)
            | Self::ScriptsDir(text)
            | Self::Permissions(text)
            | Self::HistoryRetention(text) => text.clone(),
            Self::RateLimit(bytes) | Self::BandwidthMax(bytes) => {
                format!("{}/s", format_bytes(*bytes))
            }
            Self::DownloadFree(bytes) => format_bytes(*bytes),
            Self::NoDupes(policy) => policy.name().to_owned(),
        }
    }

    /// The key, as the report names it.
    pub fn key(&self) -> &'static str {
        match self {
            Self::WorkDir(_) => "work_dir",
            Self::CompleteDir(_) => "complete_dir",
            Self::WatchDir(_) => "watch_dir",
            Self::ScriptsDir(_) => "scripts_dir",
            Self::RateLimit(_) => "rate_limit",
            Self::BandwidthMax(_) => "bandwidth_max",
            Self::DownloadFree(_) => "download_free",
            Self::Permissions(_) => "permissions",
            Self::NoDupes(_) => "no_dupes",
            Self::HistoryRetention(_) => "history_retention",
        }
    }
}

/// What the source wants in fusenet.
#[derive(Debug, Clone)]
pub enum Intent {
    Server(ServerIntent),
    Category(CategoryIntent),
    Indexer(IndexerIntent),
    App(AppIntent),
    Key(WebSecret, Secret),
    /// The UI password, in the clear until it is hashed.
    Password(Secret),
    Setting(Setting),
}

/// One thing in the source: taken, or left behind with the reason.
#[derive(Debug, Clone)]
pub struct Found {
    pub kind: Kind,
    pub name: String,
    /// Things to say about it in the report when it is taken: what of it was left behind.
    pub notes: Vec<String>,
    pub what: What,
}

/// Whether an item can be taken.
#[derive(Debug, Clone)]
pub enum What {
    Take(Intent),
    Skip(String),
}

impl Found {
    /// An item to take.
    pub fn take(kind: Kind, name: impl Into<String>, intent: Intent) -> Self {
        Self {
            kind,
            name: name.into(),
            notes: Vec::new(),
            what: What::Take(intent),
        }
    }

    /// An item that cannot be taken.
    pub fn skip(kind: Kind, name: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            kind,
            name: name.into(),
            notes: Vec::new(),
            what: What::Skip(reason.into()),
        }
    }

    /// Adds a note.
    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Adds the notes, if any.
    pub fn notes(mut self, notes: Vec<String>) -> Self {
        self.notes.extend(notes);
        self
    }
}

/// `1073741824` as `1GiB`: the largest unit that gives a whole number.
pub fn format_bytes(bytes: u64) -> String {
    for (unit, name) in [(1u64 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if bytes.is_multiple_of(unit) {
            return format!("{}{name}", bytes / unit);
        }
    }
    bytes.to_string()
}

/// Whether `key` may be one of fusenet's own keys: apps send it in a URL, so it is letters,
/// digits, `-` and `_`, and neither too short to guess nor long enough to be a mistake.
pub fn is_usable_key(key: &str) -> bool {
    (8..=128).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The reason a key is not taken, for the report.
pub const UNUSABLE_KEY: &str =
    "it is not 8 to 128 letters, digits, `-` and `_`, which is what a key sent in a URL can be";
