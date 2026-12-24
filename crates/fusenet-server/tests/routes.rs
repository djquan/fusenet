//! The dispatch table on a real socket: every row and the order they are matched in, with no
//! base, with a base, and with a base a proxy strips; every recorded SABnzbd request; and every
//! entry of the client request corpus.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;

use support::corpus;
use support::curl;
use support::fixtures;
use support::net::{dial, get};
use support::rawhttp::{RawRequest, RawResponse};
use support::server::{FEED_KEY, FULL_KEY, NZB_KEY, route, send, start};

const BASE: &str = "/fusenet";

/// The three ways a request meets a server: no base, a base and the prefix on the path, a base
/// and no prefix (a reverse proxy that strips it).
fn setups() -> [(&'static str, &'static str); 3] {
    [("", ""), (BASE, BASE), (BASE, "")]
}

#[derive(Debug, Clone, Copy)]
enum Expect {
    /// A handler family and a row of the table.
    Route(&'static str, u8),
    /// Row 9, answered by the router.
    Ping,
    NotFound,
    MethodNotAllowed,
}
use Expect::{MethodNotAllowed, NotFound, Ping, Route};

type Headers = &'static [(&'static str, &'static str)];

/// Method, target, extra headers, what the request must reach.
type Row = (&'static str, &'static str, Headers, Expect);

const NO_HEADERS: Headers = &[];

/// What a browser sends when a person types an address.
const PAGE: Headers = &[("Accept", "text/html,application/xhtml+xml,*/*;q=0.8")];

/// What an app that wants JSON sends.
const PAGE_JSON: Headers = &[("Accept", "application/json")];

const TABLE: &[Row] = &[
    // 1
    ("GET", "/api?mode=queue", NO_HEADERS, Route("sab", 1)),
    ("POST", "/api?mode=queue", NO_HEADERS, Route("sab", 1)),
    ("HEAD", "/api?mode=queue", NO_HEADERS, Route("sab", 1)),
    ("GET", "/api/?mode=queue", NO_HEADERS, Route("sab", 1)),
    (
        "GET",
        "/sabnzbd/api?mode=queue",
        NO_HEADERS,
        Route("sab", 1),
    ),
    (
        "POST",
        "/sabnzbd/api/?mode=queue",
        NO_HEADERS,
        Route("sab", 1),
    ),
    ("GET", "/api?mode=", NO_HEADERS, Route("sab", 1)),
    ("GET", "/api?mode=queue&t=caps", NO_HEADERS, Route("sab", 1)),
    // 2
    (
        "GET",
        "/api?t=caps",
        NO_HEADERS,
        Route("newznab-aggregate", 2),
    ),
    (
        "GET",
        "/sabnzbd/api/?t=search&q=x",
        NO_HEADERS,
        Route("newznab-aggregate", 2),
    ),
    ("GET", "/api?t=", NO_HEADERS, Route("newznab-aggregate", 2)),
    // 3
    (
        "GET",
        "/api",
        &[("X-Api-Key", FULL_KEY)],
        Route("prowlarr-meta", 3),
    ),
    ("GET", "/api", NO_HEADERS, Route("prowlarr-meta", 3)),
    ("GET", "/api/", NO_HEADERS, Route("prowlarr-meta", 3)),
    (
        "GET",
        "/api?apikey=x",
        &[("X-Api-Key", FULL_KEY)],
        Route("prowlarr-meta", 3),
    ),
    // 4: SABnzbd's, so that its key check applies to a request with no mode.
    (
        "GET",
        "/api?apikey=k&output=json",
        NO_HEADERS,
        Route("sab", 4),
    ),
    ("POST", "/sabnzbd/api?foo=bar", NO_HEADERS, Route("sab", 4)),
    // 5
    (
        "GET",
        "/newznab/api?t=caps",
        NO_HEADERS,
        Route("newznab-aggregate", 5),
    ),
    (
        "GET",
        "/newznab/api",
        NO_HEADERS,
        Route("newznab-aggregate", 5),
    ),
    // 6
    (
        "GET",
        "/1/download",
        NO_HEADERS,
        Route("newznab-download", 6),
    ),
    (
        "GET",
        "/999/download?apikey=k",
        NO_HEADERS,
        Route("newznab-download", 6),
    ),
    (
        "GET",
        "/api/v1/indexer/3/download",
        NO_HEADERS,
        Route("newznab-download", 6),
    ),
    // 7
    (
        "GET",
        "/3/api?t=caps",
        NO_HEADERS,
        Route("newznab-indexer", 7),
    ),
    ("GET", "/999/api", NO_HEADERS, Route("newznab-indexer", 7)),
    (
        "GET",
        "/api/v1/indexer/3/newznab?t=caps",
        NO_HEADERS,
        Route("newznab-indexer", 7),
    ),
    // 8, after 6 and 7
    (
        "GET",
        "/api/v1/system/status",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "POST",
        "/api/v1/indexer",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "DELETE",
        "/api/v1/indexer/3",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "PUT",
        "/api/v1/indexer/3",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    ("GET", "/api/v1", NO_HEADERS, Route("prowlarr-v1", 8)),
    ("GET", "/api/v1/", NO_HEADERS, Route("prowlarr-v1", 8)),
    (
        "GET",
        "/api/v1/indexer/0/download",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "GET",
        "/api/v1/indexer/1000/newznab",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "GET",
        "/api/v1/indexer/abc/download",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "GET",
        "/api/v1/indexer/03/newznab",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    (
        "GET",
        "/api/v1/indexer/3/other",
        NO_HEADERS,
        Route("prowlarr-v1", 8),
    ),
    // 9, answered by the router
    ("GET", "/ping", NO_HEADERS, Ping),
    ("HEAD", "/ping", NO_HEADERS, Ping),
    // 10 to 12
    ("GET", "/metrics", NO_HEADERS, Route("metrics", 10)),
    (
        "GET",
        "/calendar.ics?key=x",
        NO_HEADERS,
        Route("calendar", 16),
    ),
    // 17: all of it, so that nothing below answers with a page.
    ("GET", "/sonarr", NO_HEADERS, Route("arr", 17)),
    ("GET", "/radarr/", PAGE, Route("arr", 17)),
    ("PUT", "/sonarr/api/v3/series", NO_HEADERS, Route("arr", 17)),
    (
        "DELETE",
        "/radarr/api/v3/movie/7",
        NO_HEADERS,
        Route("arr", 17),
    ),
    ("GET", "/radarr/movie/7", PAGE, Route("arr", 17)),
    ("GET", "/sonarrs", NO_HEADERS, NotFound),
    ("GET", "/movies", NO_HEADERS, Route("ui", 15)),
    ("POST", "/movies/7/search", NO_HEADERS, Route("ui", 15)),
    ("GET", "/more", NO_HEADERS, Route("ui", 15)),
    ("GET", "/native/v1", NO_HEADERS, Route("native", 11)),
    ("GET", "/native/v1/", NO_HEADERS, Route("native", 11)),
    ("GET", "/native/v1/events", NO_HEADERS, Route("native", 11)),
    ("POST", "/native/v1/reload", NO_HEADERS, Route("native", 11)),
    ("PUT", "/native/v1/config", NO_HEADERS, Route("native", 11)),
    (
        "GET",
        "/static/app.3f9a2c.js",
        NO_HEADERS,
        Route("static", 12),
    ),
    // 13, 14
    ("GET", "/setup", NO_HEADERS, Route("setup", 13)),
    ("POST", "/setup", NO_HEADERS, Route("setup", 13)),
    ("GET", "/login", NO_HEADERS, Route("session", 14)),
    ("POST", "/login", NO_HEADERS, Route("session", 14)),
    ("POST", "/logout", NO_HEADERS, Route("session", 14)),
    (
        "POST",
        "/logout/everywhere",
        NO_HEADERS,
        Route("session", 14),
    ),
    // 15
    ("GET", "/", NO_HEADERS, Route("ui", 15)),
    ("HEAD", "/queue", NO_HEADERS, Route("ui", 15)),
    ("GET", "/queue", NO_HEADERS, Route("ui", 15)),
    ("GET", "/history", NO_HEADERS, Route("ui", 15)),
    ("GET", "/search", NO_HEADERS, Route("ui", 15)),
    ("GET", "/settings/indexers", NO_HEADERS, Route("ui", 15)),
    ("GET", "/indexers", NO_HEADERS, Route("ui", 15)),
    ("GET", "/settings/news-servers", NO_HEADERS, Route("ui", 15)),
    ("GET", "/system/health", NO_HEADERS, Route("ui", 15)),
    // A section's own address, and a page's with a slash after it, are the UI's: it sends the
    // visitor to the first page, or takes the slash off.
    ("GET", "/settings", NO_HEADERS, Route("ui", 15)),
    ("GET", "/system", NO_HEADERS, Route("ui", 15)),
    ("GET", "/queue/", NO_HEADERS, Route("ui", 15)),
    ("GET", "/history/", NO_HEADERS, Route("ui", 15)),
    ("GET", "/search/", NO_HEADERS, Route("ui", 15)),
    ("GET", "/settings/indexers/", NO_HEADERS, Route("ui", 15)),
    ("GET", "/indexers/", NO_HEADERS, Route("ui", 15)),
    ("GET", "/settings/", NO_HEADERS, Route("ui", 15)),
    ("GET", "/system/", NO_HEADERS, Route("ui", 15)),
    ("HEAD", "/settings/", NO_HEADERS, Route("ui", 15)),
    // An address that is nothing, asked for by a browser, is the UI's to answer with its own
    // Not found page. Asked for by anything else it is a 404 of the router's.
    ("GET", "/nope", PAGE, Route("ui", 15)),
    ("GET", "/a/b/c", PAGE, Route("ui", 15)),
    ("HEAD", "/nope", PAGE, Route("ui", 15)),
    ("POST", "/nope", PAGE, NotFound),
    // The buttons of a page post under it.
    ("POST", "/queue/pause", NO_HEADERS, Route("ui", 15)),
    (
        "POST",
        "/queue/SABnzbd_nzo_abcd1234/pause",
        NO_HEADERS,
        Route("ui", 15),
    ),
    (
        "POST",
        "/queue/SABnzbd_nzo_abcd1234/delete/files",
        NO_HEADERS,
        Route("ui", 15),
    ),
    (
        "POST",
        "/history/SABnzbd_nzo_abcd1234/retry",
        NO_HEADERS,
        Route("ui", 15),
    ),
    ("POST", "/search/grab", NO_HEADERS, Route("ui", 15)),
    (
        "POST",
        "/settings/indexers/3/test",
        NO_HEADERS,
        Route("ui", 15),
    ),
    ("POST", "/settings/servers", NO_HEADERS, Route("ui", 15)),
    (
        "POST",
        "/system/warnings/clear",
        NO_HEADERS,
        Route("ui", 15),
    ),
    // A method a row does not list is a 405, and the first row whose path matches owns the path.
    ("PUT", "/api?mode=queue", NO_HEADERS, MethodNotAllowed),
    ("DELETE", "/api", NO_HEADERS, MethodNotAllowed),
    ("OPTIONS", "/api", NO_HEADERS, MethodNotAllowed),
    ("POST", "/newznab/api?t=caps", NO_HEADERS, MethodNotAllowed),
    ("POST", "/3/api?t=caps", NO_HEADERS, MethodNotAllowed),
    ("POST", "/3/download", NO_HEADERS, MethodNotAllowed),
    (
        "POST",
        "/api/v1/indexer/3/download",
        NO_HEADERS,
        MethodNotAllowed,
    ),
    ("POST", "/ping", NO_HEADERS, MethodNotAllowed),
    ("POST", "/metrics", NO_HEADERS, MethodNotAllowed),
    ("POST", "/calendar.ics", NO_HEADERS, MethodNotAllowed),
    ("POST", "/static/app.js", NO_HEADERS, MethodNotAllowed),
    ("PUT", "/setup", NO_HEADERS, MethodNotAllowed),
    ("GET", "/logout", NO_HEADERS, MethodNotAllowed),
    ("GET", "/logout/everywhere", NO_HEADERS, MethodNotAllowed),
    ("POST", "/queue", NO_HEADERS, MethodNotAllowed),
    ("POST", "/", NO_HEADERS, MethodNotAllowed),
    // Not a row.
    ("GET", "/0/api", NO_HEADERS, NotFound),
    ("GET", "/1000/api", NO_HEADERS, NotFound),
    ("GET", "/007/api", NO_HEADERS, NotFound),
    ("GET", "/abc/api", NO_HEADERS, NotFound),
    ("GET", "/0/download", NO_HEADERS, NotFound),
    ("GET", "/1000/download", NO_HEADERS, NotFound),
    ("GET", "/api/x", NO_HEADERS, NotFound),
    ("GET", "/api/v1x", NO_HEADERS, NotFound),
    ("GET", "/nope", NO_HEADERS, NotFound),
    ("POST", "/logout/", NO_HEADERS, NotFound),
    ("POST", "/logout/elsewhere", NO_HEADERS, NotFound),
    ("GET", "/nope", PAGE_JSON, NotFound),
    ("GET", "/static/", NO_HEADERS, NotFound),
    ("GET", "/static/a/b.js", NO_HEADERS, NotFound),
    ("GET", "/ping/", NO_HEADERS, NotFound),
    ("GET", "/newznab/api/", NO_HEADERS, NotFound),
    ("GET", "/newznab", NO_HEADERS, NotFound),
    ("GET", "/3/api/", NO_HEADERS, NotFound),
    ("GET", "//api", NO_HEADERS, NotFound),
];

fn request(method: &str, target: &str, headers: Headers, prefix: &str) -> RawRequest {
    let mut req = RawRequest::get(&format!("{prefix}{target}"));
    req.method = method.to_owned();
    for (name, value) in headers {
        req = req.with_header(name, value);
    }
    req
}

fn assert_reaches(method: &str, res: &RawResponse, expect: Expect, what: &str) {
    match expect {
        Route(family, row) => {
            assert_eq!(res.status, 200, "{what}");
            assert_eq!(route(res), (family.to_owned(), row.to_string()), "{what}");
        }
        Ping => {
            assert_eq!(res.status, 200, "{what}");
            assert_eq!(res.header("x-route"), None, "{what}: a handler answered");
            assert_eq!(
                res.header("content-type"),
                Some("application/json;charset=UTF-8")
            );
            let body = if method == "HEAD" {
                ""
            } else {
                r#"{"status":"OK"}"#
            };
            assert_eq!(res.text(), body, "{what}");
        }
        NotFound => {
            assert_eq!(res.status, 404, "{what}");
            assert_eq!(res.header("x-route"), None, "{what}: a handler answered");
        }
        MethodNotAllowed => {
            assert_eq!(res.status, 405, "{what}");
            assert_eq!(res.header("x-route"), None, "{what}: a handler answered");
            assert!(res.header("allow").is_some(), "{what}: no Allow header");
        }
    }
}

#[tokio::test]
async fn every_row_of_the_table_in_order_with_and_without_a_base() {
    for (base, prefix) in setups() {
        let server = start(base).await;
        for (method, target, headers, expect) in TABLE {
            let res = send(server.addr, &request(method, target, headers, prefix)).await;
            assert_reaches(
                method,
                &res,
                *expect,
                &format!("base {base:?} prefix {prefix:?}: {method} {target}"),
            );
        }
    }
}

#[tokio::test]
async fn a_head_request_gets_the_headers_of_a_get_and_no_body() {
    let server = start("").await;
    let res = send(server.addr, &request("HEAD", "/ping", NO_HEADERS, "")).await;
    assert_eq!((res.status, res.body.len()), (200, 0));
    assert_eq!(res.header("content-length"), Some("15"));
}

#[tokio::test]
async fn a_method_not_allowed_says_which_methods_are() {
    let server = start("").await;
    for (method, target, allow) in [
        ("PUT", "/api", "GET, HEAD, POST"),
        ("POST", "/ping", "GET, HEAD"),
        ("GET", "/logout", "POST"),
        ("GET", "/logout/everywhere", "POST"),
    ] {
        let res = send(server.addr, &request(method, target, NO_HEADERS, "")).await;
        assert_eq!(
            (res.status, res.header("allow")),
            (405, Some(allow)),
            "{method} {target}"
        );
    }
}

#[tokio::test]
async fn the_base_root_with_and_without_a_trailing_slash_is_the_ui() {
    let server = start(BASE).await;
    for target in ["/fusenet", "/fusenet/", "/"] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(
            route(&res),
            ("ui".to_owned(), "15".to_owned()),
            "GET {target}"
        );
        assert_eq!(res.header("x-path"), Some("/"), "GET {target}");
    }
    for target in ["/fusenet/queue/", "/fusenet/settings"] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(
            route(&res),
            ("ui".to_owned(), "15".to_owned()),
            "GET {target}"
        );
    }
    for target in ["/fusenet/fusenet", "/fusenetx", "/fusenet//"] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(res.status, 404, "GET {target}");
    }
}

#[tokio::test]
async fn the_base_is_stripped_once_and_only_where_it_is() {
    let server = start(BASE).await;
    for (target, path) in [
        ("/fusenet/native/v1/reload", "/native/v1/reload"),
        ("/native/v1/reload", "/native/v1/reload"),
        ("/fusenet/3/api?t=caps", "/3/api"),
        ("/fusenet/sabnzbd/api?mode=queue", "/sabnzbd/api"),
    ] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(res.header("x-path"), Some(path), "GET {target}");
    }
    for target in [
        "/fusenet/fusenet/api?mode=queue",
        "/fusenetx/api?mode=queue",
    ] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(res.status, 404, "GET {target}");
    }
}

#[tokio::test]
async fn a_prefix_the_server_does_not_have_is_not_stripped() {
    let server = start("").await;
    let res = send(server.addr, &RawRequest::get("/fusenet/api?mode=queue")).await;
    assert_eq!(res.status, 404);
}

#[tokio::test]
async fn a_base_of_two_segments_routes_the_same() {
    let server = start("/a/b").await;
    for (target, handler, row) in [
        ("/a/b/api?mode=queue", "sab", "1"),
        ("/api?mode=queue", "sab", "1"),
        ("/a/b/3/api?t=caps", "newznab-indexer", "7"),
        ("/a/b/api/v1/system/status", "prowlarr-v1", "8"),
        ("/a/b/sabnzbd/api?mode=version", "sab", "1"),
        ("/a/b/", "ui", "15"),
        ("/a/b", "ui", "15"),
    ] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(
            route(&res),
            (handler.to_owned(), row.to_owned()),
            "{target}"
        );
    }
    let ping = send(server.addr, &RawRequest::get("/a/b/ping")).await;
    assert_eq!(ping.text(), r#"{"status":"OK"}"#);
}

#[tokio::test]
async fn an_indexer_route_hands_its_id_over() {
    let server = start("").await;
    for (target, id) in [
        ("/3/api?t=caps", "3"),
        ("/999/download", "999"),
        ("/api/v1/indexer/42/newznab", "42"),
        ("/api/v1/indexer/7/download", "7"),
    ] {
        let res = send(server.addr, &RawRequest::get(target)).await;
        assert_eq!(res.header("x-indexer"), Some(id), "{target}");
    }
}

#[tokio::test]
async fn every_recorded_sabnzbd_request_reaches_the_sabnzbd_family() {
    let all = fixtures::load_all().unwrap();
    let mut routed = 0;
    let mut by_row = BTreeMap::new();
    for (base, prefix) in setups() {
        let server = start(base).await;
        for f in &all {
            let raw = curl::parse(&f.request)
                .unwrap_or_else(|e| panic!("{}: {e}", f.name))
                .to_raw()
                .with_target_prefix(prefix);
            let res = send(server.addr, &raw).await;
            let row = if f.name == "err_no_mode" { 4 } else { 1 };
            assert_eq!(
                route(&res),
                ("sab".to_owned(), row.to_string()),
                "base {base:?} prefix {prefix:?}: {} {} {}",
                f.name,
                raw.method,
                raw.target
            );
            *by_row.entry(row).or_insert(0) += 1;
            routed += 1;
        }
    }
    println!("routes: {routed} fixture requests, by row {by_row:?}");
    assert_eq!(routed, 3 * all.len());
    assert_eq!(by_row.get(&4), Some(&3));
}

#[tokio::test]
async fn every_recorded_upload_is_read_and_staged_before_the_handler_sees_it() {
    let all = fixtures::load_all().unwrap();
    let server = start("").await;
    let mut with_file = 0;
    for f in &all {
        let parsed = curl::parse(&f.request).unwrap();
        if parsed.form.is_empty() {
            continue;
        }
        let res = send(server.addr, &parsed.to_raw()).await;
        assert_eq!(res.status, 200, "{}", f.name);
        assert_eq!(res.header("x-files"), Some("1"), "{}", f.name);
        assert_ne!(res.header("x-file-bytes"), Some("0"), "{}", f.name);
        assert_eq!(
            res.header("x-file-bytes"),
            res.header("x-file-disk-bytes"),
            "{}: the bytes the router counted are not the bytes on disk",
            f.name
        );
        with_file += 1;
    }
    assert_eq!(with_file, 15);
    assert_eq!(
        server.uploads.files(),
        0,
        "a staged file outlived its request"
    );
}

#[tokio::test]
async fn every_corpus_entry_reaches_its_family_with_and_without_a_base() {
    let entries = corpus::load_all(&corpus::corpus_dir()).unwrap();
    assert!(entries.len() >= 19, "{}", entries.len());
    let mut routed = 0;
    for (base, prefix) in setups() {
        let server = start(base).await;
        for e in &entries {
            let res = send(server.addr, &e.request().with_target_prefix(prefix)).await;
            let (family, row) = route(&res);
            assert_eq!(
                family, e.expect,
                "base {base:?} prefix {prefix:?}: {} -> {}",
                e.name, res.status
            );
            if let Some(expected) = e.expect_row {
                assert_eq!(row, expected.to_string(), "{}", e.name);
            }
            assert_eq!(res.status, 200, "{}", e.name);
            routed += 1;
        }
    }
    assert_eq!(routed, 3 * entries.len());
}

#[tokio::test]
async fn prowlarrs_empty_post_and_mylars_form_body_reach_sabnzbd() {
    let entries = corpus::load_all(&corpus::corpus_dir()).unwrap();
    let server = start("").await;
    let prowlarr = entries
        .iter()
        .find(|e| e.name == "prowlarr-addurl")
        .unwrap()
        .request();
    assert!(prowlarr.body.is_empty());
    assert!(
        !prowlarr
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
    );
    let res = send(server.addr, &prowlarr).await;
    assert_eq!(
        (route(&res), res.header("x-mode")),
        (("sab".into(), "1".into()), Some("addurl"))
    );

    let mylar = entries.iter().find(|e| e.name == "mylar-addurl").unwrap();
    let res = send(server.addr, &mylar.request()).await;
    assert_eq!(
        (route(&res), res.header("x-mode")),
        (("sab".into(), "1".into()), Some("addurl"))
    );
    assert_eq!(res.header("x-apikey"), Some(FULL_KEY));
}

#[tokio::test]
async fn the_nzb_key_in_the_query_reads_a_file_part() {
    let server = start("").await;
    let entries = corpus::load_all(&corpus::corpus_dir()).unwrap();
    let e = entries
        .iter()
        .find(|e| e.name == "sonarr-addfile-nzbkey")
        .unwrap();
    assert!(e.path.contains(NZB_KEY));
    let res = send(server.addr, &e.request()).await;
    assert_eq!(res.header("x-files"), Some("1"));
    assert_eq!(res.header("x-presented"), Some("Key(Nzb)"));
}

#[tokio::test]
async fn what_the_handler_is_told_about_the_peer_and_the_key() {
    let server = start("").await;
    let mut stream = dial("127.0.0.9", server.addr).await;
    let res = get(&mut stream, &format!("/3/api?t=caps&apikey={FEED_KEY}")).await;
    assert!(res.header("x-peer").unwrap().starts_with("127.0.0.9:"));
    assert_eq!(res.header("x-presented"), Some("Key(Feed)"));
    assert_eq!(res.header("x-method"), Some("GET"));
    let res = get(&mut stream, "/3/api?t=caps&apikey=wrong").await;
    assert_eq!(res.header("x-presented"), Some("Wrong"));
    let res = get(&mut stream, "/3/api?t=caps").await;
    assert_eq!(res.header("x-presented"), Some("Nothing"));
}

#[tokio::test]
async fn a_route_that_is_not_the_api_gets_its_body_unread() {
    let server = start("").await;
    let mut req = RawRequest::get("/login");
    req.method = "POST".into();
    req = req.with_header("Content-Type", "application/x-www-form-urlencoded");
    req.body = b"user=a&password=b".to_vec();
    let res = send(server.addr, &req).await;
    assert_eq!(route(&res), ("session".to_owned(), "14".to_owned()));
    assert_eq!(res.header("x-body-len"), Some("17"));
    assert_eq!(
        res.header("x-params"),
        Some("0"),
        "the form was not parsed as parameters"
    );

    req.target = "/api?mode=queue".into();
    let res = send(server.addr, &req).await;
    assert_eq!(
        res.header("x-body-len"),
        Some("0"),
        "the rule read the /api body"
    );
    assert_eq!(res.header("x-params"), Some("3"));
}
