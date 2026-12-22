//! `config&name=test_server` as the mapping sees it: what it reads of a request the way
//! `test_nntp_server_dict` of SABnzbd 4.5.4 reads it, which texts it answers before any network is
//! touched, what the request comes to, how long a test may take, and the words of every outcome. The
//! test itself (the address check, the login, the limit of two at once) is `serve_test_server.rs`
//! of `fusenet-cli`, against real listeners and a real NNTP server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use std::time::Duration;

use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::server_test::{Outcome, Password, ServerTest};
use fusenet_server::http::sab::{Need, Plan, SabParams, plan};
use sab_support::{Keys, World};
use support::xml::PROLOG;

fn planned(query: &str) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        Presented::Key(KeyLevel::Full),
        &Keys,
        &World::default().facts(),
    )
}

/// The text a request is answered with at once, when it is not tested at all.
fn refused(query: &str) -> String {
    match planned(query) {
        Plan::Answer(answer) => String::from_utf8(answer.body().to_vec()).unwrap(),
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
    }
}

fn message(text: &str) -> String {
    format!(r#"{{"value":{{"result":false,"message":{}}}}}"#, json(text))
}

fn json(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

/// What a request to test comes to.
fn tested(query: &str) -> ServerTest {
    match planned(query) {
        Plan::Needs {
            need: Need::TestServer(test),
            level,
        } => {
            assert_eq!(level, Some(KeyLevel::Full), "{query}");
            test
        }
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
        Plan::Answer(answer) => panic!(
            "{query}: answered {}",
            String::from_utf8_lossy(answer.body())
        ),
    }
}

const BASE: &str = "mode=config&name=test_server";

mod what_is_asked_before_the_network_is_touched {
    use super::*;

    #[test]
    fn no_host_is_the_first_thing_4_5_4_says() {
        for query in [
            BASE.to_owned(),
            format!("{BASE}&connections=2"),
            format!("{BASE}&host="),
            format!("{BASE}&host=%20%09%20&connections=2"),
        ] {
            assert_eq!(
                refused(&query),
                message("The hostname is not set."),
                "{query}"
            );
        }
    }

    #[test]
    fn no_connections_is_the_second_whatever_else_is_wrong() {
        for query in [
            format!("{BASE}&host=news.example.com"),
            format!("{BASE}&host=news.example.com&connections=0"),
            format!("{BASE}&host=news.example.com&connections="),
            format!("{BASE}&host=news.example.com&connections=abc"),
            format!("{BASE}&host=news.example.com&connections=2.5"),
            format!("{BASE}&host=news.example.com&connections=0&port=99999&password=****"),
        ] {
            assert_eq!(
                refused(&query),
                message("There are no connections set. Please set at least one connection."),
                "{query}"
            );
        }
        for connections in ["1", "20", "-1", "+3", "%203%20"] {
            tested(&format!("{BASE}&host=h&connections={connections}"));
        }
    }

    #[test]
    fn a_port_that_is_not_one_is_an_address_that_is_not_valid() {
        for port in ["70000", "65536", "-1", "-119"] {
            assert_eq!(
                refused(&format!(
                    "{BASE}&host=news.example.com&connections=1&port={port}"
                )),
                message(&format!(
                    r#"Server address "news.example.com:{port}" is not valid."#
                )),
                "{port}"
            );
        }
        for port in ["1", "119", "563", "65535"] {
            assert_eq!(
                tested(&format!("{BASE}&host=h&connections=1&port={port}")).port,
                port.parse::<u16>().unwrap()
            );
        }
    }

    #[test]
    fn a_password_of_stars_names_a_server_that_has_one_or_is_refused() {
        let masked = message("Password masked in ******, please re-enter");
        for query in [
            format!("{BASE}&host=h&connections=1&password=****"),
            format!("{BASE}&host=h&connections=1&password=****&server=nothing"),
            format!("{BASE}&host=h&connections=1&password=*&server="),
            format!("{BASE}&host=h&connections=1&password=%20**%20&server=News"),
            format!("{BASE}&host=h&connections=1&password=**********&server=new"),
        ] {
            assert_eq!(refused(&query), masked, "{query}");
        }
        for (query, server) in [
            ("&password=****&server=news", "news"),
            ("&password=*&server=news", "news"),
            ("&password=%20****%20&server=%20news%20", "news"),
            ("&password=****&server=backup", "backup"),
            ("&password=**********&server=news%20", "news"),
        ] {
            let test = tested(&format!("{BASE}&host=h&connections=1{query}"));
            assert_eq!(
                test.password,
                Password::Masked {
                    server: server.to_owned()
                },
                "{query}"
            );
        }
    }

    #[test]
    fn a_password_that_has_a_star_and_more_is_a_password() {
        for password in ["a*b", "*a", "a*", "****x", "pass%2Aword"] {
            let test = tested(&format!(
                "{BASE}&host=h&connections=1&password={password}&server=news"
            ));
            assert_eq!(
                test.password,
                Password::Given(password.replace("%2A", "*")),
                "{password}"
            );
        }
        let none = tested(&format!("{BASE}&host=h&connections=1"));
        assert_eq!(none.password, Password::Given(String::new()));
        assert_eq!(none.username, "");
    }
}

mod what_a_request_comes_to {
    use super::*;

    #[test]
    fn the_default_port_is_119_and_with_ssl_563() {
        let plain = tested(&format!("{BASE}&host=news.example.com&connections=2"));
        assert_eq!((plain.port, plain.ssl), (119, false));
        for (ssl, want) in [
            ("0", false),
            ("1", true),
            ("2", true),
            ("abc", false),
            ("", false),
        ] {
            let test = tested(&format!(
                "{BASE}&host=news.example.com&connections=2&ssl={ssl}"
            ));
            assert_eq!(test.ssl, want, "ssl={ssl}");
            assert_eq!(test.port, if want { 563 } else { 119 }, "ssl={ssl}");
        }
        let given = tested(&format!(
            "{BASE}&host=news.example.com&connections=2&ssl=1&port=1563"
        ));
        assert_eq!((given.port, given.ssl), (1563, true));
        let zero = tested(&format!(
            "{BASE}&host=news.example.com&connections=2&ssl=1&port=0"
        ));
        assert_eq!(zero.port, 563, "port 0 is no port");
    }

    #[test]
    fn host_user_and_password_are_stripped_and_kept_as_they_are_otherwise() {
        let test = tested(&format!(
            "{BASE}&host=%20News.Example.com%20&connections=2&username=%20me%20&password=%20p%20w%20"
        ));
        assert_eq!(test.host, "News.Example.com");
        assert_eq!(test.username, "me");
        assert_eq!(test.password, Password::Given("p w".to_owned()));
    }

    #[test]
    fn the_first_value_of_a_repeated_parameter_counts() {
        let test = tested(&format!(
            "{BASE}&host=a.example.com&host=b.example.com&connections=2&connections=0&port=1&port=2"
        ));
        assert_eq!((test.host.as_str(), test.port), ("a.example.com", 1));
    }

    #[test]
    fn what_fusenet_has_no_use_for_is_read_and_left_alone() {
        let plain = tested(&format!("{BASE}&host=h&connections=1"));
        let with = tested(&format!(
            "{BASE}&host=h&connections=1&ssl_verify=0&ssl_ciphers=ALL&value=x&section=servers"
        ));
        assert_eq!(plain, with);
    }

    #[test]
    fn only_the_full_key_may_ask() {
        let query = format!("{BASE}&host=h&connections=1");
        for (presented, body) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            let Plan::Answer(answer) = plan(
                &Params::from_query(Some(&query)),
                presented,
                &Keys,
                &World::default().facts(),
            ) else {
                panic!("needs something for {body}");
            };
            assert_eq!(answer.body(), body.as_bytes());
        }
    }
}

mod how_long_a_test_may_take {
    use super::*;

    fn timeout(value: &str) -> Duration {
        tested(&format!("{BASE}&host=h&connections=1{value}")).timeout
    }

    #[test]
    fn it_is_five_seconds_as_in_4_5_4_unless_the_request_says_otherwise() {
        for value in [
            "",
            "&timeout=",
            "&timeout=0",
            "&timeout=abc",
            "&timeout=1.5",
        ] {
            assert_eq!(timeout(value), Duration::from_secs(5), "{value}");
        }
        for value in ["&timeout=-1", "&timeout=-3600"] {
            assert_eq!(
                timeout(value),
                Duration::from_secs(5),
                "{value}: a negative time is no time"
            );
        }
    }

    #[test]
    fn it_is_what_the_request_says_up_to_fifteen_seconds() {
        for (value, secs) in [
            ("&timeout=1", 1),
            ("&timeout=7", 7),
            ("&timeout=%2015%20", 15),
            ("&timeout=16", 15),
            ("&timeout=60", 15),
            ("&timeout=3600", 15),
            ("&timeout=99999999999", 15),
            ("&timeout=9223372036854775807", 15),
        ] {
            assert_eq!(timeout(value), Duration::from_secs(secs), "{value}");
        }
    }
}

mod the_words_of_every_outcome {
    use super::*;

    fn test(host: &str, port: u16, ssl: bool) -> ServerTest {
        ServerTest {
            host: host.to_owned(),
            port,
            ssl,
            username: "me".to_owned(),
            password: Password::Given("secret-password".to_owned()),
            timeout: Duration::from_secs(5),
        }
    }

    fn says(test: &ServerTest, outcome: Outcome) -> String {
        let answer = test.answer(outcome);
        assert_eq!(answer.status(), axum::http::StatusCode::OK);
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        String::from_utf8(answer.body().to_vec()).unwrap()
    }

    #[test]
    fn a_server_that_let_the_client_in_is_the_one_true_answer() {
        assert_eq!(
            says(&test("news.example.com", 563, true), Outcome::Accepted),
            r#"{"value":{"result":true,"message":"Connection Successful!"}}"#
        );
    }

    #[test]
    fn each_failure_says_what_4_5_4_says_of_it() {
        let news = test("news.example.com", 563, true);
        for (outcome, text) in [
            (
                Outcome::AuthFailed,
                "Authentication failed, check username/password.",
            ),
            (
                Outcome::LoginNeeded,
                "Server requires username and password.",
            ),
            (
                Outcome::TooManyConnections,
                "Too many connections, please pause downloading or try again later",
            ),
            (Outcome::Invalid, "Invalid server details"),
            (
                Outcome::Undetermined,
                "Could not determine connection result.",
            ),
            (
                Outcome::TlsRefused,
                "Unknown SSL protocol: Try disabling SSL or connecting on a different port.",
            ),
            (
                Outcome::Unreachable,
                "Could not connect to news.example.com on port 563.",
            ),
            (
                Outcome::NoAddress,
                r#"Server address "news.example.com:563" is not valid."#,
            ),
        ] {
            assert_eq!(says(&news, outcome), message(text), "{text}");
        }
    }

    #[test]
    fn a_time_out_asks_for_ssl_or_another_port_unless_the_port_is_119_or_ssl_is_on() {
        let tip = message("Timed out: Try enabling SSL or connecting on a different port.");
        let plain = message("Timed out");
        assert_eq!(says(&test("h", 1119, false), Outcome::TimedOut), tip);
        assert_eq!(says(&test("h", 563, false), Outcome::TimedOut), tip);
        assert_eq!(says(&test("h", 119, false), Outcome::TimedOut), plain);
        assert_eq!(says(&test("h", 563, true), Outcome::TimedOut), plain);
        assert_eq!(says(&test("h", 1119, true), Outcome::TimedOut), plain);
    }

    #[test]
    fn what_fusenet_says_of_its_own_names_the_address_it_was_given_and_nothing_it_found() {
        let target = test("10.0.0.5", 119, false);
        assert_eq!(
            says(&target, Outcome::NotPublic),
            message(
                r#"Server address "10.0.0.5:119" is not a public address and not a news server of the settings, so it was not tested."#
            )
        );
        assert_eq!(
            says(&target, Outcome::Busy),
            message("Two server tests are running already, try again in a moment.")
        );
        assert_eq!(
            says(&target, Outcome::CertificateRefused),
            message("The server's certificate could not be verified.")
        );
    }

    #[test]
    fn no_answer_holds_the_password_or_the_login() {
        let target = test("news.example.com", 119, false);
        for outcome in [
            Outcome::Accepted,
            Outcome::AuthFailed,
            Outcome::TooManyConnections,
            Outcome::TimedOut,
            Outcome::TlsRefused,
            Outcome::CertificateRefused,
            Outcome::Unreachable,
            Outcome::NoAddress,
            Outcome::Undetermined,
            Outcome::Invalid,
            Outcome::NotPublic,
            Outcome::Busy,
        ] {
            let body = says(&target, outcome);
            assert!(
                !body.contains("secret-password") && !body.contains("\"me\""),
                "{outcome:?}: {body}"
            );
        }
    }

    #[test]
    fn a_host_with_quotes_and_controls_is_written_as_text() {
        let odd = test("a\"b\\c\nd", 119, false);
        let body = says(&odd, Outcome::NoAddress);
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            value["value"]["message"],
            "Server address \"a\"b\\c\nd:119\" is not valid."
        );
    }

    #[test]
    fn in_xml_the_answer_is_a_value_with_a_result_and_a_message() {
        let target = test("news.example.com", 563, true);
        let params = Params::from_query(Some("mode=config&output=xml"));
        let answer = target
            .answer(Outcome::Accepted)
            .formatted(&SabParams::new(&params));
        assert_eq!(
            std::str::from_utf8(answer.body()).unwrap(),
            format!(
                "{PROLOG}<value><result>True</result>\n<message>Connection Successful!</message>\n</value>\n\n"
            )
        );
    }
}
