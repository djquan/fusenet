//! The SABnzbd fixture replay of the plan, shared by the two ways of asking: the mapping in
//! process (`sab_conformance.rs` of this crate) and the running binary over HTTP
//! (`fusenet-cli/tests/sab_conformance.rs`). This file picks the recorded requests that M2 builds,
//! reads `sab-deviations.toml`, and judges a set of answers: each fixture must match its
//! recording by status, content type and JSON type tree, or be listed there with its reason.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use fusenet_server::http::body::Params;

use super::curl::{self, CurlRequest};
use super::fixtures::{self, Fixture};
use super::shape::{self, Mismatch, Mode, Response};

/// The keys the recording ran with: the full key, the NZB key, and the full key that
/// `config_set_apikey_rotates` made, which the XML recordings carry.
pub const FULL: &str = "0123456789abcdef0123456789abcdef";
pub const ROTATED: &str = "f9eae1f8e65743b9902492e3000457e8";
pub const NZB: &str = "fedcba9876543210fedcba9876543210";

/// Every fixture this suite replays. A new recording of one of these modes, or a renamed one,
/// fails the test until it is listed or given a deviation.
pub const REPLAYED: &[&str] = &[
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

/// The recorded requests that M2 answers, each with its recording.
pub fn selected() -> Vec<(Fixture, CurlRequest)> {
    fixtures::load_all()
        .unwrap()
        .into_iter()
        .filter_map(|fixture| {
            let request = curl::parse(&fixture.request).unwrap();
            is_replayed(&fixture, &request).then_some((fixture, request))
        })
        .collect()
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
pub struct Deviation {
    pub reason: String,
    pub subset: bool,
    pub mismatches: BTreeSet<String>,
}

/// Reads `sab-deviations.toml`. A deviation with no reason, or with a key this reader does not
/// know, or named twice, is an error.
pub fn parse_deviations(text: &str) -> Result<BTreeMap<String, Deviation>, String> {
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

pub fn deviations() -> BTreeMap<String, Deviation> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../fusenet-server/tests/sab-deviations.toml");
    let text = fs::read_to_string(&path).unwrap();
    parse_deviations(&text).unwrap()
}

fn labels(expected: &Response, actual: &Response, mode: Mode) -> BTreeSet<String> {
    shape::compare(expected, actual, mode)
        .iter()
        .map(label)
        .collect()
}

/// What judging a set of answers found.
#[derive(Debug, Default)]
pub struct Report {
    pub replayed: BTreeSet<String>,
    pub matched: Vec<String>,
    /// Each fixture that differs as the file says it may, with its reason.
    pub deviated: Vec<(String, String)>,
    pub problems: Vec<String>,
}

impl Report {
    /// Fails with every problem, and with any fixture that was or was not replayed against the
    /// list, then prints what matched and what deviated and why.
    pub fn assert_clean(&self, how: &str) {
        println!(
            "sab conformance {how}: {} fixtures replayed, {} match, {} deviate on purpose",
            self.replayed.len(),
            self.matched.len(),
            self.deviated.len()
        );
        for (name, reason) in &self.deviated {
            println!("  deviates: {name}: {reason}");
        }
        assert!(self.problems.is_empty(), "{}", self.problems.join("\n"));
        let expected: BTreeSet<String> = REPLAYED.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(self.replayed, expected);
        for name in deviations().keys() {
            assert!(
                self.replayed.contains(name),
                "{name} is not a replayed fixture"
            );
        }
    }
}

/// Compares each answer (by fixture name) with its recording, and with the deviation file.
pub fn judge(answers: &BTreeMap<String, Response>) -> Report {
    let deviations = deviations();
    let mut report = Report::default();
    for (fixture, _) in selected() {
        report.replayed.insert(fixture.name.clone());
        let Some(actual) = answers.get(&fixture.name) else {
            report.problems.push(format!("{}: no answer", fixture.name));
            continue;
        };
        match deviations.get(&fixture.name) {
            None => {
                let found = labels(&fixture.response, actual, Mode::Exact);
                if found.is_empty() {
                    report.matched.push(fixture.name);
                } else {
                    report
                        .problems
                        .push(format!("{}: differs: {found:?}", fixture.name));
                }
            }
            Some(deviation) => {
                let mode = if deviation.subset {
                    Mode::Subset
                } else {
                    Mode::Exact
                };
                let found = labels(&fixture.response, actual, mode);
                if found != deviation.mismatches {
                    report.problems.push(format!(
                        "{}: differs as {found:?}, the file says {:?} ({})",
                        fixture.name, deviation.mismatches, deviation.reason
                    ));
                }
                let differs = !deviation.mismatches.is_empty()
                    || (deviation.subset
                        && !labels(&fixture.response, actual, Mode::Exact).is_empty());
                if !differs {
                    report.problems.push(format!(
                        "{}: a deviation that no longer deviates",
                        fixture.name
                    ));
                }
                report
                    .deviated
                    .push((fixture.name, deviation.reason.clone()));
            }
        }
    }
    report
}
