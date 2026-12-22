//! HP12's outbound client against real listeners: what it refuses and never connects to, who may
//! reach a private address, what a redirect may do, and what a call sends and returns.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::outbound_support;

use std::process::Stdio;
use std::time::{Duration, Instant};

use common::rerun_as_child;
use fusenet_config::HostPattern;
use fusenet_server::outbound::{
    BodyCap, Cause, Error, Method, Outbound, Payload, Purpose, Refusal, Setting, StatusCode,
    Timeouts,
};
use fusenet_server::redact::Redactor;
use fusenet_testserver::{IndexerConfig, IndexerServer};
use outbound_support::{
    Answer, Origin, client, indexer, metadata, nzb_key, ok, origin_saying, refusal,
};

// ---------------------------------------------------------------------------------------------
// What an `addurl` with the NZB key may reach

/// Every way HP12 lists to spell the machine's own address, with where the listener it should
/// have reached is.
fn spellings(v4: &Origin, v6: Option<&Origin>) -> Vec<(&'static str, String)> {
    let mut spellings = vec![
        ("127.0.0.1", v4.url("/a.nzb")),
        ("localhost", v4.url_as("localhost", "/a.nzb")),
        (
            "[::ffff:127.0.0.1]",
            v4.url_as("[::ffff:127.0.0.1]", "/a.nzb"),
        ),
        ("2130706433", v4.url_as("2130706433", "/a.nzb")),
        ("0x7f.1", v4.url_as("0x7f.1", "/a.nzb")),
        ("0177.0.0.1", v4.url_as("0177.0.0.1", "/a.nzb")),
        ("127.1", v4.url_as("127.1", "/a.nzb")),
        ("[::ffff:7f00:1]", v4.url_as("[::ffff:7f00:1]", "/a.nzb")),
    ];
    if let Some(v6) = v6 {
        spellings.push(("[::1]", v6.url("/a.nzb")));
    }
    spellings
}

#[tokio::test]
async fn an_nzb_key_addurl_to_this_machine_is_refused_and_no_listener_hears_of_it() {
    let v4 = origin_saying("NZB");
    let v6 = Origin::start_at("[::1]:0", |_| Answer::ok("NZB"));
    let client = nzb_key(&[]);
    for (name, url) in spellings(&v4, v6.as_ref()) {
        let refused = refusal(client.get(&url, BodyCap::Nzb).await);
        assert_eq!(
            refused.setting(),
            Some(Setting::AddUrlAllowedHosts),
            "{name}: {refused}"
        );
        assert!(
            refused.to_string().contains("addurl_allowed_hosts"),
            "{name}: {refused}"
        );
    }
    assert!(v4.untouched(), "the IPv4 listener was connected to");
    if let Some(v6) = &v6 {
        assert!(v6.untouched(), "the IPv6 listener was connected to");
    }
}

#[tokio::test]
async fn the_unspecified_address_is_never_reachable_though_it_connects_to_this_machine() {
    // On Linux a connect to 0.0.0.0 reaches the local host, which is why 0.0.0.0/8 is "never".
    let origin = origin_saying("NZB");
    for host in ["0.0.0.0", "0", "0x0", "0.0.0.0."] {
        let url = origin.url_as(host, "/a.nzb");
        for purpose in [
            Purpose::AddUrlNzbKey {
                allowed_hosts: vec!["0.0.0.0".parse().unwrap()],
            },
            Purpose::AddUrlFullKey,
            Purpose::Indexer {
                allow_private: true,
            },
            Purpose::Metadata {
                allow_private: true,
            },
            Purpose::Notify {
                allow_private: true,
            },
            Purpose::App,
        ] {
            let refused = refusal(client(purpose).get(&url, BodyCap::Nzb).await);
            assert!(
                matches!(refused, Refusal::Never { .. }),
                "{host}: {refused}"
            );
            assert_eq!(
                refused.setting(),
                None,
                "{host}: no setting opens a never address"
            );
        }
    }
    assert!(origin.untouched());
}

#[tokio::test]
async fn the_same_spellings_do_reach_the_listener_with_the_full_key() {
    // The control for the test above: the listeners are reachable, so a refusal there was the
    // client's doing.
    let v4 = origin_saying("NZB");
    let v6 = Origin::start_at("[::1]:0", |_| Answer::ok("NZB"));
    let client = client(Purpose::AddUrlFullKey);
    let mut reached = 0;
    for (name, url) in spellings(&v4, v6.as_ref()) {
        let reply = ok(client.get(&url, BodyCap::Nzb).await);
        assert_eq!(reply.body, b"NZB", "{name}");
        reached += 1;
        let total = v4.seen().len() + v6.as_ref().map_or(0, |origin| origin.seen().len());
        assert_eq!(total, reached, "{name} reached one listener, once");
    }
}

#[tokio::test]
async fn metadata_and_other_never_addresses_are_refused_for_every_purpose_without_a_connection() {
    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://0xa9fea9fe/latest/meta-data/",
        "http://2852039166/",
        "http://[::ffff:169.254.169.254]/",
        "http://[fe80::1]/",
        "http://[ff02::1]/",
        "http://192.0.2.1/",
        "http://203.0.113.9:8080/",
        "http://224.0.0.1/",
        "http://255.255.255.255/",
        "http://[64:ff9b::a9fe:a9fe]/",
        "http://[2002:a9fe:a9fe::]/",
        "http://[2001:db8::1]/",
    ] {
        for purpose in [
            Purpose::AddUrlNzbKey {
                allowed_hosts: vec![],
            },
            Purpose::AddUrlFullKey,
            Purpose::Indexer {
                allow_private: true,
            },
            Purpose::Indexer {
                allow_private: false,
            },
            Purpose::Metadata {
                allow_private: true,
            },
            Purpose::Metadata {
                allow_private: false,
            },
            Purpose::Notify {
                allow_private: true,
            },
            Purpose::Notify {
                allow_private: false,
            },
            Purpose::App,
        ] {
            // A connection to an address that does not answer waits out the 120 s connect clock.
            let client = Outbound::with_timeouts(
                purpose,
                Redactor::new(),
                Timeouts {
                    connect: Duration::from_secs(120),
                    ..Timeouts::default()
                },
            )
            .unwrap();
            let started = Instant::now();
            let refused = refusal(client.get(url, BodyCap::Nzb).await);
            assert!(matches!(refused, Refusal::Never { .. }), "{url}: {refused}");
            assert_eq!(refused.setting(), None, "{url}");
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "{url}: it tried to connect"
            );
        }
    }
}

#[tokio::test]
async fn a_refusal_names_the_setting_that_would_open_the_address() {
    let origin = origin_saying("NZB");
    let url = origin.url("/");

    let refused = refusal(indexer(false).get(&url, BodyCap::Caps).await);
    assert_eq!(refused.setting(), Some(Setting::IndexerAllowPrivate));
    assert!(refused.to_string().contains("allow_private"), "{refused}");
    assert!(refused.to_string().contains("127.0.0.1"), "{refused}");

    let refused = refusal(nzb_key(&[]).get(&url, BodyCap::Nzb).await);
    assert_eq!(refused.setting(), Some(Setting::AddUrlAllowedHosts));
    assert!(
        refused.to_string().contains("addurl_allowed_hosts"),
        "{refused}"
    );

    let refused = refusal(metadata(false).get(&url, BodyCap::Metadata).await);
    assert_eq!(refused.setting(), Some(Setting::MetadataUrl));
    assert!(refused.to_string().contains("metadata_url"), "{refused}");
    assert!(refused.to_string().contains("127.0.0.1"), "{refused}");

    let service = client(Purpose::Notify {
        allow_private: false,
    });
    let refused = refusal(service.get(&url, BodyCap::Notify).await);
    assert_eq!(refused.setting(), Some(Setting::NotifyUrl));
    assert!(refused.to_string().contains("127.0.0.1"), "{refused}");

    assert_eq!(Setting::NotifyUrl.name(), "url");
    assert_eq!(Setting::IndexerAllowPrivate.name(), "allow_private");
    assert_eq!(Setting::AddUrlAllowedHosts.name(), "addurl_allowed_hosts");
    assert_eq!(Setting::MetadataUrl.name(), "metadata_url");
    assert!(origin.untouched());
}

// ---------------------------------------------------------------------------------------------
// The opt-ins

#[tokio::test]
async fn private_addresses_are_reachable_only_where_the_opt_in_table_says() {
    let origin = origin_saying("NZB");
    let by_literal = origin.url("/a.nzb");
    let by_name = origin.url_as("localhost", "/a.nzb");

    // An indexer: `allow_private`.
    assert!(matches!(
        indexer(false).get(&by_literal, BodyCap::Nzb).await,
        Err(Error::Refused(_))
    ));
    assert!(matches!(
        indexer(false).get(&by_name, BodyCap::Nzb).await,
        Err(Error::Refused(_))
    ));
    assert_eq!(
        ok(indexer(true).get(&by_literal, BodyCap::Nzb).await).body,
        b"NZB"
    );
    assert_eq!(
        ok(indexer(true).get(&by_name, BodyCap::Nzb).await).body,
        b"NZB"
    );

    // The metadata source: only with a `metadata_url` of the user's own.
    for url in [&by_literal, &by_name] {
        assert!(matches!(
            metadata(false).get(url, BodyCap::Metadata).await,
            Err(Error::Refused(Refusal::Private {
                setting: Setting::MetadataUrl,
                ..
            }))
        ));
    }
    assert_eq!(
        ok(metadata(true).get(&by_literal, BodyCap::Metadata).await).body,
        b"NZB"
    );
    assert_eq!(
        ok(metadata(true).get(&by_name, BodyCap::Metadata).await).body,
        b"NZB"
    );

    // An app and `addurl` with the full key: always.
    let app = client(Purpose::App);
    assert_eq!(ok(app.get(&by_literal, BodyCap::Caps).await).body, b"NZB");
    assert_eq!(ok(app.get(&by_name, BodyCap::Caps).await).body, b"NZB");
    let full = client(Purpose::AddUrlFullKey);
    assert_eq!(ok(full.get(&by_literal, BodyCap::Nzb).await).body, b"NZB");
    assert_eq!(ok(full.get(&by_name, BodyCap::Nzb).await).body, b"NZB");
    assert_eq!(origin.seen().len(), 8);
}

#[tokio::test]
async fn an_nzb_key_addurl_reaches_a_private_host_only_when_that_host_is_listed() {
    let origin = origin_saying("NZB");
    let by_literal = origin.url("/a.nzb");
    let by_name = origin.url_as("localhost", "/a.nzb");

    assert_eq!(
        ok(nzb_key(&["localhost"]).get(&by_name, BodyCap::Nzb).await).body,
        b"NZB"
    );
    assert_eq!(
        ok(nzb_key(&["LocalHost"]).get(&by_name, BodyCap::Nzb).await).body,
        b"NZB"
    );
    assert_eq!(
        ok(nzb_key(&["localhost"])
            .get(&origin.url_as("LOCALHOST.", "/a.nzb"), BodyCap::Nzb)
            .await)
        .body,
        b"NZB",
        "a name is matched without its case and its final dot"
    );
    assert_eq!(
        ok(nzb_key(&["127.0.0.1"]).get(&by_literal, BodyCap::Nzb).await).body,
        b"NZB"
    );
    assert_eq!(origin.seen().len(), 4);

    // Listing the name does not list the address it stands for, and the other way round.
    assert!(matches!(
        nzb_key(&["localhost"]).get(&by_literal, BodyCap::Nzb).await,
        Err(Error::Refused(Refusal::Private { .. }))
    ));
    assert!(matches!(
        nzb_key(&["127.0.0.1"]).get(&by_name, BodyCap::Nzb).await,
        Err(Error::Refused(Refusal::Private { .. }))
    ));
    // A name that is listed opens nothing else.
    assert!(matches!(
        nzb_key(&["example.com", "nas.lan", "*.ts.net"])
            .get(&by_name, BodyCap::Nzb)
            .await,
        Err(Error::Refused(Refusal::Private { .. }))
    ));
    // An address is matched as the URL parser writes it, so a decimal spelling is not "listed".
    assert!(matches!(
        nzb_key(&["2130706433"])
            .get(&origin.url_as("2130706433", "/a.nzb"), BodyCap::Nzb)
            .await,
        Err(Error::Refused(Refusal::Private { .. }))
    ));
    assert_eq!(origin.seen().len(), 4, "the refusals sent nothing");
}

#[tokio::test]
async fn a_wildcard_in_the_list_matches_the_names_under_it() {
    let patterns: Vec<HostPattern> = vec!["*.localhost".parse().unwrap()];
    let client = client(Purpose::AddUrlNzbKey {
        allowed_hosts: patterns,
    });
    let origin = origin_saying("NZB");
    // `localhost` itself is not under `*.localhost`.
    assert!(matches!(
        client
            .get(origin.url_as("localhost", "/"), BodyCap::Nzb)
            .await,
        Err(Error::Refused(Refusal::Private { .. }))
    ));
    assert!(origin.untouched());
}

// ---------------------------------------------------------------------------------------------
// Redirects

#[tokio::test]
async fn a_redirect_to_the_metadata_address_is_refused() {
    for status in [301, 302, 303, 307, 308] {
        let origin = Origin::start(move |_| {
            Answer::redirect(
                status,
                "http://169.254.169.254/latest/meta-data/iam?apikey=K",
            )
        });
        let refused = refusal(indexer(true).get(origin.url("/grab"), BodyCap::Nzb).await);
        match refused {
            Refusal::Never { address, .. } => assert_eq!(address.to_string(), "169.254.169.254"),
            other => panic!("{status}: {other}"),
        }
        assert_eq!(
            origin.seen().len(),
            1,
            "{status}: only the first hop was sent"
        );
    }
}

#[tokio::test]
async fn a_redirect_to_the_metadata_address_is_refused_however_the_location_spells_it() {
    for location in [
        "//169.254.169.254/latest",
        "http://2852039166/latest",
        "http://0xa9fea9fe/latest",
        "http://0251.0376.0251.0376/latest",
        "http://169.254.169.254./latest",
        "http://[::ffff:169.254.169.254]/latest",
        "http://[::ffff:a9fe:a9fe]/latest",
        "http://[64:ff9b::a9fe:a9fe]/latest",
        "http://[2002:a9fe:a9fe::]/latest",
        "http://user:pass@169.254.169.254/latest",
        "HTTP://169.254.169.254:80/latest",
    ] {
        let origin = Origin::start(move |_| Answer::redirect(302, location));
        let refused = refusal(indexer(true).get(origin.url("/grab"), BodyCap::Nzb).await);
        assert!(
            matches!(refused, Refusal::Never { .. }),
            "{location}: {refused}"
        );
        assert_eq!(origin.seen().len(), 1, "{location}");
    }
}

#[tokio::test]
async fn a_redirect_is_held_to_the_same_opt_in_as_the_first_request() {
    let second = origin_saying("SECOND");
    let target_by_literal = second.url("/next");
    let target_by_name = second.url_as("localhost", "/next");
    let target_by_odd_literal = second.url_as("2130706433", "/next");
    let target_by_v6 = second.url_as("[::ffff:127.0.0.1]", "/next");

    // The first hop is allowed by name. A hop to the same machine by address is not listed.
    for target in [&target_by_literal, &target_by_odd_literal, &target_by_v6] {
        let to = target.clone();
        let first = Origin::start(move |_| Answer::redirect(302, &to));
        let client = nzb_key(&["localhost"]);
        let refused = refusal(
            client
                .get(first.url_as("localhost", "/a"), BodyCap::Nzb)
                .await,
        );
        assert!(
            matches!(refused, Refusal::Private { .. }),
            "{target}: {refused}"
        );
        assert_eq!(refused.setting(), Some(Setting::AddUrlAllowedHosts));
        assert_eq!(first.seen().len(), 1);
    }
    assert!(
        second.untouched(),
        "no refused hop reached the second listener"
    );

    // A hop to a listed name is followed.
    let to = target_by_name.clone();
    let first = Origin::start(move |_| Answer::redirect(302, &to));
    let reply = ok(nzb_key(&["localhost"])
        .get(first.url_as("localhost", "/a"), BodyCap::Nzb)
        .await);
    assert_eq!(reply.body, b"SECOND");

    // An indexer with `allow_private` follows to a private address, and one without never gets
    // that far.
    let to = target_by_literal.clone();
    let first = Origin::start(move |_| Answer::redirect(302, &to));
    assert_eq!(
        ok(indexer(true).get(first.url("/a"), BodyCap::Nzb).await).body,
        b"SECOND"
    );
    assert!(matches!(
        indexer(false).get(first.url("/a"), BodyCap::Nzb).await,
        Err(Error::Refused(_))
    ));
    assert_eq!(first.seen().len(), 1);
}

#[tokio::test]
async fn a_metadata_call_follows_a_redirect_as_far_as_its_opt_in_lets_it() {
    let second = origin_saying("SECOND");
    let to = second.url("/shows/7");
    let first = Origin::start(move |_| Answer::redirect(301, &to));
    let reply = ok(metadata(true)
        .get(first.url("/lookup/shows"), BodyCap::Metadata)
        .await);
    assert_eq!(reply.body, b"SECOND");
    assert_eq!(second.seen().len(), 1);
    assert_eq!(second.seen()[0].path(), "/shows/7");

    let refused = refusal(
        metadata(false)
            .get(first.url("/lookup/shows"), BodyCap::Metadata)
            .await,
    );
    assert_eq!(refused.setting(), Some(Setting::MetadataUrl));
    assert_eq!(first.seen().len(), 1, "the refused call sent nothing");
    assert_eq!(second.seen().len(), 1);
}

#[tokio::test]
async fn a_redirected_request_has_no_referer_no_key_header_and_the_query_of_its_location_only() {
    for status in [301, 302, 303, 307, 308] {
        let second = origin_saying("SECOND");
        let to = second.url("/next?x=1&y=two");
        let first = Origin::start(move |_| Answer::redirect(status, &to));
        let url = first.url("/grab?t=get&id=7&apikey=KEYONTHEWIRE&r=ALSOTHEKEY");
        let reply = ok(indexer(true).get(&url, BodyCap::Nzb).await);
        assert_eq!(reply.body, b"SECOND");

        let first_request = &first.seen()[0];
        assert_eq!(
            first_request.target,
            "/grab?t=get&id=7&apikey=KEYONTHEWIRE&r=ALSOTHEKEY"
        );
        let second_request = &second.seen()[0];
        assert_eq!(second_request.method, "GET", "{status}");
        assert_eq!(second_request.target, "/next?x=1&y=two", "{status}");
        for request in [first_request, second_request] {
            assert_eq!(request.header("referer"), None, "{status}");
            for (name, value) in &request.headers {
                assert!(
                    !value.contains("KEYONTHEWIRE") && !value.contains("ALSOTHEKEY"),
                    "{status}: {name}: {value}"
                );
            }
        }
        assert!(
            !second_request.target.contains("KEYONTHEWIRE"),
            "the second hop's query is only what the Location held"
        );
    }
}

#[tokio::test]
async fn a_request_carries_only_the_headers_the_client_sets_and_never_a_key_header() {
    let origin = origin_saying("OK");
    ok(indexer(true)
        .get(origin.url("/api?apikey=K&t=caps"), BodyCap::Caps)
        .await);
    let request = &origin.seen()[0];
    let names: Vec<String> = request
        .headers
        .iter()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    for name in &names {
        assert!(
            ["host", "user-agent", "accept", "accept-encoding"].contains(&name.as_str()),
            "unexpected header {name} in {names:?}"
        );
    }
    assert!(
        request
            .header("user-agent")
            .unwrap()
            .starts_with("fusenet/")
    );
    assert!(request.header("accept-encoding").unwrap().contains("gzip"));
}

#[tokio::test]
async fn five_redirects_are_followed_and_a_sixth_is_not() {
    for hops in [5usize, 6] {
        let origin = Origin::start(move |seen| {
            let at: usize = seen.path().trim_start_matches("/hop/").parse().unwrap_or(0);
            if at < hops {
                // A relative Location, resolved against the URL that sent it.
                Answer::redirect(302, &format!("/hop/{}", at + 1))
            } else {
                Answer::ok("END")
            }
        });
        for outbound in [
            indexer(true),
            client(Purpose::AddUrlFullKey),
            nzb_key(&["127.0.0.1"]),
        ] {
            let before = origin.seen().len();
            let result = outbound.get(origin.url("/hop/0"), BodyCap::Nzb).await;
            let sent = origin.seen().len() - before;
            if hops == 5 {
                assert_eq!(ok(result).body, b"END");
                assert_eq!(sent, 6, "the first request and five hops");
            } else {
                assert!(matches!(result, Err(Error::TooManyRedirects)), "{result:?}");
                assert_eq!(sent, 6, "the sixth redirect was not followed");
            }
        }
    }
}

#[tokio::test]
async fn a_redirect_loop_ends() {
    let origin = Origin::start(|_| Answer::redirect(302, "/loop"));
    let result = indexer(true).get(origin.url("/loop"), BodyCap::Caps).await;
    assert!(matches!(result, Err(Error::TooManyRedirects)), "{result:?}");
}

#[tokio::test]
async fn a_redirect_to_a_scheme_other_than_http_is_not_followed() {
    // The policy refuses `ftp:` and `gopher:`. The HTTP layer does not even offer a `file:` or
    // `data:` Location (it has no host) to the policy, and hands over the 3xx as it is.
    for (to, always_refused) in [
        ("ftp://127.0.0.1/x", true),
        ("gopher://example.com/", true),
        ("file:///etc/passwd", false),
        ("data:text/plain,hi", false),
    ] {
        let origin = Origin::start(move |_| Answer::redirect(302, to));
        match indexer(true).get(origin.url("/"), BodyCap::Caps).await {
            Err(Error::Refused(refused)) => {
                assert!(matches!(refused, Refusal::Scheme { .. }), "{to}: {refused}");
                assert_eq!(refused.setting(), None);
            }
            Ok(reply) => {
                assert!(!always_refused, "{to} was followed");
                assert_eq!(reply.status, StatusCode::FOUND, "{to}");
            }
            Err(other) => panic!("{to}: {other}"),
        }
        assert_eq!(origin.seen().len(), 1, "{to}");
    }
}

#[tokio::test]
async fn a_call_to_an_app_or_with_a_notification_follows_no_redirect() {
    let second = origin_saying("SECOND");
    let to = second.url("/next");
    let first = Origin::start(move |_| Answer::redirect(302, &to).with("X-Seen", "first"));
    for purpose in [
        Purpose::App,
        Purpose::Notify {
            allow_private: true,
        },
    ] {
        let client = client(purpose);
        let reply = ok(client.get(first.url("/api"), BodyCap::Caps).await);
        assert_eq!(reply.status, StatusCode::FOUND);
        assert_eq!(
            reply.headers.get("location").unwrap(),
            second.url("/next").as_str()
        );
        let payload = Some(Payload {
            content_type: "application/json",
            bytes: b"{\"a\":1}".to_vec(),
        });
        let to = first.url("/api");
        let reply = ok(client.send(Method::POST, to, payload, BodyCap::Caps).await);
        assert_eq!(reply.status, StatusCode::FOUND);
    }
    assert!(
        second.untouched(),
        "the redirect target was never contacted"
    );
}

// ---------------------------------------------------------------------------------------------
// What the client sends and returns

#[tokio::test]
async fn any_status_comes_back_with_its_headers_and_body() {
    let origin = Origin::start(|seen| match seen.path() {
        "/limited" => Answer::status(429, "slow down").with("Retry-After", "120"),
        "/missing" => Answer::status(404, "no such thing"),
        "/broken" => Answer::status(500, ""),
        _ => Answer::ok("fine").with("X-Thing", "yes"),
    });
    let client = indexer(true);
    let reply = ok(client.get(origin.url("/limited"), BodyCap::Caps).await);
    assert_eq!(reply.status.as_u16(), 429);
    assert_eq!(reply.headers.get("retry-after").unwrap(), "120");
    assert_eq!(reply.body, b"slow down");
    assert_eq!(
        ok(client.get(origin.url("/missing"), BodyCap::Caps).await)
            .status
            .as_u16(),
        404
    );
    assert_eq!(
        ok(client.get(origin.url("/broken"), BodyCap::Caps).await)
            .status
            .as_u16(),
        500
    );
    let reply = ok(client.get(origin.url("/"), BodyCap::Caps).await);
    assert_eq!(reply.status.as_u16(), 200);
    assert_eq!(reply.headers.get("x-thing").unwrap(), "yes");
}

#[tokio::test]
async fn an_app_call_sends_its_method_and_body() {
    let origin = origin_saying("{}");
    let app = client(Purpose::App);
    for method in [Method::POST, Method::PUT, Method::DELETE] {
        let payload = Payload {
            content_type: "application/json",
            bytes: br#"{"name":"fusenet"}"#.to_vec(),
        };
        ok(app
            .send(
                method.clone(),
                origin.url("/api/v3/downloadclient?apikey=K"),
                Some(payload),
                BodyCap::Caps,
            )
            .await);
        let request = origin.seen().pop().unwrap();
        assert_eq!(request.method, method.as_str());
        assert_eq!(request.target, "/api/v3/downloadclient?apikey=K");
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.body, br#"{"name":"fusenet"}"#);
        assert_eq!(request.header("x-api-key"), None);
    }
    ok(app
        .send(
            Method::DELETE,
            origin.url("/api/v3/x/1"),
            None,
            BodyCap::Caps,
        )
        .await);
    assert!(origin.seen().pop().unwrap().body.is_empty());
}

#[tokio::test]
async fn a_url_that_is_not_http_or_https_is_refused_before_anything_is_sent() {
    for url in [
        "ftp://127.0.0.1/a",
        "file:///etc/passwd",
        "gopher://example.com/",
        "javascript:alert(1)",
        "data:text/plain,hi",
    ] {
        let refused = refusal(indexer(true).get(url, BodyCap::Caps).await);
        assert!(
            matches!(&refused, Refusal::Scheme { scheme } if url.starts_with(scheme.as_str())),
            "{url}: {refused}"
        );
    }
    for url in ["", "not a url", "http://", "://x", "http://exa mple.com/"] {
        let result = indexer(true).get(url, BodyCap::Caps).await;
        assert!(
            matches!(result, Err(Error::BadUrl(_))),
            "{url:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_closed_port_and_a_name_that_does_not_exist_are_failures_not_refusals() {
    let closed = {
        let origin = origin_saying("x");
        origin.url("/")
    };
    let result = indexer(true).get(&closed, BodyCap::Caps).await;
    assert!(
        matches!(
            result,
            Err(Error::Failed {
                cause: Cause::ConnectionRefused,
                ..
            })
        ),
        "{result:?}"
    );

    let timeouts = Timeouts {
        connect: Duration::from_secs(10),
        idle: Duration::from_secs(30),
        total: Duration::from_secs(30),
    };
    let client = Outbound::with_timeouts(
        Purpose::Indexer {
            allow_private: false,
        },
        Redactor::new(),
        timeouts,
    )
    .unwrap();
    let result = client
        .get("http://no-such-host.invalid/", BodyCap::Caps)
        .await;
    assert!(
        matches!(
            result,
            Err(Error::Failed {
                cause: Cause::NoSuchName,
                ..
            })
        ),
        "{result:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// What the web UI says of a failure (`plain.rs`), each from a real failure

/// The words of the failure of `GET url` with `client`, and the failure itself for the message.
async fn words(client: &Outbound, url: &str) -> (String, String) {
    let error = client.get(url, BodyCap::Caps).await.unwrap_err();
    (error.plain("Sonarr").to_string(), format!("{error:?}"))
}

#[tokio::test]
async fn a_port_nothing_listens_at_is_said_with_its_host_and_port() {
    // The local end of a connection this test holds: no other test's listener can be given its
    // port, and a connection to it is refused.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let port = held.local_addr().unwrap().port();
    let (said, error) = words(&client(Purpose::App), &format!("http://127.0.0.1:{port}/")).await;
    assert_eq!(
        said,
        format!("Nothing answers at 127.0.0.1:{port}."),
        "{error}"
    );
}

#[tokio::test]
async fn a_name_that_does_not_resolve_is_said_by_its_name() {
    let (said, error) = words(&client(Purpose::App), "http://no-such-host.invalid:8989/").await;
    assert_eq!(
        said, "The name no-such-host.invalid does not resolve.",
        "{error}"
    );
}

#[tokio::test]
async fn https_to_a_plain_http_port_is_said_to_speak_no_tls() {
    // A plain HTTP server, as Sonarr on its own port is: it answers whatever came with a 400.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut hello = [0u8; 512];
            let _ = std::io::Read::read(&mut stream, &mut hello);
            let _ = std::io::Write::write_all(
                &mut stream,
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let url = format!("https://127.0.0.1:{port}/");
    let (said, error) = words(&client(Purpose::App), &url).await;
    assert_eq!(
        said,
        format!("127.0.0.1:{port} does not speak TLS."),
        "{error}"
    );
}

#[tokio::test]
async fn a_certificate_the_system_does_not_trust_is_said_to_be_untrusted() {
    let mut config = IndexerConfig::new("key", Vec::new());
    config.tls = true;
    let server = IndexerServer::start(config).await.unwrap();
    let (said, error) = words(&client(Purpose::App), &server.url()).await;
    assert_eq!(
        said, "The TLS certificate of 127.0.0.1 is not trusted.",
        "{error}"
    );
}

#[tokio::test]
async fn a_clock_that_runs_out_is_said_with_the_seconds_it_waited() {
    let origin = Origin::start(|_| {
        std::thread::sleep(Duration::from_secs(5));
        Answer::ok("late")
    });
    let client = Outbound::with_timeouts(
        Purpose::App,
        Redactor::new(),
        Timeouts {
            connect: Duration::from_secs(5),
            idle: Duration::from_secs(1),
            total: Duration::from_secs(30),
        },
    )
    .unwrap();
    let (said, error) = words(&client, &origin.url("/")).await;
    let secs: u64 = said
        .strip_prefix("No answer in ")
        .and_then(|rest| rest.strip_suffix(" s."))
        .and_then(|secs| secs.parse().ok())
        .unwrap_or_else(|| panic!("{said} ({error})"));
    // timing: the idle clock of 1 s is the floor, and only a hang reaches the 30 s total clock.
    assert!((1..30).contains(&secs), "{said} ({error})");
}

#[tokio::test]
async fn a_refusal_is_said_without_the_name_of_a_setting() {
    let origin = origin_saying("x");
    let (said, _) = words(&indexer(false), &origin.url("/")).await;
    assert_eq!(
        said,
        "127.0.0.1 is on your own network. Tick Allow private address to reach it."
    );
}

// ---------------------------------------------------------------------------------------------
// Proxies

#[tokio::test]
async fn child_with_proxy_variables_set() {
    let Some(target) = std::env::var_os("FUSENET_OUTBOUND_TARGET") else {
        return;
    };
    let target = target.to_string_lossy().into_owned();
    // Reached directly, not through the proxy named in the environment.
    let reply = ok(client(Purpose::App).get(&target, BodyCap::Caps).await);
    assert_eq!(reply.body, b"DIRECT");
    let reply = ok(indexer(true).get(&target, BodyCap::Caps).await);
    assert_eq!(reply.body, b"DIRECT");
    // Refused, and not sent to the proxy to fetch instead.
    let refused = refusal(nzb_key(&[]).get(&target, BodyCap::Nzb).await);
    assert!(matches!(refused, Refusal::Private { .. }), "{refused}");
    let refused = refusal(indexer(false).get(&target, BodyCap::Nzb).await);
    assert!(matches!(refused, Refusal::Private { .. }), "{refused}");
    println!("CHILD_DONE");
}

#[test]
fn a_process_with_proxy_variables_set_still_refuses_and_never_contacts_the_proxy() {
    let proxy = origin_saying("PROXIED");
    let target = origin_saying("DIRECT");
    let proxy_url = proxy.url("");
    let mut command = rerun_as_child("outbound::child_with_proxy_variables_set");
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env(name, &proxy_url);
    }
    let run = command
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env("FUSENET_OUTBOUND_TARGET", target.url("/a.nzb"))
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
    assert!(out.contains("CHILD_DONE"), "{out}");
    assert!(proxy.untouched(), "the proxy was contacted");
    assert_eq!(
        target.seen().len(),
        2,
        "the two allowed calls reached the target itself"
    );
}

// ---------------------------------------------------------------------------------------------
// The certificates of the system

/// Bytes this process has read with `read` calls, of every file and socket.
#[cfg(target_os = "linux")]
fn bytes_read() -> u64 {
    let io = std::fs::read_to_string("/proc/self/io").unwrap();
    let line = io.lines().find_map(|line| line.strip_prefix("rchar: "));
    line.unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn child_with_a_large_file_of_certificates() {
    let Some(size) = std::env::var_os("FUSENET_CERTIFICATES_SIZE") else {
        return;
    };
    let size: u64 = size.to_str().unwrap().parse().unwrap();
    let before = bytes_read();
    let first = client(Purpose::App);
    assert!(bytes_read() - before >= size, "the file was not read");
    let before = bytes_read();
    let more = [
        indexer(false),
        indexer(true),
        metadata(false),
        metadata(true),
        client(Purpose::Notify {
            allow_private: true,
        }),
    ];
    let again = bytes_read() - before;
    assert!(again < size, "five more clients read {again} bytes");
    // Each still knows whom to trust.
    let mut config = IndexerConfig::new("key", Vec::new());
    config.tls = true;
    let server = IndexerServer::start(config).await.unwrap();
    for client in [&first, &more[1], &more[3], &more[4]] {
        let url = format!("{}/api?t=caps", server.url());
        ok(client.get(&url, BodyCap::Caps).await);
    }
    println!("CHILD_DONE");
}

/// A client's copy of the system's certificates is most of what it holds, and `fusenet serve` has
/// nine of them from its start.
#[cfg(target_os = "linux")]
#[test]
fn the_certificates_of_the_system_are_read_once_for_every_client() {
    let ca =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/nntp/tls/ca.pem");
    let mut pem = std::fs::read_to_string(ca).unwrap();
    pem.push_str(&"# Text between certificates is no certificate.\n".repeat(20_000));
    let dir = common::TempDir::new("outbound-certificates");
    let file = dir.path().join("certificates.pem");
    std::fs::write(&file, &pem).unwrap();
    let run = rerun_as_child("outbound::child_with_a_large_file_of_certificates")
        .env("SSL_CERT_FILE", &file)
        .env_remove("SSL_CERT_DIR")
        .env("FUSENET_CERTIFICATES_SIZE", pem.len().to_string())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success() && out.contains("CHILD_DONE"),
        "{out}\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}
