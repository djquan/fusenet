//! A real HTTP/1.1 origin on a real socket, for the outbound client's tests: it counts the
//! connections it accepts, keeps every request it reads, and answers each as a test says. One
//! request to a connection, then it closes.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use fusenet_server::outbound::{Error, Outbound, Purpose, Refusal, Reply};
use fusenet_server::redact::Redactor;

/// A request as the origin read it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(have, _)| have.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The query of the request target, without the `?`.
    pub fn query(&self) -> Option<&str> {
        self.target.split_once('?').map(|(_, query)| query)
    }

    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }
}

type Stream = Box<dyn FnOnce(&mut TcpStream) -> std::io::Result<()> + Send>;

/// What the origin sends back.
pub enum Answer {
    /// A status, headers and a body with its `Content-Length`.
    Body {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    /// The origin writes the whole response itself, status line included. The connection closes
    /// after it, so a body with no length ends where the connection does.
    Raw(Stream),
    /// The origin reads the request and says nothing until the client goes away.
    Hang,
}

impl Answer {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::status(200, body)
    }

    pub fn status(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self::Body {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn redirect(status: u16, to: &str) -> Self {
        Self::status(status, "").with("Location", to)
    }

    pub fn with(mut self, name: &str, value: &str) -> Self {
        if let Self::Body { headers, .. } = &mut self {
            headers.push((name.into(), value.into()));
        }
        self
    }

    /// A 200 whose body the closure writes after the head, with no length and `extra` headers.
    pub fn streamed(
        extra: &[(&str, &str)],
        body: impl FnOnce(&mut TcpStream) -> std::io::Result<()> + Send + 'static,
    ) -> Self {
        let mut head = String::from("HTTP/1.1 200 OK\r\nConnection: close\r\n");
        for (name, value) in extra {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        Self::Raw(Box::new(move |stream| {
            stream.write_all(head.as_bytes())?;
            body(stream)
        }))
    }
}

type Handler = Box<dyn Fn(&Seen) -> Answer + Send + Sync>;

pub struct Origin {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    connections: Arc<AtomicUsize>,
    probes: AtomicUsize,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Origin {
    /// An origin on `127.0.0.1` with a port the system picks.
    pub fn start(handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Self {
        Self::start_at("127.0.0.1:0", handler).unwrap()
    }

    /// An origin on `bind`, or `None` when this machine cannot bind it (no IPv6 loopback).
    pub fn start_at(
        bind: &str,
        handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static,
    ) -> Option<Self> {
        let listener = TcpListener::bind(bind).ok()?;
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(Box::new(handler));
        let thread = {
            let (seen, connections, stop) = (seen.clone(), connections.clone(), stop.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    connections.fetch_add(1, Ordering::SeqCst);
                    let (seen, handler) = (seen.clone(), handler.clone());
                    std::thread::spawn(move || serve(stream, &seen, &handler));
                }
            })
        };
        Some(Self {
            addr,
            seen,
            connections,
            probes: AtomicUsize::new(0),
            stop,
            thread: Some(thread),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `http://127.0.0.1:<port><path>`, or the bracketed address for an IPv6 origin.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// The same origin by another name for its host, for a test that spells the address oddly.
    pub fn url_as(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port())
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// TCP connections accepted, requests or not.
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// Whether no client but this call has connected so far. It connects once itself and waits
    /// for the origin to accept that connection: connections are accepted in the order they were
    /// made, so by then every earlier one has been counted.
    pub fn untouched(&self) -> bool {
        let probe = TcpStream::connect(self.addr).unwrap();
        let ours = self.probes.fetch_add(1, Ordering::SeqCst) + 1;
        for _ in 0..500 {
            if self.connections() >= ours {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(probe);
        self.connections() == ours
    }

    /// Waits until `count` requests have been read, or panics after 10 s.
    pub fn wait_for(&self, count: usize) -> Vec<Seen> {
        for _ in 0..1000 {
            let seen = self.seen();
            if seen.len() >= count {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the origin read {} of {count} requests", self.seen().len());
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(mut stream: TcpStream, seen: &Mutex<Vec<Seen>>, handler: &Handler) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let answer = handler(&request);
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(request);
    match answer {
        Answer::Body {
            status,
            headers,
            body,
        } => {
            let mut head = format!(
                "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n",
                body.len()
            );
            for (name, value) in headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
        Answer::Raw(write) => {
            let _ = write(&mut stream);
        }
        Answer::Hang => {
            let mut sink = [0u8; 64];
            while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn read_request(stream: &mut TcpStream) -> Option<Seen> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(Seen {
        method,
        target,
        headers,
        body,
    })
}

// ---------------------------------------------------------------------------------------------
// What the tests build clients and bodies from

pub const MIB: usize = 1 << 20;

pub fn client(purpose: Purpose) -> Outbound {
    Outbound::new(purpose, Redactor::new()).unwrap()
}

pub fn nzb_key(allowed: &[&str]) -> Outbound {
    client(Purpose::AddUrlNzbKey {
        allowed_hosts: allowed.iter().map(|host| host.parse().unwrap()).collect(),
    })
}

pub fn indexer(allow_private: bool) -> Outbound {
    client(Purpose::Indexer { allow_private })
}

pub fn metadata(allow_private: bool) -> Outbound {
    client(Purpose::Metadata { allow_private })
}

pub fn refusal(result: Result<Reply, Error>) -> Refusal {
    match result {
        Err(Error::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

pub fn ok(result: Result<Reply, Error>) -> Reply {
    result.unwrap_or_else(|error| panic!("expected an answer, got {error}"))
}

/// An origin that answers every request with `body`.
pub fn origin_saying(body: &'static str) -> Origin {
    Origin::start(move |_| Answer::ok(body))
}

/// Writes `size` zero bytes in 1 MiB blocks, so a body of any size is never held whole.
pub fn zeros(size: usize) -> impl FnOnce(&mut TcpStream) -> std::io::Result<()> + Send + 'static {
    move |stream| {
        let block = vec![0u8; MIB];
        let mut left = size;
        while left > 0 {
            let n = left.min(MIB);
            stream.write_all(&block[..n])?;
            left -= n;
        }
        Ok(())
    }
}

/// `blocks` MiB of zeros through a gzip encoder, written as they compress: a gigabyte of zeros
/// is a megabyte on the wire, and none of it is ever held whole.
pub fn gzip_zeros(
    blocks: usize,
) -> impl FnOnce(&mut TcpStream) -> std::io::Result<()> + Send + 'static {
    move |stream| {
        let mut gzip = GzEncoder::new(stream, Compression::fast());
        let block = vec![0u8; MIB];
        for _ in 0..blocks {
            gzip.write_all(&block)?;
        }
        gzip.finish()?;
        Ok(())
    }
}

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

pub const NZB: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
  <file poster="a@b" date="1" subject="x &quot;a.bin&quot; yEnc (1/1)">
    <groups><group>alt.binaries.test</group></groups>
    <segments><segment bytes="10" number="1">id@host</segment></segments>
  </file>
</nzb>
"#;
