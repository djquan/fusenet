//! The SABnzbd conformance replay for M2 through the mapping: every recorded 4.5.4 request whose
//! mode is built here (`version`, `auth`, `get_config`, `get_cats`, `fullstatus`, `status`), and
//! every recorded refusal and error, goes through `sab::answer` and is compared with the
//! recording by status, content type and JSON type tree. The only differences allowed are those
//! of `sab-deviations.toml`, each with its reason. Plan, "SABnzbd fixture replay". The same
//! fixtures go through the running binary in `fusenet-cli/tests/sab_conformance.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::HeaderMap;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::Presented;
use sab_support::{RecordedKeys, World};
use support::curl::{self, CurlRequest};
use support::fixtures;
use support::replay;
use support::shape::Response;

/// What the recording's session had, so that every list that is not empty in a recording is not
/// empty here: one news server, a category besides the default, a name in the host whitelist and
/// warnings.
const SCENARIO: &str = r#"
work_dir = "/tmp/sabrun/dl/incomplete"

[web]
allowed_hosts = ["box1"]

[[server]]
name = "unreachable"
host = "127.0.0.1"
port = 1
tls = false

[downloads]
complete_dir = "/tmp/sabrun/dl/complete"

[[category]]
name = "tv"
dir = "tv"
"#;

fn answer(world: &World, request: &CurlRequest) -> Response {
    assert!(
        request.form.is_empty() && !request.has_data,
        "{request:?} has a body"
    );
    let params = Params::from_query(request.target.split_once('?').map(|(_, query)| query));
    let mut headers = HeaderMap::new();
    for (name, value) in &request.headers {
        if name != "Host" {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
    }
    let presented = Presented::of(&RecordedKeys, params.get("apikey"), &headers);
    let answer = sab_support::answer(&params, presented, &RecordedKeys, &world.facts());
    Response {
        status: answer.status().as_u16(),
        content_type: Some(answer.content_type().to_owned()),
        body: answer.body().to_vec(),
        body_not_recorded: false,
    }
}

#[test]
fn every_m2_fixture_matches_its_recording_or_deviates_on_purpose() {
    let mut world = World::new(SCENARIO);
    // The recording's session had folders in its incomplete folder that no job owned, which
    // `fullstatus` lists: the work directories of the engine that no job has.
    world.status.folders = [
        "3a1c5f0c9d4b7e2a8f6d0b1e4c7a9d2f5b8e1c4a7d0f3b6e9c2a5d8f1b4e7c0a",
        "9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0",
    ]
    .map(str::to_owned)
    .to_vec();
    let answers: BTreeMap<String, Response> = replay::selected()
        .into_iter()
        .map(|(fixture, request)| (fixture.name.clone(), answer(&world, &request)))
        .collect();
    replay::judge(&answers).assert_clean("through the mapping");
}

/// The recordings M11 owns, whichever lane has built them: the plan's Tier 3 row.
const M11: [&str; 12] = [
    "browse",
    "config_set_apikey_refused",
    "config_set_apikey_rotates",
    "eval_sort",
    "gc_stats",
    "old_key_after_rotation",
    "qstatus",
    "rss_now",
    "set_config_default",
    "showlog_head",
    "shutdown",
    "watched_now",
];

#[test]
fn every_recording_is_in_exactly_one_list() {
    let recorded: BTreeSet<String> = fixtures::load_all()
        .unwrap()
        .into_iter()
        .map(|fixture| fixture.name)
        .collect();
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for (list, names) in replay::LISTS {
        for name in names {
            if let Some(first) = seen.insert(name, list) {
                panic!("{name} is in {first} and in {list}");
            }
            assert!(
                recorded.contains(*name),
                "{list} names {name}, which has no recording"
            );
        }
    }
    let unlisted: Vec<&String> = recorded
        .iter()
        .filter(|name| !seen.contains_key(name.as_str()))
        .collect();
    assert!(unlisted.is_empty(), "in no list: {unlisted:?}");
}

#[test]
fn all_twelve_recordings_m11_owns_are_replayed_and_none_waits() {
    assert!(
        replay::NOT_YET.is_empty(),
        "built by no lane: {:?}",
        replay::NOT_YET
    );
    let ours: BTreeSet<&str> = replay::REPLAYED_M11.iter().copied().collect();
    assert_eq!(ours, BTreeSet::from(M11));
    assert_eq!(
        replay::REPLAYED_M11.len(),
        M11.len(),
        "a recording of M11 is listed twice"
    );
}

#[test]
fn a_recorded_refusal_is_a_403_whose_body_is_the_text_clients_match_on() {
    let world = World::new(SCENARIO);
    for name in [
        "err_missing_key_queue",
        "err_wrong_key_queue",
        "err_nzbkey_on_queue",
        "err_wrong_key_xml",
    ] {
        let fixture = fixtures::load_all()
            .unwrap()
            .into_iter()
            .find(|f| f.name == name)
            .unwrap();
        let request = curl::parse(&fixture.request).unwrap();
        let actual = answer(&world, &request);
        assert_eq!(actual.status, 403, "{name}");
        assert_eq!(
            actual.body.trim_ascii(),
            fixture.response.body.trim_ascii(),
            "{name}"
        );
    }
}

mod deviation_file {
    use std::collections::BTreeSet;

    use super::replay::{Deviation, deviations, parse_deviations};

    #[test]
    fn the_file_in_the_repository_reads_and_every_entry_has_a_reason() {
        let all = deviations();
        assert!(!all.is_empty());
        for (name, deviation) in &all {
            assert!(!deviation.reason.trim().is_empty(), "{name}");
        }
    }

    #[test]
    fn a_deviation_without_a_reason_is_refused() {
        for text in [
            "[[deviation]]\nfixture = \"a\"\n",
            "[[deviation]]\nfixture = \"a\"\nreason = \"\"\n",
            "[[deviation]]\nfixture = \"a\"\nreason = \"   \"\n",
            "[[deviation]]\nfixture = \"a\"\nreason = 3\n",
        ] {
            let error = parse_deviations(text).unwrap_err();
            assert!(error.contains("without a reason"), "{text}: {error}");
        }
    }

    #[test]
    fn a_misspelled_key_a_repeat_and_an_unknown_compare_are_refused() {
        for text in [
            "[[deviation]]\nfixture = \"a\"\nreason = \"r\"\nreasn = \"r\"\n",
            "[[deviation]]\nfixture = \"a\"\nreason = \"r\"\n[[deviation]]\nfixture = \"a\"\nreason = \"r\"\n",
            "[[deviation]]\nfixture = \"a\"\nreason = \"r\"\ncompare = \"loose\"\n",
            "[[deviation]]\nreason = \"r\"\n",
            "[deviations]\n",
        ] {
            assert!(parse_deviations(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_good_entry_is_read_whole() {
        let all = parse_deviations(
            "[[deviation]]\nfixture = \"a\"\nreason = \" because \"\ncompare = \"subset\"\nmismatches = [\"$.x: ExtraKey\"]\n",
        )
        .unwrap();
        assert_eq!(
            all["a"],
            Deviation {
                reason: "because".to_owned(),
                subset: true,
                mismatches: BTreeSet::from(["$.x: ExtraKey".to_owned()]),
            }
        );
    }
}
