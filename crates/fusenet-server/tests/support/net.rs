//! Real sockets for the server's tests: a listener that counts what the server reads and can
//! fail on request, and clients that choose their source address and read one answer at a time.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use fusenet_server::http::accept::Acceptor;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

use super::rawhttp::{self, RawResponse};

#[derive(Debug, Default)]
pub struct Counters {
    /// Bytes the server read from its sockets, request heads included.
    pub socket_read: AtomicU64,
    /// Accepts the listener answers with an error before it accepts again.
    pub fail_accepts: AtomicU32,
    /// Connections the listener has handed to the accept loop.
    pub accepted: AtomicU64,
}

impl Counters {
    pub fn socket_read(&self) -> u64 {
        self.socket_read.load(Ordering::Relaxed)
    }

    pub fn accepted(&self) -> u64 {
        self.accepted.load(Ordering::Relaxed)
    }
}

/// How long a test waits for something that is bound to happen: only a hang runs this out.
pub const WAIT: Duration = Duration::from_secs(20);

/// Polls `check` until it holds, and fails naming `what` after [`WAIT`].
pub async fn until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub struct CountingListener {
    inner: TcpListener,
    counters: Arc<Counters>,
}

impl CountingListener {
    /// Binds `127.0.0.1` on a free port.
    pub async fn bind() -> (Self, SocketAddr, Arc<Counters>) {
        let inner = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = inner.local_addr().unwrap();
        let counters = Arc::new(Counters::default());
        let listener = Self {
            inner,
            counters: counters.clone(),
        };
        (listener, addr, counters)
    }
}

impl Acceptor for CountingListener {
    type Io = CountingStream;

    async fn accept(&mut self) -> io::Result<(Self::Io, SocketAddr)> {
        if self
            .counters
            .fail_accepts
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(io::Error::other("accept failed on purpose"));
        }
        let (stream, peer) = self.inner.accept().await?;
        self.counters.accepted.fetch_add(1, Ordering::Relaxed);
        Ok((
            CountingStream {
                inner: stream,
                counters: self.counters.clone(),
            },
            peer,
        ))
    }
}

pub struct CountingStream {
    inner: TcpStream,
    counters: Arc<Counters>,
}

impl AsyncRead for CountingStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &poll {
            let n = buf.filled().len() - before;
            self.counters
                .socket_read
                .fetch_add(n as u64, Ordering::Relaxed);
        }
        poll
    }
}

impl AsyncWrite for CountingStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Connects from `source`, one of loopback's 127.x.x.x addresses, so a test can be many peers.
pub async fn dial(source: &str, to: SocketAddr) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    let source: Ipv4Addr = source.parse().unwrap();
    socket.bind(SocketAddr::from((source, 0))).unwrap();
    socket.connect(to).await.unwrap()
}

/// Sends a keep-alive `GET` and reads exactly one answer, leaving the connection open.
pub async fn get(stream: &mut TcpStream, target: &str) -> RawResponse {
    let request = format!("GET {target} HTTP/1.1\r\nHost: test\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    read_one(stream).await
}

/// Reads one answer: the head, then `Content-Length` bytes or a chunked body to its end.
pub async fn read_one(stream: &mut TcpStream) -> RawResponse {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "the connection closed in the middle of an answer");
            raw.extend_from_slice(&buf[..n]);
            if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
                let have = raw.len() - end - 4;
                let complete = if head.contains("transfer-encoding: chunked") {
                    raw.ends_with(b"0\r\n\r\n")
                } else {
                    let want = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse::<usize>().unwrap());
                    have >= want
                };
                if complete {
                    return rawhttp::parse_response(&raw).unwrap();
                }
            }
        }
    })
    .await
    .expect("no complete answer in 10 s")
}

/// How long until the server closes the connection, or `None` if it is still open after `within`.
/// Bytes the server sends first are read and thrown away.
pub async fn closed_after(stream: &mut TcpStream, within: Duration) -> Option<Duration> {
    let started = Instant::now();
    let mut buf = [0u8; 4096];
    let wait = async {
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    };
    tokio::time::timeout(within, wait)
        .await
        .ok()
        .map(|()| started.elapsed())
}

/// Whether the server has closed the connection, without waiting. Unread bytes count as open.
pub fn closed_now(stream: &TcpStream) -> bool {
    let mut buf = [0u8; 1];
    match stream.try_read(&mut buf) {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => e.kind() != io::ErrorKind::WouldBlock,
    }
}

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
