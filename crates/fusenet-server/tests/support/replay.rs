//! The SABnzbd fixture replay of the plan, shared by the two ways of asking: the mapping in
//! process (`sab_conformance.rs` and `sab_conformance_m3.rs` of this crate) and the running
//! binary over HTTP (`fusenet-cli/tests/sab_conformance*.rs`). This file picks the recorded
//! requests that each milestone builds (M2's 28, M3's add, queue and history, M3's Tier 1
//! actions, M5's speed limit, timed pause and `server_stats`, M9's Tier 2 modes and M11's Tier 3
//! ones), reads `sab-deviations.toml`, and judges a set of answers: each fixture must match its
//! recording by status, content type and JSON type tree, or be listed there with its reason.
//!
//! Every recording is in exactly one of the `REPLAYED*` lists, or, while its mode is not built, in
//! [`NOT_YET`]; `sab_conformance.rs` fails when one is in none or in two.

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

/// The recorded requests that M3 builds: `addfile`, `addurl`, and the list views of `queue` and
/// `history`. The actions of the last two are [`REPLAYED_ACTIONS`] (the Tier 1 ones) and
/// Tier 2's (rename, sort, purge and the rest), which a later milestone builds.
pub const REPLAYED_M3: &[&str] = &[
    "addfile_badcat",
    "addfile_dup_discard",
    "addfile_dup_fail",
    "addfile_dup_first",
    "addfile_dup_of_history_discard",
    "addfile_dup_of_history_fail",
    "addfile_dup_pause",
    "addfile_duplicate",
    "addfile_garbage",
    "addfile_nofile_emptybody",
    "addfile_nzbkey",
    "addfile_password",
    "addfile_password_in_name",
    "addfile_password_slash",
    "addfile_paused",
    "addfile_xml",
    "addurl_formbody",
    "addurl_get",
    "addurl_noname",
    "addurl_nzbkey",
    "addurl_query_emptybody",
    "addurl_unreachable",
    "history_after_retry",
    "history_after_run",
    "history_archive_after_delete_all",
    "history_archive_view",
    "history_category",
    "history_default_view",
    "history_dups",
    "history_dups_after",
    "history_empty",
    "history_failed_only",
    "history_last_update_same",
    "history_last_update_unchanged",
    "history_limit1",
    "history_nzo_ids",
    "history_search",
    "history_start1",
    "history_xml",
    "queue_after_deletes",
    "queue_after_run",
    "queue_downloading",
    "queue_dups",
    "queue_empty",
    "queue_empty_xml",
    "queue_filter_cat",
    "queue_filter_nzo_ids",
    "queue_filter_priority",
    "queue_filter_search",
    "queue_filter_status",
    "queue_no_output_param",
    "queue_page",
    "queue_password_jobs",
    "queue_with_jobs",
    "queue_xml_withjobs",
];

/// The Tier 1 actions that change the queue and the history: pause and resume of the queue,
/// the four actions of `queue` that M3 builds, and the history delete. They need a dispatcher,
/// so only the running binary replays them (`fusenet-cli/tests/sab_conformance.rs`).
pub const REPLAYED_ACTIONS: &[&str] = &[
    "history_delete_all",
    "history_delete_archive",
    "history_delete_bad_id",
    "history_delete_failed",
    "pause_again",
    "pause_global",
    "pause_text_output",
    "queue_delete_all",
    "queue_delete_bad_id",
    "queue_delete_legacy_mode",
    "queue_delete_missing_value",
    "queue_delete_multi_delfiles",
    "queue_delete_one",
    "queue_pause_one",
    "queue_priority_bad_id",
    "queue_priority_force",
    "queue_priority_high",
    "queue_resume_bad_id",
    "queue_resume_list",
    "queue_resume_one",
    "resume_after_timed",
    "resume_global",
    "resume_global_start",
];

/// The recorded requests that M5 builds for the run side: the speed limit and the timed pause of
/// `config`. They change the settings file and the queue, so only the running binary replays them.
pub const REPLAYED_M5: &[&str] = &[
    "config_set_pause",
    "config_speedlimit_abs",
    "config_speedlimit_clear",
    "config_speedlimit_pct",
    "server_stats",
];

/// The recorded requests that M9 builds, the Tier 2 modes of the plan's table: the edits of the
/// queue and of a job (`rename`, `sort`, `purge`, `switch`, `change_cat`, `change_opts`,
/// `change_script`, `change_complete_action`), `retry` and `mark_as_completed`, `get_files`,
/// `get_scripts`, `translate`, `warnings`, `addlocalfile`, and `set_config` and `del_config`.
/// The recordings of Tier 3 are [`REPLAYED_M11`]'s and [`NOT_YET`]'s. Only the running binary
/// replays these, because they need a dispatcher and a settings file.
pub const REPLAYED_M9: &[&str] = &[
    "addlocalfile",
    "change_cat",
    "change_cat_default",
    "change_opts",
    "change_script",
    "delete_config_category",
    "dup_set_discard",
    "dup_set_fail",
    "dup_set_pause",
    "get_files",
    "get_files_missing",
    "get_scripts",
    "history_mark_completed",
    "queue_change_complete_action",
    "queue_purge",
    "queue_rename",
    "queue_sort_name",
    "retry_bad_id",
    "retry_failed",
    "set_config_bad",
    "set_config_category_new",
    "set_config_misc",
    "set_config_server",
    "switch_jobs",
    "switch_to_index",
    "translate_ping",
    "warnings",
];

/// The recorded requests that M11 builds, the Tier 3 modes of the plan's table, which no surveyed
/// client uses: `browse`, `set_config_default`, the refusal and the rotation of
/// `config&name=set_apikey` and the old key after it, `eval_sort`, `gc_stats`, `qstatus`,
/// `rss_now`, `showlog_head`, `shutdown` and `watched_now`. They need a dispatcher, a settings
/// file and a folder, so only the running binary replays them
/// (`fusenet-cli/tests/sab_conformance_m11.rs`). A lane that builds the answer of a recording in
/// [`NOT_YET`] moves its name here, in the same commit as its scenario in that file.
pub const REPLAYED_M11: &[&str] = &[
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

/// The recordings that M11 owns and no lane has built. It is empty: the twelve are in
/// [`REPLAYED_M11`]. A recording that a later change to the plan adds to M11 waits here until its
/// mode is built, and a name is in this list or in a `REPLAYED*` one, never in both.
pub const NOT_YET: &[&str] = &[];

/// Every list of recordings: each fixture is in exactly one, with the name of the list.
pub const LISTS: [(&str, &[&str]); 7] = [
    ("REPLAYED", REPLAYED),
    ("REPLAYED_M3", REPLAYED_M3),
    ("REPLAYED_ACTIONS", REPLAYED_ACTIONS),
    ("REPLAYED_M5", REPLAYED_M5),
    ("REPLAYED_M9", REPLAYED_M9),
    ("REPLAYED_M11", REPLAYED_M11),
    ("NOT_YET", NOT_YET),
];

/// The day the `server_stats` recording was made, and the one server it had. A replay makes its
/// own server `RECORDED_SERVER` and says its own day to [`judge_m5`].
pub const RECORDED_DAY: &str = "2026-12-04";
pub const RECORDED_SERVER: &str = "unreachable.invalid";

/// The actions of `queue` and of `history` that are not list views.
const QUEUE_ACTIONS: &[&str] = &[
    "delete",
    "delete_nzf",
    "rename",
    "change_complete_action",
    "purge",
    "pause",
    "resume",
    "priority",
    "sort",
];
const HISTORY_ACTIONS: &[&str] = &["delete", "mark_as_completed"];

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

/// The mode and the name of a request wherever it put them: the query, a urlencoded body (Mylar
/// puts everything there) or a field of a multipart body.
pub fn mode_and_name(request: &CurlRequest) -> (String, String) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    pairs.extend(request.urlencoded.iter().cloned());
    for part in &request.form {
        if let super::curl::FormPart::Text { name, value } = part {
            pairs.push((name.clone(), value.clone()));
        }
    }
    let query = Params::from_query(query_of(request));
    let pick = |key: &str| {
        query
            .get(key)
            .map(str::to_owned)
            .or_else(|| {
                pairs
                    .iter()
                    .find_map(|(name, value)| (name == key).then(|| value.clone()))
            })
            .unwrap_or_default()
    };
    (pick("mode"), pick("name"))
}

fn is_m3(fixture: &Fixture, request: &CurlRequest) -> bool {
    let (mode, name) = mode_and_name(request);
    let name = name.as_str();
    // The refusals and the key that was rotated are the auth surface's, which M2 replays.
    if fixture.name.starts_with("err_")
        || fixture.name == "error_xml"
        || fixture.name == "old_key_after_rotation"
    {
        return false;
    }
    match mode.as_str() {
        "addfile" | "addurl" => true,
        "queue" => !QUEUE_ACTIONS.contains(&name),
        "history" => !HISTORY_ACTIONS.contains(&name),
        _ => false,
    }
}

fn is_action(fixture: &Fixture, request: &CurlRequest) -> bool {
    let (mode, name) = mode_and_name(request);
    if fixture.name.starts_with("err_") || fixture.name == "error_xml" {
        return false;
    }
    match mode.as_str() {
        "pause" | "resume" => true,
        "queue" => ["delete", "pause", "resume", "priority"].contains(&name.as_str()),
        "history" => name == "delete",
        _ => false,
    }
}

fn is_m5(fixture: &Fixture, request: &CurlRequest) -> bool {
    let (mode, name) = mode_and_name(request);
    if fixture.name.starts_with("err_") {
        return false;
    }
    mode == "server_stats"
        || (mode == "config" && ["speedlimit", "set_pause"].contains(&name.as_str()))
}

/// The recorded requests that M5 builds, each with its recording.
pub fn selected_m5() -> Vec<(Fixture, CurlRequest)> {
    fixtures::load_all()
        .unwrap()
        .into_iter()
        .filter_map(|fixture| {
            let request = curl::parse(&fixture.request).unwrap();
            is_m5(&fixture, &request).then_some((fixture, request))
        })
        .collect()
}

/// The recorded Tier 2 requests, each with its recording.
pub fn selected_m9() -> Vec<(Fixture, CurlRequest)> {
    fixtures::load_all()
        .unwrap()
        .into_iter()
        .filter_map(|fixture| {
            let request = curl::parse(&fixture.request).unwrap();
            REPLAYED_M9
                .contains(&fixture.name.as_str())
                .then_some((fixture, request))
        })
        .collect()
}

/// The recorded Tier 3 requests that are built, each with its recording.
pub fn selected_m11() -> Vec<(Fixture, CurlRequest)> {
    fixtures::load_all()
        .unwrap()
        .into_iter()
        .filter_map(|fixture| {
            let request = curl::parse(&fixture.request).unwrap();
            REPLAYED_M11
                .contains(&fixture.name.as_str())
                .then_some((fixture, request))
        })
        .collect()
}

/// The recorded Tier 1 actions, each with its recording.
pub fn selected_actions() -> Vec<(Fixture, CurlRequest)> {
    fixtures::load_all()
        .unwrap()
        .into_iter()
        .filter_map(|fixture| {
            let request = curl::parse(&fixture.request).unwrap();
            is_action(&fixture, &request).then_some((fixture, request))
        })
        .collect()
}

/// The recorded requests that M3 answers, each with its recording.
pub fn selected_m3() -> Vec<(Fixture, CurlRequest)> {
    fixtures::load_all()
        .unwrap()
        .into_iter()
        .filter_map(|fixture| {
            let request = curl::parse(&fixture.request).unwrap();
            is_m3(&fixture, &request).then_some((fixture, request))
        })
        .collect()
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
    /// The fixtures this replay is expected to cover.
    expected: &'static [&'static str],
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
        let expected: BTreeSet<String> = self.expected.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(self.replayed, expected);
        for name in deviations().keys() {
            let replayed_here = self.replayed.contains(name);
            let replayed_elsewhere = LISTS
                .iter()
                .any(|(list, names)| *list != "NOT_YET" && names.contains(&name.as_str()));
            assert!(
                replayed_here || replayed_elsewhere,
                "{name} is not a replayed fixture"
            );
        }
    }
}

/// Compares each answer (by fixture name) with its recording, and with the deviation file.
pub fn judge(answers: &BTreeMap<String, Response>) -> Report {
    judge_set(answers, selected(), REPLAYED)
}

/// As [`judge`], for the fixtures M3 builds.
pub fn judge_m3(answers: &BTreeMap<String, Response>) -> Report {
    judge_set(answers, selected_m3(), REPLAYED_M3)
}

/// As [`judge`], for the Tier 1 actions.
pub fn judge_actions(answers: &BTreeMap<String, Response>) -> Report {
    judge_set(answers, selected_actions(), REPLAYED_ACTIONS)
}

/// As [`judge`], for the Tier 2 fixtures M9 builds.
pub fn judge_m9(answers: &BTreeMap<String, Response>) -> Report {
    judge_set(answers, selected_m9(), REPLAYED_M9)
}

/// As [`judge`], for the Tier 3 fixtures M11 builds.
pub fn judge_m11(answers: &BTreeMap<String, Response>) -> Report {
    judge_set(answers, selected_m11(), REPLAYED_M11)
}

/// As [`judge`], for the fixtures M5 builds. `today` is the UTC day the run's answers are of: the
/// recording's day, which is a key of the `server_stats` answer, is read as that day.
pub fn judge_m5(answers: &BTreeMap<String, Response>, today: &str) -> Report {
    let fixtures = selected_m5()
        .into_iter()
        .map(|(mut fixture, request)| {
            let body = String::from_utf8_lossy(&fixture.response.body).replace(RECORDED_DAY, today);
            fixture.response.body = body.into_bytes();
            (fixture, request)
        })
        .collect();
    judge_set(answers, fixtures, REPLAYED_M5)
}

fn judge_set(
    answers: &BTreeMap<String, Response>,
    fixtures: Vec<(Fixture, CurlRequest)>,
    expected: &'static [&'static str],
) -> Report {
    let deviations = deviations();
    let mut report = Report {
        expected,
        ..Report::default()
    };
    for (fixture, _) in fixtures {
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

/// The recorded requests of the duplicate policies of HP14, in the order the recording made them.
/// `dup_set_*` set `no_dupes` through `set_config`, so a replay sets it the same way: `discard` for
/// the first two, `pause` for `addfile_dup_pause`, `fail` for `addfile_dup_fail`, then `discard`
/// and `fail` again for the two duplicates of a completed job.
pub const DUPLICATE_FIXTURES: &[&str] = &[
    "addfile_dup_first",
    "addfile_dup_discard",
    "addfile_dup_pause",
    "addfile_dup_fail",
    "queue_dups",
    "history_dups",
    "addfile_dup_of_history_discard",
    "addfile_dup_of_history_fail",
    "history_dups_after",
];

/// The duplicate fixtures by name, each with its recording.
pub fn selected_duplicates() -> BTreeMap<String, (Fixture, CurlRequest)> {
    let found: BTreeMap<_, _> = selected_m3()
        .into_iter()
        .filter(|(fixture, _)| DUPLICATE_FIXTURES.contains(&fixture.name.as_str()))
        .map(|(fixture, request)| (fixture.name.clone(), (fixture, request)))
        .collect();
    assert_eq!(found.len(), DUPLICATE_FIXTURES.len());
    found
}

/// The values the type tree leaves out and the point of a duplicate recording is: whether an add
/// was taken, and for each slot its status, its labels and the message of a failure. Where
/// something in a slot is this run's own (what the job downloaded), it is not listed.
pub fn pinned(name: &str) -> Vec<String> {
    let slots = |list: &str, count: usize, fields: &[&str]| -> Vec<String> {
        (0..count)
            .flat_map(|slot| {
                fields
                    .iter()
                    .map(move |field| format!("/{list}/slots/{slot}/{field}"))
            })
            .collect()
    };
    let text = |pointers: &[&str]| pointers.iter().map(|p| (*p).to_owned()).collect();
    match name {
        "addfile_dup_first"
        | "addfile_dup_discard"
        | "addfile_dup_pause"
        | "addfile_dup_fail"
        | "addfile_dup_of_history_fail" => text(&["/status"]),
        "addfile_dup_of_history_discard" => text(&["/status", "/nzo_ids"]),
        "queue_dups" => {
            let mut pointers = slots(
                "queue",
                4,
                &[
                    "status",
                    "labels",
                    "priority",
                    "unpackopts",
                    "cat",
                    "filename",
                ],
            );
            pointers.push("/queue/noofslots".to_owned());
            pointers
        }
        "history_dups" => text(&["/history/noofslots", "/history/ppslots"]),
        "history_dups_after" => {
            let mut pointers = slots(
                "history",
                2,
                &[
                    "status",
                    "fail_message",
                    "category",
                    "pp",
                    "retry",
                    "nzb_name",
                ],
            );
            pointers.extend(text(&["/history/noofslots", "/history/ppslots"]));
            // The failed duplicate ran nothing, so what a run reports is the recording's too.
            pointers.extend(
                ["downloaded", "download_time", "stage_log"]
                    .map(|field| format!("/history/slots/0/{field}")),
            );
            pointers
        }
        other => panic!("{other} is not a duplicate fixture"),
    }
}

/// Fails unless `ours` has, at each place [`pinned`] names for `name`, the value the recording
/// has there.
pub fn assert_same_values(name: &str, recorded: &Response, ours: &Response) {
    let read = |response: &Response| -> serde_json::Value {
        serde_json::from_slice(&response.body).unwrap_or_else(|error| panic!("{name}: {error}"))
    };
    let (recorded, ours) = (read(recorded), read(ours));
    for pointer in pinned(name) {
        let want = recorded
            .pointer(&pointer)
            .unwrap_or_else(|| panic!("{name}: the recording has no {pointer}"));
        assert_eq!(
            Some(want),
            ours.pointer(&pointer),
            "{name}: {pointer}\nours: {ours}"
        );
    }
}
