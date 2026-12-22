//! HP12's clocks and body caps against real listeners: the cap on every kind of body, gzip files
//! and `Content-Encoding` under the same cap, and a gigabyte of zeros that is never held.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::outbound_support;

use std::io::Write;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::rerun_as_child;
use flate2::Compression;
use flate2::write::GzEncoder;
use fusenet_server::outbound::{BodyCap, Error, Outbound, Purpose, Timeouts};
use fusenet_server::redact::Redactor;
use outbound_support::{Answer, MIB, NZB, Origin, gzip, gzip_zeros, indexer, ok, zeros};

// ---------------------------------------------------------------------------------------------
// Clocks

#[tokio::test]
async fn an_origin_that_says_nothing_times_out_on_the_idle_clock() {
    let origin = Origin::start(|_| Answer::Hang);
    let timeouts = Timeouts {
        connect: Duration::from_secs(5),
        idle: Duration::from_millis(300),
        total: Duration::from_secs(120),
    };
    let client = Outbound::with_timeouts(
        Purpose::Indexer {
            allow_private: true,
        },
        Redactor::new(),
        timeouts,
    )
    .unwrap();
    let started = Instant::now();
    let result = client.get(origin.url("/"), BodyCap::Caps).await;
    assert!(matches!(result, Err(Error::TimedOut { .. })), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the 120 s total clock ended it, not the idle clock"
    );
}

#[tokio::test]
async fn an_origin_that_trickles_a_body_runs_into_the_total_clock() {
    let origin = Origin::start(|_| {
        Answer::streamed(&[], |stream| {
            for _ in 0..200 {
                stream.write_all(b"x")?;
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        })
    });
    let timeouts = Timeouts {
        connect: Duration::from_secs(5),
        idle: Duration::from_secs(5),
        total: Duration::from_millis(600),
    };
    let client = Outbound::with_timeouts(
        Purpose::Indexer {
            allow_private: true,
        },
        Redactor::new(),
        timeouts,
    )
    .unwrap();
    // The body trickles in 50 ms apart, far inside the idle clock, and would end after 10 s: a
    // time-out can only be the total clock's.
    let result = client.get(origin.url("/"), BodyCap::Nzb).await;
    assert!(matches!(result, Err(Error::TimedOut { .. })), "{result:?}");
}

// ---------------------------------------------------------------------------------------------
// Body caps

#[test]
fn the_caps_are_the_plans() {
    assert_eq!(BodyCap::Nzb.bytes(), 100 * MIB);
    assert_eq!(BodyCap::Rss.bytes(), 16 * MIB);
    assert_eq!(BodyCap::Caps.bytes(), MIB);
    assert_eq!(BodyCap::App.bytes(), 16 * MIB);
    assert_eq!(BodyCap::Metadata.bytes(), 8 * MIB);
    assert_eq!(BodyCap::Notify.bytes(), MIB / 16);
}

#[tokio::test]
async fn a_body_of_exactly_the_cap_passes_and_one_byte_more_does_not() {
    for cap in [
        BodyCap::Caps,
        BodyCap::Rss,
        BodyCap::App,
        BodyCap::Metadata,
        BodyCap::Notify,
        BodyCap::Nzb,
    ] {
        let limit = cap.bytes();
        // One answer with a length, one without (it ends where the connection does).
        let sized = Origin::start(move |seen| {
            let size = if seen.path() == "/over" {
                limit + 1
            } else {
                limit
            };
            Answer::ok(vec![b'a'; size])
        });
        let unsized_ = Origin::start(move |seen| {
            let size = if seen.path() == "/over" {
                limit + 1
            } else {
                limit
            };
            Answer::streamed(&[], zeros(size))
        });
        for origin in [&sized, &unsized_] {
            let client = indexer(true);
            let reply = ok(client.get(origin.url("/exact"), cap).await);
            assert_eq!(reply.body.len(), limit, "{cap:?}");
            let result = client.get(origin.url("/over"), cap).await;
            assert!(
                matches!(result, Err(Error::TooLarge { cap: over }) if over == cap),
                "{cap:?}: {result:?}"
            );
        }
    }
}

#[tokio::test]
async fn each_kind_of_body_has_its_own_cap() {
    let origin = Origin::start(|_| Answer::ok(vec![b'a'; 2 * MIB]));
    let client = indexer(true);
    assert!(matches!(
        client.get(origin.url("/"), BodyCap::Caps).await,
        Err(Error::TooLarge { cap: BodyCap::Caps })
    ));
    assert_eq!(
        ok(client.get(origin.url("/"), BodyCap::Rss).await)
            .body
            .len(),
        2 * MIB
    );
    assert_eq!(
        ok(client.get(origin.url("/"), BodyCap::Nzb).await)
            .body
            .len(),
        2 * MIB
    );
}

#[tokio::test]
async fn an_nzb_is_unzipped_whether_or_not_the_server_says_it_is_gzip() {
    let zipped = gzip(NZB.as_bytes());
    let origin = Origin::start({
        let zipped = zipped.clone();
        move |seen| match seen.path() {
            // `Content-Encoding: gzip`: the HTTP layer undoes it.
            "/encoded" => Answer::ok(zipped.clone()).with("Content-Encoding", "gzip"),
            // A `.nzb.gz` served as it is, with no header that says so.
            "/file.nzb.gz" => Answer::ok(zipped.clone()).with("Content-Type", "application/x-nzb"),
            // Both: a gzip file that is also sent encoded.
            "/both" => Answer::ok(gzip(&zipped)).with("Content-Encoding", "gzip"),
            // Two members, as `cat a.gz b.gz` makes them.
            "/members" => {
                let mut two = gzip(b"<nzb>");
                two.extend(gzip(b"</nzb>"));
                Answer::ok(two)
            }
            "/plain" => Answer::ok(NZB),
            _ => Answer::status(404, ""),
        }
    });
    let client = indexer(true);
    for path in ["/encoded", "/file.nzb.gz", "/both", "/plain"] {
        let reply = ok(client.get(origin.url(path), BodyCap::Nzb).await);
        assert_eq!(reply.body, NZB.as_bytes(), "{path}");
    }
    assert_eq!(
        ok(client.get(origin.url("/members"), BodyCap::Nzb).await).body,
        b"<nzb></nzb>"
    );

    // Only an NZB is unzipped from a file. A feed or caps document that happens to be gzip
    // is handed over as it is, though `Content-Encoding` is undone for every kind.
    assert_eq!(
        ok(client.get(origin.url("/file.nzb.gz"), BodyCap::Rss).await).body,
        zipped
    );
    assert_eq!(
        ok(client.get(origin.url("/encoded"), BodyCap::Rss).await).body,
        NZB.as_bytes()
    );
    assert_eq!(
        ok(client.get(origin.url("/encoded"), BodyCap::Caps).await).body,
        NZB.as_bytes()
    );
}

#[tokio::test]
async fn a_gzip_body_that_is_not_gzip_is_a_decompress_error() {
    let zipped = gzip(NZB.as_bytes());
    let cut = zipped[..zipped.len() / 2].to_vec();
    let mut corrupt = zipped.clone();
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 0xff;
    corrupt[middle + 1] ^= 0xff;
    let origin = Origin::start(move |seen| match seen.path() {
        "/encoded-cut" => Answer::ok(cut.clone()).with("Content-Encoding", "gzip"),
        "/encoded-junk" => Answer::ok("this is not gzip at all").with("Content-Encoding", "gzip"),
        "/raw-cut" => Answer::ok(cut.clone()),
        "/raw-corrupt" => Answer::ok(corrupt.clone()),
        "/raw-header-only" => Answer::ok(vec![0x1f, 0x8b]),
        _ => Answer::status(404, ""),
    });
    let client = indexer(true);
    for path in [
        "/encoded-cut",
        "/encoded-junk",
        "/raw-cut",
        "/raw-corrupt",
        "/raw-header-only",
    ] {
        let result = client.get(origin.url(path), BodyCap::Nzb).await;
        assert!(
            matches!(result, Err(Error::Decompress(_))),
            "{path}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_gigabyte_gzip_bomb_stops_at_the_cap() {
    let origin = Origin::start(|seen| match seen.path() {
        "/encoded" => Answer::streamed(&[("Content-Encoding", "gzip")], gzip_zeros(1024)),
        // The bytes of a `.nzb.gz`, sent as a plain file.
        _ => Answer::streamed(&[("Content-Type", "application/x-nzb")], gzip_zeros(1024)),
    });
    let client = indexer(true);
    for (path, cap) in [
        ("/encoded", BodyCap::Nzb),
        ("/raw", BodyCap::Nzb),
        ("/encoded", BodyCap::Rss),
        ("/encoded", BodyCap::Caps),
    ] {
        let started = Instant::now();
        let result =
            tokio::time::timeout(Duration::from_secs(120), client.get(origin.url(path), cap))
                .await
                .unwrap_or_else(|_| panic!("{path} {cap:?}: the client kept reading"));
        assert!(
            matches!(result, Err(Error::TooLarge { cap: over }) if over == cap),
            "{path} {cap:?}: {result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{path} {cap:?}"
        );
    }
}

#[tokio::test]
async fn an_endless_gzip_stream_is_cut_off_and_the_origin_sees_the_client_leave() {
    let (gone, mut gone_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let origin = Origin::start(move |_| {
        let gone = gone.clone();
        Answer::streamed(&[("Content-Encoding", "gzip")], move |stream| {
            // Stored blocks do not shrink, so the wire fills at the speed of the client.
            let mut gzip = GzEncoder::new(stream, Compression::none());
            let block = vec![0u8; MIB];
            let result = loop {
                if let Err(error) = gzip.write_all(&block) {
                    break Err(error);
                }
            };
            let _ = gone.send(());
            result
        })
    });
    let result = indexer(true).get(origin.url("/"), BodyCap::Nzb).await;
    assert!(
        matches!(result, Err(Error::TooLarge { cap: BodyCap::Nzb })),
        "{result:?}"
    );
    // The connection closes when the runtime gets to it, so this waits on the runtime.
    tokio::time::timeout(Duration::from_secs(30), gone_rx.recv())
        .await
        .expect("the origin was still writing");
}

/// The measurement of a child, so a bomb that is held whole cannot hide: the process's peak
/// resident set is its own, and a gigabyte decoded in memory would be a gigabyte.
const CHILD_ENV: &str = "FUSENET_OUTBOUND_CHILD";

fn peak_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[tokio::test]
async fn child_that_meets_a_gigabyte_gzip_bomb() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let origin = Origin::start(|seen| match seen.path() {
        "/encoded" => Answer::streamed(&[("Content-Encoding", "gzip")], gzip_zeros(1024)),
        _ => Answer::streamed(&[], gzip_zeros(1024)),
    });
    let client = indexer(true);
    let before = peak_rss_kib();
    for path in ["/encoded", "/raw"] {
        let result = client.get(origin.url(path), BodyCap::Nzb).await;
        assert!(
            matches!(result, Err(Error::TooLarge { .. })),
            "{path}: {result:?}"
        );
    }
    println!("GREW_KIB={}", peak_rss_kib().saturating_sub(before));
}

#[test]
fn a_gigabyte_gzip_bomb_never_takes_more_than_the_cap_of_memory() {
    let run = rerun_as_child("outbound_bodies::child_that_meets_a_gigabyte_gzip_bomb")
        .env(CHILD_ENV, "bomb")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success(),
        "{out}\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let grew: u64 = out
        .lines()
        .find_map(|line| line.split_once("GREW_KIB=").map(|(_, kib)| kib.trim()))
        .unwrap_or_else(|| panic!("the child printed no measurement: {out}"))
        .parse()
        .unwrap();
    // The cap is 100 MiB. A buffer that grows by doubling, and the copy while it does, is under
    // twice that. Decoding the whole gigabyte would be five times what this allows.
    assert!(grew < 400 * 1024, "the peak rose by {} MiB", grew / 1024);
}
