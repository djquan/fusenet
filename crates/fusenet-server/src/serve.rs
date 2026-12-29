//! `fusenet serve`: the startup order of the plan's "Process model", and the stop.
//!
//! ```text
//!   path rule ─► lock the data dir ─► open or make the config ─► read the certificate and key
//!     ─► open the store (sweep nzb/tmp) ─► bind ─► begin the run (boot id, clean_exit 0) ─► live settings + engine ─► config writer
//!     ─► seed categories ─► dispatcher (power-loss rule, then the queue) ─► setup token
//!     ─► serve ─(SIGTERM, SIGINT, shutdown, restart)─► stop listening ─► requests in flight finish (3 s)
//!                     ─► stop dispatching ─► engine.shutdown (8 s) ─► followers finish ─► clean-exit ─► store
//!                 (SIGHUP)        ─► reload the settings
//! ```
//!
//! `shutdown`, `restart` and `restart_repair` of the SABnzbd API ask for the same stop a signal
//! does, through a [`StopRequest`] their handler holds. [`run`] returns how it ended, and the
//! program that called it picks the exit code.

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fusenet_config::{ByteSize, ConfigError, ConfigFile, Env, UrlBase, WriteError};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tracing::Level;

use crate::add::choice::output_dir;
use crate::admin;
use crate::app::{AppState, Startup};
use crate::apps::{AppSync, Pace};
use crate::config_writer::{ConfigWriter, ConfigWriterError};
use crate::dispatch::{self, Dispatcher, DownloadRules, Inputs, ScriptRules, Timing};
use crate::domain::Timestamp;
use crate::http::accept::{self, Exempt, Limits};
use crate::http::auth::session;
use crate::http::body::BodyLimits;
use crate::http::logged::Logged;
use crate::http::router::{Router, RouterConfig};
use crate::http::setup;
use crate::indexers::{Clock, Indexers};
use crate::logging::{Logs, SETUP_TOKEN_LINE};
use crate::movies;
use crate::notify::Notify;
use crate::redact::Redactor;
use crate::series::Watch;
use crate::server_status;
use crate::settings::{DEFAULT_LISTEN, Live, seed_categories};
use crate::stop::{StopRequest, Stopped};
use crate::store::{DataDirLock, LockError, MetaKey, Store, StoreError, record_listen};
use crate::tls::{self, TlsError, TlsListener};
use crate::watch::Watcher;

/// How long a stop waits for the engine before it goes on.
const ENGINE_DEADLINE: Duration = Duration::from_secs(8);
/// How long a stop waits, after the engine, for the followers to commit what finished.
const FOLLOWER_DEADLINE: Duration = Duration::from_secs(5);
/// How often expired sessions are removed.
const SESSION_SWEEP: Duration = Duration::from_secs(3600);
/// The open-file limit below which the server warns: 256 connections and a job's articles.
const NOFILE_WARN: u64 = 4096;

/// What `fusenet serve` was asked.
#[derive(Debug, Clone, Default)]
pub struct ServeOptions {
    /// `--config`.
    pub config: Option<PathBuf>,
    /// `--listen`: the address to bind instead of `[web] listen`, and what a first run writes
    /// into the file it makes.
    pub listen: Option<SocketAddr>,
    /// `-v` count: 0 logs info, 1 debug, 2 or more trace.
    pub verbosity: u8,
}

/// Why the server did not start, or stopped badly.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// The settings file is missing something, unreadable or invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The settings file did not exist and could not be made.
    #[error(
        "cannot make the config file {}: {reason}; choose another place with --config, FUSENET_CONFIG or XDG_CONFIG_HOME",
        path.display()
    )]
    CreateConfig {
        /// Where it would go.
        path: PathBuf,
        /// Why not.
        reason: String,
    },
    /// The settings file could not be changed at start.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// Another process holds the data directory, or it cannot be locked.
    #[error(transparent)]
    Lock(#[from] LockError),
    /// The certificate or the key of the built-in HTTPS cannot be used.
    #[error(transparent)]
    Tls(#[from] TlsError),
    /// The database or the files beside it failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The config writer failed during start.
    #[error(transparent)]
    Writer(#[from] ConfigWriterError),
    /// The address is taken, or not one this machine has.
    #[error(
        "cannot listen on {address}: {source}; change `listen` under [web] in the config file, or pass --listen"
    )]
    Listen {
        /// Where it tried.
        address: SocketAddr,
        /// Why not.
        source: io::Error,
    },
    /// Something else on the machine failed: a thread, a signal handler, a file.
    #[error("{what}: {source}")]
    Io {
        /// What was being done.
        what: &'static str,
        /// What the system said.
        source: io::Error,
    },
}

/// What kind of failure it was, for the exit code and the `error` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The settings are wrong or cannot be saved: the user changes them.
    Config,
    /// Another fusenet has the data directory.
    DataDirInUse,
    /// The listen address cannot be bound.
    Listen,
    /// The disk or the system failed.
    Io,
}

impl ServeError {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Config(_) | Self::CreateConfig { .. } | Self::Write(_) | Self::Tls(_) => {
                Kind::Config
            }
            Self::Writer(error) => match error {
                ConfigWriterError::Write(_) | ConfigWriterError::Apply(_) => Kind::Config,
                _ => Kind::Io,
            },
            Self::Lock(LockError::Held { .. }) => Kind::DataDirInUse,
            Self::Lock(_) | Self::Store(_) | Self::Io { .. } => Kind::Io,
            Self::Listen { .. } => Kind::Listen,
        }
    }
}

fn io_error(what: &'static str) -> impl FnOnce(io::Error) -> ServeError {
    move |source| ServeError::Io { what, source }
}

fn level(verbosity: u8) -> Level {
    match verbosity {
        0 => Level::INFO,
        1 => Level::DEBUG,
        _ => Level::TRACE,
    }
}

/// Runs until a signal or a request to stop, restart or restore. A second
/// signal during the graceful stop exits at once.
pub async fn run(options: ServeOptions) -> Result<Stopped, ServeError> {
    let started = Instant::now();
    let started_at = Timestamp::now();
    let redactor = Redactor::new();
    let logs = Logs::new(redactor.clone());
    logs.install(level(options.verbosity));

    let env = Env::from_process();
    let path = env.config_path(options.config.as_deref())?;
    let data_dir = data_dir_of(&env, &path)?;
    let lock = match DataDirLock::acquire(&data_dir) {
        Ok(lock) => lock,
        // A first run whose directory cannot be made is a config file that cannot be made.
        Err(LockError::Io { source, .. }) if !path.exists() => {
            return Err(ServeError::CreateConfig {
                path,
                reason: source.to_string(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    crate::backup::restore::recover(&lock, &path)
        .map_err(io_error("cannot roll back the interrupted backup restore"))?;
    let (mut file, created) = make_or_open(&env, &path, options.listen)?;
    let log_file = logs
        .attach_file(file.data_dir())
        .map_err(io_error("cannot open the log file"))?;
    tracing::info!(version = env!("CARGO_PKG_VERSION"), config = %path.display(), log = %log_file.display(), "starting");
    if created {
        tracing::info!(config = %path.display(), "no config file was found: this one was made");
    }
    for warning in file.warnings() {
        tracing::warn!("{warning}");
    }
    warn_on_open_files();
    let tls = match file.web_tls()? {
        Some(files) => {
            let acceptor = tls::acceptor(&files.cert_file, &files.key_file)?;
            tracing::info!(certificate = %files.cert_file.display(), "serving HTTPS");
            Some(acceptor)
        }
        None => None,
    };

    let config = path.clone();
    let store = tokio::task::spawn_blocking(move || Store::open_with(lock, Some(&config)))
        .await
        .map_err(|error| ServeError::Io {
            what: "the store did not open",
            source: io::Error::other(error),
        })??;
    // After the store kept the settings as they were: an older version refuses a key it does not know.
    file.ensure_keys()?;
    let listen = options
        .listen
        .or(file.settings().web.listen)
        .unwrap_or(DEFAULT_LISTEN);
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|source| ServeError::Listen {
            address: listen,
            source,
        })?;
    let bound = listener.local_addr().unwrap_or(listen);
    if let Err(error) = record_listen(&data_dir, bound) {
        tracing::warn!(%error, "could not write where the server listens; fusenet auth cannot ask this server to reload until it restarts");
    }
    let begun = dispatch::begin_run(&store, dispatch::current_boot_id().as_deref()).await?;
    if begun.power_loss {
        tracing::warn!(
            "the machine rebooted after the last run stopped without finishing: the unfinished downloads start again"
        );
    } else if begun.unclean {
        tracing::warn!("the last run did not stop cleanly");
    }

    let (file, live) = {
        let redactor = redactor.clone();
        tokio::task::spawn_blocking(move || {
            let live = Live::start(&file, redactor)?;
            Ok::<_, ConfigError>((file, live))
        })
        .await
        .map_err(|error| ServeError::Io {
            what: "the settings did not load",
            source: io::Error::other(error),
        })??
    };
    let live = Arc::new(live);
    let url_base: UrlBase = live.snapshot().settings.web.url_base.clone();
    let stop_request = StopRequest::new();
    let startup = Startup {
        config_path: path,
        listen,
        url_base: url_base.clone(),
        tls: tls.is_some(),
        data_dir: file.data_dir().to_owned(),
        started,
        started_at,
        logs: logs.clone(),
        stop: stop_request.clone(),
    };
    let writer = ConfigWriter::spawn(file, Arc::clone(&live), store.clone())
        .map_err(io_error("cannot start the config writer"))?;
    remember_credentials(&store, &writer, &live).await?;
    seed_default_categories(&store, &writer).await?;
    crate::automation::Plan::load(&store)
        .await?
        .apply(&store, &live, crate::domain::Timestamp::now(), false)
        .await?;
    let dispatcher = start_dispatcher(&store, &live).await?;

    let indexers = Indexers::open(store.clone(), Arc::clone(&live), Clock::system())
        .await
        .map_err(|error| ServeError::Io {
            what: "the indexer client did not start",
            source: io::Error::other(error),
        })?;
    let apps = AppSync::new(
        Arc::clone(&live),
        store.clone(),
        indexers.clone(),
        writer.clone(),
    )
    .map_err(|error| ServeError::Io {
        what: "the client for apps did not start",
        source: io::Error::other(error),
    })?;
    let app = AppState::new(
        Arc::clone(&live),
        store.clone(),
        writer.clone(),
        dispatcher.clone(),
        indexers.clone(),
        apps.clone(),
        startup,
    )
    .map_err(|error| ServeError::Io {
        what: "the client for TVmaze did not start",
        source: io::Error::other(error),
    })?;
    let grabbing = app.adder().grabber().resume_grabs().await?;
    if grabbing > 0 {
        tracing::info!(grabbing, "links that were being fetched are fetched again");
    }
    announce_setup(&app, &logs, listen).await?;

    let router = Router::new(
        RouterConfig {
            url_base,
            upload_dir: app.startup().upload_dir(),
            body: BodyLimits::default(),
        },
        Arc::new(app.clone()),
        app.clone(),
    );
    let exempt: Exempt = {
        let live = Arc::clone(&live);
        Arc::new(move |ip| {
            live.snapshot()
                .settings
                .web
                .trusted_proxies
                .iter()
                .any(|range| range.contains(ip))
        })
    };
    // Before the first request is answered: whoever sees the server up may signal it, and a
    // signal nothing waits for kills the process.
    let mut terminate =
        signal(SignalKind::terminate()).map_err(io_error("cannot listen for SIGTERM"))?;
    let mut interrupt =
        signal(SignalKind::interrupt()).map_err(io_error("cannot listen for SIGINT"))?;
    let mut hangup = signal(SignalKind::hangup()).map_err(io_error("cannot listen for SIGHUP"))?;
    let (stop, stopped) = oneshot::channel::<()>();
    let limits = Limits::default();
    let stop_listening = async move {
        let _ = stopped.await;
    };
    let serving = match tls {
        Some(acceptor) => tokio::spawn(accept::serve(
            TlsListener::new(listener, acceptor, limits.header_timeout),
            Logged(router),
            limits,
            exempt,
            stop_listening,
        )),
        None => tokio::spawn(accept::serve(
            listener,
            Logged(router),
            limits,
            exempt,
            stop_listening,
        )),
    };
    tokio::spawn(sweep_sessions(store.clone()));
    indexers.spawn_upkeep();
    apps.spawn(Pace::default());
    spawn_server_checks(&app, &writer);
    Watcher::new(Arc::clone(&live), app.adder().clone(), store.clone())
        .asked_by(app.scan_now().clone())
        .spawn();
    Watch::new(app.clone()).spawn();
    movies::Watch::new(app.clone()).spawn();
    Notify::new(app.clone()).spawn();
    let rss = tokio::spawn(crate::rss::run(app.clone()));
    let automation = tokio::spawn(crate::automation::run(app.clone()));
    let maintenance = tokio::spawn(crate::collect::maintenance::run(app.clone()));
    tracing::info!(%listen, "listening");

    let stopped = loop {
        tokio::select! {
            _ = terminate.recv() => break Stopped::Shutdown,
            _ = interrupt.recv() => break Stopped::Shutdown,
            how = stop_request.asked() => break how,
            _ = hangup.recv() => match writer.reload().await {
                Ok(()) => tracing::info!("SIGHUP: the settings were reloaded"),
                Err(error) => tracing::warn!(%error, "SIGHUP: the settings could not be reloaded; the old ones stay"),
            },
        }
    };
    tracing::info!(?stopped, "stopping");
    rss.abort();
    automation.abort();
    maintenance.abort();
    app.hub().close();
    let _ = stop.send(());
    let restoring = matches!(stopped, Stopped::Restore(_));
    let clean = tokio::select! {
        result = shut_down(serving, &dispatcher, &live, &store, restoring) => result,
        _ = terminate.recv() => force_exit(143),
        _ = interrupt.recv() => force_exit(130),
    };
    if restoring && !clean {
        tracing::warn!("restore cancelled because the server did not stop cleanly");
        return Ok(Stopped::Restart);
    }
    tracing::info!("stopped");
    Ok(stopped)
}

/// The data directory the settings file names, before anything is locked. A file that does not
/// exist yet is the first run's, whose data directory is the file's own.
fn data_dir_of(env: &Env, path: &std::path::Path) -> Result<PathBuf, ServeError> {
    let exists = path
        .try_exists()
        .map_err(io_error("cannot look for the config file"))?;
    if exists {
        return Ok(ConfigFile::open(path, env.clone())?.data_dir().to_owned());
    }
    Ok(match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_owned(),
        _ => PathBuf::from("."),
    })
}

/// Opens the settings file, or makes it for a first run.
fn make_or_open(
    env: &Env,
    path: &std::path::Path,
    listen: Option<SocketAddr>,
) -> Result<(ConfigFile, bool), ServeError> {
    admin::open_or_create(env, path, listen).map_err(|error| match error {
        admin::AdminError::Write(source) => ServeError::CreateConfig {
            path: path.to_owned(),
            reason: source.to_string(),
        },
        admin::AdminError::Config(error) => ServeError::Config(error),
        other => ServeError::Io {
            what: "cannot open the config file",
            source: io::Error::other(other.to_string()),
        },
    })
}

/// Starts the dispatcher on the store and the live settings' engine slot. The power-loss rule runs
/// before it returns, and the queue after.
async fn start_dispatcher(store: &Store, live: &Arc<Live>) -> Result<Dispatcher, ServeError> {
    let rules = {
        let live = Arc::clone(live);
        Arc::new(move || {
            let snapshot = live.snapshot();
            DownloadRules {
                complete_dir: snapshot.dirs.complete.clone(),
                category_dirs: snapshot
                    .settings
                    .categories
                    .iter()
                    .map(|category| output_dir(&snapshot.dirs.complete, Some(category)))
                    .collect(),
                permissions: snapshot.settings.downloads.permissions,
                download_free: snapshot
                    .settings
                    .downloads
                    .download_free
                    .map(ByteSize::bytes),
                history_retention: snapshot.settings.downloads.history_retention,
                output_policy: snapshot.settings.downloads.output_policy.clone(),
                scripts: ScriptRules {
                    dir: snapshot.dirs.scripts.clone(),
                    timeout: snapshot.settings.downloads.script_timeout,
                },
            }
        })
    };
    Ok(Dispatcher::start(Inputs {
        store: store.clone(),
        engine: live.engine().clone(),
        rules,
        timing: Timing::for_process(),
        status: live.server_status().clone(),
    })
    .await?)
}

/// Ends every session when a key or the password changed while the server was stopped, which
/// the digest the last run left in the store shows.
async fn remember_credentials(
    store: &Store,
    writer: &ConfigWriter,
    live: &Live,
) -> Result<(), ServeError> {
    let digest = live.snapshot().credentials_digest();
    if store.meta(MetaKey::CredentialsDigest).await?.as_deref() != Some(digest.as_slice()) {
        writer.end_sessions().await?;
    }
    Ok(())
}

/// Adds `tv`, `movies` and `music` once per data directory. A settings file that cannot be
/// replaced is left as it is, with a warning, and the next start tries again.
async fn seed_default_categories(store: &Store, writer: &ConfigWriter) -> Result<(), ServeError> {
    if store.meta(MetaKey::CategoriesSeeded).await?.is_some() {
        return Ok(());
    }
    match writer.edit(seed_categories).await {
        Ok(()) => {}
        Err(
            error @ ConfigWriterError::Write(
                WriteError::DirNotWritable { .. } | WriteError::MountPoint { .. },
            ),
        ) => {
            tracing::warn!(%error, "the default categories were not added; add tv, movies and music to the config file by hand");
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    }
    store.set_meta(MetaKey::CategoriesSeeded, "1").await?;
    tracing::info!("the default categories tv, movies and music were added");
    Ok(())
}

/// While no password is set, makes a setup token, stores its hash, and prints it. Once one is
/// set, removes a token an earlier run left.
async fn announce_setup(app: &AppState, logs: &Logs, listen: SocketAddr) -> Result<(), ServeError> {
    let store = app.store();
    if app.snapshot().password_set() {
        if store.meta(MetaKey::SetupTokenHash).await?.is_some() {
            store.delete_meta(MetaKey::SetupTokenHash).await?;
        }
        return Ok(());
    }
    let token = setup::new_token().map_err(io_error("cannot make a setup token"))?;
    store
        .set_meta(MetaKey::SetupTokenHash, setup::token_hash(&token).to_vec())
        .await?;
    let authority = if listen.ip().is_unspecified() {
        format!("localhost:{}", listen.port())
    } else {
        listen.to_string()
    };
    let base = app.startup().url_base.as_str();
    let scheme = if app.startup().tls { "https" } else { "http" };
    logs.announce(&format!(
        "fusenet: first run. Open {scheme}://{authority}{base}/setup and enter the setup token below."
    ));
    logs.announce(&format!("{SETUP_TOKEN_LINE}{token}"));
    Ok(())
}

/// Waits for the listener to stop, then stops the dispatcher from dispatching (up to 2 s), stops
/// the engine (up to 8 s), lets the followers commit what finished (up to 5 s), writes the clean-exit flag
/// and closes the store. A job the engine interrupted stays `active` for the next start.
async fn shut_down(
    serving: tokio::task::JoinHandle<()>,
    dispatcher: &Dispatcher,
    live: &Live,
    store: &Store,
    restoring: bool,
) -> bool {
    let mut clean = serving.await.is_ok();
    dispatcher.stop().await;
    if let Some(engine) = live.engine().get()
        && tokio::time::timeout(ENGINE_DEADLINE, engine.shutdown())
            .await
            .is_err()
    {
        clean = false;
        tracing::warn!("the engine did not stop in time");
    }
    if tokio::time::timeout(FOLLOWER_DEADLINE, dispatcher.stopped())
        .await
        .is_err()
    {
        clean = false;
        tracing::warn!(
            "a job was still finishing when the server stopped; its next start finishes it"
        );
    }
    // Only a committed replacement will have a success report on the next start.
    if restoring
        && store
            .set_meta(MetaKey::LastRestore, "interrupted")
            .await
            .is_err()
    {
        clean = false;
    }
    if let Err(error) = store.set_meta(MetaKey::CleanExit, "1").await {
        clean = false;
        tracing::warn!(%error, "could not record the clean exit");
    }
    if let Err(error) = store.shutdown().await {
        tracing::warn!(%error, "the store did not close cleanly");
        clean = false;
    }
    clean
}

/// A second signal while stopping: nothing more is waited for.
fn force_exit(code: i32) -> ! {
    tracing::warn!("a second signal: exiting now");
    std::process::exit(code)
}

async fn sweep_sessions(store: Store) {
    loop {
        let now = Timestamp::now().secs();
        let removed = store
            .delete_expired_sessions(
                Timestamp::from_secs(now - session::ABSOLUTE),
                Timestamp::from_secs(now - session::IDLE),
            )
            .await;
        match removed {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "expired sessions were removed"),
            Err(StoreError::Closed) => return,
            Err(error) => tracing::warn!(%error, "could not remove expired sessions"),
        }
        tokio::time::sleep(SESSION_SWEEP).await;
    }
}

/// Warns when the soft limit on open files is under what 256 connections and a job's files
/// need. The server does not raise it, which would take a libc binding.
fn warn_on_open_files() {
    let Ok(limits) = std::fs::read_to_string("/proc/self/limits") else {
        return;
    };
    let soft = limits
        .lines()
        .find(|line| line.starts_with("Max open files"))
        .and_then(|line| line.split_whitespace().nth(3))
        .and_then(|soft| soft.parse::<u64>().ok());
    if let Some(soft) = soft.filter(|soft| *soft < NOFILE_WARN) {
        tracing::warn!(
            soft,
            "the limit on open files is low; raise it (LimitNOFILE=65536 in systemd, --ulimit nofile in Docker)"
        );
    }
}

/// Probes the news servers when the server starts and each time the settings change, as far as a
/// server's address, login or state differ from when it was last probed, and a failing server
/// again on its own clock.
fn spawn_server_checks(app: &AppState, writer: &ConfigWriter) {
    let (status, changed) = (app.server_status().clone(), writer.changed_signal());
    status.refresh();
    let every = server_status::recheck_for_process();
    let mut rechecks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    rechecks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = changed.notified() => status.refresh(),
                _ = rechecks.tick() => status.recheck(),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verbosity_flag_raises_the_log_from_info() {
        assert_eq!(level(0), Level::INFO);
        assert_eq!(level(1), Level::DEBUG);
        assert_eq!(level(2), Level::TRACE);
        assert_eq!(level(9), Level::TRACE);
    }

    #[test]
    fn each_failure_has_the_kind_that_decides_its_exit_code() {
        let held = ServeError::Lock(LockError::Held {
            dir: "/d".into(),
            pid: Some(7),
        });
        assert_eq!(held.kind(), Kind::DataDirInUse);
        let listen = ServeError::Listen {
            address: "0.0.0.0:1".parse().unwrap(),
            source: io::Error::from(io::ErrorKind::AddrInUse),
        };
        assert_eq!(listen.kind(), Kind::Listen);
        assert_eq!(ServeError::Store(StoreError::Closed).kind(), Kind::Io);
        assert_eq!(
            ServeError::Config(ConfigError::NoConfigHome).kind(),
            Kind::Config
        );
    }
}
