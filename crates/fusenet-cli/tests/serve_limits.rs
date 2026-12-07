//! The connection and body limits of HP8, through the real `fusenet serve`: the accept loop with
//! the server's own trusted proxies behind it, and the body rule with the real keys and the real
//! upload directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use support::serve::{Opts, Req, Serve, config_text, connect};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The soft limit on open files of this process, from `/proc/self/limits`.
fn open_file_limit() -> u64 {
    std::fs::read_to_string("/proc/self/limits")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Max open files"))
        .and_then(|line| line.split_whitespace().nth(3))
        .and_then(|soft| soft.parse().ok())
        .unwrap_or(0)
}

async fn answers(addr: SocketAddr, source: &str) -> bool {
    let mut stream = connect(addr, Some(source.parse().unwrap())).await;
    stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut buf = [0u8; 64];
    matches!(
        tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await,
        Ok(Ok(n)) if n > 0
    )
}

/// The times of 20 polls, each on a fresh connection, while 2,000 idle sockets are held open,
/// sorted. `None` when `ulimit -n` is too low for the sockets.
async fn polls_through_2000_idle_sockets() -> Option<Vec<Duration>> {
    if open_file_limit() < 2_500 {
        eprintln!(
            "skipped: ulimit -n is {}, and the test holds 2,000 sockets",
            open_file_limit()
        );
        return None;
    }
    let serve = Serve::start(
        "flood",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let mut held = Vec::new();
    for _ in 0..1_000 {
        held.push(connect(serve.addr, Some("127.0.0.2".parse().unwrap())).await);
    }
    for n in 0..1_000 {
        let source = format!("127.0.0.{}", 3 + n % 8);
        held.push(connect(serve.addr, Some(source.parse().unwrap())).await);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let poll = Req::get(&format!("/api?mode=queue&apikey={key}"));
    let mut times = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        let response = serve.send(&poll).await;
        times.push(started.elapsed());
        assert_eq!(response.status, 200);
    }
    times.sort();
    println!(
        "polls through 2,000 idle sockets: median {:?}, worst {:?}",
        times[10], times[19]
    );
    drop(held);
    Some(times)
}

#[tokio::test]
async fn a_poll_on_a_fresh_connection_is_answered_through_2000_idle_sockets() {
    polls_through_2000_idle_sockets().await;
}

#[tokio::test]
#[ignore = "perf: HP8, a poll through 2,000 idle sockets answers in a median under 25 ms and at worst 250 ms; run with cargo test -p fusenet-cli --test cli serve_limits::a_poll_on_a_fresh_connection_answers_inside_25_ms_through_2000_idle_sockets -- --ignored"]
async fn a_poll_on_a_fresh_connection_answers_inside_25_ms_through_2000_idle_sockets() {
    let Some(times) = polls_through_2000_idle_sockets().await else {
        return;
    };
    // timing: a promise about speed, so this test is ignored by default and run on a quiet machine.
    assert!(
        times[10] < Duration::from_millis(25),
        "median {:?}",
        times[10]
    );
    // timing: as above.
    assert!(
        times[19] < Duration::from_millis(250),
        "worst {:?}",
        times[19]
    );
}

#[tokio::test]
async fn one_address_holds_32_connections_and_a_trusted_proxy_is_not_held_to_that() {
    let serve = Serve::start(
        "per-address",
        Opts {
            config: Some(config_text("trusted_proxies = [\"127.0.0.4\"]\n")),
            ..Opts::default()
        },
    )
    .await;
    for (source, expected) in [("127.0.0.2", 32), ("127.0.0.4", 48)] {
        let mut held = Vec::new();
        let mut served = 0;
        for _ in 0..48 {
            let mut stream = connect(serve.addr, Some(source.parse().unwrap())).await;
            stream
                .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await
                .unwrap();
            let mut buf = [0u8; 64];
            let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await;
            if matches!(read, Ok(Ok(n)) if n > 0) {
                served += 1;
                held.push(stream);
            }
        }
        assert_eq!(served, expected, "{source}");
        assert!(
            answers(serve.addr, "127.0.0.9").await,
            "another address is not held"
        );
    }
}

/// A multipart body of one file part of `bytes` bytes, as Sonarr sends an NZB.
fn upload(bytes: usize) -> Vec<u8> {
    let mut body = b"--XX\r\nContent-Disposition: form-data; name=\"name\"; filename=\"a.nzb\"\r\nContent-Type: application/x-nzb\r\n\r\n".to_vec();
    body.extend(std::iter::repeat_n(b'x', bytes));
    body.extend_from_slice(b"\r\n--XX--\r\n");
    body
}

fn multipart(path: &str, body: Vec<u8>) -> Req {
    Req::post(path)
        .header("Content-Type", "multipart/form-data; boundary=XX")
        .body(body)
}

fn staged(serve: &Serve) -> usize {
    std::fs::read_dir(serve.data_dir().join("nzb/tmp"))
        .unwrap()
        .count()
}

#[tokio::test]
async fn a_file_part_needs_a_key_that_may_upload_and_is_not_kept_when_the_request_is_over() {
    let serve = Serve::start(
        "upload",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let (full, nzb, feed) = (
        serve.key("api_key"),
        serve.key("nzb_key"),
        serve.key("feed_key"),
    );
    let body = || upload(2 * 1024 * 1024);
    for (query, expected) in [
        ("mode=addfile".to_owned(), 403),
        ("mode=addfile&apikey=wrong".to_owned(), 403),
        (format!("mode=addfile&apikey={feed}"), 403),
        (format!("mode=addfile&apikey={nzb}"), 200),
        (format!("mode=addfile&apikey={full}"), 200),
    ] {
        let response = serve
            .send(&multipart(&format!("/api?{query}"), body()))
            .await;
        assert_eq!(response.status, expected, "{query}: {}", response.text());
        assert_eq!(staged(&serve), 0, "{query}: nothing is left in nzb/tmp");
    }
    // The key may come in the multipart body itself, as a field before the file.
    let mut keyed = format!(
        "--XX\r\nContent-Disposition: form-data; name=\"apikey\"\r\n\r\n{nzb}\r\n--XX\r\nContent-Disposition: form-data; name=\"mode\"\r\n\r\naddfile\r\n"
    )
    .into_bytes();
    keyed.extend_from_slice(&upload(1000)[b"--XX\r\n".len() - 6..]);
    let response = serve.send(&multipart("/api", keyed)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(staged(&serve), 0);
}

#[tokio::test]
async fn a_body_of_50_mib_with_no_key_is_refused_early_and_stages_nothing() {
    let serve = Serve::start(
        "big-body",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let total = 50 * 1024 * 1024usize;
    for path in ["/api?mode=addfile", "/api?mode=addfile&apikey=wrong"] {
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: multipart/form-data; boundary=XX\r\nContent-Length: {total}\r\n\r\n"
        );
        let mut stream = connect(serve.addr, None).await;
        stream.write_all(head.as_bytes()).await.unwrap();
        let first = upload(1024 * 1024);
        // Refused early means the server may answer and close before it has all of this.
        let _ = stream
            .write_all(&first[..first.len().min(1024 * 1024)])
            .await;
        let mut answer = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(10), async {
            let mut buf = [0u8; 4096];
            loop {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        answer.extend_from_slice(&buf[..n]);
                        if answer.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
        })
        .await;
        assert!(read.is_ok(), "{path}: no answer");
        let status = String::from_utf8_lossy(&answer);
        assert!(
            status.starts_with("HTTP/1.1 403") || status.starts_with("HTTP/1.1 413"),
            "{path}: {status}"
        );
        assert_eq!(staged(&serve), 0, "{path}");
    }
}

#[tokio::test]
async fn a_urlencoded_body_over_64_kib_with_no_key_is_refused_from_its_length() {
    let serve = Serve::start(
        "urlencoded",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let head = "POST /api HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 70000\r\n\r\nmode=queue";
    let mut stream = connect(serve.addr, None).await;
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 413"));
}

#[tokio::test]
async fn the_login_and_setup_forms_are_bounded_in_size_and_in_time() {
    let serve = Serve::start(
        "forms",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let big = Req::post("/setup")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(vec![b'a'; 70_000]);
    assert_eq!(serve.send(&big).await.status, 413);
    let plain = Req::post("/setup")
        .header("Content-Type", "text/plain")
        .body(b"x".to_vec());
    assert_eq!(serve.send(&plain).await.status, 415);

    // A form that promises a body and sends none is cut off, not waited for.
    let head = "POST /setup HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 100\r\n\r\nsetup_token=";
    let mut stream = connect(serve.addr, None).await;
    stream.write_all(head.as_bytes()).await.unwrap();
    let started = Instant::now();
    let mut answer = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 408"));
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}
