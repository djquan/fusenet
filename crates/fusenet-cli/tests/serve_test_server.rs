//! `config&name=test_server` against the running binary, a real NNTP server (`fusenet-testserver`)
//! and real listeners: a configured server is tested with the login the request gives (or the
//! stored one, for a masked password) and every failure has its words; any other target is judged
//! by the address classifier of HP12 before anything connects, nothing probes other ports, a test
//! takes at most 15 seconds, at most two run at once, and neither a password nor an address the
//! server found reaches the answer or the log.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use support::config_edit::{call, call_with};
use support::serve::{Opts, Req, Serve, config_text};
use support::{PASSWORD, USER, files_source};
use tokio::net::TcpListener;

const SUCCESS: &str = "Connection Successful!";
const AUTH_FAILED: &str = "Authentication failed, check username/password.";
const LOGIN_NEEDED: &str = "Server requires username and password.";
const TOO_MANY: &str = "Too many connections, please pause downloading or try again later";
const MASKED: &str = "Password masked in ******, please re-enter";
const TIMED_OUT_TIP: &str = "Timed out: Try enabling SSL or connecting on a different port.";
const BUSY: &str = "Two server tests are running already, try again in a moment.";

async fn news(faults: Faults, tls: bool) -> TestServer {
    TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults,
        tls,
        ..ServerConfig::new(files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap()
}

/// The `[[server]]` tables of a settings file for these servers, named by their position. They
/// are turned off: a test of one is still the operator's own, and fusenet's own probe of its
/// servers at start leaves them alone, so what connects to them is the test's.
fn tables(servers: &[(&str, &TestServer)]) -> String {
    servers
        .iter()
        .map(|(name, server)| {
            format!(
                "\n[[server]]\nname = \"{name}\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
                 enabled = false\nusername = \"{USER}\"\npassword = \"{PASSWORD}\"\n",
                server.addr().port()
            )
        })
        .collect()
}

async fn start(servers: &[(&str, &TestServer)], verbose: u8) -> Serve {
    Serve::start(
        "test-server",
        Opts {
            config: Some(config_text(&tables(servers))),
            verbose,
            ..Opts::default()
        },
    )
    .await
}

/// What a test with `query` answers: `(result, message)`.
async fn test(serve: &Serve, query: &str) -> (bool, String) {
    let response = call(serve, &format!("mode=config&name=test_server&{query}")).await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    assert_eq!(
        response.header("content-type"),
        Some("application/json;charset=UTF-8")
    );
    let json = response.json();
    (
        json.get("value").get("result").bool(),
        json.get("value").get("message").str().to_owned(),
    )
}

fn at(server: &TestServer, login: &str) -> String {
    format!(
        "host=127.0.0.1&port={}&connections=2&{login}",
        server.addr().port()
    )
}

fn good_login() -> String {
    format!(
        "username={USER}&password={}",
        support::sab::urlencode(PASSWORD)
    )
}

fn not_public(host: &str, port: u16) -> String {
    format!(
        "Server address \"{host}:{port}\" is not a public address and not a news server of the settings, so it was not tested."
    )
}

/// A listener on `addr` that counts what connects to it, or none when the machine has no such
/// address.
async fn watched(addr: &str) -> Option<(u16, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind(addr).await.ok()?;
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });
    Some((port, seen))
}

mod a_configured_server {
    use super::*;

    #[tokio::test]
    async fn is_logged_in_to_with_what_the_request_gives_and_says_so_in_4_5_4s_words() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;

        assert_eq!(
            test(&serve, &at(&server, &good_login())).await,
            (true, SUCCESS.to_owned())
        );
        let stats = server.stats();
        assert_eq!(
            (stats.connections_opened, stats.auth_successes, stats.quits),
            (1, 1, 1),
            "one connection, one login, a goodbye"
        );

        assert_eq!(
            test(
                &serve,
                &at(&server, &format!("username={USER}&password=nope"))
            )
            .await,
            (false, AUTH_FAILED.to_owned())
        );
        assert_eq!(
            test(
                &serve,
                &at(
                    &server,
                    &format!(
                        "username=someone&password={}",
                        support::sab::urlencode(PASSWORD)
                    )
                )
            )
            .await,
            (false, AUTH_FAILED.to_owned())
        );
        assert_eq!(server.stats().connections_opened, 3, "one for each test");
    }

    #[tokio::test]
    async fn that_wants_a_login_and_is_given_none_says_so_and_one_that_wants_none_passes() {
        let closed = news(Faults::default(), false).await;
        let open = TestServer::start(ServerConfig::new(files_source(&[("a.bin", 1000)], 500)))
            .await
            .unwrap();
        let serve = start(&[("news", &closed), ("open", &open)], 0).await;
        for login in ["", "username=me", "password=secret", "username=&password="] {
            assert_eq!(
                test(&serve, &at(&closed, login)).await,
                (false, LOGIN_NEEDED.to_owned()),
                "{login}"
            );
            assert_eq!(
                test(&serve, &at(&open, login)).await,
                (true, SUCCESS.to_owned()),
                "{login}"
            );
        }
        assert_eq!(closed.stats().auth_attempts, 0, "no login was tried");
    }

    #[tokio::test]
    async fn a_masked_password_is_the_one_stored_for_the_server_it_names() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        assert_eq!(
            test(
                &serve,
                &at(
                    &server,
                    &format!("username={USER}&password=****&server=news")
                )
            )
            .await,
            (true, SUCCESS.to_owned())
        );
        assert_eq!(
            test(
                &serve,
                &at(
                    &server,
                    &format!("username={USER}&password=%2A&server=news")
                )
            )
            .await,
            (true, SUCCESS.to_owned())
        );
        assert_eq!(
            test(
                &serve,
                &at(&server, "username=nobody&password=****&server=news")
            )
            .await,
            (false, AUTH_FAILED.to_owned()),
            "the stored password with another user name"
        );
        let opened = server.stats().connections_opened;
        for login in [
            format!("username={USER}&password=****&server=nothing"),
            format!("username={USER}&password=****"),
            format!("username={USER}&password=****&server="),
            format!("username={USER}&password=****&server=NEWS"),
        ] {
            assert_eq!(
                test(&serve, &at(&server, &login)).await,
                (false, MASKED.to_owned()),
                "{login}"
            );
        }
        assert_eq!(
            server.stats().connections_opened,
            opened,
            "none of them connected"
        );
    }

    #[tokio::test]
    async fn a_masked_password_is_not_sent_to_an_address_it_was_not_stored_for() {
        let stored = news(Faults::default(), false).await;
        let elsewhere = news(Faults::default(), false).await;
        let config = format!(
            "{}\n[[server]]\nname = \"elsewhere\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\nenabled = false\n",
            tables(&[("news", &stored)]),
            elsewhere.addr().port()
        );
        let serve = Serve::start(
            "test-server-elsewhere",
            Opts {
                config: Some(config_text(&config)),
                ..Opts::default()
            },
        )
        .await;
        let masked = format!("username={USER}&password=****&server=news");
        assert_eq!(
            test(&serve, &at(&elsewhere, &masked)).await,
            (false, MASKED.to_owned()),
            "at another address the mask is a password to type again"
        );
        assert_eq!(
            elsewhere.stats().connections_opened,
            0,
            "nothing connects to another address with no password and calls it a success"
        );
        assert_eq!(
            test(&serve, &at(&stored, &masked)).await,
            (true, SUCCESS.to_owned()),
            "at its own address the mask is still the stored password"
        );
        assert_eq!(stored.stats().auth_successes, 1);
    }

    #[tokio::test]
    async fn that_is_disabled_or_written_in_another_case_is_still_the_operators_own() {
        let server = news(Faults::default(), false).await;
        let config = format!(
            "\n[[server]]\nname = \"off\"\nhost = \"LocalHost\"\nport = {}\ntls = false\nenabled = false\n",
            server.addr().port()
        );
        let serve = Serve::start(
            "test-server-off",
            Opts {
                config: Some(config_text(&config)),
                ..Opts::default()
            },
        )
        .await;
        for host in ["localhost", "LOCALHOST", "LocalHost", "localhost."] {
            assert_eq!(
                test(
                    &serve,
                    &format!(
                        "host={host}&port={}&connections=1&{}",
                        server.addr().port(),
                        good_login()
                    )
                )
                .await,
                (true, SUCCESS.to_owned()),
                "{host}"
            );
        }
        let other_port = server.addr().port() ^ 1;
        let (result, message) = test(
            &serve,
            &format!("host=localhost&port={other_port}&connections=1"),
        )
        .await;
        assert!(!result);
        assert_eq!(
            message,
            not_public("localhost", other_port),
            "the port is part of it"
        );
    }
}

mod every_failure_has_its_words {
    use super::*;

    #[tokio::test]
    async fn the_server_refuses_the_login_says_there_are_too_many_connections_or_hangs_up() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let query = at(&server, &good_login());

        server.set_faults(Faults {
            auth_fail: true,
            ..Faults::default()
        });
        assert_eq!(test(&serve, &query).await, (false, AUTH_FAILED.to_owned()));

        server.set_faults(Faults {
            too_many_connections_after: Some(0),
            ..Faults::default()
        });
        assert_eq!(test(&serve, &query).await, (false, TOO_MANY.to_owned()));

        server.set_faults(Faults {
            close_new_sessions: true,
            ..Faults::default()
        });
        let port = server.addr().port();
        assert_eq!(
            test(&serve, &query).await,
            (
                false,
                format!("Could not connect to 127.0.0.1 on port {port}.")
            )
        );
        server.set_faults(Faults::default());
        assert_eq!(test(&serve, &query).await, (true, SUCCESS.to_owned()));
    }

    #[tokio::test]
    async fn a_port_nothing_listens_on_is_unreachable_and_no_other_port_is_tried() {
        let closed = crate::support::ClosedPort::new();
        let dead = closed.port;
        let server = news(Faults::default(), false).await;
        let config = format!(
            "{}\n[[server]]\nname = \"dead\"\nhost = \"127.0.0.1\"\nport = {dead}\ntls = false\n",
            tables(&[("news", &server)])
        );
        let serve = Serve::start(
            "test-server-dead",
            Opts {
                config: Some(config_text(&config)),
                ..Opts::default()
            },
        )
        .await;
        assert_eq!(
            test(&serve, &format!("host=127.0.0.1&port={dead}&connections=2")).await,
            (
                false,
                format!("Could not connect to 127.0.0.1 on port {dead}.")
            ),
            "4.5.4's hints about ports 80, 119 and 563 need a probe of them, which this is not"
        );
        assert_eq!(server.stats().connections_opened, 0);

        // Where the machine lets an unprivileged process hold the ports 4.5.4 would try, nothing
        // may connect to them.
        let mut held = Vec::new();
        for port in [80, 119, 563] {
            if let Some(listener) = watched(&format!("127.0.0.1:{port}")).await {
                held.push((port, listener.1));
            }
        }
        let _ = test(&serve, &format!("host=127.0.0.1&port={dead}&connections=2")).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        for (port, seen) in held {
            assert_eq!(seen.load(Ordering::SeqCst), 0, "port {port} was probed");
        }
    }

    #[tokio::test]
    async fn a_name_that_is_no_address_is_not_a_valid_address() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let (result, message) = test(&serve, "host=a%00b&port=119&connections=1").await;
        assert!(!result);
        assert_eq!(message, "Server address \"a\u{0}b:119\" is not valid.");
        assert_eq!(server.stats().connections_opened, 0);
    }

    #[tokio::test]
    async fn tls_on_a_plain_port_and_a_certificate_nobody_vouches_for_are_told_apart() {
        let plain = news(Faults::default(), false).await;
        let secure = news(Faults::default(), true).await;
        let serve = start(&[("plain", &plain), ("secure", &secure)], 0).await;
        assert_eq!(
            test(&serve, &format!("{}&ssl=1", at(&plain, &good_login()))).await,
            (
                false,
                "Unknown SSL protocol: Try disabling SSL or connecting on a different port."
                    .to_owned()
            )
        );
        assert_eq!(
            test(&serve, &format!("{}&ssl=1", at(&secure, &good_login()))).await,
            (
                false,
                "The server's certificate could not be verified.".to_owned()
            ),
            "the test CA is not one the platform trusts"
        );
        assert!(
            !test(&serve, &format!("{}&timeout=1", at(&secure, &good_login())))
                .await
                .0,
            "and a plain client of a TLS port gets no greeting it can read"
        );
    }
}

mod how_long_a_test_may_take {
    use super::*;

    #[tokio::test]
    async fn a_server_that_never_greets_times_out_when_the_request_says_so() {
        let stalling = news(
            Faults {
                stall_greeting: true,
                ..Faults::default()
            },
            false,
        )
        .await;
        let serve = start(&[("stalling", &stalling)], 0).await;
        let started = Instant::now();
        let answer = test(
            &serve,
            &format!("{}&timeout=1", at(&stalling, &good_login())),
        )
        .await;
        let took = started.elapsed();
        assert_eq!(answer, (false, TIMED_OUT_TIP.to_owned()));
        // timing: the floor is the request's own second; the ceiling is the 5 s a test takes
        // when no time is given, four seconds more than a slow machine adds to one request.
        assert!(
            took >= Duration::from_millis(900) && took < Duration::from_secs(5),
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn with_no_time_given_it_is_5_seconds_as_in_4_5_4() {
        let stalling = news(
            Faults {
                stall_greeting: true,
                ..Faults::default()
            },
            false,
        )
        .await;
        let serve = start(&[("stalling", &stalling)], 0).await;
        let started = Instant::now();
        let answer = test(&serve, &at(&stalling, &good_login())).await;
        let took = started.elapsed();
        assert_eq!(answer, (false, TIMED_OUT_TIP.to_owned()));
        // timing: the floor is the default's own 5 s; the ceiling is the 15 s that the longest
        // time asked for gives, ten seconds more than a slow machine adds to one request.
        assert!(
            took >= Duration::from_millis(4_800) && took < Duration::from_secs(15),
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn no_request_makes_it_longer_than_15_seconds() {
        let stalling = news(
            Faults {
                stall_greeting: true,
                ..Faults::default()
            },
            false,
        )
        .await;
        let serve = start(&[("stalling", &stalling)], 0).await;
        let started = Instant::now();
        let answer = test(
            &serve,
            &format!("{}&timeout=3600", at(&stalling, &good_login())),
        )
        .await;
        let took = started.elapsed();
        assert_eq!(answer, (false, TIMED_OUT_TIP.to_owned()));
        // timing: the floor is the cap's own 15 s; an hour asked for and taken would run past
        // PATIENCE, which a slow machine does not.
        assert!(
            took >= Duration::from_millis(14_500) && took < support::PATIENCE,
            "{took:?}"
        );
    }
}

mod two_at_once {
    use super::*;

    #[tokio::test]
    async fn a_third_is_told_to_wait_at_once_and_a_test_after_them_runs() {
        let stalling = news(
            Faults {
                stall_greeting: true,
                ..Faults::default()
            },
            false,
        )
        .await;
        let serve = start(&[("stalling", &stalling)], 0).await;
        let query = format!("{}&timeout=3", at(&stalling, &good_login()));
        // The third is sent once the first two hold both places and wait for a greeting.
        let third = async {
            support::eventually("the first two to connect", || {
                stalling.stats().connections_opened == 2
            })
            .await;
            test(&serve, &query).await
        };
        let (first, second, third) =
            tokio::join!(test(&serve, &query), test(&serve, &query), third);
        assert_eq!(first, (false, TIMED_OUT_TIP.to_owned()));
        assert_eq!(second, (false, TIMED_OUT_TIP.to_owned()));
        assert_eq!(third, (false, BUSY.to_owned()));
        // A third that waited for a place would have connected once one was free.
        assert_eq!(
            stalling.stats().connections_opened,
            2,
            "only two ever connected: the third did not wait"
        );

        stalling.set_faults(Faults::default());
        assert_eq!(
            test(&serve, &at(&stalling, &good_login())).await,
            (true, SUCCESS.to_owned()),
            "the places are free again"
        );
    }
}

mod a_target_that_is_not_the_operators {
    use super::*;

    /// Hosts that are loopback, private or never reachable, written as a person or an attacker
    /// might write them. None of them is a configured server.
    const REFUSED: &[&str] = &[
        "127.0.0.1",
        "localhost",
        "LOCALHOST",
        "127.0.0.2",
        "[::1]",
        "::1",
        "[::ffff:127.0.0.1]",
        "[::ffff:7f00:1]",
        "0.0.0.0",
        "[::]",
        "10.0.0.1",
        "10.255.255.254",
        "172.16.0.1",
        "172.31.255.1",
        "192.168.1.1",
        "100.64.0.1",
        "169.254.169.254",
        "[fe80::1]",
        "[fc00::1]",
        "[fd12:3456::1]",
        "224.0.0.1",
        "255.255.255.255",
        "240.0.0.1",
        "192.0.2.1",
        "198.51.100.7",
        "203.0.113.9",
        "198.18.0.1",
        "[2001:db8::1]",
        "[64:ff9b::7f00:1]",
        "[2002:7f00:1::]",
    ];

    /// The same loopback address as a number, which `getaddrinfo` reads as an address and a URL
    /// parser would too. Whether this machine's resolver does is its own matter: either way the
    /// answer says it was not tested and nothing connects.
    const NUMBERS: &[&str] = &[
        "2130706433",
        "0x7f000001",
        "0x7f.0.0.1",
        "0177.0.0.1",
        "127.1",
        "127.0.1",
    ];

    fn not_tested(message: &str) -> bool {
        message.ends_with("so it was not tested.") || message.ends_with("is not valid.")
    }

    #[tokio::test]
    async fn is_refused_before_anything_connects() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let (port, seen) = watched("127.0.0.1:0").await.unwrap();
        let v6 = watched("[::1]:0").await;
        for host in REFUSED {
            for (login, tls) in [("", false), ("&ssl=1", true)] {
                let started = Instant::now();
                let (result, message) = test(
                    &serve,
                    &format!(
                        "host={}&port={port}&connections=2&timeout=10{login}",
                        encode(host)
                    ),
                )
                .await;
                assert!(!result, "{host}");
                assert_eq!(message, not_public(host, port), "{host} (tls: {tls})");
                // timing: a host that was tried could hold the test for the 10 s asked for; a
                // refusal takes milliseconds, which a slow machine does not stretch to ten seconds.
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "{host}: it was not even tried, so it did not wait"
                );
                assert!(
                    !message.contains("127.0.0.1") || host.contains("127.0.0.1"),
                    "{host}: no address of its own in the answer: {message}"
                );
            }
        }
        for host in NUMBERS {
            let (result, message) = test(
                &serve,
                &format!("host={host}&port={port}&connections=2&timeout=10"),
            )
            .await;
            assert!(!result && not_tested(&message), "{host}: {message}");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            seen.load(Ordering::SeqCst),
            0,
            "nothing reached the listener"
        );
        if let Some((_, seen)) = v6 {
            assert_eq!(seen.load(Ordering::SeqCst), 0, "nor the IPv6 one");
        }
        assert_eq!(server.stats().connections_opened, 0);
    }

    #[tokio::test]
    async fn a_configured_host_on_another_port_is_not_the_configured_server() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let (other, seen) = watched("127.0.0.1:0").await.unwrap();
        assert_ne!(other, server.addr().port());
        let (result, message) = test(
            &serve,
            &format!("host=127.0.0.1&port={other}&connections=1"),
        )
        .await;
        assert!(!result);
        assert_eq!(message, not_public("127.0.0.1", other));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn with_a_default_port_it_is_the_default_port_that_is_judged() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        assert_eq!(
            test(&serve, "host=10.1.2.3&connections=1").await,
            (false, not_public("10.1.2.3", 119))
        );
        assert_eq!(
            test(&serve, "host=10.1.2.3&connections=1&ssl=1").await,
            (false, not_public("10.1.2.3", 563))
        );
    }

    #[tokio::test]
    async fn a_login_does_not_buy_a_connection() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let (port, _) = watched("127.0.0.1:0").await.unwrap();
        let bare = test(&serve, &format!("host=127.0.0.1&port={port}&connections=1")).await;
        let with = test(
            &serve,
            &format!("host=127.0.0.1&port={port}&connections=1&{}", good_login()),
        )
        .await;
        assert_eq!(bare, with);
    }

    fn encode(host: &str) -> String {
        support::sab::urlencode(host)
    }
}

mod who_may_ask {
    use super::*;

    #[tokio::test]
    async fn only_the_full_key_and_no_connection_is_made_for_anyone_else() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let query = format!(
            "mode=config&name=test_server&{}",
            at(&server, &good_login())
        );
        for key in [
            serve.key("nzb_key"),
            serve.key("feed_key"),
            "wrong".to_owned(),
        ] {
            let response = call_with(&serve, &query, &key).await;
            assert_eq!(
                (response.status, response.text().as_str()),
                (403, "API Key Incorrect")
            );
        }
        let none = serve.get(&format!("/api?{query}&output=json")).await;
        assert_eq!(
            (none.status, none.text().as_str()),
            (403, "API Key Required")
        );
        assert_eq!(server.stats().connections_opened, 0);
    }
}

mod what_never_reaches_an_answer_or_a_log {
    use super::*;

    #[tokio::test]
    async fn a_password_given_or_stored_and_an_address_found_are_nowhere() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 2).await;
        let given = "a-password-the-request-gave-7741";
        let mut answers = Vec::new();
        for query in [
            at(&server, &format!("username={USER}&password={given}")),
            at(&server, &good_login()),
            at(&server, &format!("username={USER}&password=****&server=news")),
            "host=localhost&port=119&connections=1&username=me&password=a-password-the-request-gave-7741".to_owned(),
            "host=a%00b&connections=1&username=me&password=a-password-the-request-gave-7741".to_owned(),
        ] {
            let response = call(&serve, &format!("mode=config&name=test_server&{query}")).await;
            answers.push(response.text());
        }
        let posted = serve
            .send(&Req::post("/api").form(&[
                ("mode", "config"),
                ("name", "test_server"),
                ("host", "127.0.0.1"),
                ("port", &server.addr().port().to_string()),
                ("connections", "2"),
                ("username", USER),
                ("password", given),
                ("apikey", &serve.key("api_key")),
                ("output", "json"),
            ]))
            .await;
        answers.push(posted.text());
        assert_eq!(
            posted.json().get("value").get("message").str(),
            AUTH_FAILED,
            "a form body is read like a query"
        );

        tokio::time::sleep(Duration::from_millis(300)).await;
        let everything = format!(
            "{}\n{}\n{}\n{}",
            answers.join("\n"),
            serve.log(),
            serve.stdout_text(),
            serve.stderr_text()
        );
        for secret in [given, PASSWORD, &support::sab::urlencode(PASSWORD)] {
            assert!(
                !everything.contains(secret),
                "{secret} is in an answer or the log"
            );
        }
        let localhost = &answers[3];
        assert!(
            !localhost.contains("::1") && !localhost.contains("127.0.0.1"),
            "no address the name resolved to: {localhost}"
        );
        assert!(
            everything.contains("mode=config&name=test_server"),
            "the requests were logged"
        );
    }

    #[tokio::test]
    async fn in_xml_the_answer_is_a_value_with_a_result_and_a_message() {
        let server = news(Faults::default(), false).await;
        let serve = start(&[("news", &server)], 0).await;
        let key = serve.key("api_key");
        let response = serve
            .get(&format!(
                "/api?mode=config&name=test_server&{}&apikey={key}&output=xml",
                at(&server, &good_login())
            ))
            .await;
        assert_eq!(
            response.text(),
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<value><result>True</result>\n<message>Connection Successful!</message>\n</value>\n\n"
        );
    }
}

#[tokio::test]
async fn a_test_changes_no_setting() {
    let server = news(Faults::default(), false).await;
    let serve = start(&[("news", &server)], 0).await;
    let before = std::fs::read_to_string(&serve.config).unwrap();
    let _ = test(&serve, &at(&server, "username=x&password=y")).await;
    let _ = test(&serve, &at(&server, &good_login())).await;
    let _ = test(&serve, "host=10.0.0.1&connections=1").await;
    assert_eq!(std::fs::read_to_string(&serve.config).unwrap(), before);
}

mod the_start_probe {
    use super::*;

    #[tokio::test]
    async fn connects_once_to_each_server_even_when_the_settings_change_while_it_waits() {
        let stalling = news(
            Faults {
                stall_greeting: true,
                ..Faults::default()
            },
            false,
        )
        .await;
        let serve = Serve::start(
            "test-server-probe-once",
            Opts {
                config: Some(config_text(&format!(
                    "\n[[server]]\nname = \"stalling\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n",
                    stalling.addr().port()
                ))),
                ..Opts::default()
            },
        )
        .await;
        support::eventually("the probe at start", || {
            stalling.stats().connections_opened >= 1
        })
        .await;
        // A change of the settings while the probe waits for the greeting asks for the servers
        // that were not probed as they are: this one is being probed already.
        let response = call(&serve, "mode=config&name=speedlimit&value=2M").await;
        assert_eq!(response.status, 200, "{}", response.text());
        let started = Instant::now();
        loop {
            let status = call(&serve, "mode=fullstatus&skip_dashboard=1")
                .await
                .json();
            if !status.get("status").get("servers").arr()[0]
                .get("servererror")
                .str()
                .is_empty()
            {
                break;
            }
            assert!(
                started.elapsed() < support::PATIENCE,
                "the probe never ended"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(
            stalling.stats().connections_opened,
            1,
            "one probe, though the settings changed twice while it waited (at start and here)"
        );
    }
}
