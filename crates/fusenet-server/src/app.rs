//! The server's shared state, which every handler reaches through one cheap clone.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use fusenet_config::UrlBase;
use tokio::sync::Semaphore;

use crate::add::{Adder, Wake};
use crate::apps::AppSync;
use crate::calendar::Feed;
use crate::config_writer::ConfigWriter;
use crate::dispatch::Dispatcher;
use crate::domain::Timestamp;
use crate::http::auth::password::Hasher;
use crate::http::auth::session;
use crate::http::auth::throttle::{FailureLog, LoginThrottle, Try};
use crate::http::key::{Credentials, KeyLevel, KeySource};
use crate::http::sab::server_test::AT_ONCE;
use crate::http::ui::Hub;
use crate::indexers::Indexers;
use crate::logging::Logs;
use crate::movies::Movies;
use crate::outbound::BuildError;
use crate::series::Series;
use crate::server_status::ServerStatus;
use crate::settings::{Live, Snapshot};
use crate::stop::StopRequest;
use crate::store::Store;
use crate::watch::ScanNow;

/// How long the System page goes on saying that forwarded headers were ignored.
const FORWARDED_FOR: Duration = Duration::from_secs(3600);

/// What the process was started with and cannot change while it runs (HP15: `listen`,
/// `url_base`, `data_dir`, the TLS files), and the two handles a request has on the process itself: its log and its stop.
#[derive(Debug, Clone)]
pub struct Startup {
    /// The config file in use.
    pub config_path: PathBuf,
    /// Where the listener is bound.
    pub listen: SocketAddr,
    /// The base every route is nested under.
    pub url_base: UrlBase,
    /// Whether the listener speaks TLS itself (`tls_cert_file` and `tls_key_file`).
    pub tls: bool,
    /// The data directory: the lock, the database, the NZB files, the log.
    pub data_dir: PathBuf,
    /// When the process began to start, which `fullstatus` counts its uptime from.
    pub started: Instant,
    /// The same moment on the wall clock, for the dates an API tells of it.
    pub started_at: Timestamp,
    /// The log: `showlog` reads the end of it and `purge_log_files` empties it.
    pub logs: Logs,
    /// The stop that `shutdown` and `restart` ask for.
    pub stop: StopRequest,
}

impl Startup {
    /// Where the files a request uploads are staged before the add takes them: the store's
    /// `nzb/tmp/`.
    pub fn upload_dir(&self) -> PathBuf {
        self.data_dir.join("nzb").join("tmp")
    }
}

/// Everything a handler needs. Cloning shares it.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    live: Arc<Live>,
    store: Store,
    adder: Adder,
    writer: ConfigWriter,
    dispatcher: Dispatcher,
    indexers: Indexers,
    apps: AppSync,
    series: Series,
    movies: Movies,
    server_status: ServerStatus,
    hasher: Hasher,
    hub: Hub,
    logins: Mutex<LoginThrottle>,
    forwarded: Mutex<Option<(IpAddr, Instant)>>,
    failures: Mutex<FailureLog>,
    calendar_failures: Mutex<FailureLog>,
    calendar: Feed,
    feeds: tokio::sync::Mutex<()>,
    manual_backup: tokio::sync::Mutex<()>,
    /// The places of the tests of a news server that may run at once.
    server_tests: Arc<Semaphore>,
    /// The news server's password the first-run page was sent and has not saved yet: the page
    /// shows the mask, and this is what the mask stands for until Save.
    setup_news_password: Mutex<Option<String>>,
    /// What `watched_now` asks the watcher of the watched folder with.
    scan_now: ScanNow,
    library_check: crate::collect::maintenance::Checks,
    startup: Startup,
}

/// A login or setup-token try that [`AppState::login_try`] let through. It is a failure, and is
/// written down once when it ends, unless it [succeeded](Self::succeeded).
#[must_use = "a try that is dropped is a failure"]
pub struct LoginTry {
    app: AppState,
    ip: IpAddr,
    what: &'static str,
    attempt: Option<Try>,
}

impl LoginTry {
    /// The try logged in or gave the right setup token: it is not a failure.
    pub fn succeeded(mut self) {
        if let Some(attempt) = self.attempt.take() {
            locked(&self.app.inner.logins).forgive(attempt);
        }
    }

    /// The try failed for `what`.
    pub fn failed(mut self, what: &'static str) {
        self.what = what;
    }
}

impl Drop for LoginTry {
    fn drop(&mut self) {
        if self.attempt.take().is_some() {
            self.app.refused(self.ip, self.what);
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AppState {
    /// The state of a running server. The add path wakes `dispatcher` when a job can run. The
    /// watched series read the time the indexers read.
    pub fn new(
        live: Arc<Live>,
        store: Store,
        writer: ConfigWriter,
        dispatcher: Dispatcher,
        indexers: Indexers,
        apps: AppSync,
        startup: Startup,
    ) -> Result<Self, BuildError> {
        let series = Series::new(
            store.clone(),
            Arc::clone(&live),
            writer.clone(),
            indexers.clock().clone(),
        )?;
        let movies = Movies::new(
            store.clone(),
            Arc::clone(&live),
            writer.clone(),
            indexers.clock().clone(),
        )?;
        let wake = Wake::new();
        let woken = dispatcher.clone();
        wake.set(Arc::new(move || woken.wake()));
        let server_status = dispatcher.server_status().clone();
        let hub = Hub::spawn(
            store.clone(),
            dispatcher.board().clone(),
            server_status.clone(),
            Arc::clone(&live),
            series.clone(),
            movies.clone(),
        );
        Ok(Self {
            inner: Arc::new(Inner {
                adder: Adder::new(store.clone(), Arc::clone(&live), wake),
                live,
                store,
                writer,
                dispatcher,
                indexers,
                apps,
                series,
                movies,
                server_status,
                hasher: Hasher::default(),
                hub,
                logins: Mutex::default(),
                forwarded: Mutex::default(),
                failures: Mutex::default(),
                calendar_failures: Mutex::new(FailureLog::of_calendar()),
                calendar: Feed::default(),
                feeds: tokio::sync::Mutex::new(()),
                manual_backup: tokio::sync::Mutex::new(()),
                server_tests: Arc::new(Semaphore::new(AT_ONCE)),
                setup_news_password: Mutex::new(None),
                scan_now: ScanNow::new(),
                library_check: Default::default(),
                startup,
            }),
        })
    }

    pub(crate) fn library_check(&self) -> &crate::collect::maintenance::Checks {
        &self.inner.library_check
    }

    pub(crate) fn feeds(&self) -> &tokio::sync::Mutex<()> {
        &self.inner.feeds
    }

    /// One manual UI copy at a time without holding up the scheduler's quota checks.
    pub(crate) fn try_manual_backup(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.inner.manual_backup.try_lock().ok()
    }

    pub fn live(&self) -> &Live {
        &self.inner.live
    }

    /// The settings a request should read.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.inner.live.snapshot()
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    /// The add path: `addfile`, `addurl` and the task that fetches what `addurl` adds.
    pub fn adder(&self) -> &Adder {
        &self.inner.adder
    }

    /// The dispatcher: what the queue and history actions ask, and the live snapshot they read.
    pub fn dispatcher(&self) -> &Dispatcher {
        &self.inner.dispatcher
    }

    /// The indexer client: the per-indexer feeds and the download proxy.
    pub fn indexers(&self) -> &Indexers {
        &self.inner.indexers
    }

    /// Connecting Sonarr, Radarr and Lidarr, and keeping them in step.
    pub fn apps(&self) -> &AppSync {
        &self.inner.apps
    }

    /// The watched series: the shows, their episodes and what each is, and TVmaze.
    pub fn series(&self) -> &Series {
        &self.inner.series
    }

    /// The watched movies.
    pub fn movies(&self) -> &Movies {
        &self.inner.movies
    }

    /// The calendar feed.
    pub fn calendar(&self) -> &Feed {
        &self.inner.calendar
    }

    /// What fusenet last found of each news server.
    pub fn server_status(&self) -> &ServerStatus {
        &self.inner.server_status
    }

    pub fn writer(&self) -> &ConfigWriter {
        &self.inner.writer
    }

    pub fn hasher(&self) -> &Hasher {
        &self.inner.hasher
    }

    /// The places of `config&name=test_server`: a test takes one while it runs, and one that finds
    /// none is told so.
    pub fn server_tests(&self) -> &Semaphore {
        &self.inner.server_tests
    }

    /// A manual availability check uses the same connection budget as server tests.
    pub fn try_sample(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.inner.server_tests)
            .try_acquire_many_owned(u32::try_from(AT_ONCE).ok()?)
            .ok()
    }

    /// Keeps the news server's password of a first-run form that was refused, or forgets it.
    pub fn stash_news_password(&self, password: Option<String>) {
        *locked(&self.inner.setup_news_password) = password;
    }

    /// The password the mask of the first-run form stands for.
    pub fn stashed_news_password(&self) -> Option<String> {
        locked(&self.inner.setup_news_password).clone()
    }

    /// The way to ask the watcher of the watched folder for a look now, which the watcher is
    /// given when it starts.
    pub fn scan_now(&self) -> &ScanNow {
        &self.inner.scan_now
    }

    /// The live queue every browser's stream is fed from.
    pub fn hub(&self) -> &Hub {
        &self.inner.hub
    }

    pub fn startup(&self) -> &Startup {
        &self.inner.startup
    }

    /// Lets `ip` try a login or the setup token, or says how long until it may. The try counts
    /// as a failure unless it [succeeds](LoginTry::succeeded); one that ends any other way is
    /// written down as [`Self::refused`] writes a request, as `what` unless it
    /// [failed](LoginTry::failed) for a reason of its own.
    pub fn login_try(&self, ip: IpAddr, what: &'static str) -> Result<LoginTry, Duration> {
        let attempt = locked(&self.inner.logins).begin(ip, Instant::now())?;
        Ok(LoginTry {
            app: self.clone(),
            ip,
            what,
            attempt: Some(attempt),
        })
    }

    /// Writes a refused request down: at most one `warning` row per source address per minute,
    /// and a log line with it, so a flood of bad keys cannot load the single database writer.
    pub fn refused(&self, ip: IpAddr, what: &str) {
        self.refused_by(&self.inner.failures, ip, what);
    }

    /// Writes a calendar request without its key down as [`refused`](Self::refused) does, once a day
    /// for each address.
    pub fn refused_calendar(&self, ip: IpAddr) {
        let what = "a calendar request without its key was refused";
        self.refused_by(&self.inner.calendar_failures, ip, what);
    }

    fn refused_by(&self, failures: &Mutex<FailureLog>, ip: IpAddr, what: &str) {
        let Some(left_out) = locked(failures).note(ip, Instant::now()) else {
            return;
        };
        let text = match left_out {
            0 => format!("{what} from {ip}"),
            n => format!("{what} from {ip} ({n} more since the last row)"),
        };
        tracing::warn!("{text}");
        // A login try that a dropped connection ends is written down from its drop, which may
        // come as the runtime shuts down.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let store = self.inner.store.clone();
        runtime.spawn(async move {
            if let Err(error) = store.add_warning(Timestamp::now(), "auth", &text).await {
                tracing::warn!(%error, "could not write a warning row");
            }
        });
    }

    /// Notes that a request arrived with forwarded headers from `peer`, which is not a trusted
    /// proxy. The System page says so while it keeps happening.
    pub fn note_forwarded(&self, peer: IpAddr) {
        *locked(&self.inner.forwarded) = Some((peer, Instant::now()));
    }

    /// The last untrusted peer that sent forwarded headers, if one did in the last hour.
    pub fn forwarded_from(&self) -> Option<IpAddr> {
        locked(&self.inner.forwarded)
            .filter(|(_, at)| at.elapsed() < FORWARDED_FOR)
            .map(|(peer, _)| peer)
    }

    /// A new session: its token for the cookie. The database keeps only the token's hash, and the
    /// session is good while the credentials are those whose digest is `made_under`: the snapshot
    /// a password was checked against, or the live one after a change.
    pub async fn begin_session(&self, made_under: [u8; 32]) -> Result<String, String> {
        let token = session::new_token().map_err(|error| error.to_string())?;
        let hash = session::token_hash(&token).ok_or("the session token is malformed")?;
        self.inner
            .store
            .create_session(hash, Timestamp::now(), made_under)
            .await
            .map_err(|error| error.to_string())?;
        Ok(token)
    }
}

impl Credentials for AppState {
    fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        self.snapshot().keys.level(key, source)
    }
}
