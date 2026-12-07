//! `shutdown`, `restart` and `restart_repair` through the mapping: who may ask, what each is
//! planned as, and the answer, which is the bare status of `report()` in 4.5.4 (`api.py`,
//! `_api_shutdown`, `_api_restart`, `_api_restart_repair`). Doing the stop is the binary's test
//! (`fusenet-cli`: `serve_process.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use axum::http::StatusCode;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Need, Plan, SabAnswer, SabParams, Stop, plan};
use fusenet_server::stop::Stopped;
use sab_support::{Keys, World};
use support::xml::PROLOG;

const MODES: [(&str, Stop, Stopped); 3] = [
    ("shutdown", Stop::Shutdown, Stopped::Shutdown),
    ("restart", Stop::Restart, Stopped::Restart),
    ("restart_repair", Stop::RestartRepair, Stopped::Restart),
];

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

fn answer_of(plan: Plan, query: &str) -> SabAnswer {
    match plan {
        Plan::Answer(answer) => answer.formatted(&SabParams::new(&Params::from_query(Some(query)))),
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
    }
}

#[test]
fn each_mode_is_a_stop_for_the_full_key_whatever_else_the_request_carries() {
    for (mode, stop, _) in MODES {
        for query in [
            format!("mode={mode}"),
            format!("mode={mode}&output=xml"),
            format!("mode={mode}&name=repair&value=1&output=json"),
        ] {
            match planned(&query, Presented::Key(KeyLevel::Full)) {
                Plan::Needs {
                    need: Need::Stop(planned),
                    level,
                } => {
                    assert_eq!(planned, stop, "{query}");
                    assert_eq!(level, Some(KeyLevel::Full), "{query}");
                }
                other => panic!("{query}: {other:?}"),
            }
        }
    }
}

#[test]
fn a_restart_of_either_kind_ends_the_process_asking_to_be_started_again() {
    for (mode, stop, stopped) in MODES {
        assert_eq!(stop.stopped(), stopped, "{mode}");
    }
    assert_ne!(Stop::Shutdown.stopped(), Stop::Restart.stopped());
    assert_eq!(Stop::Restart.stopped(), Stop::RestartRepair.stopped());
}

#[test]
fn no_credential_but_the_full_key_stops_anything() {
    for (mode, ..) in MODES {
        for (presented, text) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            let query = format!("mode={mode}");
            match planned(&query, presented) {
                Plan::Answer(answer) => {
                    assert_eq!(
                        answer.status(),
                        StatusCode::FORBIDDEN,
                        "{mode} {presented:?}"
                    );
                    assert_eq!(answer.body(), text.as_bytes(), "{mode} {presented:?}");
                }
                other => panic!("{mode} {presented:?} was planned as {other:?}"),
            }
        }
    }
}

#[test]
fn a_mode_is_matched_as_it_is_written_and_nothing_near_it_stops_the_server() {
    for query in [
        "mode=Shutdown",
        "mode=SHUTDOWN",
        "mode=shutdown_now",
        "mode=restart_",
        "mode=restart-repair",
        "mode=restartrepair",
        "mode=reboot",
        "mode=queue&name=shutdown",
        "mode=config&name=restart",
        "mode=status&name=shutdown",
    ] {
        let planned = planned(query, Presented::Key(KeyLevel::Full));
        assert!(
            !matches!(
                planned,
                Plan::Needs {
                    need: Need::Stop(_),
                    ..
                }
            ),
            "{query} was planned as {planned:?}"
        );
    }
    let answer = answer_of(
        planned("mode=Shutdown", Presented::Key(KeyLevel::Full)),
        "mode=Shutdown",
    );
    assert_eq!(
        std::str::from_utf8(answer.body()).unwrap(),
        r#"{"status":false,"error":"not implemented"}"#
    );
}

#[test]
fn every_mode_answers_the_bare_status_in_json_and_the_result_element_in_xml() {
    for (mode, stop, _) in MODES {
        let json = stop.answer();
        assert_eq!(json.status(), StatusCode::OK, "{mode}");
        assert_eq!(
            json.content_type(),
            "application/json;charset=UTF-8",
            "{mode}"
        );
        assert_eq!(
            std::str::from_utf8(json.body()).unwrap(),
            r#"{"status":true}"#,
            "{mode}"
        );

        let params = Params::from_query(Some(&format!("mode={mode}&output=xml")));
        let xml = stop.answer().formatted(&SabParams::new(&params));
        assert_eq!(xml.content_type(), "text/xml;charset=utf-8", "{mode}");
        assert_eq!(
            std::str::from_utf8(xml.body()).unwrap(),
            format!("{PROLOG}<result><status>True</status>\n</result>\n\n"),
            "{mode}: 4.5.4's `report()` with no data"
        );
    }
}
