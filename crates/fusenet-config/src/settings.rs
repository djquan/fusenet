//! The settings the file holds, as typed values.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use fusenet::ByteRate;

use crate::error::ConfigError;
use crate::secret::{SecretSource, WebSecret};
use crate::units::ByteSize;
use crate::values::{Cidr, FileMode, HostPattern, HttpUrl, UrlBase};

macro_rules! choices {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident = $text:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        $vis enum $name {
            $( $(#[$variant_meta])* $variant ),+
        }

        impl $name {
            /// Every choice, in the order the file documents them.
            pub const ALL: &'static [Self] = &[ $( Self::$variant ),+ ];

            /// How the file writes this choice.
            pub fn name(self) -> &'static str {
                match self { $( Self::$variant => $text ),+ }
            }

            pub(crate) fn choose(key: &str, text: &str) -> Result<Self, String> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|choice| choice.name() == text)
                    .ok_or_else(|| {
                        let names: Vec<&str> = Self::ALL.iter().map(|c| c.name()).collect();
                        format!("`{key}` is `{text}`; it must be {}", names.join(", "))
                    })
            }
        }
    };
}

choices! {
    /// Who may use the UI without a password.
    #[derive(Default)]
    pub enum AuthMode {
        /// Everyone logs in. The default.
        #[default]
        Required = "required",
        /// A request from this machine, or from `local_networks`, needs no password.
        LocalBypass = "local_bypass",
        /// A reverse proxy in `trusted_proxies` says who the user is in `auth_header`.
        External = "external",
    }
}

choices! {
    /// What `no_dupes` does with a job that is a duplicate.
    #[derive(Default)]
    pub enum NoDupes {
        /// Add it normally. The default.
        #[default]
        Off = "off",
        /// Discard it.
        Discard = "discard",
        /// Add it paused.
        Pause = "pause",
        /// Add it as a failure.
        Fail = "fail",
        /// Add it and tag it.
        Tag = "tag",
    }
}

choices! {
    /// What an indexer's NZB links do.
    #[derive(Default)]
    pub enum DownloadMode {
        /// fusenet fetches the NZB and passes it on. The default.
        #[default]
        Proxy = "proxy",
        /// The link sent to the app points at the indexer.
        Redirect = "redirect",
    }
}

choices! {
    /// What an indexer's `query_limit` and `grab_limit` count per.
    #[derive(Default)]
    pub enum LimitsUnit {
        /// Per day. The default.
        #[default]
        Day = "day",
        /// Per hour.
        Hour = "hour",
    }
}

choices! {
    /// Which app an `[[app]]` is.
    pub enum AppKind {
        /// Sonarr.
        Sonarr = "sonarr",
        /// Radarr.
        Radarr = "radarr",
        /// Lidarr.
        Lidarr = "lidarr",
    }
}

choices! {
    /// Whether fusenet keeps an app's indexer and download client in step with its own.
    #[derive(Default)]
    pub enum SyncMode {
        /// Keep them in step. The default.
        #[default]
        Full = "full",
        /// Leave the app alone.
        Off = "off",
    }
}

choices! {
    /// What a notification is about, as a destination names the ones it wants.
    #[derive(PartialOrd, Ord)]
    pub enum NoticeKind {
        /// An episode is in the library.
        Episode = "episode",
        /// A movie is in the library.
        Movie = "movie",
        /// A download failed and nothing will try it again.
        Failed = "failed",
        /// A news server or an indexer stopped working, or works again.
        Stopped = "stopped",
        /// Something waits for a person: a full disk, refused settings, an app out of step.
        Attention = "attention",
        /// A download that was not for a watched show or movie finished.
        Finished = "finished",
    }
}

impl NoticeKind {
    /// What a destination wants when the file does not say.
    pub const DEFAULT: [Self; 4] = [Self::Episode, Self::Movie, Self::Failed, Self::Stopped];
}

choices! {
    /// The priority a category gives its jobs.
    #[derive(Default)]
    pub enum Priority {
        /// Whatever the job would have had without the category. The default.
        #[default]
        Default = "default",
        /// Below normal.
        Low = "low",
        /// Normal.
        Normal = "normal",
        /// Above normal.
        High = "high",
        /// Ahead of everything.
        Force = "force",
    }
}

/// How much work follows the download, SABnzbd's `pp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Pp {
    /// 0: download only.
    Download,
    /// 1: and repair.
    Repair,
    /// 2: and unpack.
    Unpack,
    /// 3: and delete what was unpacked.
    UnpackDelete,
}

impl Pp {
    /// The number the file and SABnzbd's API use, 0 to 3.
    pub fn number(self) -> u8 {
        match self {
            Self::Download => 0,
            Self::Repair => 1,
            Self::Unpack => 2,
            Self::UnpackDelete => 3,
        }
    }

    /// The level for a number 0 to 3.
    pub fn from_number(number: u8) -> Option<Self> {
        match number {
            0 => Some(Self::Download),
            1 => Some(Self::Repair),
            2 => Some(Self::Unpack),
            3 => Some(Self::UnpackDelete),
            _ => None,
        }
    }
}

/// How long finished jobs stay in history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HistoryRetention {
    /// For ever. The default.
    #[default]
    All,
    /// This many days after the job finished.
    Days(u32),
    /// The most recent this many jobs.
    Number(u32),
}

/// One news server.
#[derive(Debug, Clone)]
pub struct Server {
    /// A stable label for statistics and the UI. `host` when the file gives none.
    pub name: String,
    /// Whether the engine uses the server. A disabled server stays in the file.
    pub enabled: bool,
    /// A DNS name or an IP address. With TLS it is also the name the certificate must match.
    pub host: String,
    /// 563 with TLS and 119 without when the file gives none.
    pub port: u16,
    /// Implicit TLS. STARTTLS is not supported.
    pub tls: bool,
    /// The login's user name.
    pub username: Option<String>,
    /// The login's password.
    pub password: Option<SecretSource>,
    /// Connections to open to this server, at least 1.
    pub connections: u16,
    /// 0 is a primary server; higher numbers are asked only for what lower ones lack.
    pub priority: u8,
    /// `BODY` requests in flight per connection, 1 to the engine's maximum.
    pub pipeline_depth: u8,
    /// A PEM file of CA certificates that replaces the platform's roots for this server.
    pub ca_file: Option<PathBuf>,
}

/// `[web]`: how `fusenet serve` is reached and who may use it. Every key is optional, so a
/// file that has no `[web]` table holds the defaults.
#[derive(Debug, Clone, Default)]
pub struct Web {
    /// The address to listen on. The server picks one when the file gives none.
    pub listen: Option<SocketAddr>,
    /// Where every route is nested. The root by default.
    pub url_base: UrlBase,
    /// How links fusenet writes name it, when the request's `Host` is not right.
    pub public_url: Option<HttpUrl>,
    /// Where the database, the stored NZBs and `secrets.toml` live. The config file's
    /// directory when the file gives none.
    pub data_dir: Option<PathBuf>,
    /// The certificate and key `fusenet serve` answers HTTPS with. Plain HTTP when the file names
    /// none, which is what a reverse proxy in front of it wants.
    pub tls: Option<WebTls>,
    /// The full API key.
    pub api_key: Option<SecretSource>,
    /// The key of SABnzbd's level 1.
    pub nzb_key: Option<SecretSource>,
    /// The key of the Newznab feeds and download links.
    pub feed_key: Option<SecretSource>,
    /// The key of the calendar feed.
    pub calendar_key: Option<SecretSource>,
    /// A second full key, so an imported Prowlarr setup keeps working.
    pub prowlarr_api_key: Option<SecretSource>,
    /// The UI password's hash.
    pub password_hash: Option<SecretSource>,
    /// Who may use the UI without a password.
    pub auth: AuthMode,
    /// With `local_bypass`: the ranges whose peers skip the password.
    pub local_networks: Vec<Cidr>,
    /// With `external`: the header the proxy puts the user name in.
    pub auth_header: Option<String>,
    /// The reverse proxies whose forwarded headers are believed.
    pub trusted_proxies: Vec<Cidr>,
    /// Names added to the `Host` allow-list.
    pub allowed_hosts: Vec<HostPattern>,
}

/// The files of the server's own HTTPS: a PEM certificate chain, and the private key of its first
/// certificate. A relative path is relative to the config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebTls {
    /// `tls_cert_file`: the server's certificate first, then the intermediates that sign it.
    pub cert_file: PathBuf,
    /// `tls_key_file`: PKCS#8, SEC1 or PKCS#1, in PEM.
    pub key_file: PathBuf,
}

impl Web {
    /// Where the file says `which` is, if it says.
    pub fn secret(&self, which: WebSecret) -> Option<&SecretSource> {
        match which {
            WebSecret::ApiKey => &self.api_key,
            WebSecret::NzbKey => &self.nzb_key,
            WebSecret::FeedKey => &self.feed_key,
            WebSecret::CalendarKey => &self.calendar_key,
            WebSecret::ProwlarrApiKey => &self.prowlarr_api_key,
            WebSecret::PasswordHash => &self.password_hash,
        }
        .as_ref()
    }
}

/// How long a job's script may run when the file does not say.
pub const DEFAULT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// The longest `script_timeout` the file may set.
pub const MAX_SCRIPT_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// `[downloads]`: where finished jobs go and how duplicates, disks and history are handled.
#[derive(Debug, Clone)]
pub struct Downloads {
    /// Where finished jobs are published.
    pub complete_dir: Option<PathBuf>,
    /// Pause downloading when a disk has less free space than this.
    pub download_free: Option<ByteSize>,
    /// What 100 percent of the speed limit means.
    pub bandwidth_max: Option<ByteRate>,
    /// The post-processing level a job gets when nothing else says, 3 by default.
    pub default_pp: Pp,
    /// Rules for files of an unpack job.
    pub output_policy: fusenet::OutputPolicy,
    /// How the watcher names a video in an episode's season folder.
    pub episode_format: Option<fusenet::NamePattern>,
    /// How the watcher names a video inside a movie's library folder.
    pub movie_format: Option<fusenet::NamePattern>,
    /// Permission bits for a published folder and its files.
    pub permissions: Option<FileMode>,
    /// NZBs dropped in this folder are added.
    pub watch_dir: Option<PathBuf>,
    /// What to do with a duplicate.
    pub no_dupes: NoDupes,
    /// How long history is kept.
    pub history_retention: HistoryRetention,
    /// `addlocalfile` may read only under these directories.
    pub local_roots: Vec<PathBuf>,
    /// Private hosts the NZB key may make fusenet fetch from.
    pub addurl_allowed_hosts: Vec<HostPattern>,
    /// Where post-processing scripts are. Only the file sets it.
    pub scripts_dir: Option<PathBuf>,
    /// How long a job's script may run before it is killed and the job fails.
    pub script_timeout: Duration,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            complete_dir: None,
            download_free: None,
            bandwidth_max: None,
            default_pp: Pp::UnpackDelete,
            output_policy: fusenet::OutputPolicy::default(),
            episode_format: None,
            movie_format: None,
            permissions: None,
            watch_dir: None,
            no_dupes: NoDupes::default(),
            history_retention: HistoryRetention::default(),
            local_roots: Vec::new(),
            addurl_allowed_hosts: Vec::new(),
            scripts_dir: None,
            script_timeout: DEFAULT_SCRIPT_TIMEOUT,
        }
    }
}

/// The default `[series] category`.
pub const DEFAULT_SERIES_CATEGORY: &str = "series";

/// The default `[series] metadata_url`.
pub const DEFAULT_METADATA_URL: &str = "https://api.tvmaze.com";

/// How often the feeds are read for new episodes when the file does not say.
pub const DEFAULT_RSS_EVERY: Duration = Duration::from_secs(15 * 60);

/// The shortest `rss_every` the file may set.
pub const MIN_RSS_EVERY: Duration = Duration::from_secs(5 * 60);

/// The longest `rss_every` the file may set.
pub const MAX_RSS_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// `[series]`: where watched series are kept and how they are found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Series {
    /// The category a series' downloads go in, `series` by default. Its folder is the library
    /// the episodes are filed in.
    pub category: String,
    /// How often the indexers' feeds are read for new episodes, 5m to 24h.
    pub rss_every: Duration,
    /// Where TVmaze is, without a `/` at the end. Only the file sets it.
    pub metadata_url: String,
}

impl Default for Series {
    fn default() -> Self {
        Self {
            category: DEFAULT_SERIES_CATEGORY.to_owned(),
            rss_every: DEFAULT_RSS_EVERY,
            metadata_url: DEFAULT_METADATA_URL.to_owned(),
        }
    }
}

/// The default `[movies] category`. It is not `movies`, which a connected Radarr lists every job
/// of and tries to import.
pub const DEFAULT_MOVIES_CATEGORY: &str = "films";

/// The default `[movies] region`.
pub const DEFAULT_REGION: &str = "US";

/// The default `[movies] metadata_url`.
pub const DEFAULT_MOVIE_METADATA_URL: &str = "https://api.themoviedb.org";

/// `[movies]`: where watched movies are kept and how they are found.
#[derive(Debug, Clone)]
pub struct Movies {
    /// The category a movie's download goes in, `films` by default. Its folder is the library the
    /// movies are filed in.
    pub category: String,
    /// How often the indexers' feeds are read for wanted movies, 5m to 24h.
    pub rss_every: Duration,
    /// The operator's own key of TMDB's API (v3).
    pub api_key: Option<SecretSource>,
    /// The country whose release dates count, as ISO 3166 writes it in capitals: `US`.
    pub region: String,
    /// Where TMDB's API is, without a `/` at the end. Only the file sets it.
    pub metadata_url: String,
}

impl Default for Movies {
    fn default() -> Self {
        Self {
            category: DEFAULT_MOVIES_CATEGORY.to_owned(),
            rss_every: DEFAULT_RSS_EVERY,
            api_key: None,
            region: DEFAULT_REGION.to_owned(),
            metadata_url: DEFAULT_MOVIE_METADATA_URL.to_owned(),
        }
    }
}

/// A wall-clock minute written HH:MM, in the server’s schedule time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WallTime(i64);

impl WallTime {
    /// Reads exactly two decimal digits each for the hour and minute.
    pub fn parse(text: &str) -> Option<Self> {
        let (hour, minute) = text.split_once(':')?;
        if hour.len() != 2
            || minute.len() != 2
            || !hour
                .bytes()
                .chain(minute.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let hour = hour.parse::<i64>().ok()?;
        let minute = minute.parse::<i64>().ok()?;
        (hour < 24 && minute < 60).then_some(Self(hour * 60 + minute))
    }

    /// Minutes since midnight.
    pub fn minutes(self) -> i64 {
        self.0
    }
}

impl std::fmt::Display for WallTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:02}:{:02}", self.0 / 60, self.0 % 60)
    }
}

/// Recurring delivery preferences of a notification destination, in the server's schedule time zone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Delivery {
    /// Messages wait from the first minute up to (but excluding) the second.
    pub quiet: Option<(WallTime, WallTime)>,
    /// Collect eligible messages into one daily delivery at this minute.
    pub digest_at: Option<WallTime>,
}

impl Delivery {
    /// Validates the form or file's optional times before either is saved.
    pub fn parse(start: &str, end: &str, digest: &str) -> Result<Self, &'static str> {
        let quiet = match (start, end) {
            ("", "") => None,
            _ => {
                let start = WallTime::parse(start).ok_or("Quiet hours start · HH:MM required")?;
                let end = WallTime::parse(end).ok_or("Quiet hours end · HH:MM required")?;
                if start == end {
                    return Err("Quiet hours need different start and end times");
                }
                Some((start, end))
            }
        };
        let digest_at = if digest.is_empty() {
            None
        } else {
            Some(WallTime::parse(digest).ok_or("Daily digest · HH:MM required")?)
        };
        Ok(Self { quiet, digest_at })
    }
}

/// One `[[notify]]`: where notifications go, and which.
#[derive(Debug, Clone)]
pub struct Destination {
    /// Unique in the file, ignoring case.
    pub name: String,
    /// Whether anything is sent to it. One that is off stays in the file.
    pub enabled: bool,
    /// What it is told of, each once and in the order of [`NoticeKind::ALL`].
    pub events: Vec<NoticeKind>,
    /// Wait five more minutes for failed downloads and omit those since resolved.
    pub unresolved_only: bool,
    /// Recurring quiet hours and optional daily digest.
    pub delivery: Delivery,
    /// Hold messages until this Unix timestamp, if present.
    pub snooze_until: Option<i64>,
    /// How it is reached.
    pub transport: Transport,
}

choices! {
    /// Which service a `[[notify]]` sends through.
    pub enum TransportKind {
        /// Pushover.
        Pushover = "pushover",
        /// JSON POST.
        Webhook = "webhook",
        /// Discord webhook.
        Discord = "discord",
        /// Telegram Bot API.
        Telegram = "telegram",
        /// Plex library refresh.
        Plex = "plex",
    }
}

/// The service a destination is reached through, with what the service needs.
#[derive(Debug, Clone)]
pub enum Transport {
    /// Pushover.
    Pushover(Pushover),
    /// A JSON POST to a secret URL.
    Webhook {
        endpoint: SecretSource,
        allow_private: bool,
    },
    /// A Discord webhook URL includes its token.
    Discord {
        endpoint: SecretSource,
        allow_private: bool,
    },
    /// A bot and the one chat it writes to.
    Telegram {
        bot_token: SecretSource,
        chat_id: SecretSource,
        api_url: String,
    },
    /// A media server and one of its libraries.
    Plex {
        server_url: HttpUrl,
        section: u32,
        plex_token: SecretSource,
    },
}

/// Telegram's hosted API. The settings file can select a local Bot API server.
pub const DEFAULT_TELEGRAM_URL: &str = "https://api.telegram.org";

impl Transport {
    /// The service, without its configuration.
    pub fn kind(&self) -> TransportKind {
        match self {
            Self::Pushover(_) => TransportKind::Pushover,
            Self::Webhook { .. } => TransportKind::Webhook,
            Self::Discord { .. } => TransportKind::Discord,
            Self::Telegram { .. } => TransportKind::Telegram,
            Self::Plex { .. } => TransportKind::Plex,
        }
    }

    /// The secrets the service is given, each with its key.
    pub fn secrets(&self) -> impl Iterator<Item = (&'static str, &SecretSource)> {
        match self {
            Self::Pushover(to) => [
                Some(("user_key", &to.user_key)),
                Some(("app_token", &to.app_token)),
            ],
            Self::Webhook { endpoint, .. } | Self::Discord { endpoint, .. } => {
                [Some(("endpoint", endpoint)), None]
            }
            Self::Telegram {
                bot_token, chat_id, ..
            } => [Some(("bot_token", bot_token)), Some(("chat_id", chat_id))],
            Self::Plex { plex_token, .. } => [Some(("plex_token", plex_token)), None],
        }
        .into_iter()
        .flatten()
    }
}

/// The default `[pushover] url`.
pub const DEFAULT_PUSHOVER_URL: &str = "https://api.pushover.net";

/// `[pushover]`: the service every Pushover destination is reached through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushoverApi {
    /// Where its API is, without a `/` at the end. Only the file sets it.
    pub url: String,
}

impl Default for PushoverApi {
    fn default() -> Self {
        Self {
            url: DEFAULT_PUSHOVER_URL.to_owned(),
        }
    }
}

/// A Pushover user or group, and the application that writes to them.
#[derive(Debug, Clone)]
pub struct Pushover {
    /// The key of the user or the group.
    pub user_key: SecretSource,
    /// The token of the application the operator registered.
    pub app_token: SecretSource,
    /// The devices that show it, with a comma between them. Every one when the file names none.
    pub device: Option<String>,
    /// The sound it makes. The user's own default when the file names none.
    pub sound: Option<String>,
}

/// One `[[category]]`.
#[derive(Debug, Clone)]
pub struct Category {
    /// Case-insensitively unique. `*` is the category a job gets when none is asked for.
    pub name: String,
    /// The job folder's parent, below `complete_dir` when relative. The name when the file
    /// gives none; empty for `*`.
    pub dir: PathBuf,
    /// The level this category gives its jobs. `None` takes `*`'s, then `default_pp`.
    pub pp: Option<Pp>,
    /// The priority this category gives its jobs.
    pub priority: Priority,
    /// A script's file name in `scripts_dir`.
    pub script: Option<String>,
    /// The Newznab categories this one covers: 5000 covers 5xxx.
    pub newznab: Vec<u32>,
}

/// An indexer's stable number, 1 to 999.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IndexerId(u16);

impl IndexerId {
    /// The largest id: Prowlarr's app sync reads at most three digits.
    pub const MAX: u16 = 999;

    /// `None` unless `id` is 1 to 999.
    pub fn new(id: u16) -> Option<Self> {
        (1..=Self::MAX).contains(&id).then_some(Self(id))
    }

    /// The number.
    pub fn get(self) -> u16 {
        self.0
    }
}

/// One `[[indexer]]`: a Newznab indexer.
#[derive(Debug, Clone)]
pub struct Indexer {
    /// Unique in the file, and never given to another indexer.
    pub id: IndexerId,
    /// The name the UI shows.
    pub name: String,
    /// The indexer's base address.
    pub url: HttpUrl,
    /// The path of its API, `/api` by default.
    pub api_path: String,
    /// The indexer's key.
    pub api_key: Option<SecretSource>,
    /// Whether it is searched.
    pub enabled: bool,
    /// Whether it and its links may reach private addresses.
    pub allow_private: bool,
    /// Lower is tried first, 1 to 50, 25 by default.
    pub priority: u8,
    /// Queries per `limits_unit`. `None` is unlimited.
    pub query_limit: Option<u32>,
    /// Grabs per `limits_unit`. `None` is unlimited.
    pub grab_limit: Option<u32>,
    /// What the two limits count per.
    pub limits_unit: LimitsUnit,
    /// How long one request may take, 15 seconds by default.
    pub timeout: Duration,
    /// Extra query parameters, like `&extended=1`.
    pub additional_parameters: String,
    /// What the links to the app do.
    pub download: DownloadMode,
}

/// One `[[app]]`: Sonarr, Radarr or Lidarr, which fusenet connects itself to.
#[derive(Debug, Clone)]
pub struct App {
    /// Unique in the file.
    pub name: String,
    /// Which app it is.
    pub kind: AppKind,
    /// Where fusenet reaches the app.
    pub url: HttpUrl,
    /// The app's key.
    pub api_key: Option<SecretSource>,
    /// Where the app reaches fusenet.
    pub fusenet_url: HttpUrl,
    /// The category the app's downloads go in.
    pub category: String,
    /// Whether fusenet keeps the app in step.
    pub sync: SyncMode,
}

/// Everything the settings file says. A parsed `Settings` has passed every check that needs
/// nothing but its own text; what needs the environment, a file or the network is checked when
/// it is used. Every table but `[[server]]` is optional, so a file written for `fusenet
/// download` is a `Settings` too.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// Where jobs in progress live. A default under the state directory when the file gives
    /// none. `~` means the home directory.
    pub work_dir: Option<PathBuf>,
    /// Cap on the download speed, over every server.
    pub rate_limit: Option<ByteRate>,
    /// The news servers, in the file's order.
    pub servers: Vec<Server>,
    /// `[web]`.
    pub web: Web,
    /// `[downloads]`.
    pub downloads: Downloads,
    /// `[series]`.
    pub series: Series,
    /// `[movies]`.
    pub movies: Movies,
    /// Where notifications go, in the file's order.
    pub notify: Vec<Destination>,
    /// `[pushover]`.
    pub pushover: PushoverApi,
    /// The categories, in the file's order.
    pub categories: Vec<Category>,
    /// The indexers, in the file's order.
    pub indexers: Vec<Indexer>,
    /// The apps, in the file's order.
    pub apps: Vec<App>,
}

impl Settings {
    /// Parses and checks the text of a settings file. An unknown key is an error, so a typo
    /// cannot turn a setting off without a word. Nothing here reads the environment or a file.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        crate::raw::parse(text)
    }
}
