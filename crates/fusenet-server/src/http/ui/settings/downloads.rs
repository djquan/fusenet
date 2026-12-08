//! Settings, Downloads: where jobs are kept and published, the disk guard, the speed limit, what
//! a job gets when nothing else says, how duplicates and history are handled, and the watched
//! folder. One form, one save.
//!
//! `work_dir` is fixed when the engine is built (HP15), so a change is saved and waits for a
//! restart, and it is refused while a queued, held or running job has its files in the folder the
//! engine works in now.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{DocumentMut, Item, Table, Value, value};
use fusenet_config::{HistoryRetention, NoDupes, Pp, Settings};

use super::form::{Errors, Field, Group, NO_ERRORS, Saved, settle};
use super::{Frame, saved_at};
use crate::config_edit::put;
use crate::domain::PhaseKind;
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};

const KEYS: [(&str, &str); 10] = [
    ("work_dir", "work_dir"),
    ("rate_limit", "rate_limit"),
    ("complete_dir", "complete_dir"),
    ("watch_dir", "watch_dir"),
    ("download_free", "download_free"),
    ("bandwidth_max", "bandwidth_max"),
    ("default_pp", "default_pp"),
    ("permissions", "permissions"),
    ("no_dupes", "no_dupes"),
    ("history_retention", "retention_count"),
];

/// `10GB`: the largest decimal unit the file's parsers know that holds the number exactly, else
/// the bytes.
fn size_text(bytes: u64) -> String {
    for (unit, name) in [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "KB")] {
        if bytes >= unit && bytes.is_multiple_of(unit) {
            return format!("{}{name}", bytes / unit);
        }
    }
    bytes.to_string()
}

#[derive(Debug, Clone)]
pub struct Values {
    work_dir: String,
    rate_limit: String,
    complete_dir: String,
    watch_dir: String,
    download_free: String,
    bandwidth_max: String,
    default_pp: String,
    permissions: String,
    no_dupes: String,
    retention: String,
    retention_count: String,
}

impl Values {
    fn of(settings: &Settings) -> Self {
        let downloads = &settings.downloads;
        let text = |path: &Option<std::path::PathBuf>| {
            path.as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default()
        };
        let (retention, count) = match downloads.history_retention {
            HistoryRetention::All => ("all", String::new()),
            HistoryRetention::Days(n) => ("days", n.to_string()),
            HistoryRetention::Number(n) => ("number", n.to_string()),
        };
        Self {
            work_dir: text(&settings.work_dir),
            rate_limit: settings
                .rate_limit
                .map(|rate| format!("{}/s", size_text(rate.bytes_per_second())))
                .unwrap_or_default(),
            complete_dir: text(&downloads.complete_dir),
            watch_dir: text(&downloads.watch_dir),
            download_free: downloads
                .download_free
                .map(|size| size_text(size.bytes()))
                .unwrap_or_default(),
            bandwidth_max: downloads
                .bandwidth_max
                .map(|rate| format!("{}/s", size_text(rate.bytes_per_second())))
                .unwrap_or_default(),
            default_pp: downloads.default_pp.number().to_string(),
            permissions: downloads
                .permissions
                .map(|mode| mode.to_string())
                .unwrap_or_default(),
            no_dupes: downloads.no_dupes.name().to_owned(),
            retention: retention.to_owned(),
            retention_count: count,
        }
    }

    fn from_form(fields: &[(String, String)]) -> Self {
        let text = |name| field(fields, name).trim().to_owned();
        Self {
            work_dir: text("work_dir"),
            rate_limit: text("rate_limit"),
            complete_dir: text("complete_dir"),
            watch_dir: text("watch_dir"),
            download_free: text("download_free"),
            bandwidth_max: text("bandwidth_max"),
            default_pp: text("default_pp"),
            permissions: text("permissions"),
            no_dupes: text("no_dupes"),
            retention: text("retention"),
            retention_count: text("retention_count"),
        }
    }
}

/// The form, checked as far as it can be without the file.
#[derive(Debug, Clone)]
struct Change {
    values: Values,
    default_pp: Pp,
    retention: HistoryRetention,
    no_dupes: NoDupes,
}

fn check(values: &Values) -> Result<Change, Errors> {
    let mut errors = Errors::default();
    let default_pp = values
        .default_pp
        .parse::<u8>()
        .ok()
        .and_then(Pp::from_number)
        .unwrap_or_else(|| {
            errors.field(
                "default_pp",
                "Post-processing is one of the levels in the list.",
            );
            Pp::UnpackDelete
        });
    let no_dupes = NoDupes::ALL
        .iter()
        .copied()
        .find(|policy| policy.name() == values.no_dupes)
        .unwrap_or_else(|| {
            errors.field("no_dupes", "Duplicates is one of the choices in the list.");
            NoDupes::Off
        });
    let retention = match values.retention.as_str() {
        "all" => HistoryRetention::All,
        kind @ ("days" | "number") => {
            match values
                .retention_count
                .parse::<u32>()
                .ok()
                .filter(|n| *n >= 1)
            {
                Some(n) if kind == "days" => HistoryRetention::Days(n),
                Some(n) => HistoryRetention::Number(n),
                None => {
                    errors.field(
                        "retention_count",
                        "Give a whole number, 1 or more: how many days or jobs to keep.",
                    );
                    HistoryRetention::All
                }
            }
        }
        _ => {
            errors.field("retention", "History is one of the choices in the list.");
            HistoryRetention::All
        }
    };
    if errors.is_empty() {
        Ok(Change {
            values: values.clone(),
            default_pp,
            retention,
            no_dupes,
        })
    } else {
        Err(errors)
    }
}

fn retention_text(retention: HistoryRetention) -> String {
    match retention {
        HistoryRetention::All => "all".to_owned(),
        HistoryRetention::Days(n) => format!("days:{n}"),
        HistoryRetention::Number(n) => format!("number:{n}"),
    }
}

/// Gives `key` the text, or takes the key out when the text is empty.
fn text_key(table: &mut dyn fusenet_config::toml_edit::TableLike, key: &str, text: &str) {
    if text.is_empty() {
        table.remove(key);
    } else {
        put(table, key, Value::from(text));
    }
}

fn apply(document: &mut DocumentMut, change: &Change) {
    let values = &change.values;
    if values.work_dir.is_empty() {
        document.remove("work_dir");
    } else {
        document["work_dir"] = value(values.work_dir.as_str());
    }
    if values.rate_limit.is_empty() {
        document.remove("rate_limit");
    } else {
        document["rate_limit"] = value(values.rate_limit.as_str());
    }
    let item = document
        .entry("downloads")
        .or_insert_with(|| Item::Table(Table::new()));
    let Some(table) = item.as_table_like_mut() else {
        return;
    };
    text_key(table, "complete_dir", &values.complete_dir);
    text_key(table, "watch_dir", &values.watch_dir);
    text_key(table, "download_free", &values.download_free);
    text_key(table, "bandwidth_max", &values.bandwidth_max);
    text_key(table, "permissions", &values.permissions);
    if change.default_pp != Pp::UnpackDelete || table.contains_key("default_pp") {
        put(
            table,
            "default_pp",
            Value::from(i64::from(change.default_pp.number())),
        );
    }
    if change.no_dupes != NoDupes::Off || table.contains_key("no_dupes") {
        put(table, "no_dupes", Value::from(change.no_dupes.name()));
    }
    if change.retention != HistoryRetention::All || table.contains_key("history_retention") {
        put(
            table,
            "history_retention",
            Value::from(retention_text(change.retention)),
        );
    }
}

fn pp_choices() -> [(&'static str, &'static str); 4] {
    [
        ("0", "0 Download only"),
        ("1", "1 Download and repair"),
        ("2", "2 Download, repair and unpack"),
        ("3", "3 Download, repair, unpack and delete the archives"),
    ]
}

/// The form's fields in their groups, with what the settings do today when a folder is left empty.
fn groups(values: &Values, errors: &Errors, visit: &Visit) -> Vec<Group> {
    let dirs = &visit.snap.dirs;
    let p = "d";
    vec![
        Group::new(
            "Folders",
            vec![
                Field::text(p, "work_dir", "Downloads in progress", &values.work_dir)
                    .placeholder(&dirs.work.display().to_string())
                    .hint("Takes effect after a restart, and only while no job is waiting or running."),
                Field::text(p, "complete_dir", "Finished downloads", &values.complete_dir)
                    .placeholder(&dirs.complete.display().to_string())
                    .hint("Each category's folder is below it."),
                Field::text(p, "watch_dir", "Watched folder", &values.watch_dir)
                    .hint("An NZB dropped here becomes a job, and moves to its added folder."),
            ],
            errors,
        ),
        Group::new(
            "Speed and disk",
            vec![
                Field::text(p, "rate_limit", "Speed limit", &values.rate_limit)
                    .placeholder("50MB/s")
                    .hint("Empty is no limit. The Queue's speed limit sets the same value."),
                Field::text(p, "bandwidth_max", "Full speed", &values.bandwidth_max)
                    .placeholder("100MB/s")
                    .hint("What 100 percent of a speed limit means to an app."),
                Field::text(p, "download_free", "Keep this much disk free", &values.download_free)
                    .placeholder("10GB")
                    .hint("Downloading pauses below it."),
            ],
            errors,
        ),
        Group::new(
            "Jobs",
            vec![
                Field::select(p, "default_pp", "After downloading", &values.default_pp, &pp_choices())
                    .hint("For a job that no category says otherwise about."),
                Field::text(p, "permissions", "Permissions of finished jobs", &values.permissions)
                    .placeholder("0775")
                    .hint("Octal. Empty leaves what the files have."),
                Field::select(
                    p,
                    "no_dupes",
                    "A job that is a duplicate",
                    &values.no_dupes,
                    &[
                        ("off", "Is added as any other"),
                        ("discard", "Is discarded"),
                        ("pause", "Is added paused"),
                        ("fail", "Is added as a failure"),
                        ("tag", "Is added and marked"),
                    ],
                ),
            ],
            errors,
        ),
        Group::new(
            "History",
            vec![
                Field::select(
                    p,
                    "retention",
                    "History keeps",
                    &values.retention,
                    &[
                        ("all", "Every finished job"),
                        ("days", "Jobs from the last days"),
                        ("number", "The last jobs"),
                    ],
                ),
                Field::number(p, "retention_count", "Days or jobs to keep", &values.retention_count)
                    .hint("Only when History keeps days or a number of jobs."),
            ],
            errors,
        ),
    ]
}

#[derive(Template)]
#[template(path = "settings_downloads.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    groups: Vec<Group>,
    errors: Vec<String>,
    changed: bool,
    save: String,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<(Values, Errors)>,
) -> Response<Body> {
    let frame = Frame::of(visit, "downloads").await;
    let own = Values::of(&visit.snap.settings);
    let (values, errors) = match &edited {
        Some((values, errors)) => (values, errors),
        None => (&own, &NO_ERRORS),
    };
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            groups: groups(values, errors, visit),
            errors: errors.general.clone(),
            changed: errors.changed,
            save: format!("{}/settings/downloads/save", visit.base),
        }),
    )
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    view(visit, chrome, StatusCode::OK, None).await
}

/// Whether a queued, held or running job has its files where the engine works now.
async fn work_dir_in_use(visit: &Visit) -> bool {
    visit
        .app
        .store()
        .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
        .await
        .map_or(true, |rows| !rows.is_empty())
}

pub async fn run(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let values = Values::from_form(fields);
    let refuse = |errors| async {
        view(
            visit,
            chrome,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some((values.clone(), errors)),
        )
        .await
    };
    let change = match check(&values) {
        Ok(change) => change,
        Err(errors) => return refuse(errors).await,
    };
    let now = Values::of(&visit.snap.settings);
    if values.work_dir != now.work_dir && work_dir_in_use(visit).await {
        let mut errors = Errors::default();
        errors.field(
            "work_dir",
            "Jobs are waiting or running, and their files are in the folder the engine works in now. Let them finish or delete them, then change the folder.",
        );
        return refuse(errors).await;
    }
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            file.edit(|document| apply(document, &change))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, "", &KEYS) {
        Saved::Done => saved_at(visit, "/settings/downloads", "notices"),
        Saved::Stale => refuse(Errors::one("The settings changed. Reload the page.")).await,
        Saved::Failed(errors) => refuse(errors).await,
    }
}

#[cfg(test)]
mod tests {
    use fusenet_config::{parse_rate, parse_size};

    use super::*;

    fn settings(text: &str) -> Settings {
        Settings::parse(text).unwrap()
    }

    #[test]
    fn a_size_is_written_in_the_largest_unit_that_holds_it_exactly_and_reads_back() {
        for bytes in [
            0,
            1,
            999,
            1_000,
            1_500,
            1_000_000,
            10_000_000_000,
            2_500_000_000,
            3_000_000_000_000,
            12_345_678,
        ] {
            let text = size_text(bytes);
            assert_eq!(parse_size(&text).unwrap().bytes(), bytes, "{text}");
            let rate = format!("{text}/s");
            if bytes > 0 {
                assert_eq!(
                    parse_rate(&rate).unwrap().bytes_per_second(),
                    bytes,
                    "{rate}"
                );
            }
        }
        assert_eq!(size_text(10_000_000_000), "10GB");
        assert_eq!(size_text(1_500), "1500");
    }

    #[test]
    fn a_size_that_binary_units_hold_exactly_is_written_in_them_and_reads_back() {
        for (bytes, text) in [
            (52_428_800, "50MiB"),
            (1_073_741_824, "1GiB"),
            (3 * 1_073_741_824, "3GiB"),
            (2_048, "2KiB"),
            (1_572_864, "1536KiB"),
            (128_000, "128KB"),
            (1_000_000, "1MB"),
        ] {
            assert_eq!(size_text(bytes), text);
            assert_eq!(parse_size(text).unwrap().bytes(), bytes, "{text}");
            assert_eq!(
                parse_rate(&format!("{text}/s")).unwrap().bytes_per_second(),
                bytes,
                "{text}/s"
            );
        }
    }

    #[test]
    fn the_values_of_the_settings_read_back_to_the_same_settings() {
        let text = "work_dir = \"/w\"\nrate_limit = \"50MB/s\"\n[downloads]\ncomplete_dir = \"done\"\nwatch_dir = \"/watch\"\ndownload_free = \"10GB\"\nbandwidth_max = \"100MB/s\"\ndefault_pp = 2\npermissions = \"0775\"\nno_dupes = \"pause\"\nhistory_retention = \"days:30\"\n";
        let values = Values::of(&settings(text));
        assert_eq!(values.retention, "days");
        assert_eq!(values.retention_count, "30");
        assert_eq!(values.permissions, "0775");
        let mut doc: DocumentMut = "[web]\n# keep\nlisten = \"0.0.0.0:7272\"\n"
            .parse()
            .unwrap();
        apply(&mut doc, &check(&values).unwrap());
        let again = settings(&doc.to_string());
        let before = settings(text);
        assert_eq!(again.work_dir, before.work_dir);
        assert_eq!(again.rate_limit, before.rate_limit);
        assert_eq!(again.downloads.complete_dir, before.downloads.complete_dir);
        assert_eq!(
            again.downloads.download_free,
            before.downloads.download_free
        );
        assert_eq!(
            again.downloads.bandwidth_max,
            before.downloads.bandwidth_max
        );
        assert_eq!(again.downloads.default_pp, before.downloads.default_pp);
        assert_eq!(again.downloads.no_dupes, before.downloads.no_dupes);
        assert_eq!(
            again.downloads.history_retention,
            before.downloads.history_retention
        );
        assert!(doc.to_string().contains("[web]\n# keep\nlisten"));
    }

    #[test]
    fn an_empty_field_takes_its_key_out_and_defaults_are_not_written() {
        let mut doc: DocumentMut = "work_dir = \"/w\"\nrate_limit = \"1MB/s\"\n[downloads]\ncomplete_dir = \"c\"\nwatch_dir = \"w\"\nhistory_retention = \"days:3\"\n# comment\n".parse().unwrap();
        let values = Values::of(&Settings::default());
        let change = check(&values).unwrap();
        apply(&mut doc, &change);
        let text = doc.to_string();
        for key in [
            "work_dir",
            "rate_limit",
            "complete_dir",
            "watch_dir",
            "default_pp",
            "no_dupes",
        ] {
            assert!(!text.contains(key), "{key}: {text}");
        }
        assert!(
            text.contains("history_retention = \"all\""),
            "a key that was there is set, not left: {text}"
        );
        assert!(text.contains("# comment"));
    }

    #[test]
    fn the_form_is_checked_for_its_choices_and_the_count() {
        let mut values = Values::of(&Settings::default());
        values.default_pp = "9".into();
        values.no_dupes = "explode".into();
        values.retention = "days".into();
        let errors = check(&values).unwrap_err();
        assert!(errors.of("default_pp").is_some());
        assert!(errors.of("no_dupes").is_some());
        assert!(errors.of("retention_count").is_some());
        values.default_pp = "3".into();
        values.no_dupes = "off".into();
        values.retention_count = "0".into();
        assert!(check(&values).unwrap_err().of("retention_count").is_some());
        values.retention_count = "7".into();
        assert_eq!(check(&values).unwrap().retention, HistoryRetention::Days(7));
        values.retention = "all".into();
        values.retention_count = "junk".into();
        assert_eq!(check(&values).unwrap().retention, HistoryRetention::All);
        values.retention = "forever".into();
        assert!(check(&values).unwrap_err().of("retention").is_some());
    }
}
