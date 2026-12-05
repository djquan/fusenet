//! The SABnzbd conformance replay for M2: every recorded 4.5.4 request whose mode is built here
//! (`version`, `auth`, `get_config`, `get_cats`, `fullstatus`, `status`), and every recorded
//! refusal and error, goes through the mapping and is compared with the recording by status,
//! content type and JSON type tree. The only differences allowed are those of
//! `sab-deviations.toml`, each with its reason. Plan, "SABnzbd fixture replay".
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod sab_support;
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use axum::http::HeaderMap;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{Credentials, KeyLevel, KeySource, Presented};
use fusenet_server::http::sab;
use sab_support::World;
use support::curl::{self, CurlRequest};
use support::fixtures::{self, Fixture};
use support::shape::{self, Mismatch, Mode, Response};

/// The keys the recording ran with: the full key, the NZB key, and the full key that
/// `config_set_apikey_rotates` made, which the XML recordings carry.
const FULL: &str = "0123456789abcdef0123456789abcdef";
const ROTATED: &str = "f9eae1f8e65743b9902492e3000457e8";
const NZB: &str = "fedcba9876543210fedcba9876543210";

struct RecordedKeys;

impl Credentials for RecordedKeys {
    fn level(&self, key: &str, source: KeySource) -> Option<KeyLevel> {
        match (key, source) {
            (FULL | ROTATED, _) => Some(KeyLevel::Full),
            (NZB, KeySource::Param) => Some(KeyLevel::Nzb),
            _ => None,
        }
    }
}

/// What the recording's session had, so that every list that is not empty in a recording is not
/// empty here: one news server, a category besides the default, and warnings.
const SCENARIO: &str = r#"
work_dir = "/tmp/sabrun/dl/incomplete"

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

/// Every fixture this suite replays. A new recording of one of these modes, or a renamed one,
/// fails the test until it is listed or given a deviation.
const REPLAYED: &[&str] = &[
    "auth_apikey",
    "auth_bad",
    "auth_nzbkey",
    "err_bad_priority_value",
    "err_hostname_check",
    "err_missing_key_queue",
    "err_no_mode",
    "err_nzbkey_on_queue",
    "err_unknown_mode",
    "err_wrong_key_queue",
    "err_wrong_key_xml",
    "error_xml",
    "fullstatus",
    "fullstatus_skip_dashboard",
    "fullstatus_xml",
    "get_cats",
    "get_cats_xml",
    "get_config",
    "get_config_categories",
    "get_config_full",
    "get_config_misc_apikey",
    "get_config_servers",
    "status_alias",
    "version_json",
    "version_sabnzbd_prefix",
    "version_text",
    "version_trailing_slash",
    "version_xml",
];

const MODES: &[&str] = &[
    "version",
    "auth",
    "get_config",
    "get_cats",
    "fullstatus",
    "status",
];

fn query_of(request: &CurlRequest) -> Option<&str> {
    request.target.split_once('?').map(|(_, query)| query)
}

fn is_replayed(fixture: &Fixture, request: &CurlRequest) -> bool {
    let params = Params::from_query(query_of(request));
    let by_mode = params.get("mode").is_some_and(|m| MODES.contains(&m));
    by_mode || fixture.name.starts_with("err_") || fixture.name == "error_xml"
}

fn answer(world: &World, request: &CurlRequest) -> Response {
    assert!(
        request.form.is_empty() && !request.has_data,
        "{request:?} has a body"
    );
    let params = Params::from_query(query_of(request));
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
    let answer = sab::answer(&params, presented, &RecordedKeys, &world.facts());
    Response {
        status: answer.status().as_u16(),
        content_type: Some(answer.content_type().to_owned()),
        body: answer.body().to_vec(),
        body_not_recorded: false,
    }
}

/// `$.fusenet_version: ExtraKey`: where, and which kind of difference, without its details.
fn label(mismatch: &Mismatch) -> String {
    let debug = format!("{:?}", mismatch.problem);
    let kind: String = debug
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    format!("{}: {kind}", mismatch.path)
}

#[derive(Debug, PartialEq, Eq)]
struct Deviation {
    reason: String,
    subset: bool,
    mismatches: BTreeSet<String>,
}

/// Reads `sab-deviations.toml`. A deviation with no reason, or with a key this reader does not
/// know, or named twice, is an error.
fn parse_deviations(text: &str) -> Result<BTreeMap<String, Deviation>, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("not TOML: {e}"))?;
    let mut out = BTreeMap::new();
    for (key, value) in &table {
        if key != "deviation" {
            return Err(format!("unknown top-level key `{key}`"));
        }
        let entries = value
            .as_array()
            .ok_or("`deviation` must be [[deviation]]")?;
        for entry in entries {
            let entry = entry.as_table().ok_or("a deviation must be a table")?;
            let fixture = entry
                .get("fixture")
                .and_then(|v| v.as_str())
                .ok_or("a deviation has no fixture")?;
            for key in entry.keys() {
                if !["fixture", "reason", "compare", "mismatches"].contains(&key.as_str()) {
                    return Err(format!("{fixture}: unknown key `{key}`"));
                }
            }
            let reason = entry
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .ok_or_else(|| format!("{fixture}: a deviation without a reason"))?;
            let subset = match entry.get("compare").map(|v| v.as_str()) {
                None | Some(Some("exact")) => false,
                Some(Some("subset")) => true,
                other => return Err(format!("{fixture}: compare is {other:?}")),
            };
            let mismatches = match entry.get("mismatches") {
                None => BTreeSet::new(),
                Some(list) => list
                    .as_array()
                    .ok_or_else(|| format!("{fixture}: mismatches must be a list"))?
                    .iter()
                    .map(|m| {
                        m.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| format!("{fixture}: a mismatch must be text"))
                    })
                    .collect::<Result<_, _>>()?,
            };
            let deviation = Deviation {
                reason: reason.to_owned(),
                subset,
                mismatches,
            };
            if out.insert(fixture.to_owned(), deviation).is_some() {
                return Err(format!("{fixture} is listed twice"));
            }
        }
    }
    Ok(out)
}

fn deviations() -> BTreeMap<String, Deviation> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sab-deviations.toml");
    let text = fs::read_to_string(&path).unwrap();
    parse_deviations(&text).unwrap()
}

fn labels(expected: &Response, actual: &Response, mode: Mode) -> BTreeSet<String> {
    shape::compare(expected, actual, mode)
        .iter()
        .map(label)
        .collect()
}

#[test]
fn every_m2_fixture_matches_its_recording_or_deviates_on_purpose() {
    let world = World::new(SCENARIO);
    let deviations = deviations();
    let mut replayed = BTreeSet::new();
    let mut matched = 0;
    let mut deviated = 0;
    let mut problems = Vec::new();

    for fixture in fixtures::load_all().unwrap() {
        let request = curl::parse(&fixture.request).unwrap();
        if !is_replayed(&fixture, &request) {
            continue;
        }
        replayed.insert(fixture.name.clone());
        let actual = answer(&world, &request);
        match deviations.get(&fixture.name) {
            None => {
                let found = labels(&fixture.response, &actual, Mode::Exact);
                if found.is_empty() {
                    matched += 1;
                } else {
                    problems.push(format!("{}: differs: {found:?}", fixture.name));
                }
            }
            Some(deviation) => {
                let mode = if deviation.subset {
                    Mode::Subset
                } else {
                    Mode::Exact
                };
                let found = labels(&fixture.response, &actual, mode);
                if found != deviation.mismatches {
                    problems.push(format!(
                        "{}: differs as {found:?}, the file says {:?} ({})",
                        fixture.name, deviation.mismatches, deviation.reason
                    ));
                }
                let differs = !deviation.mismatches.is_empty()
                    || (deviation.subset
                        && !labels(&fixture.response, &actual, Mode::Exact).is_empty());
                if !differs {
                    problems.push(format!(
                        "{}: a deviation that no longer deviates",
                        fixture.name
                    ));
                }
                deviated += 1;
            }
        }
    }

    println!(
        "sab conformance: {} fixtures replayed, {matched} match, {deviated} deviate on purpose",
        replayed.len()
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let expected: BTreeSet<String> = REPLAYED.iter().map(|n| (*n).to_owned()).collect();
    assert_eq!(replayed, expected);
    for name in deviations.keys() {
        assert!(replayed.contains(name), "{name} is not a replayed fixture");
    }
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
    use super::*;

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
