//! The settings as the server runs on them: a snapshot every request reads, and the live apply
//! of a changed file (HP15 of `docs/web-server/plan.md`).
//!
//! ```text
//!   ConfigFile ──apply──► Snapshot (keys, password hash, Host list, Settings) ──► RwLock<Arc<_>>
//!        │                      │
//!        │                      └─► Redactor: every secret value
//!        ├─ an enabled server ──► Engine::new ──► EngineSlot (once, for the process's life)
//!        ├─ a changed server list ──► Engine::set_servers, which checks it ──► ServerStatus::follow
//!        │                            (each job is given its servers but those that refused the login)
//!        └─ a changed rate_limit ──► Engine::set_rate_limit
//! ```
//!
//! The security keys of `[web]` apply at once, because a request reads the snapshot, and so do the
//! servers and `rate_limit` of an engine that exists (`Engine::set_servers` checks the servers,
//! and `set_rate_limit`: the next job takes the servers, the running one keeps the list it was
//! given). `listen`, `url_base` and `data_dir` are fixed when the process starts, and so is
//! `work_dir` once an engine exists (HP15), and so are servers the engine refuses: a change to
//! them is saved, and [`Live::restart_pending`] says the process has not caught up.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use fusenet::{ByteRate, Engine};
use fusenet_config::toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, value};
use fusenet_config::{ConfigError, ConfigFile, EngineConfig, Secret, Settings};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::config_edit::{put, put_secret};
use crate::domain::NzoId;
use crate::domain::appsync;
use crate::http::auth::Keys;
use crate::http::auth::host::HostPolicy;
use crate::redact::Redactor;
use crate::server_status::{NewsServer, ServerStatus};

/// The address a first run listens on, and the server when the file names none.
pub const DEFAULT_LISTEN: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 7272);

/// The categories a data directory is seeded with once: name, and the Newznab category each
/// covers.
const SEEDED_CATEGORIES: [(&str, u32); 3] = [("tv", 5000), ("movies", 2000), ("music", 3000)];

/// What a first run writes to a config file that is missing. `fusenet-config` adds the keys.
pub fn first_run_text(listen: SocketAddr) -> String {
    format!(
        "# fusenet's settings. `fusenet serve` edits this file and keeps your comments.\n\n[web]\nlisten = \"{listen}\"\n"
    )
}

/// Adds the `tv`, `movies` and `music` categories that the file does not have already, each with
/// its folder named like it. Run once per data directory (`meta.categories_seeded`): a user who
/// deletes them does not get them back.
pub fn seed_categories(document: &mut DocumentMut) {
    for (name, newznab) in SEEDED_CATEGORIES {
        ensure_category(document, name, &[newznab]);
    }
}

/// Adds the category `name`, with its folder named like it and covering the Newznab categories
/// `newznab`, unless the file has one of that name in any case already.
pub fn ensure_category(document: &mut DocumentMut, name: &str, newznab: &[u32]) {
    let Some(categories) = document
        .entry("category")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
    else {
        return;
    };
    let present = categories.iter().any(|table| {
        table
            .get("name")
            .and_then(|value| value.as_str())
            .is_some_and(|have| have.eq_ignore_ascii_case(name))
    });
    if present {
        return;
    }
    let mut table = Table::new();
    table["name"] = value(name);
    table["dir"] = value(name);
    let mut numbers = Array::new();
    for number in newznab {
        numbers.push(i64::from(*number));
    }
    table["newznab"] = value(numbers);
    categories.push(table);
}

/// Sets `[series] category` to `name`, a category the file has.
pub fn set_series_category(document: &mut DocumentMut, name: &str) {
    if let Some(series) = table(document, "series") {
        put(series, "category", name.into());
    }
}

/// What Settings, Movies changes of `[movies]`. What is `None` stays as it is.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MoviesChange {
    /// The category, one the file has.
    pub category: Option<String>,
    /// The region, two letters.
    pub region: Option<String>,
    /// The key of TMDB, in place of the one there is, wherever that comes from. Empty takes the
    /// key out.
    pub api_key: Option<String>,
}

/// Changes `[movies]` as `change` says.
pub fn set_movies(document: &mut DocumentMut, change: &MoviesChange) {
    let Some(movies) = table(document, "movies") else {
        return;
    };
    for (key, given) in [("category", &change.category), ("region", &change.region)] {
        if let Some(text) = given {
            put(movies, key, text.as_str().into());
        }
    }
    put_secret(movies, "api_key", change.api_key.as_deref());
    if change.api_key.as_deref() == Some("") {
        movies.remove("api_key");
    }
}

/// The table `name`, made when the file has none.
fn table<'a>(document: &'a mut DocumentMut, name: &str) -> Option<&'a mut dyn TableLike> {
    document
        .entry(name)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
}

/// A rate as a person writes it and `parse_rate` reads it back to the same bytes: in the largest
/// unit that divides it exactly (`2MiB/s`, `5MB/s`), and plain bytes when no unit does.
pub fn rate_text(rate: ByteRate) -> String {
    const UNITS: [(&str, u64); 6] = [
        ("GiB/s", 1 << 30),
        ("GB/s", 1_000_000_000),
        ("MiB/s", 1 << 20),
        ("MB/s", 1_000_000),
        ("KiB/s", 1 << 10),
        ("KB/s", 1_000),
    ];
    let bytes = rate.bytes_per_second();
    UNITS
        .iter()
        .find(|(_, size)| bytes.is_multiple_of(*size))
        .map_or_else(
            || bytes.to_string(),
            |(unit, size)| format!("{}{unit}", bytes / size),
        )
}

/// Sets the file's `rate_limit` to `rate`, or takes it out for no limit, which is what the speed
/// limit of the SABnzbd API writes. The engine takes it up when the writer applies the file.
pub fn set_rate_limit(document: &mut DocumentMut, rate: Option<ByteRate>) {
    match rate {
        Some(rate) => document["rate_limit"] = value(rate_text(rate)),
        None => {
            document.remove("rate_limit");
        }
    }
}

/// The folders the setup page starts with: the Docker layout when `/downloads`
/// exists, else folders under the data directory.
pub fn default_folders(data_dir: &Path) -> (PathBuf, PathBuf) {
    default_folders_under(Path::new("/downloads"), data_dir)
}

fn default_folders_under(downloads: &Path, data_dir: &Path) -> (PathBuf, PathBuf) {
    if downloads.is_dir() {
        (downloads.join("incomplete"), downloads.join("complete"))
    } else {
        (data_dir.join("incomplete"), data_dir.join("complete"))
    }
}

/// The folders of the downloader, as the absolute paths the SABnzbd API reports them as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `work_dir`, where jobs in progress live.
    pub work: PathBuf,
    /// `[downloads] complete_dir`, where finished jobs go.
    pub complete: PathBuf,
    /// `[downloads] watch_dir`, where NZBs are dropped to be added: `None` when the file names none.
    pub watch: Option<PathBuf>,
    /// `[downloads] scripts_dir`, the only place a job's script is looked for: `None` when the
    /// file names none.
    pub scripts: Option<PathBuf>,
}

impl Dirs {
    /// What `file` says. A folder it leaves out, or one that cannot be worked out, is the
    /// setup page's default under the data directory, so the API always has a path to name.
    pub(crate) fn read(file: &ConfigFile) -> Self {
        let (default_work, default_complete) = default_folders(file.data_dir());
        let work = file.work_dir().unwrap_or(default_work);
        let complete = file
            .settings()
            .downloads
            .complete_dir
            .as_deref()
            .and_then(|dir| file.path_in_file(dir).ok())
            .unwrap_or(default_complete);
        let watch = file
            .settings()
            .downloads
            .watch_dir
            .as_deref()
            .and_then(|dir| file.path_in_file(dir).ok())
            .map(absolute);
        let scripts = file
            .settings()
            .downloads
            .scripts_dir
            .as_deref()
            .and_then(|dir| file.path_in_file(dir).ok())
            .map(absolute);
        Self {
            work: absolute(work),
            complete: absolute(complete),
            watch,
            scripts,
        }
    }
}

/// `path` from the working directory, which an unreadable working directory leaves as it was.
fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// Everything a request needs of the settings, resolved once when the file is read: the secrets
/// are read from wherever their sources put them, and the `Host` allow-list is built.
#[derive(Debug)]
pub struct Snapshot {
    /// The settings as parsed.
    pub settings: Settings,
    /// The API keys.
    pub keys: Keys,
    /// The UI password's hash. `None` until a password is set, which is the first-run state.
    pub password_hash: Option<Secret>,
    /// The names a request may be addressed to when its address is what lets it in.
    pub hosts: HostPolicy,
    /// Where jobs in progress and finished jobs are.
    pub dirs: Dirs,
    /// Each indexer's key by its id, wherever its source puts it. An indexer whose key cannot
    /// be read has none here, and is asked without one.
    pub indexer_keys: BTreeMap<u16, Secret>,
    /// Each `[[app]]`'s key by the app's name, wherever its source puts it. An app whose key
    /// cannot be read has none here, and a sync of it says so.
    pub app_keys: BTreeMap<String, Secret>,
    /// What the sync of each `[[app]]` is made from, by the app's name, as a digest. It differs
    /// between two snapshots exactly when the apps need looking at again.
    pub app_inputs: BTreeMap<String, [u8; 32]>,
    /// The operator's key of TMDB, wherever its source puts it.
    pub movies_key: Option<Secret>,
    /// The secrets of each `[[notify]]` by its name and their keys (`user_key`), wherever their
    /// sources put them. One whose source gives nothing has none.
    pub notify_secrets: BTreeMap<(String, &'static str), Secret>,
    pub(crate) subscriptions: BTreeMap<String, crate::store::NoticeSubscription>,
    /// Each `[[server]]`'s password by its position in the file, wherever its source puts it. A
    /// server with no password, or one whose source gives nothing, has none. A test of a server
    /// with a masked password reads it through [`Snapshot::kept`].
    pub server_passwords: Vec<Option<Secret>>,
    /// Changes when a key or the password hash does.
    credentials: [u8; 32],
    /// Which apply of the live settings made this snapshot: 0 for the one fusenet started with.
    generation: u64,
}

impl Snapshot {
    /// Reads `file`'s settings and secrets.
    pub fn read(file: &ConfigFile) -> Result<Self, ConfigError> {
        let settings = file.settings().clone();
        let keys = Keys::read(file)?;
        let password_hash = file.web_secret(fusenet_config::WebSecret::PasswordHash)?;
        let mut names = machine_names();
        names.extend(
            settings
                .web
                .public_url
                .iter()
                .map(|url| url.host().to_owned()),
        );
        names.extend(
            settings
                .apps
                .iter()
                .map(|app| app.fusenet_url.host().to_owned()),
        );
        let hosts = HostPolicy::new(names, &settings.web.allowed_hosts);
        let dirs = Dirs::read(file);
        let indexer_keys = settings
            .indexers
            .iter()
            .filter_map(|indexer| {
                let source = indexer.api_key.as_ref()?;
                let key = file.secret("[[indexer]]", "api_key", source).ok()?;
                Some((indexer.id.get(), key))
            })
            .collect();
        let app_keys: BTreeMap<String, Secret> = settings
            .apps
            .iter()
            .filter_map(|app| {
                let source = app.api_key.as_ref()?;
                let key = file.secret("[[app]]", "api_key", source).ok()?;
                Some((app.name.clone(), key))
            })
            .collect();
        let app_inputs = settings
            .apps
            .iter()
            .map(|app| {
                let inputs = appsync::inputs(
                    app,
                    app_keys.get(&app.name).map(Secret::expose),
                    &settings.indexers,
                    keys.api_key(),
                    keys.feed_key(),
                );
                (app.name.clone(), inputs)
            })
            .collect();
        let movies_key = settings
            .movies
            .api_key
            .as_ref()
            .and_then(|source| file.secret("[movies]", "api_key", source).ok());
        let notify_secrets = settings
            .notify
            .iter()
            .flat_map(|to| to.transport.secrets().map(move |secret| (to, secret)))
            .filter_map(|(to, (key, source))| {
                let secret = file.secret("[[notify]]", key, source).ok()?;
                Some(((to.name.clone(), key), secret))
            })
            .collect();
        let subscriptions = settings
            .notify
            .iter()
            .filter(|to| to.enabled)
            .map(|to| {
                let recipient = crate::notify::transport::recipient(&settings, &notify_secrets, to);
                (
                    to.name.clone(),
                    crate::store::NoticeSubscription {
                        kinds: to.events.clone(),
                        recipient,
                    },
                )
            })
            .collect();
        let server_passwords = settings
            .servers
            .iter()
            .map(|server| {
                let source = server.password.as_ref()?;
                file.secret("[[server]]", "password", source).ok()
            })
            .collect();
        let mut digest = Sha256::new();
        for secret in keys.secrets().chain(password_hash.as_ref()) {
            digest.update(secret.expose().len().to_le_bytes());
            digest.update(secret.expose().as_bytes());
        }
        Ok(Self {
            settings,
            keys,
            password_hash,
            hosts,
            dirs,
            indexer_keys,
            app_keys,
            app_inputs,
            movies_key,
            notify_secrets,
            subscriptions,
            server_passwords,
            credentials: digest.finalize().into(),
            generation: 0,
        })
    }

    /// The indexer with this id and its key, if the settings have it.
    pub fn indexer(&self, id: u16) -> Option<(&fusenet_config::Indexer, Option<&str>)> {
        let indexer = self.settings.indexers.iter().find(|i| i.id.get() == id)?;
        Some((indexer, self.indexer_keys.get(&id).map(Secret::expose)))
    }

    /// Whether the first password has been set. Until then the setup token is the only way in
    /// to the UI.
    pub fn password_set(&self) -> bool {
        self.password_hash.is_some()
    }

    /// A digest of every key and of the password hash, to tell whether any changed. It is not
    /// the secrets and not reversible, and it is what the data directory remembers between runs.
    pub fn credentials_digest(&self) -> [u8; 32] {
        self.credentials
    }
}

/// The names this machine goes by: its hostname, and `$HOSTNAME` when that differs.
fn machine_names() -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(name) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        names.push(name.trim().to_owned());
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        names.push(name);
    }
    names
}

/// The server's one engine, empty until the settings hold an enabled `[[server]]`. Once it is
/// filled it stays: the `Engine` lives for the process (HP1), and dropping the last clone would
/// abort jobs.
#[derive(Debug, Clone)]
pub struct EngineSlot {
    policy: Arc<Mutex<crate::automation::Policy>>,
    pub(crate) automation: Arc<tokio::sync::Mutex<crate::automation::DailyBackup>>,
    pub(crate) schedule_changed: Arc<tokio::sync::Notify>,
    slot: Arc<watch::Sender<Option<Engine>>>,
    /// Counts the times the settings' servers were replaced.
    servers: Arc<watch::Sender<u64>>,
}

impl Default for EngineSlot {
    fn default() -> Self {
        Self {
            policy: Arc::default(),
            automation: Arc::default(),
            schedule_changed: Arc::default(),
            slot: Arc::new(watch::Sender::new(None)),
            servers: Arc::new(watch::Sender::new(0)),
        }
    }
}

impl EngineSlot {
    pub(crate) fn zone(&self) -> crate::automation::zone::Zone {
        self.policy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .zone
            .clone()
    }

    pub(crate) fn policy(&self) -> crate::automation::Policy {
        self.policy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The engine, if there is one.
    pub fn get(&self) -> Option<Engine> {
        self.slot.borrow().clone()
    }

    /// Says the settings' servers were replaced. The dispatcher probes a queue that is held for
    /// the servers at once, with the new list.
    pub fn servers_changed(&self) {
        self.servers
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// A receiver that wakes each time [`servers_changed`](Self::servers_changed) is called.
    pub fn subscribe_servers(&self) -> watch::Receiver<u64> {
        self.servers.subscribe()
    }

    /// A receiver that wakes when the engine arrives, for the dispatcher to wait on.
    pub fn subscribe(&self) -> watch::Receiver<Option<Engine>> {
        self.slot.subscribe()
    }

    /// Puts `engine` in the slot unless it holds one already, and wakes whoever waits on the slot.
    /// Says whether it did. The settings call it when they build the engine, and so can a test that
    /// brings its own.
    pub fn fill(&self, engine: Engine) -> bool {
        self.slot.send_if_modified(|slot| {
            let empty = slot.is_none();
            if empty {
                *slot = Some(engine);
            }
            empty
        })
    }
}

/// Which of the keys that apps and clients hold changed between two settings.
///
/// The full key and the feed key are what the apps of `[[app]]` hold (HP15: a change of either
/// re-syncs every app), and the NZB key is what a SABnzbd client may hold. `prowlarr_api_key` is
/// not here: fusenet gives it to nobody, so a change of it ends sessions and nothing else.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeysChanged {
    /// `api_key`.
    pub full: bool,
    /// `nzb_key`.
    pub nzb: bool,
    /// `feed_key`.
    pub feed: bool,
}

impl KeysChanged {
    /// What `next` has that `previous` did not.
    pub fn between(previous: &Keys, next: &Keys) -> Self {
        Self {
            full: previous.api_key() != next.api_key(),
            nzb: previous.nzb_key() != next.nzb_key(),
            feed: previous.feed_key() != next.feed_key(),
        }
    }

    /// Whether any of the three changed.
    pub fn any(self) -> bool {
        self.full || self.nzb || self.feed
    }
}

/// What applying a file changed that the caller must follow up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    /// A key or the password changed since the last apply: every session ends.
    pub credentials_changed: bool,
    /// This apply built the engine.
    pub engine_started: bool,
    /// Which of the keys that apps and clients hold changed with this apply, and no other apply
    /// says so again.
    pub keys: KeysChanged,
    /// Something an `[[app]]` is synced from changed: an app, its key, the full or feed key, or
    /// an indexer's number, name, state or priority.
    pub apps: bool,
}

/// The live settings: the snapshot, the redactor it feeds, the engine slot, and the status of the
/// news servers, which says the servers each job is given.
#[derive(Debug)]
pub struct Live {
    snapshot: RwLock<Arc<Snapshot>>,
    redactor: Redactor,
    engine: EngineSlot,
    status: ServerStatus,
    engine_error: Mutex<Option<String>>,
    /// A digest of the servers the engine has: what it was built with or last given.
    servers_with: Mutex<Option<[u8; 32]>>,
    /// Why the file says something the process has not taken up, in the words a page shows. Empty
    /// when the process is up to date.
    restart_causes: Mutex<Vec<String>>,
    /// How many times the settings were applied since the start.
    applies: AtomicU64,
    /// The last apply that added a restart cause, as [`Snapshot::generation`] counts.
    cause_added_at: AtomicU64,
    /// What the last try of each grabbing job came to, in words: live, and gone with the process.
    grab_notes: Mutex<HashMap<NzoId, String>>,
}

impl Live {
    pub(crate) fn install_policy(&self, next: crate::automation::Policy) -> bool {
        let mut policy = self
            .engine
            .policy
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *policy == next {
            return false;
        }
        let replace = policy.blocked != next.blocked;
        *policy = next;
        if let Some(engine) = self.engine.get() {
            let limit = policy.limit(self.snapshot().settings.rate_limit);
            if limit != engine.rate_limit() {
                engine.set_rate_limit(limit);
            }
        }
        drop(policy);
        if replace {
            self.engine.servers_changed();
        }
        true
    }

    /// The live settings of `file`, with its engine built if it has an enabled server. The
    /// secrets go to `redactor` before this returns, so no line logged afterwards can show them.
    pub fn start(file: &ConfigFile, redactor: Redactor) -> Result<Self, ConfigError> {
        let snapshot = Arc::new(Snapshot::read(file)?);
        let live = Self {
            snapshot: RwLock::new(snapshot),
            redactor,
            status: ServerStatus::default(),
            engine: EngineSlot::default(),
            engine_error: Mutex::new(None),
            servers_with: Mutex::new(None),
            restart_causes: Mutex::new(Vec::new()),
            applies: AtomicU64::new(0),
            cause_added_at: AtomicU64::new(0),
            grab_notes: Mutex::default(),
        };
        live.redactor.replace(secret_values(file));
        if let Err(error) = live.give_servers(file) {
            tracing::warn!(%error, "the servers in the settings cannot be used");
        }
        live.fill_engine(file);
        Ok(live)
    }

    /// Remembers what the last try of the grabbing job `id` came to, or forgets it for `None`.
    pub fn note_grab(&self, id: &NzoId, note: Option<String>) {
        let mut notes = self
            .grab_notes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match note {
            Some(note) => {
                notes.insert(id.clone(), note);
            }
            None => {
                notes.remove(id);
            }
        }
    }

    /// What the last try of each grabbing job came to.
    pub fn grab_notes(&self) -> HashMap<NzoId, String> {
        self.grab_notes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The settings a request should read.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// The set of secret values every log line is passed through.
    pub fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    /// The engine slot.
    pub fn engine(&self) -> &EngineSlot {
        &self.engine
    }

    /// What each news server's health is, which decides the servers each job logs in to.
    pub fn server_status(&self) -> &ServerStatus {
        &self.status
    }

    /// Why the engine could not be built from the settings, if that is why it is empty, or why the
    /// engine could not take what the file says now.
    pub fn engine_error(&self) -> Option<String> {
        self.engine_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the file now says something the running process cannot take up: another
    /// `work_dir` than its engine works in, or servers the engine refused.
    pub fn restart_pending(&self) -> bool {
        !self.restart_causes().is_empty()
    }

    /// Why a restart is wanted: "The folder for downloads in progress changes to /x after a
    /// restart." One sentence for each cause.
    pub fn restart_causes(&self) -> Vec<String> {
        self.restart_causes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether an apply since `snapshot` added a restart cause: a save that the request judged by
    /// `snapshot` made, unless another apply came between.
    pub fn restart_added_since(&self, snapshot: &Snapshot) -> bool {
        self.cause_added_at.load(Ordering::Acquire) > snapshot.generation
    }

    /// Takes `file` as the settings. On an error the old settings stay.
    pub fn apply(&self, file: &ConfigFile) -> Result<Applied, ConfigError> {
        Ok(self.install(file, Snapshot::read(file)?))
    }

    pub(crate) fn install(&self, file: &ConfigFile, mut next: Snapshot) -> Applied {
        next.generation = self.applies.fetch_add(1, Ordering::AcqRel) + 1;
        let generation = next.generation;
        let next = Arc::new(next);
        self.redactor.replace(secret_values(file));
        let previous = std::mem::replace(
            &mut *self
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner),
            Arc::clone(&next),
        );
        // The status has its servers before the slot is filled: a dispatcher that finds an
        // engine reads an empty status as every server having refused the login.
        if self.engine.get().is_none()
            && let Err(error) = self.give_servers(file)
        {
            tracing::debug!(%error, "the servers in the settings cannot be used yet");
        }
        let engine_started = self.fill_engine(file);
        if !engine_started && let Some(engine) = self.engine.get() {
            self.follow(file, &engine, generation);
        }
        Applied {
            credentials_changed: previous.credentials != next.credentials,
            engine_started,
            keys: KeysChanged::between(&previous.keys, &next.keys),
            apps: previous.app_inputs != next.app_inputs,
        }
    }

    /// Builds the engine into the slot when it is empty and the file has an enabled server.
    /// Says whether it did.
    fn fill_engine(&self, file: &ConfigFile) -> bool {
        if self.engine.get().is_some() || !file.settings().servers.iter().any(|s| s.enabled) {
            return false;
        }
        let built = file
            .engine_config()
            .map_err(|error| error.to_string())
            .and_then(|config| Engine::new(config.config).map_err(|error| error.to_string()));
        let mut error = self
            .engine_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match built {
            Ok(engine) => {
                *error = None;
                *self
                    .servers_with
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = servers_digest(file).ok();
                self.restart_causes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
                let policy = self
                    .engine
                    .policy
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                engine.set_rate_limit(policy.limit(file.settings().rate_limit));
                self.engine.fill(engine)
            }
            Err(reason) => {
                tracing::warn!(%reason, "the engine could not be built from the servers in the settings");
                *error = Some(reason);
                false
            }
        }
    }

    /// Gives an engine that exists what the file says now: its `rate_limit` at once, and, when the
    /// enabled servers differ from the ones it has, the new list for the next job. What it cannot
    /// take is saved all the same, with the reason in [`engine_error`](Self::engine_error), and
    /// waits for a restart as `work_dir` does.
    fn follow(&self, file: &ConfigFile, engine: &Engine, generation: u64) {
        let mut causes = Vec::new();
        let mut problem = None;
        match file.work_dir() {
            Ok(dir) if dir != engine.work_dir() => causes.push(format!(
                "The folder for downloads in progress changes to {} after a restart.",
                dir.display()
            )),
            Ok(_) => {}
            Err(error) => {
                causes.push(format!(
                    "The folder for downloads in progress cannot be used: {error}"
                ));
                problem = Some(error.to_string());
            }
        }
        let policy = self
            .engine
            .policy
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let limit = policy.limit(file.settings().rate_limit);
        if engine.rate_limit() != limit {
            engine.set_rate_limit(limit);
        }
        drop(policy);
        match (file.engine_config(), servers_digest(file)) {
            (Ok(built), Ok(digest)) => {
                let mut have = self
                    .servers_with
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if *have != Some(digest) {
                    match engine.set_servers(built.config.servers.clone()) {
                        Ok(()) => {
                            self.status.follow(news_servers(file, built));
                            *have = Some(digest);
                            self.engine.servers_changed();
                        }
                        Err(error) => {
                            causes.push(format!(
                                "The downloader refused the servers in the settings: {error}"
                            ));
                            problem.get_or_insert_with(|| error.to_string());
                        }
                    }
                }
            }
            (Err(error), _) | (_, Err(error)) => {
                causes.push(format!(
                    "The downloader refused the servers in the settings: {error}"
                ));
                problem.get_or_insert_with(|| error.to_string());
            }
        }
        *self
            .engine_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = problem;
        let mut had = self
            .restart_causes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if causes.iter().any(|cause| !had.contains(cause)) {
            self.cause_added_at.fetch_max(generation, Ordering::AcqRel);
        }
        *had = causes;
    }
}

impl Live {
    /// Gives the status of the news servers the enabled servers of `file`. An error, in words,
    /// is servers the settings cannot build, which keeps the list it had.
    fn give_servers(&self, file: &ConfigFile) -> Result<(), String> {
        let built = file.engine_config().map_err(|error| error.to_string())?;
        self.status.follow(news_servers(file, built));
        Ok(())
    }
}

/// The enabled servers of `file` as the engine connects to them, each under its name.
fn news_servers(file: &ConfigFile, built: EngineConfig) -> Vec<NewsServer> {
    built
        .servers
        .iter()
        .zip(built.config.servers)
        .filter_map(|(position, config)| {
            let name = file.settings().servers.get(*position)?.name.clone();
            Some(NewsServer::new(name, config))
        })
        .collect()
}

/// Every secret value in the file, resolved: what the redactor must never let through.
fn secret_values(file: &ConfigFile) -> Vec<String> {
    let settings = file.settings();
    let mut values = Vec::new();
    let mut add = |at: &str, key: &str, source: &Option<fusenet_config::SecretSource>| {
        if let Some(source) = source
            && let Ok(secret) = file.secret(at, key, source)
        {
            values.push(secret.expose().to_owned());
        }
    };
    for server in &settings.servers {
        add("[[server]]", "password", &server.password);
    }
    for indexer in &settings.indexers {
        add("[[indexer]]", "api_key", &indexer.api_key);
    }
    for app in &settings.apps {
        add("[[app]]", "api_key", &app.api_key);
    }
    add("[movies]", "api_key", &settings.movies.api_key);
    for to in &settings.notify {
        for (key, source) in to.transport.secrets() {
            add("[[notify]]", key, &Some(source.clone()));
        }
    }
    for which in fusenet_config::WebSecret::ALL {
        if let Ok(Some(secret)) = file.web_secret(which) {
            values.push(secret.expose().to_owned());
        }
    }
    values
}

/// A digest of the enabled servers with their resolved passwords: two applies with the same
/// digest give the engine the same list.
fn servers_digest(file: &ConfigFile) -> Result<[u8; 32], ConfigError> {
    let mut digest = Sha256::new();
    let mut put = |text: &str| {
        digest.update(text.len().to_le_bytes());
        digest.update(text.as_bytes());
    };
    for (position, server) in file
        .settings()
        .servers
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled)
    {
        let password = match &server.password {
            Some(source) => file
                .secret("[[server]]", "password", source)?
                .expose()
                .to_owned(),
            None => String::new(),
        };
        put(&format!(
            "{position} {} {} {} {} {:?} {password} {} {} {} {:?}",
            server.name,
            server.host,
            server.port,
            server.tls,
            server.username,
            server.connections,
            server.priority,
            server.pipeline_depth,
            server.ca_file,
        ));
    }
    Ok(digest.finalize().into())
}

#[cfg(test)]
mod tests {
    use fusenet_config::Settings;

    use super::*;

    #[test]
    fn a_rate_is_written_in_the_largest_unit_that_divides_it_and_reads_back_to_the_same_bytes() {
        for (bytes, text) in [
            (2_097_152, "2MiB/s"),
            (409_600, "400KiB/s"),
            (1_073_741_824, "1GiB/s"),
            (5_000_000, "5MB/s"),
            (400_000, "400KB/s"),
            (2_000_000_000, "2GB/s"),
            (1_234, "1234"),
            (1, "1"),
        ] {
            let rate = ByteRate::new(bytes).unwrap();
            assert_eq!(rate_text(rate), text, "{bytes}");
            assert_eq!(fusenet_config::parse_rate(text).unwrap(), rate, "{text}");
        }
    }

    fn categories(text: &str) -> Vec<(String, String, Vec<u32>)> {
        Settings::parse(text)
            .unwrap()
            .categories
            .into_iter()
            .map(|c| (c.name, c.dir.display().to_string(), c.newznab))
            .collect()
    }

    fn seeded(text: &str) -> String {
        let mut document: DocumentMut = text.parse().unwrap();
        seed_categories(&mut document);
        document.to_string()
    }

    #[test]
    fn a_file_with_no_categories_gets_tv_movies_and_music_with_their_newznab_numbers() {
        let text = seeded("# mine\n[web]\nlisten = \"0.0.0.0:7272\"\n");
        assert!(
            text.starts_with("# mine\n[web]\n"),
            "comments and order survive"
        );
        assert_eq!(
            categories(&text),
            [
                ("tv".into(), "tv".into(), vec![5000]),
                ("movies".into(), "movies".into(), vec![2000]),
                ("music".into(), "music".into(), vec![3000]),
            ]
        );
    }

    #[test]
    fn seeding_adds_only_the_categories_the_file_lacks_ignoring_case() {
        let text = seeded("[[category]]\nname = \"TV\"\ndir = \"shows\"\n");
        assert_eq!(
            categories(&text),
            [
                ("TV".into(), "shows".into(), vec![]),
                ("movies".into(), "movies".into(), vec![2000]),
                ("music".into(), "music".into(), vec![3000]),
            ]
        );
    }

    #[test]
    fn a_category_is_made_with_its_folder_and_newznab_number_unless_the_file_has_it_in_any_case() {
        let mut document: DocumentMut = "# mine\n[web]\nlisten = \"0.0.0.0:7272\"\n"
            .parse()
            .unwrap();
        ensure_category(&mut document, "Shows", &[5000]);
        ensure_category(&mut document, "shows", &[2000]);
        ensure_category(&mut document, "movies", &[2000]);
        let text = document.to_string();
        assert!(text.starts_with("# mine\n[web]\n"), "{text}");
        assert_eq!(
            categories(&text),
            [
                ("Shows".into(), "Shows".into(), vec![5000]),
                ("movies".into(), "movies".into(), vec![2000]),
            ]
        );
    }

    #[test]
    fn the_movies_table_is_made_and_changed_and_what_is_not_given_stays() {
        let set = |text: &str, change: MoviesChange| {
            let mut document: DocumentMut = text.parse().unwrap();
            set_movies(&mut document, &change);
            let text = document.to_string();
            Settings::parse(&text).unwrap();
            text
        };
        let made = set(
            "# mine\n[web]\n",
            MoviesChange {
                api_key: Some("k1".into()),
                ..MoviesChange::default()
            },
        );
        assert_eq!(made, "# mine\n[web]\n\n[movies]\napi_key = \"k1\"\n");
        let from_env = "[movies]\ncategory = \"films\" # here\napi_key_env = \"KEY\"\n";
        let region = MoviesChange {
            region: Some("GB".into()),
            category: Some("cinema".into()),
            api_key: None,
        };
        assert_eq!(
            set(from_env, region),
            "[movies]\ncategory = \"cinema\" # here\napi_key_env = \"KEY\"\nregion = \"GB\"\n"
        );
        for key in ["", "k2"] {
            let change = MoviesChange {
                api_key: Some(key.into()),
                ..MoviesChange::default()
            };
            let text = set(from_env, change);
            assert!(!text.contains("api_key_env"), "{text}");
            assert_eq!(text.contains("api_key"), !key.is_empty(), "{text}");
        }
    }

    #[test]
    fn seeding_twice_changes_nothing_the_second_time() {
        let once = seeded("[web]\nlisten = \"0.0.0.0:7272\"\n");
        assert_eq!(seeded(&once), once);
    }

    #[test]
    fn the_first_run_text_is_valid_settings_with_the_listen_address() {
        let listen: SocketAddr = "127.0.0.1:9000".parse().unwrap();
        let settings = Settings::parse(&first_run_text(listen)).unwrap();
        assert_eq!(settings.web.listen, Some(listen));
        assert!(settings.servers.is_empty());
        assert_eq!(DEFAULT_LISTEN.to_string(), "0.0.0.0:7272");
    }

    fn dirs_of(dir: &crate::store::testing::TempDir, text: &str) -> Dirs {
        let path = dir.path().join("conf/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        let env = fusenet_config::Env::fixed(Some(dir.path().join("home")), None, None);
        Dirs::read(&ConfigFile::open(path, env).unwrap())
    }

    #[test]
    fn the_two_folders_are_absolute_and_come_from_the_file_or_from_the_setup_default() {
        let dir = crate::store::testing::TempDir::new("dirs");
        let conf = dir.path().join("conf");
        let home = dir.path().join("home");
        let named = dirs_of(
            &dir,
            "work_dir = \"~/work\"\n[downloads]\ncomplete_dir = \"/srv/done\"\n",
        );
        assert_eq!(named.work, home.join("work"));
        assert_eq!(named.complete, PathBuf::from("/srv/done"));
        let relative = dirs_of(&dir, "[downloads]\ncomplete_dir = \"done\"\n");
        assert_eq!(
            relative.complete,
            conf.join("done"),
            "relative to the file, as every path of the file is"
        );
        assert_eq!(relative.work, home.join(".local/state/fusenet/work"));
        let neither = dirs_of(&dir, "");
        let (_, complete) = default_folders(&conf);
        assert_eq!(neither.complete, complete);
        let cwd = dirs_of(&dir, "work_dir = \"jobs\"\n");
        assert!(
            cwd.work.is_absolute() && cwd.work.ends_with("jobs"),
            "{cwd:?}"
        );
    }

    #[test]
    fn the_setup_folders_follow_the_docker_layout_when_downloads_exists_and_the_data_dir_if_not() {
        let dir = crate::store::testing::TempDir::new("folders");
        let data = dir.path().join("data");
        assert_eq!(
            default_folders_under(&dir.path().join("no-downloads"), &data),
            (data.join("incomplete"), data.join("complete"))
        );
        let downloads = dir.path().join("downloads");
        std::fs::create_dir(&downloads).unwrap();
        assert_eq!(
            default_folders_under(&downloads, &data),
            (downloads.join("incomplete"), downloads.join("complete"))
        );
    }
}
