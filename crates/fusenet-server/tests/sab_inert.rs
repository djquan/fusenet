//! The modes of SABnzbd 4.5.4 that fusenet has no feature behind: the RSS, quota, sorting and
//! notification modes, and `config&name=regenerate_certs`. Each answers what 4.5.4 answers with the
//! feature empty or absent (plan, "SABnzbd API tiers", Tier 3), from one table that the mapping
//! reads, so these tests hold every row and what is around the table: who may ask, how a mode is
//! matched, and that nothing a request carries changes an answer.
//!
//! The texts are read from the installed 4.5.4 (`api.py`, `notifier.py`, `emailer.py`) and, for the
//! notifiers, run on a Linux host with no desktop session: `test_windows` and `test_notif` fail
//! there because the Windows toaster and the macOS tray do not exist.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use axum::http::StatusCode;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Plan, SabAnswer, SabParams, plan};
use sab_support::{Keys, World};
use support::xml::PROLOG;

const JSON: &str = "application/json;charset=UTF-8";
const XML: &str = "text/xml;charset=utf-8";

const DONE: &str = r#"{"status":true}"#;
const NOT_IMPLEMENTED: &str = r#"{"status":false,"error":"not implemented"}"#;
const MISSING: &str = r#"{"status":false,"error":"Cannot send, missing required data"}"#;

/// Each inert request, the JSON 4.5.4 answers it, and the root element of that answer in XML (the
/// document is the prolog, the root and one more line feed).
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
        "mode=eval_sort",
        NOT_IMPLEMENTED,
        "<result><status>False</status>\n<error>not implemented</error>\n</result>\n",
    ),
    (
        "mode=config&name=regenerate_certs",
        r#"{"value":false}"#,
        "<value>False</value>\n",
    ),
    (
        "mode=test_email",
        MISSING,
        "<result><status>False</status>\n<error>Cannot send, missing required data</error>\n</result>\n",
    ),
    (
        "mode=test_prowl",
        MISSING,
        "<result><status>False</status>\n<error>Cannot send, missing required data</error>\n</result>\n",
    ),
    (
        "mode=test_pushover",
        MISSING,
        "<result><status>False</status>\n<error>Cannot send, missing required data</error>\n</result>\n",
    ),
    (
        "mode=test_pushbullet",
        MISSING,
        "<result><status>False</status>\n<error>Cannot send, missing required data</error>\n</result>\n",
    ),
    (
        "mode=test_nscript",
        MISSING,
        "<result><status>False</status>\n<error>Cannot send, missing required data</error>\n</result>\n",
    ),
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

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

/// What the mapping answers to `query` asked with the full key: the answer written in the output
/// the request asked for, as the handler writes it.
fn answered(query: &str) -> SabAnswer {
    let params = Params::from_query(Some(query));
    match planned(query, Presented::Key(KeyLevel::Full)) {
        Plan::Answer(answer) => answer.formatted(&SabParams::new(&params)),
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
    }
}

fn text(answer: &SabAnswer) -> &str {
    std::str::from_utf8(answer.body()).unwrap()
}

#[test]
fn each_mode_answers_what_4_5_4_answers_with_the_feature_empty() {
    for (query, json, _) in ROWS {
        let answer = answered(query);
        assert_eq!(answer.status(), StatusCode::OK, "{query}");
        assert_eq!(answer.content_type(), JSON, "{query}");
        assert_eq!(text(&answer), *json, "{query}");
    }
}

#[test]
fn in_xml_each_is_the_document_4_5_4_writes() {
    for (query, _, root) in ROWS {
        let answer = answered(&format!("{query}&output=xml"));
        assert_eq!(answer.status(), StatusCode::OK, "{query}");
        assert_eq!(answer.content_type(), XML, "{query}");
        assert_eq!(text(&answer), format!("{PROLOG}{root}\n"), "{query}");
    }
}

#[test]
fn a_request_that_carries_data_gets_the_answer_of_one_that_does_not() {
    let carried = [
        (
            "mode=test_email",
            "email_server=smtp.example.com:587&email_to=me%40example.com&email_from=fusenet%40example.com&email_account=me&email_pwd=hunter22",
        ),
        (
            "mode=test_prowl",
            "prowl_apikey=0123456789abcdef0123456789abcdef",
        ),
        (
            "mode=test_pushover",
            "pushover_token=azGDORePK8gMaC0QOYAMyEEuzJnyUi&pushover_userkey=uQiRzpo4DXghDmr9QzzfQu27cmVRsG&pushover_device=phone",
        ),
        (
            "mode=test_pushbullet",
            "pushbullet_apikey=o.abcdefghijklmnop&pushbullet_device=phone",
        ),
        (
            "mode=test_nscript",
            "nscript_script=notify.sh&nscript_parameters=--verbose%20--token%3Dsecret",
        ),
        (
            "mode=test_apprise",
            "apprise_urls=pover%3A%2F%2Fuser%40token%2Cdiscord%3A%2F%2Fid%2Ftoken",
        ),
        ("mode=test_osd", "extra=1"),
        ("mode=test_windows", "extra=1"),
        ("mode=test_notif", "extra=1"),
        ("mode=rss_now", "feed=all&force=1"),
        ("mode=reset_quota", "force=1"),
        ("mode=gc_stats", "name=x&value=1"),
        (
            "mode=config&name=regenerate_certs",
            "https_cert=/etc/ssl/a.pem&https_key=/etc/ssl/a.key",
        ),
    ];
    for (query, extra) in carried {
        let bare = answered(query);
        let with = answered(&format!("{query}&{extra}"));
        assert_eq!(text(&with), text(&bare), "{query}&{extra}");
    }
    for query in [
        "mode=eval_sort",
        "mode=eval_sort&sort_string=%25sn%2F%25fn",
        "mode=eval_sort&job_name=Show.S01E01.720p",
        "mode=eval_sort&sort_string=%25sn%2F%25fn&job_name=Show.S01E01.720p",
        "mode=eval_sort&sort_string=%25sn%2F%25fn&job_name=Show.S01E01.720p&multipart_label=CD%251",
        "mode=eval_sort&sort_string=&job_name=",
        "mode=eval_sort&sort_string=%25sn&job_name=%2E%2E%2F%2E%2E%2Fetc%2Fpasswd",
    ] {
        assert_eq!(text(&answered(query)), NOT_IMPLEMENTED, "{query}");
    }
}

#[test]
fn eval_sort_says_not_implemented_for_a_long_sort_string_and_a_name_that_is_not_text() {
    let long = "x".repeat(4000);
    assert_eq!(
        text(&answered(&format!(
            "mode=eval_sort&sort_string={long}&job_name={long}"
        ))),
        NOT_IMPLEMENTED
    );
    assert_eq!(
        text(&answered("mode=eval_sort&sort_string=%FF%FE&job_name=%80")),
        NOT_IMPLEMENTED
    );
}

#[test]
fn only_the_full_key_may_ask() {
    for (query, json, _) in ROWS {
        for (presented, body) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            let Plan::Answer(answer) = planned(query, presented) else {
                panic!("{query}: needs something for {body}");
            };
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{query}");
            assert_eq!(answer.body(), body.as_bytes(), "{query}");
        }
        let Plan::Answer(answer) = planned(query, Presented::Key(KeyLevel::Full)) else {
            panic!("{query}: the full key is told at once");
        };
        assert_eq!(answer.body(), json.as_bytes(), "{query}");
    }
}

#[test]
fn a_mode_is_matched_exactly_and_a_name_belongs_to_the_mode_it_was_given_under() {
    for query in [
        "mode=RSS_NOW",
        "mode=Rss_Now",
        "mode=rss_now%20",
        "mode=%20rss_now",
        "mode=gc_stat",
        "mode=test_",
        "mode=test_server",
        "mode=test_pushover2",
        "mode=regenerate_certs",
        "mode=config&name=rss_now",
        "mode=config&name=gc_stats",
        "mode=config&name=test_email",
        "mode=config&name=Regenerate_Certs",
        "mode=config&name=regenerate_certs%20",
        "mode=config&name=regenerate",
        "mode=config&name=",
        "mode=config",
        "mode=rss_now_all",
    ] {
        let answer = answered(query);
        assert_eq!(text(&answer), NOT_IMPLEMENTED, "{query}");
    }
}

#[test]
fn qstatus_is_a_mode_4_5_4_does_not_have() {
    assert_eq!(text(&answered("mode=qstatus")), NOT_IMPLEMENTED);
    assert_eq!(text(&answered("mode=qstatus&output=json")), NOT_IMPLEMENTED);
    let in_xml = answered("mode=qstatus&output=xml");
    assert_eq!(
        text(&in_xml),
        format!(
            "{PROLOG}<result><status>False</status>\n<error>not implemented</error>\n</result>\n\n"
        )
    );
}

#[test]
fn the_first_value_of_a_repeated_mode_is_the_mode() {
    assert_eq!(text(&answered("mode=rss_now&mode=nothing")), DONE);
    assert_eq!(
        text(&answered("mode=nothing&mode=rss_now")),
        NOT_IMPLEMENTED
    );
}
