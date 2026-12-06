//! The harness's own tests: the curl line reader, the raw HTTP client and the client request
//! corpus, so a routing test can trust the bytes it sends.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::corpus;
use support::curl;
use support::rawhttp::{self, RawRequest};

mod curl_lines {
    use super::support::curl::*;

    #[test]
    fn a_plain_get() {
        let r = parse("curl  'http://127.0.0.1:18090/api?mode=queue&output=json'").unwrap();
        assert_eq!(
            (r.method.as_str(), r.target.as_str()),
            ("GET", "/api?mode=queue&output=json")
        );
        assert!(r.form.is_empty() && !r.has_data);
    }

    #[test]
    fn a_file_name_with_spaces_and_braces_stays_whole() {
        let r = parse("curl -X POST -F name=@/tmp/a/Show.nzb;filename=Pw.Release {{s3cret}}.nzb 'http://h:1/api?mode=addfile'").unwrap();
        assert_eq!(
            r.form,
            vec![FormPart::File {
                name: "name".into(),
                path: "/tmp/a/Show.nzb".into(),
                filename: "Pw.Release {{s3cret}}.nzb".into(),
                content_type: "application/octet-stream".into()
            }]
        );
    }

    #[test]
    fn an_empty_data_option_is_an_empty_urlencoded_post() {
        let r = parse("curl --data  'http://h:1/api?mode=addurl'").unwrap();
        let raw = r.to_raw();
        assert_eq!(r.method, "POST");
        assert!(raw.body.is_empty());
        assert!(
            raw.headers
                .iter()
                .any(|(n, v)| n == "Content-Type" && v == "application/x-www-form-urlencoded")
        );
    }

    #[test]
    fn data_urlencode_builds_a_form_body() {
        let r = parse("curl -X POST --data-urlencode mode=addurl --data-urlencode name=http://h:2/a b.nzb 'http://h:1/api'").unwrap();
        assert_eq!(
            r.to_raw().body,
            b"mode=addurl&name=http%3A%2F%2Fh%3A2%2Fa%20b.nzb"
        );
    }

    #[test]
    fn a_host_header_and_a_range_are_headers() {
        let r =
            parse("curl -H Host: sabnzbd.example.com:8080 'http://h:1/api?mode=queue'").unwrap();
        assert_eq!(
            r.headers,
            vec![("Host".to_owned(), "sabnzbd.example.com:8080".to_owned())]
        );
        let r = parse("curl -r 0-200 'http://h:1/api?mode=showlog'").unwrap();
        assert_eq!(
            r.headers,
            vec![("Range".to_owned(), "bytes=0-200".to_owned())]
        );
    }

    #[test]
    fn an_unknown_option_is_an_error() {
        assert!(parse("curl --compressed 'http://h:1/api'").is_err());
    }
}

#[test]
fn curl_adds_a_content_type_that_prowlarr_does_not_send() {
    let fixture = curl::parse("curl --data  'http://127.0.0.1:18090/api?mode=addurl&apikey=k'")
        .unwrap()
        .to_raw();
    assert!(
        fixture
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
    );
    let entries = corpus::load_all(&corpus::corpus_dir()).unwrap();
    let prowlarr = entries
        .iter()
        .find(|e| e.name == "prowlarr-addurl")
        .unwrap()
        .request();
    assert!(
        !prowlarr
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
    );
}

#[test]
fn the_corpus_has_what_the_plan_lists_and_every_citation_is_complete() {
    let entries = corpus::load_all(&corpus::corpus_dir()).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    for needed in [
        "sonarr-addfile",
        "prowlarr-addurl",
        "mylar-addurl",
        "homarr-prowlarr-test",
        "homepage-sabnzbd",
        "sonarr-newznab-caps-indexer",
        "sonarr-newznab-caps-aggregate",
        "sonarr-newznab-caps-root",
        "sonarr-rss",
        "sonarr-download",
    ] {
        assert!(names.contains(&needed), "{needed} missing from {names:?}");
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for e in &entries {
        e.check_citation().unwrap();
        let (file, line) = e.citation.research.rsplit_once(':').unwrap();
        let first: usize = line.split(['-', ',']).next().unwrap().parse().unwrap();
        let text = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|err| panic!("{}: {file}: {err}", e.name));
        assert!(
            text.lines().count() >= first,
            "{}: {file} has no line {first}",
            e.name
        );
    }
}

#[test]
fn a_corpus_entry_with_a_missing_citation_field_is_refused() {
    let mut entry = corpus::load_all(&corpus::corpus_dir())
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(entry.check_citation().is_ok());
    entry.citation.rev = "03f822c".into();
    assert!(entry.check_citation().unwrap_err().contains("commit id"));
    entry.citation.rev = "03f822c78293981e6e1459fbce59d11476b2107f".into();
    entry.citation.label = "guessed".into();
    assert!(entry.check_citation().unwrap_err().contains("label"));
    entry.citation.label = "read".into();
    entry.citation.line = "".into();
    assert!(entry.check_citation().unwrap_err().contains("line"));
}

#[test]
fn a_raw_request_writes_the_bytes_it_is_given_and_adds_only_what_the_method_needs() {
    let addr = "127.0.0.1:9".parse().unwrap();
    let get = RawRequest::get("/api?mode=queue").with_header("X-Api-Key", "k");
    assert_eq!(
        String::from_utf8(get.head(addr)).unwrap(),
        "GET /api?mode=queue HTTP/1.1\r\nHost: 127.0.0.1:9\r\nX-Api-Key: k\r\nConnection: close\r\n\r\n"
    );
    let mut post = RawRequest::get("/api");
    post.method = "POST".into();
    let head = String::from_utf8(post.head(addr)).unwrap();
    assert!(head.contains("Content-Length: 0\r\n"), "{head}");
    post.body = b"abc".to_vec();
    post = post.with_header("Host", "sab.example");
    let head = String::from_utf8(post.head(addr)).unwrap();
    assert!(head.contains("Host: sab.example\r\n") && !head.contains("Host: 127"));
    assert!(head.contains("Content-Length: 3\r\n"), "{head}");
    assert_eq!(post.with_target_prefix("/fusenet").target, "/fusenet/api");
}

#[test]
fn a_chunked_response_is_put_back_together() {
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-A: 1\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
    let res = rawhttp::parse_response(raw).unwrap();
    assert_eq!((res.status, res.text().as_str()), (200, "abcde"));
    assert_eq!(res.header("x-a"), Some("1"));
    assert!(rawhttp::parse_response(b"HTTP/1.1 200 OK\r\n").is_err());
}
