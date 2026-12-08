//! The `/api` body rule on a real socket: what a caller with no valid key can make the server
//! read, where a key has to be for a file part to be read, and what is left on disk after.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use fusenet_server::http::accept::Limits;
use fusenet_server::http::body::BodyLimits;
use support::net::{WAIT, ms, read_one, until};
use support::rawhttp::{RawRequest, RawResponse};
use support::server::{
    FEED_KEY, FULL_KEY, NZB_KEY, Options, Served, route, send, start, start_with,
};
use support::upload::{Upload, head, multipart_head, upload, upload_framed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const MIB: u64 = 1024 * 1024;
const KIB: u64 = 1024;
const B: &str = "XfusenetBoundaryX";
const MP: &str = "multipart/form-data; boundary=XfusenetBoundaryX";
const URLENCODED: &str = "application/x-www-form-urlencoded";

type Gen = Box<dyn FnMut(u64, usize) -> Vec<u8> + Send>;

fn part_head(name: &str, filename: Option<&str>) -> String {
    match filename {
        Some(f) => format!(
            "--{B}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\nContent-Type: application/x-nzb\r\n\r\n"
        ),
        None => format!("--{B}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n"),
    }
}

/// `prefix`, then filler, then `suffix`, `total` bytes in all.
fn framed(prefix: Vec<u8>, suffix: Vec<u8>, total: u64) -> Gen {
    Box::new(move |offset, len| {
        let mut out = vec![b'a'; len];
        let end = offset + len as u64;
        let patch = |out: &mut Vec<u8>, bytes: &[u8], at: u64| {
            for (i, b) in bytes.iter().enumerate() {
                let pos = at + i as u64;
                if pos >= offset && pos < end {
                    out[(pos - offset) as usize] = *b;
                }
            }
        };
        patch(&mut out, &prefix, 0);
        patch(&mut out, &suffix, total - suffix.len() as u64);
        out
    })
}

fn multipart_with(first_part: String, total: u64) -> Gen {
    framed(
        first_part.into_bytes(),
        format!("\r\n--{B}--\r\n").into_bytes(),
        total,
    )
}

/// `total` bytes of 100-byte non-file fields.
fn many_fields(total: u64) -> Gen {
    let one = format!("{}{}\r\n", part_head("f", None), "x".repeat(100)).into_bytes();
    let tail = format!("--{B}--\r\n").into_bytes();
    Box::new(move |offset, len| {
        (0..len as u64)
            .map(|i| {
                let at = offset + i;
                if at >= total - tail.len() as u64 {
                    tail[(at - (total - tail.len() as u64)) as usize]
                } else {
                    one[(at % one.len() as u64) as usize]
                }
            })
            .collect()
    })
}

/// One multipart upload of `total` bytes to `target`.
async fn multipart_case(server: &Served, target: &str, total: u64, body: Gen) -> Upload {
    let head = multipart_head(server.addr, target, B, total);
    let up = upload(server.addr, head, total, body).await;
    tokio::time::sleep(ms(200)).await;
    up
}

fn status(up: &Upload) -> Option<u16> {
    up.response.as_ref().map(|r| r.status)
}

fn post(target: &str, content_type: Option<&str>, body: &[u8]) -> RawRequest {
    let mut req = RawRequest::get(target);
    req.method = "POST".into();
    if let Some(ct) = content_type {
        req = req.with_header("Content-Type", ct);
    }
    req.body = body.to_vec();
    req
}

fn mp(parts: &[(&str, Option<&str>, &str)]) -> Vec<u8> {
    let mut out = String::new();
    for (name, file, value) in parts {
        out.push_str(&part_head(name, *file));
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str(&format!("--{B}--\r\n"));
    out.into_bytes()
}

fn files_of(r: &RawResponse) -> (u16, Option<String>, Option<String>) {
    (
        r.status,
        r.header("x-route").map(str::to_owned),
        r.header("x-files").map(str::to_owned),
    )
}

#[tokio::test]
async fn a_50_mib_body_with_no_valid_key_is_refused_after_a_bounded_read() {
    let total = 50 * MIB;
    let cases: Vec<(&str, &str, Gen, u16)> = vec![
        (
            "a file part first",
            "/api?mode=addfile",
            multipart_with(part_head("name", Some("big.nzb")), total),
            403,
        ),
        (
            "a file part after a wrong key",
            "/api?mode=addfile&apikey=wrong",
            multipart_with(part_head("name", Some("big.nzb")), total),
            403,
        ),
        (
            "one 50 MiB text field",
            "/api?mode=addfile",
            multipart_with(part_head("name", None), total),
            413,
        ),
        (
            "50 MiB of 100-byte fields",
            "/api?mode=addfile",
            many_fields(total),
            413,
        ),
        (
            "a part header that never ends",
            "/api?mode=addfile",
            framed(format!("--{B}\r\nX-Junk: ").into_bytes(), Vec::new(), total),
            413,
        ),
    ];
    for (label, target, body, want) in cases {
        let server = start("").await;
        let up = multipart_case(&server, target, total, body).await;
        assert_eq!(status(&up), Some(want), "{label}");
        let read = server.counters.socket_read();
        assert!(
            read < 128 * KIB,
            "{label}: {read} bytes read from the socket"
        );
        assert_eq!(server.uploads.files(), 0, "{label}: a file was staged");
        println!("body: {label}: {want}, read from the socket {read}");
    }
}

#[tokio::test]
async fn the_refusals_say_what_sabnzbd_says() {
    let server = start("").await;
    let r = send(
        server.addr,
        &post(
            "/api?mode=addfile",
            Some(MP),
            &mp(&[("name", Some("a.nzb"), "x")]),
        ),
    )
    .await;
    assert_eq!(
        (
            r.status,
            r.header("content-type"),
            r.text().as_str(),
            r.header("connection")
        ),
        (
            403,
            Some("text/html;charset=utf-8"),
            "API Key Required",
            Some("close")
        )
    );
    let r = send(
        server.addr,
        &post(
            "/api?mode=addfile&apikey=wrong",
            Some(MP),
            &mp(&[("name", Some("a.nzb"), "x")]),
        ),
    )
    .await;
    assert_eq!((r.status, r.text().as_str()), (403, "API Key Incorrect"));
}

#[tokio::test]
async fn a_urlencoded_body_is_refused_by_its_length_before_any_of_it_is_read() {
    let total = 50 * MIB;
    let server = start("").await;
    let h = head(server.addr, "/api", URLENCODED, Some(total));
    let up = upload(
        server.addr,
        h,
        total,
        framed(b"mode=addurl&junk=".to_vec(), Vec::new(), total),
    )
    .await;
    tokio::time::sleep(ms(200)).await;
    assert_eq!(status(&up), Some(413));
    assert!(server.counters.socket_read() < 32 * KIB);
}

#[tokio::test]
async fn a_urlencoded_body_with_no_length_is_read_to_the_cap_and_refused() {
    let total = 50 * MIB;
    let server = start("").await;
    let h = head(server.addr, "/api", URLENCODED, None);
    let up = upload_framed(
        server.addr,
        h,
        total,
        true,
        framed(b"mode=addurl&junk=".to_vec(), Vec::new(), total),
    )
    .await;
    tokio::time::sleep(ms(200)).await;
    assert_eq!(status(&up), Some(413));
    assert!(server.counters.socket_read() < 128 * KIB);
}

#[tokio::test]
async fn a_body_the_rule_does_not_read_is_not_read() {
    let total = 50 * MIB;
    let server = start("").await;
    let h = head(
        server.addr,
        "/api?mode=queue",
        "application/octet-stream",
        Some(total),
    );
    let up = upload(server.addr, h, total, framed(Vec::new(), Vec::new(), total)).await;
    tokio::time::sleep(ms(200)).await;
    let res = up.response.as_ref().unwrap();
    assert_eq!((res.status, res.header("x-route")), (200, Some("sab")));
    assert!(server.counters.socket_read() < 128 * KIB);
}

#[tokio::test]
async fn a_valid_key_lets_a_50_mib_file_stream_to_disk() {
    let total = 50 * MIB;
    let server = start("").await;
    let up = multipart_case(
        &server,
        &format!("/api?mode=addfile&apikey={FULL_KEY}"),
        total,
        multipart_with(part_head("name", Some("big.nzb")), total),
    )
    .await;
    let res = up.response.as_ref().unwrap();
    assert_eq!(res.status, 200);
    let framing =
        (part_head("name", Some("big.nzb")).len() + format!("\r\n--{B}--\r\n").len()) as u64;
    let want = (total - framing).to_string();
    assert_eq!(res.header("x-file-bytes"), Some(want.as_str()));
    assert_eq!(res.header("x-file-disk-bytes"), Some(want.as_str()));
    assert_eq!(res.header("x-file-mode"), Some("600"));
    assert_eq!(
        res.header("x-file-in-dir"),
        Some(server.uploads.path().to_str().unwrap())
    );
    assert!(server.counters.socket_read() > total - KIB);
    assert_eq!(server.uploads.files(), 0, "the file outlived its request");
}

#[tokio::test]
async fn a_file_part_over_its_cap_is_refused_and_leaves_nothing() {
    let server = start_with(Options {
        body: BodyLimits {
            file: MIB,
            ..BodyLimits::default()
        },
        ..Options::default()
    })
    .await;
    let up = multipart_case(
        &server,
        &format!("/api?mode=addfile&apikey={FULL_KEY}"),
        2 * MIB,
        multipart_with(part_head("name", Some("big.nzb")), 2 * MIB),
    )
    .await;
    assert_eq!(status(&up), Some(413));
    assert_eq!(server.uploads.files(), 0);

    // The cap is the sum of a request's file parts.
    let two = [
        ("a", Some("a.nzb"), "x".repeat(700 * 1024)),
        ("b", Some("b.nzb"), "y".repeat(700 * 1024)),
    ];
    let body = mp(&two
        .iter()
        .map(|(n, f, v)| (*n, *f, v.as_str()))
        .collect::<Vec<_>>());
    let r = send(
        server.addr,
        &post(
            &format!("/api?mode=addfile&apikey={FULL_KEY}"),
            Some(MP),
            &body,
        ),
    )
    .await;
    assert_eq!(r.status, 413);
    assert_eq!(server.uploads.files(), 0);
}

#[tokio::test]
async fn two_file_parts_are_two_files_and_an_empty_one_is_an_empty_file() {
    let server = start("").await;
    let r = send(
        server.addr,
        &post(
            &format!("/api?mode=addfile&apikey={FULL_KEY}"),
            Some(MP),
            &mp(&[
                ("name", Some("one.nzb"), "<nzb/>"),
                ("nzbfile", Some("two.nzb"), ""),
                ("cat", None, "tv"),
            ]),
        ),
    )
    .await;
    assert_eq!(r.header("x-files"), Some("2"));
    assert_eq!(r.header("x-file-fields"), Some("name,nzbfile"));
    assert_eq!(r.header("x-file-names"), Some("one.nzb,two.nzb"));
    assert_eq!(r.header("x-file-bytes"), Some("6"));
    assert_eq!(r.header("x-file-disk-bytes"), Some("6"));
    assert_eq!(server.uploads.files(), 0);
}

#[tokio::test]
async fn a_client_that_hangs_up_mid_upload_leaves_no_file() {
    let server = start("").await;
    let total = 10 * MIB;
    let head = multipart_head(
        server.addr,
        &format!("/api?mode=addfile&apikey={FULL_KEY}"),
        B,
        total,
    );
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream.write_all(&head).await.unwrap();
    let mut chunk = multipart_with(part_head("name", Some("big.nzb")), total);
    stream.write_all(&chunk(0, 512 * 1024)).await.unwrap();
    until("the part to be staged", || server.uploads.files() == 1).await;
    drop(stream);
    until("the half-written file to be removed", || {
        server.uploads.files() == 0
    })
    .await;
}

#[tokio::test]
async fn a_body_that_is_not_multipart_is_a_400_and_leaves_nothing() {
    let server = start("").await;
    for key in ["", &format!("&apikey={FULL_KEY}")] {
        let r = send(
            server.addr,
            &post(
                &format!("/api?mode=addfile{key}"),
                Some(MP),
                b"this is not multipart",
            ),
        )
        .await;
        assert_eq!(r.status, 400, "{key:?}");
    }
    assert_eq!(server.uploads.files(), 0);
}

#[tokio::test]
async fn where_the_key_is_decides_whether_a_file_part_is_read() {
    let server = start("").await;
    let file = ("name", Some("a.nzb"), "<nzb/>");
    let key = |k: &'static str| ("apikey", None, k);
    let mode = ("mode", None, "addfile");
    let a = server.addr;

    // Sonarr: key in the query.
    let r = send(
        a,
        &post(
            &format!("/api?mode=addfile&apikey={FULL_KEY}"),
            Some(MP),
            &mp(&[file]),
        ),
    )
    .await;
    assert_eq!(files_of(&r), (200, Some("sab".into()), Some("1".into())));
    // curl -F apikey=... -F name=@file: the key field is first.
    let r = send(
        a,
        &post("/api", Some(MP), &mp(&[mode, key(FULL_KEY), file])),
    )
    .await;
    assert_eq!(files_of(&r), (200, Some("sab".into()), Some("1".into())));
    // curl -F name=@file -F apikey=...: the file is first, so it is refused.
    let r = send(
        a,
        &post("/api", Some(MP), &mp(&[mode, file, key(FULL_KEY)])),
    )
    .await;
    assert_eq!((r.status, r.text().as_str()), (403, "API Key Required"));
    // The NZB key is a key for a file part.
    let r = send(a, &post("/api", Some(MP), &mp(&[mode, key(NZB_KEY), file]))).await;
    assert_eq!(r.status, 200);
    // X-Api-Key and Bearer count before the body.
    let r = send(
        a,
        &post("/api?mode=addfile", Some(MP), &mp(&[file])).with_header("X-Api-Key", FULL_KEY),
    )
    .await;
    assert_eq!(r.status, 200);
    let r = send(
        a,
        &post("/api?mode=addfile", Some(MP), &mp(&[file]))
            .with_header("Authorization", &format!("Bearer {FULL_KEY}")),
    )
    .await;
    assert_eq!(r.status, 200);
    // The NZB key is not valid as a header, so it opens nothing there.
    let r = send(
        a,
        &post("/api?mode=addfile", Some(MP), &mp(&[file])).with_header("X-Api-Key", NZB_KEY),
    )
    .await;
    assert_eq!((r.status, r.text().as_str()), (403, "API Key Incorrect"));
    // A wrong key is Incorrect, not Required.
    let r = send(
        a,
        &post("/api?mode=addfile&apikey=wrong", Some(MP), &mp(&[file])),
    )
    .await;
    assert_eq!((r.status, r.text().as_str()), (403, "API Key Incorrect"));
    // An empty key is no key.
    let r = send(
        a,
        &post("/api?mode=addfile&apikey=", Some(MP), &mp(&[file])),
    )
    .await;
    assert_eq!((r.status, r.text().as_str()), (403, "API Key Required"));
    // First value wins: a wrong key in the query is not rescued by a right one in a field.
    let r = send(
        a,
        &post("/api?apikey=wrong", Some(MP), &mp(&[key(FULL_KEY), file])),
    )
    .await;
    assert_eq!(r.status, 403);
    // A wrong header key and a right query key: either valid credential opens the body.
    let r = send(
        a,
        &post(&format!("/api?apikey={FULL_KEY}"), Some(MP), &mp(&[file]))
            .with_header("X-Api-Key", "wrong"),
    )
    .await;
    assert_eq!(r.status, 200);
    // No key and no file: the request still routes, and the handler decides.
    let r = send(a, &post("/api", Some(MP), &mp(&[mode]))).await;
    assert_eq!(r.header("x-route"), Some("sab"));
    // The part name does not matter to the rule.
    let r = send(
        a,
        &post(
            &format!("/api?mode=addfile&apikey={FULL_KEY}"),
            Some(MP),
            &mp(&[("nzbfile", Some("a.nzb"), "x")]),
        ),
    )
    .await;
    assert_eq!(r.header("x-file-fields"), Some("nzbfile"));
    assert_eq!(server.uploads.files(), 0);
}

#[tokio::test]
async fn a_key_in_the_first_field_lifts_the_cap_for_what_follows() {
    let server = start("").await;
    let first = format!(
        "{}{FULL_KEY}\r\n{}",
        part_head("apikey", None),
        part_head("name", Some("big.nzb"))
    );
    let total = 5 * MIB;
    let up = multipart_case(
        &server,
        "/api?mode=addfile",
        total,
        multipart_with(first.clone(), total),
    )
    .await;
    let res = up.response.as_ref().unwrap();
    assert_eq!((res.status, res.header("x-files")), (200, Some("1")));
    let framing = (first.len() + format!("\r\n--{B}--\r\n").len()) as u64;
    assert_eq!(
        res.header("x-file-disk-bytes").map(str::to_owned),
        Some((total - framing).to_string())
    );
}

#[tokio::test]
async fn the_feed_key_reads_no_file_and_does_not_lift_the_cap() {
    let server = start("").await;
    let r = send(
        server.addr,
        &post(
            &format!("/api?mode=addfile&apikey={FEED_KEY}"),
            Some(MP),
            &mp(&[("name", Some("a.nzb"), "<nzb/>")]),
        ),
    )
    .await;
    assert_eq!((r.status, r.text().as_str()), (403, "API Key Incorrect"));

    let total = 2 * MIB;
    let up = multipart_case(
        &server,
        &format!("/api?t=caps&apikey={FEED_KEY}"),
        total,
        many_fields(total),
    )
    .await;
    assert_eq!(status(&up), Some(413), "a feed key lifted the cap");
    assert!(server.counters.socket_read() < 128 * KIB);
}

#[tokio::test]
async fn the_non_file_fields_of_a_keyed_body_are_bounded_in_all() {
    let server = start("").await;
    let total = 4 * MIB;
    let up = multipart_case(
        &server,
        &format!("/api?mode=addfile&apikey={FULL_KEY}"),
        total,
        many_fields(total),
    )
    .await;
    assert_eq!(status(&up), Some(413));
    let read = server.counters.socket_read();
    assert!(read < 2 * MIB, "{read} bytes read of 4 MiB of fields");

    let r = send(
        server.addr,
        &post(
            &format!("/api?mode=addfile&apikey={FULL_KEY}"),
            Some(MP),
            &mp(&[("big", None, &"x".repeat(70 * 1024))]),
        ),
    )
    .await;
    assert_eq!(r.status, 413, "one field over 64 KiB, with a key");
}

#[tokio::test]
async fn the_framing_of_a_keyed_body_is_bounded() {
    let total = 50 * MIB;
    for key in [NZB_KEY, FULL_KEY] {
        let cases: Vec<(&str, Gen)> = vec![
            (
                "a part header that never ends",
                framed(format!("--{B}\r\nX-Junk: ").into_bytes(), Vec::new(), total),
            ),
            (
                "a preamble with no boundary",
                framed(Vec::new(), Vec::new(), total),
            ),
        ];
        for (label, body) in cases {
            let server = start("").await;
            let target = format!("/api?mode=addfile&apikey={key}");
            let up = multipart_case(&server, &target, total, body).await;
            assert_eq!(status(&up), Some(413), "{label}");
            let read = server.counters.socket_read();
            assert!(read < 2 * MIB, "{label}: {read} bytes read from the socket");
        }
    }
}

#[tokio::test]
async fn merge_order_and_bodies_the_rule_does_not_read() {
    let server = start("").await;
    let a = server.addr;
    let mode = |r: &RawResponse| r.header("x-mode").unwrap_or("-").to_owned();

    // Query first, then urlencoded body, then multipart fields; the first value wins.
    let r = send(
        a,
        &post("/api?mode=queue", Some(URLENCODED), b"mode=addfile&cat=tv"),
    )
    .await;
    assert_eq!(mode(&r), "queue");
    let r = send(
        a,
        &post("/api", Some(URLENCODED), b"mode=addurl&mode=addfile"),
    )
    .await;
    assert_eq!(mode(&r), "addurl");
    let r = send(
        a,
        &post(
            "/api?x=1",
            Some(MP),
            &mp(&[("mode", None, "first"), ("mode", None, "second")]),
        ),
    )
    .await;
    assert_eq!(mode(&r), "first");
    let r = send(
        a,
        &post(
            "/api?mode=queue",
            Some(MP),
            &mp(&[("mode", None, "addfile")]),
        ),
    )
    .await;
    assert_eq!(mode(&r), "queue");
    // Mylar: everything in the form body, key included, no query.
    let r = send(
        a,
        &post(
            "/api",
            Some(URLENCODED),
            format!("apikey={FULL_KEY}&mode=addurl&name=http%3A%2F%2Fx").as_bytes(),
        ),
    )
    .await;
    assert_eq!(
        (r.header("x-route"), mode(&r).as_str()),
        (Some("sab"), "addurl")
    );
    assert_eq!(r.header("x-presented"), Some("Key(Full)"));
    // The content type is matched case-insensitively and with parameters.
    let r = send(
        a,
        &post(
            "/api",
            Some("Application/X-WWW-Form-Urlencoded; charset=UTF-8"),
            b"mode=queue",
        ),
    )
    .await;
    assert_eq!(mode(&r), "queue");
    // A urlencoded body under the cap works.
    let body = format!("mode=queue&pad={}", "a".repeat(60 * 1024));
    let r = send(a, &post("/api", Some(URLENCODED), body.as_bytes())).await;
    assert_eq!((r.status, mode(&r).as_str()), (200, "queue"));

    // A missing or unknown type has no body parameters, so these reach row 3.
    let r = send(a, &post("/api", None, b"mode=queue")).await;
    assert_eq!(route(&r), ("prowlarr-meta".into(), "3".into()));
    let r = send(
        a,
        &post("/api", Some("application/json"), br#"{"mode":"queue"}"#),
    )
    .await;
    assert_eq!(route(&r), ("prowlarr-meta".into(), "3".into()));
    // Multipart with no boundary is no body either.
    let r = send(
        a,
        &post(
            "/api",
            Some("multipart/form-data"),
            &mp(&[("mode", None, "queue")]),
        ),
    )
    .await;
    assert_eq!(route(&r), ("prowlarr-meta".into(), "3".into()));
    // A body with a parameter but no mode or t is SABnzbd's, so its key check applies.
    let r = send(a, &post("/api", Some(URLENCODED), b"output=json")).await;
    assert_eq!(route(&r), ("sab".into(), "4".into()));
}

async fn hold_open(addr: SocketAddr, head: String, sent: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(sent).await.unwrap();
    s
}

fn slots(wait: u64, stall: u64) -> Options {
    Options {
        body: BodyLimits {
            keyless_wait: ms(wait),
            keyless_stall: ms(stall),
            ..BodyLimits::default()
        },
        ..Options::default()
    }
}

#[tokio::test]
async fn at_most_four_keyless_bodies_are_read_at_once_and_a_fifth_gets_503() {
    let server = start_with(slots(300, 30_000)).await;
    let a = server.addr;
    let urlenc_head = format!(
        "POST /api HTTP/1.1\r\nHost: {a}\r\nContent-Type: {URLENCODED}\r\nContent-Length: 100\r\n\r\n"
    );
    // Four callers send a head and ten bytes, then stall.
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(hold_open(a, urlenc_head.clone(), b"mode=queue").await);
    }
    until("the four bodies to take every slot", || {
        server.keyless_slots_taken() == 4
    })
    .await;

    // The fifth waits, then gets 503.
    let started = std::time::Instant::now();
    let fifth = send(
        a,
        &post(
            "/api",
            Some(URLENCODED),
            format!("apikey={FULL_KEY}&mode=addurl").as_bytes(),
        ),
    )
    .await;
    let waited = started.elapsed();
    assert_eq!(fifth.status, 503);
    // timing: the server's wait starts after `started`; load only makes it longer.
    assert!(waited >= ms(300), "{waited:?}");

    // A caller whose key is in the query needs no slot, and neither does a request with no body.
    let keyed = send(
        a,
        &post(
            &format!("/api?apikey={FULL_KEY}"),
            Some(URLENCODED),
            b"mode=queue",
        ),
    )
    .await;
    assert_eq!(files_of(&keyed).0, 200);
    assert_eq!(keyed.header("x-route"), Some("sab"));
    let plain = send(a, &RawRequest::get("/api?mode=version")).await;
    assert_eq!(plain.status, 200);
    // So does Sonarr's upload.
    let upload = send(
        a,
        &post(
            &format!("/api?mode=addfile&apikey={FULL_KEY}"),
            Some(MP),
            &mp(&[("name", Some("a.nzb"), "<nzb/>")]),
        ),
    )
    .await;
    assert_eq!(
        files_of(&upload),
        (200, Some("sab".into()), Some("1".into()))
    );

    // When one of the four finishes, the next keyless body gets in.
    let mut first = held.remove(0);
    first.write_all(&[b'a'; 90]).await.unwrap();
    assert_eq!(read_one(&mut first).await.status, 200);
    let again = send(
        a,
        &post(
            "/api",
            Some(URLENCODED),
            format!("apikey={FULL_KEY}&mode=addurl").as_bytes(),
        ),
    )
    .await;
    assert_eq!(again.status, 200);
}

#[tokio::test]
async fn as_many_keyless_bodies_wait_as_are_read_and_the_next_gets_503_at_once() {
    let server = start_with(Options {
        accept: Limits {
            total: 12,
            ..Limits::default()
        },
        ..slots(60_000, 60_000)
    })
    .await;
    let a = server.addr;
    let stalled = format!(
        "POST /api HTTP/1.1\r\nHost: {a}\r\nContent-Type: {URLENCODED}\r\nContent-Length: 100\r\n\r\n"
    );
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(hold_open(a, stalled.clone(), b"mode=queue").await);
    }
    until("the four bodies to take every slot", || {
        server.keyless_slots_taken() == 4
    })
    .await;

    // Eight more keyless bodies, whole, fill the other eight connections. Four of them wait
    // for a slot; the other four are answered 503 at once and their connections close.
    let whole = format!(
        "POST /api HTTP/1.1\r\nHost: {a}\r\nContent-Type: {URLENCODED}\r\nContent-Length: 10\r\n\r\n"
    );
    let refused = Arc::new(AtomicUsize::new(0));
    let mut readers = Vec::new();
    for _ in 0..8 {
        let mut s = hold_open(a, whole.clone(), b"mode=queue").await;
        let refused = refused.clone();
        readers.push(tokio::spawn(async move {
            let mut raw = Vec::new();
            let _ = s.read_to_end(&mut raw).await;
            if raw.starts_with(b"HTTP/1.1 503") {
                refused.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }
    until("four of the eight to be answered 503", || {
        refused.load(Ordering::Relaxed) == 4
    })
    .await;
    assert_eq!(server.keyless_slots_taken(), 4);

    // The listener still has room for a client: the keyless requests hold at most eight.
    let plain = send(a, &RawRequest::get("/api?mode=version")).await;
    assert_eq!(plain.status, 200);
    assert_eq!(refused.load(Ordering::Relaxed), 4, "a waiter was refused");
    for reader in readers {
        reader.abort();
    }
}

#[tokio::test]
async fn a_keyless_body_that_stalls_gives_its_slot_back() {
    let server = start_with(slots(300, 400)).await;
    let a = server.addr;
    let h = format!(
        "POST /api HTTP/1.1\r\nHost: {a}\r\nContent-Type: {URLENCODED}\r\nContent-Length: 100\r\n\r\n"
    );
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(hold_open(a, h.clone(), b"mode=queue").await);
    }

    for stream in &mut held {
        let mut raw = Vec::new();
        tokio::time::timeout(WAIT, stream.read_to_end(&mut raw))
            .await
            .expect("a stalled body is never given up on")
            .unwrap();
        assert!(
            raw.starts_with(b"HTTP/1.1 408"),
            "{}",
            String::from_utf8_lossy(&raw)
        );
    }
    assert_eq!(
        server.keyless_slots_taken(),
        0,
        "a stalled body kept its slot"
    );
    let after = send(
        a,
        &post(
            "/api",
            Some(URLENCODED),
            format!("apikey={FULL_KEY}&mode=addurl").as_bytes(),
        ),
    )
    .await;
    assert_eq!(after.status, 200);
}

#[tokio::test]
async fn a_body_with_its_key_in_the_query_may_stall_as_long_as_it_likes() {
    let server = start_with(slots(300, 200)).await;
    let a = server.addr;
    let h = format!(
        "POST /api?apikey={FULL_KEY} HTTP/1.1\r\nHost: {a}\r\nContent-Type: {URLENCODED}\r\nContent-Length: 20\r\nConnection: close\r\n\r\n"
    );
    let mut s = hold_open(a, h, b"mode=").await;
    tokio::time::sleep(ms(700)).await;
    s.write_all(b"queue&cat=tv&x=1").await.unwrap();
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(WAIT, s.read_to_end(&mut raw)).await;
    assert!(
        raw.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
}

#[tokio::test]
async fn a_slot_is_released_when_the_key_arrives_in_the_body() {
    let server = start_with(slots(300, 30_000)).await;
    let a = server.addr;
    // Four multipart callers send their key first, then stall inside a file part.
    let first_parts = format!(
        "{}{FULL_KEY}\r\n{}",
        part_head("apikey", None),
        part_head("name", Some("a.nzb"))
    );
    let h = format!(
        "POST /api?mode=addfile HTTP/1.1\r\nHost: {a}\r\nContent-Type: {MP}\r\nContent-Length: 100000\r\n\r\n"
    );
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(hold_open(a, h.clone(), first_parts.as_bytes()).await);
    }
    until("the four file parts to begin, after their keys", || {
        server.uploads.files() == 4
    })
    .await;
    assert_eq!(server.keyless_slots_taken(), 0);
    let r = send(
        a,
        &post(
            "/api",
            Some(URLENCODED),
            format!("apikey={FULL_KEY}&mode=addurl").as_bytes(),
        ),
    )
    .await;
    assert_eq!(
        r.status, 200,
        "the four stalled callers hold no keyless slot"
    );
}
