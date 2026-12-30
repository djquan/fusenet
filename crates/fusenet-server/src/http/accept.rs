//! The accept loop: hyper over sockets the loop owns, so it can bound them (HP8).
//!
//! ```text
//!   accept ──► per-address cap ──► total cap ──► one task per connection
//!                 refuse at once     evict one       select! { connection, evicted, deadline }
//! ```
//!
//! A registry holds every open connection with its peer, whether a request is in flight on it,
//! and since when it has been idle. Each connection runs under one of three clocks:
//!
//! | State | Deadline |
//! | --- | --- |
//! | No bytes since the last answer (or since connect) | `idle_timeout` from then |
//! | The first byte of a request head has arrived, the head is not complete | `header_timeout` from that byte |
//! | A request is in flight, until its answer body is dropped | none |
//!
//! hyper's own header timeout runs while a connection waits for its next request, so it cannot be
//! 10 s for a head and 60 s for an idle connection at once. The loop keeps the clocks itself.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long the loop waits after a failed `accept` (out of file descriptors, say) before it
/// tries again.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// The least hyper accepts for `max_buf_size`.
const MIN_HEAD: usize = 8192;

/// Limit read-ahead while the service checks the request body. Hyper's
/// header limit does not bound the spare capacity of its receive buffer.
const READ_CHUNK: u64 = 16 * 1024;

/// The numbers of HP8, and the most a request head may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// From the first byte of a request head to its end. Past it the connection is closed.
    pub header_timeout: Duration,
    /// From the last answer (or the connect) to the first byte of the next request. Past it the
    /// connection is closed.
    pub idle_timeout: Duration,
    /// Open connections from one source address. The next one is closed at once.
    pub per_address: usize,
    /// Open connections in all. Past it the loop closes the one idle longest, with no request
    /// in flight, from the address that holds the most.
    pub total: usize,
    /// The most hyper buffers while it reads a request head. A longer head is refused.
    pub max_head: usize,
    /// How long a stop waits for the requests in flight to be answered. Past it the loop returns
    /// and leaves them behind.
    pub drain: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            header_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            per_address: 32,
            total: 256,
            max_head: 64 * 1024,
            drain: Duration::from_secs(3),
        }
    }
}

/// Whether an address is a trusted proxy. Every request behind a proxy shares its address, so a
/// proxy is not held to `Limits::per_address`.
pub type Exempt = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

/// A source of connections: a `TcpListener`, or a wrapper a test puts around one.
pub trait Acceptor: Send + 'static {
    type Io: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// Waits for the next connection. Dropping the future must not lose one.
    fn accept(&mut self) -> impl Future<Output = io::Result<(Self::Io, SocketAddr)>> + Send;
}

impl Acceptor for TcpListener {
    type Io = TcpStream;

    async fn accept(&mut self) -> io::Result<(TcpStream, SocketAddr)> {
        TcpListener::accept(self).await
    }
}

/// What answers a request. The loop gives it the peer's address, which no header can carry.
pub trait Serve: Clone + Send + Sync + 'static {
    fn serve(
        &self,
        peer: SocketAddr,
        request: Request<Incoming>,
    ) -> impl Future<Output = Response<Body>> + Send;
}

/// Accepts connections until `shutdown` resolves, then stops listening and drains: a connection
/// with no request in flight closes at once, a request in flight is answered whole and its
/// connection closes after it, and the function returns when none is left or after
/// `Limits::drain`, whichever comes first. A request that is still in flight then is left behind.
pub async fn serve<A, S>(
    mut acceptor: A,
    service: S,
    limits: Limits,
    exempt: Exempt,
    shutdown: impl Future<Output = ()>,
) where
    A: Acceptor,
    S: Serve,
{
    let registry = Arc::new(Registry::default());
    let mut shutdown = pin!(shutdown);
    loop {
        let accepted = tokio::select! {
            () = &mut shutdown => break,
            accepted = acceptor.accept() => accepted,
        };
        let (io, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "accept failed");
                tokio::select! {
                    () = &mut shutdown => break,
                    () = tokio::time::sleep(ACCEPT_BACKOFF) => {}
                }
                continue;
            }
        };
        let ip = peer.ip().to_canonical();
        let peer = SocketAddr::new(ip, peer.port());
        let Some(admitted) = registry.admit(ip, &limits, exempt(ip)) else {
            tracing::debug!(%peer, "connection refused at the limit");
            continue;
        };
        tokio::spawn(drive(io, peer, admitted, service.clone(), limits));
    }
    drop(acceptor);
    registry.drain(limits.drain).await;
}

/// One connection, until hyper is done with it, it is evicted, or its clock runs out. Leaving
/// the function drops the socket.
async fn drive<I, S>(io: I, peer: SocketAddr, admitted: Admitted, service: S, limits: Limits)
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    S: Serve,
{
    let Admitted { conn, slot: _slot } = admitted;
    let io = TokioIo::new(Watched {
        inner: io,
        conn: conn.clone(),
    });
    let on_request = {
        let conn = conn.clone();
        move |request: Request<Incoming>| {
            let busy = conn.begin_request();
            let service = service.clone();
            async move {
                let answer = service.serve(peer, request).await;
                Ok::<_, Infallible>(answer.map(|inner| Tracked { inner, _busy: busy }))
            }
        }
    };
    let mut http = http1::Builder::new();
    http.max_buf_size(limits.max_head.max(MIN_HEAD));
    // A client may shut down its writing half once it has sent its request, as `nc` does. The
    // answer is still owed to it.
    http.half_close(true);
    let connection = http.serve_connection(io, service_fn(on_request));
    let mut connection = pin!(connection);
    let mut draining = false;
    loop {
        tokio::select! {
            result = connection.as_mut() => {
                if let Err(error) = result {
                    tracing::debug!(%peer, %error, "connection ended with an error");
                }
                return;
            }
            () = conn.evicted.notified() => return,
            () = conn.drain.notified(), if !draining => {
                draining = true;
                connection.as_mut().graceful_shutdown();
            }
            () = conn.expiry(&limits) => {
                if conn.expired(&limits) {
                    return;
                }
            }
            () = conn.wake.notified() => {}
        }
    }
}

/// An open connection as the registry and its own task both see it.
struct Conn {
    peer: IpAddr,
    state: Mutex<State>,
    /// Set by the registry when it closes this connection to make room.
    evicted: Notify,
    /// Set by the registry at a stop: finish the request being answered, if any, and close.
    drain: Notify,
    /// Set when `state` changes, so the task looks at its clock again.
    wake: Notify,
}

struct State {
    /// Requests between a head read and the drop of their answer body.
    in_flight: u32,
    /// When the connection last had no request in flight. Eviction goes by it.
    idle_since: Instant,
    /// The first byte of a request head whose end has not arrived.
    head_started: Option<Instant>,
}

impl Conn {
    fn new(peer: IpAddr) -> Arc<Self> {
        Arc::new(Self {
            peer,
            state: Mutex::new(State {
                in_flight: 0,
                idle_since: Instant::now(),
                head_started: None,
            }),
            evicted: Notify::new(),
            drain: Notify::new(),
            wake: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Bytes arrived from the peer. With no request in flight, the first of them starts the
    /// head clock. Bytes that arrive during a request are its body or the next head read
    /// ahead, and start nothing.
    fn bytes_arrived(&self) {
        let mut state = self.lock();
        if state.in_flight == 0 && state.head_started.is_none() {
            state.head_started = Some(Instant::now());
            drop(state);
            self.wake.notify_one();
        }
    }

    fn begin_request(self: &Arc<Self>) -> Busy {
        let mut state = self.lock();
        state.in_flight += 1;
        state.head_started = None;
        drop(state);
        self.wake.notify_one();
        Busy(self.clone())
    }

    fn end_request(&self) {
        let mut state = self.lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.in_flight == 0 {
            state.idle_since = Instant::now();
        }
        drop(state);
        self.wake.notify_one();
    }

    fn deadline(&self, limits: &Limits) -> Option<Instant> {
        let state = self.lock();
        if state.in_flight > 0 {
            None
        } else if let Some(started) = state.head_started {
            Some(started + limits.header_timeout)
        } else {
            Some(state.idle_since + limits.idle_timeout)
        }
    }

    /// Resolves when the deadline the state has now passes. A change of state wakes the task
    /// before that, and it asks again.
    async fn expiry(&self, limits: &Limits) {
        match self.deadline(limits) {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }

    fn expired(&self, limits: &Limits) -> bool {
        self.deadline(limits).is_some_and(|at| at <= Instant::now())
    }
}

/// A request in flight on a connection, until the answer's body is dropped or the request's
/// future is.
struct Busy(Arc<Conn>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.end_request();
    }
}

/// An answer body that keeps its request in flight until hyper drops it, which it does at the
/// end of the body or when the connection goes.
struct Tracked {
    inner: Body,
    _busy: Busy,
}

impl HttpBody for Tracked {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// The socket, with a note to the connection each time bytes arrive.
struct Watched<I> {
    inner: I,
    conn: Arc<Conn>,
}

impl<I: AsyncRead + Unpin> AsyncRead for Watched<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let mut chunk = (&mut self.inner).take(READ_CHUNK);
        let poll = Pin::new(&mut chunk).poll_read(cx, buf);
        if matches!(poll, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.conn.bytes_arrived();
        }
        poll
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for Watched<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Every open connection, by id. The lock is held for a scan of at most `Limits::total` entries
/// and never across an await.
#[derive(Default)]
struct Registry {
    conns: Mutex<HashMap<u64, Arc<Conn>>>,
    next_id: AtomicU64,
    /// Woken when the last connection leaves.
    emptied: Notify,
}

/// A connection the registry let in. Dropping the slot removes it from the registry.
struct Admitted {
    conn: Arc<Conn>,
    slot: Slot,
}

struct Slot {
    registry: Arc<Registry>,
    id: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut conns = self.registry.lock();
        conns.remove(&self.id);
        if conns.is_empty() {
            self.registry.emptied.notify_waiters();
        }
    }
}

impl Registry {
    fn lock(&self) -> MutexGuard<'_, HashMap<u64, Arc<Conn>>> {
        self.conns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells every connection to finish what it is answering and close, and waits until none is
    /// left, or until `grace` is over.
    async fn drain(&self, grace: Duration) {
        let open: Vec<Arc<Conn>> = self.lock().values().cloned().collect();
        for conn in &open {
            conn.drain.notify_one();
        }
        let deadline = Instant::now() + grace;
        loop {
            // Made before the look, so the last connection leaving between the two wakes it.
            let emptied = self.emptied.notified();
            if self.lock().is_empty() {
                return;
            }
            if tokio::time::timeout_at(deadline, emptied).await.is_err() {
                return;
            }
        }
    }

    /// Lets a connection in, or says no: its address is at the cap, or the registry is full of
    /// requests in flight and the newcomer is the only connection it could close.
    fn admit(self: &Arc<Self>, peer: IpAddr, limits: &Limits, exempt: bool) -> Option<Admitted> {
        let mut conns = self.lock();
        if !exempt && conns.values().filter(|c| c.peer == peer).count() >= limits.per_address {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let conn = Conn::new(peer);
        conns.insert(id, conn.clone());
        if conns.len() > limits.total {
            match pick_victim(&conns) {
                Some(victim) if victim != id => {
                    if let Some(closed) = conns.remove(&victim) {
                        closed.evicted.notify_one();
                    }
                }
                _ => {
                    conns.remove(&id);
                    return None;
                }
            }
        }
        drop(conns);
        Some(Admitted {
            conn,
            slot: Slot {
                registry: self.clone(),
                id,
            },
        })
    }
}

/// The connection to close for a newcomer: of those with no request in flight, the longest idle
/// from the address with the most connections. A tie goes to the older connection.
fn pick_victim(conns: &HashMap<u64, Arc<Conn>>) -> Option<u64> {
    let mut per_peer: HashMap<IpAddr, usize> = HashMap::new();
    for conn in conns.values() {
        *per_peer.entry(conn.peer).or_default() += 1;
    }
    conns
        .iter()
        .filter_map(|(id, conn)| {
            let state = conn.lock();
            (state.in_flight == 0).then_some((*id, conn.peer, state.idle_since))
        })
        .max_by_key(|&(id, peer, idle_since)| {
            let held = per_peer.get(&peer).copied().unwrap_or(0);
            (held, Reverse(idle_since), Reverse(id))
        })
        .map(|(id, ..)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_large_receive_buffer_cannot_pull_a_whole_upload_ahead_of_the_body_reader() {
        let bytes: Vec<_> = (0..=255u8).cycle().take(256 * 1024).collect();
        let mut io = Watched {
            inner: bytes.as_slice(),
            conn: Conn::new(std::net::Ipv4Addr::LOCALHOST.into()),
        };
        let mut out = vec![0; bytes.len()];
        let mut copied = 0;
        while copied < out.len() {
            let n = io.read(&mut out[copied..]).await.unwrap();
            assert!((1..=16 * 1024).contains(&n), "{n} bytes in one read");
            copied += n;
        }
        assert_eq!(out, bytes);
    }
}
