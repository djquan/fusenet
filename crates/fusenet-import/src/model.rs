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

/// The kinds of setting an import replaces where the config differs, each on its own say-so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// The web UI's password and the keys of `[web]`.
    Secrets,
    /// `work_dir` and the folders of `[downloads]`.
    Folders,
    /// The categories.
    Categories,
    /// The limits and the other single settings of `[downloads]`.
    Downloads,
    /// The servers, the indexers and the apps.
    Sources,
}

impl Group {
    /// Every group, in the order the Import page lists them.
    pub const ALL: [Self; 5] = [
        Self::Secrets,
        Self::Folders,
        Self::Categories,
        Self::Downloads,
        Self::Sources,
    ];

    /// What the Import page calls it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Secrets => "Password and keys",
            Self::Folders => "Folders",
            Self::Categories => "Categories",
            Self::Downloads => "Downloads settings",
            Self::Sources => "Servers, indexers and apps",
        }
    }
}

/// Which groups an import replaces where the config holds something else: `--replace` is
/// [`Replace::ALL`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Replace {
    pub secrets: bool,
    pub folders: bool,
    pub categories: bool,
    pub downloads: bool,
    pub sources: bool,
}

impl Replace {
    /// Nothing: what differs is left as the config has it.
    pub const NONE: Self = Self {
        secrets: false,
        folders: false,
        categories: false,
        downloads: false,
        sources: false,
    };

    /// Everything that differs.
    pub const ALL: Self = Self {
        secrets: true,
        folders: true,
        categories: true,
        downloads: true,
        sources: true,
    };

    /// Whether what differs in `group` is replaced.
    pub fn allows(self, group: Group) -> bool {
        match group {
            Group::Secrets => self.secrets,
            Group::Folders => self.folders,
            Group::Categories => self.categories,
            Group::Downloads => self.downloads,
            Group::Sources => self.sources,
        }
    }

    /// The same, with `group` replaced or not as `on` says.
    #[must_use]
    pub fn with(mut self, group: Group, on: bool) -> Self {
        *match group {
            Group::Secrets => &mut self.secrets,
            Group::Folders => &mut self.folders,
            Group::Categories => &mut self.categories,
            Group::Downloads => &mut self.downloads,
            Group::Sources => &mut self.sources,
        } = on;
        self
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

impl Setting {
    /// The group whose say-so replaces it.
    pub fn group(&self) -> Group {
        match self {
            Self::WorkDir(_) | Self::CompleteDir(_) | Self::WatchDir(_) | Self::ScriptsDir(_) => {
                Group::Folders
            }
            _ => Group::Downloads,
        }
    }

    /// What the Import page calls it: the name of its field in Settings, Downloads.
    pub fn label(&self) -> &'static str {
        setting_label(self.key()).unwrap_or("Setting")
    }

    /// The value in the Import page's words: `Keep 500 jobs`, `50 MiB/s`, `Add it paused`.
    pub fn shown(&self) -> String {
        shown_setting(self.key(), &self.text())
    }
}

/// The field of Settings, Downloads that holds the setting `key` of `config.toml`.
pub fn setting_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "work_dir" => "Downloads in progress",
        "complete_dir" => "Finished downloads",
        "watch_dir" => "Watched folder",
        "scripts_dir" => "Scripts folder",
        "rate_limit" => "Speed limit",
        "bandwidth_max" => "Line speed",
        "download_free" => "Keep disk free",
        "permissions" => "Permissions of finished jobs",
        "no_dupes" => "Duplicates",
        "history_retention" => "History",
        _ => return None,
    })
}

/// The value `text` that `config.toml` gives the setting `key`, in the Import page's words.
pub fn shown_setting(key: &str, text: &str) -> String {
    match key {
        "no_dupes" => match text {
            "off" => "Add it",
            "discard" => "Discard it",
            "pause" => "Add it paused",
            "fail" => "Add it as a failure",
            "tag" => "Add it, labelled DUPLICATE",
            other => other,
        }
        .to_owned(),
        "history_retention" => match text.split_once(':') {
            Some(("number", count)) => format!("Keep {count} jobs"),
            Some(("days", count)) => format!("Keep {count} days"),
            _ if text == "all" => "Keep every job".to_owned(),
            _ => text.to_owned(),
        },
        "rate_limit" | "bandwidth_max" | "download_free" => {
            match text.find(|c: char| !c.is_ascii_digit() && c != '.') {
                Some(at) if at > 0 => format!("{} {}", &text[..at], text[at..].trim_start()),
                _ => text.to_owned(),
            }
        }
        _ => text.to_owned(),
    }
}

/// What the Import page calls a key of a `[[server]]`, `[[category]]`, `[[indexer]]` or
/// `[[app]]` table, in the middle of a sentence.
pub fn field_label(key: &str) -> &str {
    match key {
        "host" | "url" => "address",
        "tls" => "TLS",
        "username" => "user name",
        "enabled" => "on or off",
        "dir" => "folder",
        "pp" => "after downloading",
        "newznab" => "indexer categories",
        "api_path" => "API path",
        "api_key" => "API key",
        "allow_private" => "private addresses",
        "query_limit" => "search limit",
        "grab_limit" => "grab limit",
        "limits_unit" => "limits per",
        "additional_parameters" => "extra parameters",
        "fusenet_url" => "fusenet's address",
        other => other,
    }
}

/// A list as a sentence says it: `a`, `a and b`, `a, b and c`.
pub fn listed(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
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

/// Something the report says, in the words of the command line and in those of the Import page.
///
/// The command line names the keys of `config.toml` and its own flags, for someone who edits the
/// file; the page names what its own fields are called and says each thing as a sentence. It reads
/// as the command line's words wherever a `&str` is wanted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    /// For `fusenet import`: a clause, no full stop.
    pub cli: String,
    /// For the Import page: sentences, each with its full stop, and no key name or backtick.
    pub web: String,
}

impl Said {
    /// Words that differ between the two.
    pub fn new(cli: impl Into<String>, web: impl Into<String>) -> Self {
        Self {
            cli: cli.into(),
            web: web.into(),
        }
    }

    /// `self`, then `more`, as one thing said: clauses joined by `; ` on the command line,
    /// sentences on the page.
    #[must_use]
    pub fn and(self, more: Self) -> Self {
        let join = |a: String, b: String, between: &str| match (a.is_empty(), b.is_empty()) {
            (true, _) => b,
            (_, true) => a,
            _ => format!("{a}{between}{b}"),
        };
        Self {
            cli: join(self.cli, more.cli, "; "),
            web: join(self.web, more.web, " "),
        }
    }
}

/// Words that need no other form on the page than a sentence of them: no key, no backtick.
impl From<String> for Said {
    fn from(text: String) -> Self {
        let web = sentence(&text);
        Self { cli: text, web }
    }
}

impl From<&str> for Said {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

impl std::ops::Deref for Said {
    type Target = str;

    fn deref(&self) -> &str {
        &self.cli
    }
}

impl std::borrow::Borrow<str> for Said {
    fn borrow(&self) -> &str {
        &self.cli
    }
}

impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.cli)
    }
}

/// `text` as a sentence: its first letter a capital (fusenet's name stays as it is written),
/// and a full stop at its end.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = if text.starts_with("fusenet") {
        text.to_owned()
    } else {
        first.to_uppercase().chain(chars).collect()
    };
    if !out.ends_with(['.', '?', '!']) {
        out.push('.');
    }
    out
}

/// One thing in the source: taken, or left behind with the reason.
#[derive(Debug, Clone)]
pub struct Found {
    pub kind: Kind,
    pub name: String,
    /// Things to say about it in the report when it is taken: what of it was left behind.
    pub notes: Vec<Said>,
    /// The key of the source a setting was read from, which the command line names.
    pub from: Option<String>,
    pub what: What,
}

/// Whether an item can be taken.
#[derive(Debug, Clone)]
pub enum What {
    Take(Intent),
    Skip(Said),
}

impl Found {
    /// An item to take.
    pub fn take(kind: Kind, name: impl Into<String>, intent: Intent) -> Self {
        Self {
            kind,
            name: name.into(),
            notes: Vec::new(),
            from: None,
            what: What::Take(intent),
        }
    }

    /// An item that cannot be taken.
    pub fn skip(kind: Kind, name: impl Into<String>, reason: impl Into<Said>) -> Self {
        Self {
            kind,
            name: name.into(),
            notes: Vec::new(),
            from: None,
            what: What::Skip(reason.into()),
        }
    }

    /// Adds a note.
    pub fn note(mut self, note: impl Into<Said>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Adds the notes, if any.
    pub fn notes(mut self, notes: Vec<Said>) -> Self {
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
pub fn unusable_key() -> Said {
    Said::new(
        "it is not 8 to 128 letters, digits, `-` and `_`, which is what a key sent in a URL can be",
        "It is not 8 to 128 letters, digits, dashes and underscores, which is what a key sent in an address can be.",
    )
}
