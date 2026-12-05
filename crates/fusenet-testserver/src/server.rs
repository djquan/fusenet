use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;

use crate::faults::{CONNECTION_TIMES_LIMIT, Faults, Stats};
use crate::session;
use crate::source::ArticleSource;
use crate::tls;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub articles: ArticleSource,
    /// Username and password the server asks for. `None` means no authentication is needed,
    /// though `AUTHINFO` still works.
    pub credentials: Option<(String, String)>,
    /// Implicit TLS with the certificate from `fixtures/nntp/tls`.
    pub tls: bool,
    /// Sessions beyond this many are answered `502 Too many connections` and closed.
    pub max_connections: Option<u16>,
    pub faults: Faults,
    /// Keeps every encoded article after its first use. Only for sources small enough to hold
    /// in memory; it spares benchmarks the cost of encoding on every request.
    pub cache_articles: bool,
}

impl ServerConfig {
    /// A plain, open server with no faults.
    pub fn new(articles: ArticleSource) -> Self {
        Self {
            articles,
            credentials: None,
            tls: false,
            max_connections: None,
            faults: Faults::default(),
            cache_articles: false,
        }
    }
}

type ArticleCache = Mutex<HashMap<(usize, u32), Arc<Vec<u8>>>>;

/// State every session of one server shares.
pub(crate) struct Shared {
    pub(crate) source: ArticleSource,
    pub(crate) credentials: Option<(String, String)>,
    pub(crate) acceptor: Option<TlsAcceptor>,
    pub(crate) max_connections: Option<u16>,
    faults: watch::Sender<Arc<Faults>>,
    stats: Mutex<Stats>,
    open: AtomicU64,
    bodies_requested: AtomicU64,
    cache: Option<ArticleCache>,
    started: Instant,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    pub(crate) fn new(config: ServerConfig, acceptor: Option<TlsAcceptor>) -> Self {
        Self {
            source: config.articles,
            credentials: config.credentials,
            acceptor,
            max_connections: config.max_connections,
            faults: watch::Sender::new(Arc::new(config.faults)),
            stats: Mutex::new(Stats::default()),
            open: AtomicU64::new(0),
            bodies_requested: AtomicU64::new(0),
            cache: config.cache_articles.then(|| Mutex::new(HashMap::new())),
            started: Instant::now(),
        }
    }

    /// Time since the server started.
    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn faults(&self) -> Arc<Faults> {
        Arc::clone(&self.faults.borrow())
    }

    /// Waits until the faults hold `id` no more, and returns the set in force then.
    pub(crate) async fn unheld(&self, id: &str) -> Arc<Faults> {
        let mut changes = self.faults.subscribe();
        match changes.wait_for(|faults| !faults.hold.contains(id)).await {
            Ok(faults) => Arc::clone(&faults),
            Err(_) => self.faults(),
        }
    }

    pub(crate) fn record<R>(&self, update: impl FnOnce(&mut Stats) -> R) -> R {
        update(&mut locked(&self.stats))
    }

    pub(crate) fn open_sessions(&self) -> u64 {
        self.open.load(Ordering::SeqCst)
    }

    /// Counts a `BODY` across all sessions and returns its 1-based position.
    pub(crate) fn next_body_number(&self) -> u64 {
        self.bodies_requested.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Takes a session slot, unless `max_connections` is used up.
    pub(crate) fn admit(self: &Arc<Self>) -> Option<SessionSlot> {
        let open = self.open.fetch_add(1, Ordering::SeqCst) + 1;
        let slot = SessionSlot(Arc::clone(self));
        if self
            .max_connections
            .is_some_and(|max| open > u64::from(max))
        {
            self.record(|stats| stats.connections_refused += 1);
            return None;
        }
        let at = self.elapsed();
        self.record(|stats| {
            stats.connections_opened += 1;
            stats.peak_connections = stats.peak_connections.max(open);
            if stats.connection_times.len() < CONNECTION_TIMES_LIMIT {
                stats.connection_times.push(at);
            }
        });
        Some(slot)
    }

    pub(crate) fn article(&self, file: usize, part: u32) -> Option<Arc<Vec<u8>>> {
        let Some(cache) = &self.cache else {
            return self.source.article(file, part).map(Arc::new);
        };
        if let Some(hit) = locked(cache).get(&(file, part)) {
            return Some(Arc::clone(hit));
        }
        let article = Arc::new(self.source.article(file, part)?);
        locked(cache).insert((file, part), Arc::clone(&article));
        Some(article)
    }
}

/// Holds one of the server's session slots until dropped.
pub(crate) struct SessionSlot(Arc<Shared>);

impl Drop for SessionSlot {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A real NNTP server on a real TCP socket. It listens on `127.0.0.1` at a port the system
/// picks and serves articles from an [`ArticleSource`], with the faults of [`Faults`].
pub struct TestServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    accept_loop: JoinHandle<()>,
}

impl TestServer {
    pub async fn start(config: ServerConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let acceptor = config.tls.then(tls::acceptor).transpose()?;
        let shared = Arc::new(Shared::new(config, acceptor));
        let (stop, stopped) = watch::channel(false);
        let accept_loop = tokio::spawn(accept_loop(listener, Arc::clone(&shared), stopped));
        Ok(Self {
            addr,
            shared,
            stop,
            accept_loop,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// A snapshot of the counters.
    pub fn stats(&self) -> Stats {
        self.shared.record(|stats| stats.clone())
    }

    /// How many sessions are open now.
    pub fn open_sessions(&self) -> u64 {
        self.shared.open_sessions()
    }

    /// Replaces the faults. Sessions that are already open see the new set on their next command,
    /// and a request the old set held at once.
    pub fn set_faults(&self, faults: Faults) {
        self.shared.faults.send_replace(Arc::new(faults));
    }

    /// Stops listening, closes every session and waits until they have finished.
    pub async fn shutdown(mut self) {
        let _ = self.stop.send(true);
        let _ = (&mut self.accept_loop).await;
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        self.accept_loop.abort();
    }
}

async fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    mut stopped: watch::Receiver<bool>,
) {
    let mut sessions = JoinSet::new();
    let session_stop = stopped.clone();
    loop {
        tokio::select! {
            () = signalled(&mut stopped) => break,
            accepted = listener.accept() => match accepted {
                Ok((socket, _)) => {
                    let shared = Arc::clone(&shared);
                    let mut stopped = session_stop.clone();
                    sessions.spawn(async move {
                        race(session::run(socket, shared), signalled(&mut stopped)).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            },
            Some(_) = sessions.join_next(), if !sessions.is_empty() => {}
        }
    }
    drop(listener);
    while sessions.join_next().await.is_some() {}
}

/// Completes once the server is told to stop, or has been dropped.
async fn signalled(stopped: &mut watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

/// Runs `work` until `stop` finishes, which drops (and so closes) whatever `work` holds.
async fn race(work: impl Future<Output = ()>, stop: impl Future<Output = ()>) {
    tokio::select! {
        () = work => {}
        () = stop => {}
    }
}
