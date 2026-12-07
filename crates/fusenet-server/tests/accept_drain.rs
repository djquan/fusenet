//! What the accept loop does when it is told to stop: the listener closes, a connection with no
//! request in flight closes at once, a request in flight is answered whole before the loop
//! returns, and what is still in flight when the grace ends is left behind. `shutdown` and
//! `restart` answer on the connection that asked and then stop the server, so the answer has to
//! be on the wire before the process can go.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use fusenet_server::http::accept::{self, Exempt, Limits, Serve};
use hyper::body::Incoming;
use hyper::{Request, Response};
use support::net::{CountingListener, WAIT, closed_after, dial, get, ms, read_one, until};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinHandle;

/// `/slow` answers once the test opens the gate, anything else at once.
#[derive(Clone)]
struct Gated {
    entered: Arc<AtomicUsize>,
    gate: Arc<Semaphore>,
}

impl Serve for Gated {
    async fn serve(&self, _peer: SocketAddr, req: Request<Incoming>) -> Response<Body> {
        if req.uri().path() == "/slow" {
            self.entered.fetch_add(1, Ordering::SeqCst);
            let _pass = self.gate.acquire().await;
            return Response::new(Body::from("slow"));
        }
        Response::new(Body::from("ok"))
    }
}

struct Running {
    addr: SocketAddr,
    slow: Gated,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Running {
    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }

    /// Whether the loop has returned, after giving it `within` to.
    async fn returned_within(&mut self, within: Duration) -> bool {
        tokio::time::timeout(within, &mut self.task).await.is_ok()
    }

    /// Sends a request for `/slow` and waits until the server is answering it.
    async fn slow_in_flight(&self, stream: &mut TcpStream) {
        let before = self.slow.entered.load(Ordering::SeqCst);
        stream
            .write_all(b"GET /slow HTTP/1.1\r\nHost: test\r\n\r\n")
            .await
            .unwrap();
        until("the slow request to be in flight", || {
            self.slow.entered.load(Ordering::SeqCst) > before
        })
        .await;
    }

    /// Lets the slow requests answer.
    fn open(&self) {
        self.slow.gate.add_permits(Semaphore::MAX_PERMITS / 2);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start(limits: Limits) -> Running {
    let (listener, addr, _) = CountingListener::bind().await;
    let (stop, stopped) = oneshot::channel::<()>();
    let exempt: Exempt = Arc::new(|_| false);
    let slow = Gated {
        entered: Arc::default(),
        gate: Arc::new(Semaphore::new(0)),
    };
    let task = tokio::spawn(accept::serve(
        listener,
        slow.clone(),
        limits,
        exempt,
        async move {
            let _ = stopped.await;
        },
    ));
    Running {
        addr,
        slow,
        stop: Some(stop),
        task,
    }
}

#[test]
fn the_grace_a_stop_gives_a_request_in_flight_is_three_seconds_by_default() {
    assert_eq!(Limits::default().drain, Duration::from_secs(3));
}

#[tokio::test]
async fn a_connection_with_no_request_in_flight_is_closed_at_the_stop_and_the_loop_returns() {
    let mut server = start(Limits::default()).await;
    let mut kept = Vec::new();
    for source in ["127.0.0.2", "127.0.0.3", "127.0.0.4"] {
        let mut stream = dial(source, server.addr).await;
        assert_eq!(get(&mut stream, "/ping").await.status, 200);
        kept.push(stream);
    }
    let mut silent = dial("127.0.0.5", server.addr).await;

    server.stop();
    for (n, stream) in kept.iter_mut().enumerate() {
        assert!(
            closed_after(stream, WAIT).await.is_some(),
            "idle connection {n} was still open after the stop"
        );
    }
    assert!(
        closed_after(&mut silent, WAIT).await.is_some(),
        "a connection that never sent a byte was still open"
    );
    assert!(
        server.returned_within(WAIT).await,
        "the loop did not return with nothing in flight"
    );
    assert!(
        TcpStream::connect(server.addr).await.is_err(),
        "the listener is still open"
    );
}

#[tokio::test]
async fn the_loop_returns_only_after_the_request_in_flight_is_answered_whole() {
    let mut server = start(Limits::default()).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    server.slow_in_flight(&mut stream).await;

    server.stop();
    assert!(
        !server.returned_within(ms(300)).await,
        "the loop returned while a request was still being answered"
    );
    server.open();
    let answer = read_one(&mut stream).await;
    assert_eq!((answer.status, answer.text().as_str()), (200, "slow"));
    assert!(
        closed_after(&mut stream, WAIT).await.is_some(),
        "the connection stayed open after its last answer"
    );
    assert!(
        server.returned_within(WAIT).await,
        "the loop did not return once the answer was sent"
    );
}

#[tokio::test]
async fn a_request_that_outlasts_the_grace_is_left_behind_when_it_ends() {
    let limits = Limits {
        drain: ms(300),
        ..Limits::default()
    };
    let mut server = start(limits).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    server.slow_in_flight(&mut stream).await;
    let stopped_at = Instant::now();

    server.stop();
    assert!(
        server.returned_within(WAIT).await,
        "a request that never answers held the stop"
    );
    let waited = stopped_at.elapsed();
    // timing: the stop's own 300 ms grace sets this floor, counted from before the stop.
    assert!(waited >= ms(300), "the grace was not given: {waited:?}");
}

#[tokio::test]
async fn a_head_that_is_only_half_sent_does_not_hold_the_stop_past_the_grace() {
    // A head timeout past WAIT, so only the grace can end the half-sent head in time.
    let limits = Limits {
        drain: ms(300),
        header_timeout: 2 * WAIT,
        ..Limits::default()
    };
    let mut server = start(limits).await;
    let mut stream = dial("127.0.0.2", server.addr).await;
    stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: te")
        .await
        .unwrap();
    tokio::time::sleep(ms(100)).await;

    server.stop();
    assert!(
        server.returned_within(WAIT).await,
        "half a request held the stop"
    );
}
