//! The modes that answer what SABnzbd 4.5.4 answers with the feature absent (`rss_now`,
//! `reset_quota`, `gc_stats`, `eval_sort`, `test_*`, `config&name=regenerate_certs`) and `qstatus`,
//! which 4.5.4 does not have, against the running binary: the bytes and headers on the wire, in
//! JSON and in XML, who may ask, that nothing a request carries makes the server send, run or
//! connect to anything, and that no token or URL a `test_*` request carries reaches the log.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use support::config_edit::{call, call_with};
use support::serve::{Opts, Req, Serve, config_text};
use tokio::net::TcpListener;

const DONE: &str = r#"{"status":true}"#;
const NOT_IMPLEMENTED: &str = r#"{"status":false,"error":"not implemented"}"#;
const MISSING: &str = r#"{"status":false,"error":"Cannot send, missing required data"}"#;

/// Each request and what 4.5.4 answers it, with the XML root.
const ROWS: &[(&str, &str, &str)] = &[
    (
        "mode=rss_now",
        DONE,
        "<result><status>True</status>\n</result>\n",
    ),
    (
        "mode=reset_quota",
        DONE,
        "<result><status>True</status>\n</result>\n",
    ),
    ("mode=gc_stats", r#"{"value":[]}"#, "<value></value>\n"),
    (
        "mode=eval_sort&sort_string=%25sn%2F%25fn",
        NOT_IMPLEMENTED,
        "<result><status>False</status>\n<error>not implemented</error>\n</result>\n",
    ),
    (
        "mode=config&name=regenerate_certs",
        r#"{"value":false}"#,
        "<value>False</value>\n",
    ),
    (
        "mode=qstatus",
        NOT_IMPLEMENTED,
        "<result><status>False</status>\n<error>not implemented</error>\n</result>\n",
    ),
    ("mode=test_email", MISSING, ERROR_MISSING),
    ("mode=test_prowl", MISSING, ERROR_MISSING),
    ("mode=test_pushover", MISSING, ERROR_MISSING),
    ("mode=test_pushbullet", MISSING, ERROR_MISSING),
    ("mode=test_nscript", MISSING, ERROR_MISSING),
    (
        "mode=test_windows",
        r#"{"status":false,"error":"Failed to send Windows notification"}"#,
        "<result><status>False</status>\n<error>Failed to send Windows notification</error>\n</result>\n",
    ),
    (
        "mode=test_notif",
        r#"{"status":false,"error":"Failed to send macOS notification"}"#,
        "<result><status>False</status>\n<error>Failed to send macOS notification</error>\n</result>\n",
    ),
    (
        "mode=test_osd",
        r#"{"status":false,"error":"Not available"}"#,
        "<result><status>False</status>\n<error>Not available</error>\n</result>\n",
    ),
    (
        "mode=test_apprise",
        r#"{"status":false,"error":"Failed to send one or more Apprise Notifications"}"#,
        "<result><status>False</status>\n<error>Failed to send one or more Apprise Notifications</error>\n</result>\n",
    ),
];

const ERROR_MISSING: &str = "<result><status>False</status>\n<error>Cannot send, missing required data</error>\n</result>\n";

#[tokio::test]
async fn each_answers_the_bytes_and_the_headers_4_5_4_gives_in_json_and_in_xml() {
    let serve = Serve::start(
        "inert-bytes",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    for (query, json, root) in ROWS {
        let response = call_with(&serve, query, &key).await;
        assert_eq!(response.status, 200, "{query}");
        assert_eq!(response.text(), *json, "{query}");
        assert_eq!(
            response.header("content-type"),
            Some("application/json;charset=UTF-8"),
            "{query}"
        );
        assert_eq!(response.header("pragma"), Some("no-cache"), "{query}");
        assert_eq!(response.header("access-control-allow-origin"), Some("*"));

        let xml = serve
            .get(&format!("/api?{query}&apikey={key}&output=xml"))
            .await;
        assert_eq!(xml.status, 200, "{query}");
        assert_eq!(
            xml.text(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n{root}\n"),
            "{query}"
        );
        assert_eq!(
            xml.header("content-type"),
            Some("text/xml;charset=utf-8"),
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_form_body_and_the_other_paths_are_answered_the_same() {
    let serve = Serve::start(
        "inert-forms",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let posted = serve
        .send(&Req::post("/api").form(&[("mode", "rss_now"), ("apikey", &key), ("output", "json")]))
        .await;
    assert_eq!((posted.status, posted.text().as_str()), (200, DONE));
    let under = serve
        .get(&format!(
            "/sabnzbd/api?mode=gc_stats&apikey={key}&output=json"
        ))
        .await;
    assert_eq!(
        (under.status, under.text().as_str()),
        (200, r#"{"value":[]}"#)
    );
    let header = serve
        .send(&Req::get("/api?mode=reset_quota").header("X-Api-Key", &key))
        .await;
    assert_eq!((header.status, header.text().as_str()), (200, DONE));
}

#[tokio::test]
async fn only_the_full_key_may_ask_and_the_refusal_is_the_403_of_every_other_mode() {
    let serve = Serve::start(
        "inert-keys",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let (nzb, feed) = (serve.key("nzb_key"), serve.key("feed_key"));
    for (query, _, _) in ROWS {
        for (key, body) in [(&nzb, "API Key Incorrect"), (&feed, "API Key Incorrect")] {
            let response = call_with(&serve, query, key).await;
            assert_eq!(
                (response.status, response.text().as_str()),
                (403, body),
                "{query}"
            );
        }
        let wrong = call_with(&serve, query, "wrong").await;
        assert_eq!(
            (wrong.status, wrong.text().as_str()),
            (403, "API Key Incorrect")
        );
        let none = serve.get(&format!("/api?{query}&output=json")).await;
        assert_eq!(
            (none.status, none.text().as_str()),
            (403, "API Key Required")
        );
    }
}

/// A listener that counts the connections made to it.
async fn watched() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });
    (port, seen)
}

#[tokio::test]
async fn a_request_that_carries_a_server_a_url_or_a_script_makes_the_server_do_nothing_of_it() {
    let serve = Serve::start(
        "inert-nothing",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let (port, connections) = watched().await;
    let marker = serve.scratch.root.join("marker");
    let script = serve.scratch.root.join("notify.sh");
    std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let email = format!(
        "mode=test_email&email_server=127.0.0.1:{port}&email_to=a%40b.example&email_from=f%40b.example&email_account=me&email_pwd=hunter22"
    );
    let apprise = format!("mode=test_apprise&apprise_urls=json%3A%2F%2F127.0.0.1%3A{port}");
    let nscript = format!(
        "mode=test_nscript&nscript_script={}&nscript_parameters=x",
        script.display()
    );
    for (query, answer) in [
        (email.as_str(), MISSING),
        (
            apprise.as_str(),
            r#"{"status":false,"error":"Failed to send one or more Apprise Notifications"}"#,
        ),
        (nscript.as_str(), MISSING),
    ] {
        assert_eq!(
            support::config_edit::answer(&serve, query).await,
            answer,
            "{query}"
        );
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        connections.load(Ordering::SeqCst),
        0,
        "nothing was connected to"
    );
    assert!(!marker.exists(), "no script ran");
}

#[tokio::test]
async fn the_settings_file_is_what_it_was_after_every_mode_has_been_asked() {
    let serve = Serve::start(
        "inert-state",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let before = std::fs::read_to_string(&serve.config).unwrap();
    for (query, _, _) in ROWS {
        call(&serve, query).await;
    }
    assert_eq!(std::fs::read_to_string(&serve.config).unwrap(), before);
}

#[tokio::test]
async fn what_a_test_request_carries_is_blanked_in_the_log_and_the_mode_is_not() {
    let serve = Serve::start(
        "inert-log",
        Opts {
            config: Some(config_text("")),
            verbose: 2,
            ..Opts::default()
        },
    )
    .await;
    let secrets = [
        ("pushover_token", "PT-token-4f81c2"),
        ("pushover_userkey", "PU-userkey-9a77d1"),
        ("pushover_device", "PD-phone-3b20e8"),
        ("prowl_apikey", "PA-prowlkey-61c0aa"),
        ("pushbullet_apikey", "BA-bulletkey-52d9f3"),
        ("pushbullet_device", "BD-device-77e1b4"),
        ("apprise_urls", "apprise://AU-url-token-0c3e7a"),
        ("email_pwd", "EP-mailpass-8d12f0"),
        ("email_account", "EA-account-14b6c9"),
        ("email_to", "ET-to-95a1d2@example.com"),
        ("email_server", "ES-smtp-6e3f48.example.com:587"),
        ("nscript_parameters", "NP-params-a0b1c2"),
        ("nscript_script", "NS-script-d3e4f5"),
        ("password", "PW-password-f6a7b8"),
    ];
    let query: String = secrets
        .iter()
        .map(|(name, value)| format!("&{name}={}", support::sab::urlencode(value)))
        .collect();
    for mode in [
        "test_email",
        "test_prowl",
        "test_pushover",
        "test_pushbullet",
        "test_apprise",
        "test_nscript",
        "test_osd",
        "test_notif",
        "test_windows",
    ] {
        let response = call(&serve, &format!("mode={mode}{query}")).await;
        assert_eq!(response.status, 200, "{mode}");
    }
    let key = serve.key("api_key");
    let mut fields = vec![("mode", "test_pushover"), ("apikey", key.as_str())];
    fields.extend(secrets.iter().copied());
    let posted = serve.send(&Req::post("/api").form(&fields)).await;
    assert_eq!(posted.status, 200);

    tokio::time::sleep(Duration::from_millis(300)).await;
    let everything = format!(
        "{}\n{}\n{}",
        serve.log(),
        serve.stdout_text(),
        serve.stderr_text()
    );
    assert!(
        everything.contains("mode=test_pushover&pushover_token=***&pushover_userkey=***"),
        "the request was logged with its tokens blanked:\n{everything}"
    );
    for (name, value) in secrets {
        assert!(!everything.contains(value), "{name} is in the log");
        assert!(
            !everything.contains(&support::sab::urlencode(value)),
            "{name} is in the log, encoded"
        );
    }
}
