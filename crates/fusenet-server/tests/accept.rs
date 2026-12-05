//! The accept loop on real sockets: the timeouts, the per-address cap, the total cap and who is
//! evicted at it, and what a flood of idle connections costs a poll (HP8).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::HeaderValue;
use fusenet_server::http::accept::{self, Exempt, Limits, Serve};
use hyper::body::Incoming;
use hyper::{Request, Response};
use support::net::{Counters, CountingListener, closed_after, closed_now, dial, get, ms, read_one};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// `/slow` answers after `slow`, `/stream` trickles five chunks 150 ms apart, anything else
/// answers at once. Every answer names the peer address the loop gave it.
#[derive(Clone)]
struct Echo {
    slow: Duration,
}

impl Serve for Echo {
    async fn serve(&self, peer: SocketAddr, req: Request<Incoming>) -> Response<Body> {
        let body = match req.uri().path() {
            "/slow" => {
                tokio::time::sleep(self.slow).await;
                Body::from("slow")
            }
            "/stream" => Body::from_stream(futures_util::stream::unfold(0, |sent| async move {
                if sent == 5 {
                    return None;
                }
                tokio::time::sleep(ms(150)).await;
                Some((Ok::<_, Infallible>(Bytes::from("x")), sent + 1))
            })),
            _ => Body::from("ok"),
        };
        let mut res = Response::new(body);
        res.headers_mut()
            .insert("x-peer", HeaderValue::from_str(&peer.to_string()).unwrap());
        res
    }
}

struct Running {
    addr: SocketAddr,
    counters: Arc<Counters>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Running {
    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn nobody() -> Exempt {
    Arc::new(|_| false)
}

async fn start(limits: Limits) -> Running {
    start_with(limits, nobody(), ms(1500)).await
}

async fn start_with(limits: Limits, exempt: Exempt, slow: Duration) -> Running {
    let (listener, addr, counters) = CountingListener::bind().await;
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(accept::serve(
        listener,
        Echo { slow },
        limits,
        exempt,
        async move {
            let _ = stopped.await;
        },
    ));
    Running {
        addr,
        counters,
        stop: Some(stop),
        task,
    }
}

/// Timeouts long enough not to matter, and the caps a test sets.
fn caps(per_address: usize, total: usize) -> Limits {
    Limits {
        per_address,
        total,
        ..Limits::default()
    }
}

async fn assert_open(stream: &mut TcpStream) {
    assert!(
        closed_after(stream, ms(50)).await.is_none(),
        "the server closed a connection it should keep"
    );
}

async fn send_slow(stream: &mut TcpStream) {
    stream
        .write_all(b"GET /slow HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
}

#[test]
fn the_defaults_are_the_numbers_of_the_plan() {
    let l = Limits::default();
    assert_eq!(l.header_timeout, Duration::from_secs(10));
    assert_eq!(l.idle_timeout, Duration::from_secs(60));
    assert_eq!(l.per_address, 32);
    assert_eq!(l.total, 256);
}

#[tokio::test]
async fn the_service_is_told_the_peer_and_a_connection_serves_requests_until_it_idles_out() {
    let server = start(Limits::default()).await;
    let mut stream = dial("127.0.0.7", server.addr).await;
    for _ in 0..3 {
        let res = get(&mut stream, "/ping").await;
        assert_eq!((res.status, res.text().as_str()), (200, "ok"));
        assert!(
            res.header("x-peer").unwrap().starts_with("127.0.0.7:"),
            "{:?}",
            res.header("x-peer")
        );
    }
}

#[tokio::test]
async fn a_connection_that_sends_nothing_is_closed_after_the_idle_timeout() {
    let limits = Limits {
        idle_timeout: ms(400),
        ..Limits::default()
    };
    let server = start(limits).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    let closed = closed_after(&mut stream, Duration::from_secs(5)).await;
    let closed = closed.expect("an idle connection stays open");
    assert!(
        closed >= ms(350) && closed < Duration::from_secs(3),
        "{closed:?}"
    );
}

#[tokio::test]
async fn the_header_clock_starts_at_the_first_byte_and_not_at_connect() {
    let limits = Limits {
        header_timeout: ms(250),
        idle_timeout: ms(2500),
        ..Limits::default()
    };
    let server = start(limits).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    tokio::time::sleep(ms(700)).await;
    assert_open(&mut stream).await;
    stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: test\r\n")
        .await
        .unwrap();
    let closed = closed_after(&mut stream, Duration::from_secs(2))
        .await
        .expect("a head that never ends keeps the connection open");
    assert!(closed >= ms(200) && closed < ms(1500), "{closed:?}");
}

#[tokio::test]
async fn a_keep_alive_connection_idles_out_counted_from_its_last_answer() {
    let limits = Limits {
        idle_timeout: ms(700),
        ..Limits::default()
    };
    let server = start(limits).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    assert_eq!(get(&mut stream, "/ping").await.status, 200);
    tokio::time::sleep(ms(400)).await;
    assert_eq!(
        get(&mut stream, "/ping").await.status,
        200,
        "a second request before the idle timeout still gets through"
    );
    let closed = closed_after(&mut stream, Duration::from_secs(5))
        .await
        .expect("the connection idles out");
    assert!(
        closed >= ms(600),
        "{closed:?}: the clock restarted at the second answer"
    );
}

#[tokio::test]
async fn a_request_in_flight_is_not_cut_off_by_either_timeout() {
    let limits = Limits {
        header_timeout: ms(200),
        idle_timeout: ms(200),
        ..Limits::default()
    };
    let server = start_with(limits, nobody(), ms(1000)).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    let started = Instant::now();
    let res = get(&mut stream, "/slow").await;
    assert_eq!((res.status, res.text().as_str()), (200, "slow"));
    assert!(started.elapsed() >= ms(900));
}

#[tokio::test]
async fn an_answer_that_streams_keeps_its_connection_in_flight_until_the_body_ends() {
    let limits = Limits {
        header_timeout: ms(200),
        idle_timeout: ms(200),
        ..Limits::default()
    };
    let server = start(limits).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    let res = get(&mut stream, "/stream").await;
    assert_eq!((res.status, res.text().as_str()), (200, "xxxxx"));
}

#[tokio::test]
async fn a_client_that_shuts_down_its_writing_half_after_its_request_still_gets_the_answer() {
    let server = start_with(Limits::default(), nobody(), ms(300)).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    stream
        .write_all(b"GET /slow HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    stream.shutdown().await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    assert!(
        raw.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    assert!(raw.ends_with(b"slow"));
}

#[tokio::test]
async fn a_source_address_holds_at_most_the_cap_and_a_closed_connection_frees_a_slot() {
    let server = start(caps(3, 100)).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(dial("127.0.0.2", server.addr).await);
    }
    for stream in &mut held {
        assert_eq!(get(stream, "/ping").await.status, 200);
    }

    let mut fourth = dial("127.0.0.2", server.addr).await;
    let mut bytes = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(2), fourth.read_to_end(&mut bytes)).await;
    assert!(closed.is_ok(), "the fourth connection stays open");
    assert!(bytes.is_empty(), "a refused connection gets no answer");

    let mut other = dial("127.0.0.3", server.addr).await;
    assert_eq!(get(&mut other, "/ping").await.status, 200);

    drop(held.remove(1));
    let mut served = false;
    for _ in 0..40 {
        let mut again = dial("127.0.0.2", server.addr).await;
        again
            .write_all(b"GET /ping HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut raw = Vec::new();
        let _ = again.read_to_end(&mut raw).await;
        if raw.starts_with(b"HTTP/1.1 200") {
            served = true;
            break;
        }
        tokio::time::sleep(ms(50)).await;
    }
    assert!(served, "the slot of the closed connection was never freed");
}

#[tokio::test]
async fn a_trusted_proxy_is_not_held_to_the_per_address_cap() {
    let proxy: IpAddr = "127.0.0.4".parse().unwrap();
    let exempt: Exempt = Arc::new(move |ip| ip == proxy);
    let server = start_with(caps(2, 100), exempt, ms(1500)).await;
    let mut proxied = Vec::new();
    for _ in 0..6 {
        proxied.push(dial("127.0.0.4", server.addr).await);
    }
    for stream in &mut proxied {
        assert_eq!(get(stream, "/ping").await.status, 200);
    }
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(dial("127.0.0.5", server.addr).await);
    }
    let mut served = 0;
    for stream in &mut held {
        if closed_after(stream, ms(300)).await.is_none() {
            served += 1;
        }
    }
    assert_eq!(served, 2, "an address that is not a proxy keeps the cap");
}

/// B holds the oldest connection and A the most. At the total cap the connection that goes is
/// A's longest idle: the busiest address pays, not the longest idle connection of all.
#[tokio::test]
async fn at_the_total_cap_the_idlest_connection_of_the_busiest_address_is_closed() {
    let server = start(caps(4, 4)).await;
    let mut b1 = dial("127.0.0.3", server.addr).await;
    tokio::time::sleep(ms(30)).await;
    let mut a1 = dial("127.0.0.2", server.addr).await;
    tokio::time::sleep(ms(30)).await;
    let mut a2 = dial("127.0.0.2", server.addr).await;
    tokio::time::sleep(ms(30)).await;
    let mut a3 = dial("127.0.0.2", server.addr).await;
    tokio::time::sleep(ms(30)).await;
    let mut c1 = dial("127.0.0.4", server.addr).await;

    assert!(
        closed_after(&mut a1, Duration::from_secs(2))
            .await
            .is_some(),
        "the longest idle connection of the busiest address is closed"
    );
    for (name, stream) in [
        ("b1", &mut b1),
        ("a2", &mut a2),
        ("a3", &mut a3),
        ("c1", &mut c1),
    ] {
        assert_eq!(get(stream, "/ping").await.status, 200, "{name}");
    }
}

/// The oldest connection of the busiest address has a request in flight, so it stays, and the
/// next idle one goes.
#[tokio::test]
async fn a_connection_with_a_request_in_flight_is_never_the_one_closed() {
    let server = start_with(caps(3, 3), nobody(), ms(1200)).await;
    let mut a1 = dial("127.0.0.2", server.addr).await;
    send_slow(&mut a1).await;
    tokio::time::sleep(ms(30)).await;
    let mut a2 = dial("127.0.0.2", server.addr).await;
    tokio::time::sleep(ms(30)).await;
    let mut a3 = dial("127.0.0.2", server.addr).await;
    tokio::time::sleep(ms(100)).await;
    let mut c1 = dial("127.0.0.4", server.addr).await;

    assert!(
        closed_after(&mut a2, Duration::from_secs(2))
            .await
            .is_some(),
        "the idle connection that came after the one in flight goes"
    );
    assert_open(&mut a3).await;
    let res = read_one(&mut a1).await;
    assert_eq!((res.status, res.text().as_str()), (200, "slow"));
    assert_eq!(get(&mut c1, "/ping").await.status, 200);
}

#[tokio::test]
async fn when_every_connection_has_a_request_in_flight_the_new_one_is_refused() {
    let server = start_with(caps(3, 2), nobody(), ms(1000)).await;
    let mut a = dial("127.0.0.2", server.addr).await;
    send_slow(&mut a).await;
    let mut b = dial("127.0.0.3", server.addr).await;
    send_slow(&mut b).await;
    tokio::time::sleep(ms(100)).await;

    let mut c = dial("127.0.0.4", server.addr).await;
    let mut bytes = Vec::new();
    let closed = tokio::time::timeout(Duration::from_millis(800), c.read_to_end(&mut bytes)).await;
    assert!(closed.is_ok() && bytes.is_empty(), "{closed:?} {bytes:?}");

    for stream in [&mut a, &mut b] {
        assert_eq!(read_one(stream).await.text(), "slow");
    }
    let mut again = dial("127.0.0.4", server.addr).await;
    assert_eq!(get(&mut again, "/ping").await.status, 200);
}

#[tokio::test]
async fn a_request_head_over_the_limit_is_refused_after_a_bounded_read() {
    let server = start(Limits::default()).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    let junk = "a".repeat(512 * 1024);
    let head = format!("GET /ping HTTP/1.1\r\nHost: test\r\nX-Junk: {junk}\r\n\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await;
    assert!(
        raw.starts_with(b"HTTP/1.1 431"),
        "{}",
        String::from_utf8_lossy(&raw[..raw.len().min(60)])
    );
    let read = server.counters.socket_read();
    assert!(
        read < 128 * 1024,
        "the server read {read} bytes of a 512 KiB head"
    );
}

#[tokio::test]
async fn a_failing_accept_does_not_end_the_loop() {
    let server = start(Limits::default()).await;
    server.counters.fail_accepts.store(3, Ordering::Relaxed);
    let mut stream = dial("127.0.0.2", server.addr).await;
    assert_eq!(get(&mut stream, "/ping").await.status, 200);
    assert_eq!(server.counters.fail_accepts.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn shutdown_stops_accepting_and_lets_the_request_in_flight_finish() {
    let mut server = start_with(Limits::default(), nobody(), ms(700)).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    send_slow(&mut stream).await;
    tokio::time::sleep(ms(100)).await;

    server.stop();
    let mut refused = false;
    for _ in 0..40 {
        if TcpStream::connect(server.addr).await.is_err() {
            refused = true;
            break;
        }
        tokio::time::sleep(ms(50)).await;
    }
    assert!(refused, "the listener is still open after the stop");
    let res = read_one(&mut stream).await;
    assert_eq!((res.status, res.text().as_str()), (200, "slow"));
}

/// HP8: 1,000 idle sockets from one address and 1,000 more over eight others, then a poll on a
/// fresh connection from a ninth.
#[tokio::test]
async fn a_poll_gets_through_a_flood_of_idle_sockets() {
    let needed = 4 * 2000 + 512;
    let soft = soft_nofile_limit();
    assert!(
        soft >= needed,
        "this test opens about {needed} sockets; raise `ulimit -n` (now {soft})"
    );
    let server = start(Limits::default()).await;

    let mut attackers = Vec::new();
    for _ in 0..1000 {
        attackers.push(dial("127.0.0.2", server.addr).await);
    }
    for i in 0..1000 {
        attackers.push(dial(&format!("127.0.0.{}", 3 + i % 8), server.addr).await);
    }
    tokio::time::sleep(ms(300)).await;

    let started = Instant::now();
    let mut poll = dial("127.0.0.1", server.addr).await;
    let res = get(&mut poll, "/ping").await;
    let took = started.elapsed();
    assert_eq!((res.status, res.text().as_str()), (200, "ok"));
    println!("a poll behind 2,000 idle sockets took {took:?}");
    assert!(took < ms(100), "{took:?}");
    drop(poll);

    tokio::time::sleep(ms(300)).await;
    let open = attackers.iter().filter(|s| !closed_now(s)).count();
    assert_eq!(
        open, 255,
        "256 connections fit, and the poll took one slot from an attacker"
    );
}

fn soft_nofile_limit() -> usize {
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap();
    limits
        .lines()
        .find(|l| l.starts_with("Max open files"))
        .and_then(|l| l.split_whitespace().nth(3))
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX)
}
