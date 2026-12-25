//! Settings, Downloads: where jobs are kept and published, the disk guard, the speed limit, how
//! duplicates and history are handled, and the watched folder. One form, one save.
//!
//! The level a job gets when no category says is the default category's (`*`, which the engine
//! reads first), so the form has no second field for it and the file's own `default_pp` stays as
//! the file has it.
//!
//! A save writes only the keys whose value is not the one the file already has, compared as the
//! file reads it: a rate typed as `50MiB/s` is the `50MiB/s` that was there, and a save of a form
//! nobody touched leaves the file as the user wrote it, byte for byte. A field the visitor left
//! as the page showed it is not written either, so a speed limit the Queue page or an app set
//! after the page was loaded stays.
//!
//! `work_dir` is fixed when the engine is built (HP15), so a change is saved and waits for a
//! restart, and it is refused while a queued, held or running job has its files in the folder the
//! engine works in now.

use std::path::PathBuf;

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet::ByteRate;
use fusenet_config::toml_edit::{DocumentMut, Item, Table, Value};
use fusenet_config::{
    ByteSize, FileMode, HistoryRetention, NoDupes, Settings, parse_rate, parse_size,
};

use super::form::{Errors, Field, NO_ERRORS, Saved, Unchanged, remember, settle};
use super::{Done, Frame, done_at};
use crate::config_edit::put;
use crate::download_dirs::{WORK_DIR_IN_USE, watch_dir_problem, work_dir_in_use};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};

const KEYS: [(&str, &str); 16] = [
    ("episode_format", "episode_format"),
    ("movie_format", "movie_format"),
    ("sort_format", "sort_format"),
    ("unpack_archives", "unpack_archives"),
    ("ignore_samples", "ignore_samples"),
    ("cleanup_list", "cleanup_list"),
    ("unwanted_extensions", "unwanted_extensions"),
    ("work_dir", "work_dir"),
    ("rate_limit", "rate_limit"),
    ("complete_dir", "complete_dir"),
    ("watch_dir", "watch_dir"),
    ("download_free", "download_free"),
    ("bandwidth_max", "bandwidth_max"),
    ("permissions", "permissions"),
    ("no_dupes", "no_dupes"),
    ("history_retention", "retention_count"),
];

/// `10GB`, `50MiB`: the largest unit the file's parsers know that holds the number exactly, a
/// decimal one before a binary one of the same size, else the bytes.
fn size_text(bytes: u64) -> String {
    const UNITS: [(u64, &str); 6] = [
        (1_000_000_000, "GB"),
        (1 << 30, "GiB"),
        (1_000_000, "MB"),
        (1 << 20, "MiB"),
        (1_000, "KB"),
        (1 << 10, "KiB"),
    ];
    for (unit, name) in UNITS {
        if bytes >= unit && bytes.is_multiple_of(unit) {
            return format!("{}{name}", bytes / unit);
        }
    }
    bytes.to_string()
}

fn rate_text(rate: Option<ByteRate>) -> String {
    rate.map(|rate| format!("{}/s", size_text(rate.bytes_per_second())))
        .unwrap_or_default()
}

fn path_text(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct Values {
    episode_format: String,
    movie_format: String,
    sort_format: String,
    unpack_archives: bool,
    ignore_samples: bool,
    cleanup_list: String,
    unwanted_extensions: String,
    work_dir: String,
    rate_limit: String,
    complete_dir: String,
    watch_dir: String,
    download_free: String,
    bandwidth_max: String,
    permissions: String,
    no_dupes: String,
    retention: String,
    retention_count: String,
}

impl Values {
    fn of(settings: &Settings) -> Self {
        let downloads = &settings.downloads;
        let (retention, count) = match downloads.history_retention {
            HistoryRetention::All => ("all", String::new()),
            HistoryRetention::Days(n) => ("days", n.to_string()),
            HistoryRetention::Number(n) => ("number", n.to_string()),
        };
        Self {
            episode_format: downloads
                .episode_format
                .as_ref()
                .map_or("", fusenet::NamePattern::as_str)
                .to_owned(),
            movie_format: downloads
                .movie_format
                .as_ref()
                .map_or("", fusenet::NamePattern::as_str)
                .to_owned(),
            sort_format: downloads
                .output_policy
                .sort_format
                .as_ref()
                .map_or("", fusenet::NamePattern::as_str)
                .to_owned(),
            unpack_archives: downloads.output_policy.unpack_archives,
            ignore_samples: downloads.output_policy.ignore_samples,
            cleanup_list: downloads.output_policy.cleanup_list.join(", "),
            unwanted_extensions: downloads.output_policy.unwanted_extensions.join(", "),
            work_dir: path_text(&settings.work_dir),
            rate_limit: rate_text(settings.rate_limit),
            complete_dir: path_text(&downloads.complete_dir),
            watch_dir: path_text(&downloads.watch_dir),
            download_free: downloads
                .download_free
                .map(|size| size_text(size.bytes()))
                .unwrap_or_default(),
            bandwidth_max: rate_text(downloads.bandwidth_max),
            permissions: downloads
                .permissions
                .map(|mode| mode.to_string())
                .unwrap_or_default(),
            no_dupes: downloads.no_dupes.name().to_owned(),
            retention: retention.to_owned(),
            retention_count: count,
        }
    }

    /// The values of the form's fields whose names start with `prefix`.
    fn from_form(fields: &[(String, String)], prefix: &str) -> Self {
        let text = |name| field(fields, &format!("{prefix}{name}")).trim().to_owned();
        Self {
            episode_format: text("episode_format"),
            movie_format: text("movie_format"),
            sort_format: text("sort_format"),
            unpack_archives: text("unpack_archives") == "on",
            ignore_samples: text("ignore_samples") == "on",
            cleanup_list: text("cleanup_list"),
            unwanted_extensions: text("unwanted_extensions"),
            work_dir: text("work_dir"),
            rate_limit: text("rate_limit"),
            complete_dir: text("complete_dir"),
            watch_dir: text("watch_dir"),
            download_free: text("download_free"),
            bandwidth_max: text("bandwidth_max"),
            permissions: text("permissions"),
            no_dupes: text("no_dupes"),
            retention: text("retention"),
            retention_count: text("retention_count"),
        }
    }
}

/// The form, checked as far as it can be without the file: each value as the file will read it.
#[derive(Debug, Clone)]
struct Change {
    values: Values,
    rate_limit: Option<ByteRate>,
    bandwidth_max: Option<ByteRate>,
    download_free: Option<ByteSize>,
    permissions: Option<FileMode>,
    retention: HistoryRetention,
    no_dupes: NoDupes,
}

/// What an empty field means is no value; a field with text must read as one. A refusal says
/// `plain`, unless the reader's own words name the fix ("50Mbps is megabits; rates are in bytes,
/// so write 6.25MB/s"), which are kept as a sentence.
fn parsed<T, E: ToString>(
    errors: &mut Errors,
    name: &str,
    text: &str,
    plain: &str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Option<T> {
    if text.is_empty() {
        return None;
    }
    match parse(text) {
        Ok(value) => Some(value),
        Err(error) => {
            let said = error.to_string().replace('`', "");
            if said.contains(", so write ") {
                errors.field(name, format!("{}.", said.trim_end_matches('.')));
            } else {
                errors.field(name, plain);
            }
            None
        }
    }
}

/// Every field, and every message: a form with three things wrong is answered once.
fn check(values: &Values) -> Result<Change, Errors> {
    let mut errors = Errors::default();
    const SPEED: &str = "Write a speed like 50MB/s.";
    let rate_limit = parsed(
        &mut errors,
        "rate_limit",
        &values.rate_limit,
        SPEED,
        parse_rate,
    );
    let bandwidth_max = parsed(
        &mut errors,
        "bandwidth_max",
        &values.bandwidth_max,
        SPEED,
        parse_rate,
    );
    let download_free = parsed(
        &mut errors,
        "download_free",
        &values.download_free,
        "Write a size like 10GB.",
        parse_size,
    );
    let permissions = parsed(
        &mut errors,
        "permissions",
        &values.permissions,
        "Write permissions as three digits from 0 to 7, like 775.",
        |text| text.parse::<FileMode>(),
    );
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
            rate_limit,
            bandwidth_max,
            download_free,
            permissions,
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

/// Writes what the visitor changed and differs from `now`, the settings as the file has them, and
/// nothing else. A key the form leaves as it is keeps its text, its place and its comment, and
/// `[downloads]` is not made for a file that has none unless a key goes in it.
fn apply(document: &mut DocumentMut, change: &Change, now: &Settings, unchanged: &Unchanged) {
    let values = &change.values;
    let was = &now.downloads;
    let edited = |differs: bool, fields: &[&str]| differs && !unchanged.all(fields);
    let root = document.as_table_mut();
    if edited(values.work_dir != path_text(&now.work_dir), &["work_dir"]) {
        text_key(root, "work_dir", &values.work_dir);
    }
    if edited(change.rate_limit != now.rate_limit, &["rate_limit"]) {
        text_key(root, "rate_limit", &values.rate_limit);
    }
    let cleanup = super::form::entries(&values.cleanup_list);
    let unwanted = super::form::entries(&values.unwanted_extensions);
    let edits = [
        (
            edited(
                values.movie_format
                    != was
                        .movie_format
                        .as_ref()
                        .map_or("", fusenet::NamePattern::as_str),
                &["movie_format"],
            ),
            "movie_format",
        ),
        (
            edited(
                values.episode_format
                    != was
                        .episode_format
                        .as_ref()
                        .map_or("", fusenet::NamePattern::as_str),
                &["episode_format"],
            ),
            "episode_format",
        ),
        (
            edited(
                values.sort_format
                    != was
                        .output_policy
                        .sort_format
                        .as_ref()
                        .map_or("", fusenet::NamePattern::as_str),
                &["sort_format"],
            ),
            "sort_format",
        ),
        (
            edited(
                values.unpack_archives != was.output_policy.unpack_archives,
                &["unpack_archives"],
            ),
            "unpack_archives",
        ),
        (
            edited(
                values.ignore_samples != was.output_policy.ignore_samples,
                &["ignore_samples"],
            ),
            "ignore_samples",
        ),
        (
            edited(cleanup != was.output_policy.cleanup_list, &["cleanup_list"]),
            "cleanup_list",
        ),
        (
            edited(
                unwanted != was.output_policy.unwanted_extensions,
                &["unwanted_extensions"],
            ),
            "unwanted_extensions",
        ),
        (
            edited(
                values.complete_dir != path_text(&was.complete_dir),
                &["complete_dir"],
            ),
            "complete_dir",
        ),
        (
            edited(
                values.watch_dir != path_text(&was.watch_dir),
                &["watch_dir"],
            ),
            "watch_dir",
        ),
        (
            edited(
                change.download_free != was.download_free,
                &["download_free"],
            ),
            "download_free",
        ),
        (
            edited(
                change.bandwidth_max != was.bandwidth_max,
                &["bandwidth_max"],
            ),
            "bandwidth_max",
        ),
        (
            edited(change.permissions != was.permissions, &["permissions"]),
            "permissions",
        ),
        (
            edited(change.no_dupes != was.no_dupes, &["no_dupes"]),
            "no_dupes",
        ),
        (
            edited(
                change.retention != was.history_retention,
                &["retention", "retention_count"],
            ),
            "history_retention",
        ),
    ];
    if edits.iter().all(|(edited, _)| !edited) {
        return;
    }
    let item = document
        .entry("downloads")
        .or_insert_with(|| Item::Table(Table::new()));
    let Some(table) = item.as_table_like_mut() else {
        return;
    };
    for (_, key) in edits.iter().filter(|(edited, _)| *edited) {
        match *key {
            "episode_format" => text_key(table, key, &values.episode_format),
            "movie_format" => text_key(table, key, &values.movie_format),
            "sort_format" => text_key(table, key, &values.sort_format),
            "unpack_archives" => put(table, key, Value::from(values.unpack_archives)),
            "ignore_samples" => put(table, key, Value::from(values.ignore_samples)),
            "cleanup_list" => super::form::list_key(table, key, &cleanup),
            "unwanted_extensions" => super::form::list_key(table, key, &unwanted),
            "complete_dir" => text_key(table, key, &values.complete_dir),
            "watch_dir" => text_key(table, key, &values.watch_dir),
            "download_free" => text_key(table, key, &values.download_free),
            "bandwidth_max" => text_key(table, key, &values.bandwidth_max),
            "permissions" => text_key(table, key, &values.permissions),
            "no_dupes" => put(table, key, Value::from(change.no_dupes.name())),
            _ => put(table, key, Value::from(retention_text(change.retention))),
        }
    }
}

/// The three folders, the speed and disk fields, the jobs' and the history's, as the page draws
/// them: the folders one to a row, and the history as one row.
struct Fields {
    folders: Vec<Field>,
    speed: Vec<Field>,
    jobs: Vec<Field>,
    keep: Field,
    keep_count: Field,
}

/// The fields of `values`, each remembering what it sent when the page was loaded with `shown`.
fn fields(values: &Values, shown: &Values, errors: &Errors) -> Fields {
    let mut fields = draw(values, errors);
    let shown = draw(shown, &NO_ERRORS);
    remember(&mut fields.folders, &shown.folders);
    remember(&mut fields.speed, &shown.speed);
    remember(&mut fields.jobs, &shown.jobs);
    remember(
        std::slice::from_mut(&mut fields.keep),
        std::slice::from_ref(&shown.keep),
    );
    remember(
        std::slice::from_mut(&mut fields.keep_count),
        std::slice::from_ref(&shown.keep_count),
    );
    fields
}

fn draw(values: &Values, errors: &Errors) -> Fields {
    let p = "d";
    let all = |fields: Vec<Field>| fields.into_iter().map(|f| f.with_error(errors)).collect();
    let mut keep_count = Field::number(
        p,
        "retention_count",
        "Days or jobs to keep",
        &values.retention_count,
    )
    .with_error(errors);
    keep_count.disabled = values.retention == "all";
    Fields {
        folders: all(vec![
            Field::text(p, "work_dir", "Downloads in progress", &values.work_dir)
                .hint("A change needs a restart."),
            Field::text(
                p,
                "complete_dir",
                "Finished downloads",
                &values.complete_dir,
            ),
            Field::text(p, "watch_dir", "Watched folder", &values.watch_dir),
        ]),
        speed: all(vec![
            Field::text(p, "rate_limit", "Speed limit", &values.rate_limit)
                .hint("Empty: no limit. For example 50MB/s."),
            Field::text(p, "bandwidth_max", "Line speed", &values.bandwidth_max)
                .hint("Apps that set the limit as a percentage use this as 100%."),
            Field::text(p, "download_free", "Keep disk free", &values.download_free)
                .hint("Empty: never pause. For example 10GB."),
        ]),
        jobs: all(vec![
            Field::text(
                p,
                "movie_format",
                "Movie name ({title} - {year})",
                &values.movie_format,
            ),
            Field::text(
                p,
                "episode_format",
                "Episode name ({episode} - {title})",
                &values.episode_format,
            ),
            Field::text(
                p,
                "sort_format",
                "Sort finished files ({extension}/{stem})",
                &values.sort_format,
            ),
            Field::check(
                p,
                "unpack_archives",
                "Unpack ZIP, 7z and nested archives with 7-Zip",
                values.unpack_archives,
            ),
            Field::text(
                p,
                "cleanup_list",
                "Remove extensions (nfo, sfv)",
                &values.cleanup_list,
            ),
            Field::text(
                p,
                "unwanted_extensions",
                "Reject jobs with extensions (exe, scr)",
                &values.unwanted_extensions,
            ),
            Field::check(
                p,
                "ignore_samples",
                "Remove sample videos",
                values.ignore_samples,
            ),
            Field::text(
                p,
                "permissions",
                "Permissions of finished jobs",
                &values.permissions,
            )
            .hint("Empty: leave the files as they are. For example 0775."),
            Field::select(
                p,
                "no_dupes",
                "Duplicates",
                &values.no_dupes,
                &[
                    ("off", "Add it"),
                    ("discard", "Discard it"),
                    ("pause", "Add it paused"),
                    ("fail", "Add it as a failure"),
                    ("tag", "Add it, labelled DUPLICATE"),
                ],
            ),
        ]),
        keep: Field::select(
            p,
            "retention",
            "Keep",
            &values.retention,
            &[
                ("all", "Every job"),
                ("days", "Last N days"),
                ("number", "Last N jobs"),
            ],
        )
        .with_error(errors),
        keep_count,
    }
}

#[derive(Template)]
#[template(path = "settings_downloads.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    fields: Fields,
    errors: Vec<String>,
    changed: bool,
    save: String,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<Edited>,
) -> Response<Body> {
    let frame = Frame::of(visit, "downloads").await;
    let own = Values::of(&visit.snap.settings);
    let (values, shown, errors) = match &edited {
        Some(edited) => (&edited.values, &edited.shown, &edited.errors),
        None => (&own, &own, &NO_ERRORS),
    };
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            fields: fields(values, shown, errors),
            errors: errors.general.clone(),
            changed: errors.changed,
            save: format!("{}/settings/downloads/save", visit.base),
        }),
    )
}

/// A submit that comes back: what it sent, what its page was loaded with, and what was wrong.
struct Edited {
    values: Values,
    shown: Values,
    errors: Errors,
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    view(visit, chrome, StatusCode::OK, None).await
}

pub async fn run(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let values = Values::from_form(fields, "");
    let unchanged = Unchanged::of(fields);
    let shown = if fields.iter().any(|(name, _)| name.starts_with("was_")) {
        Values::from_form(fields, "was_")
    } else {
        Values::of(&visit.snap.settings)
    };
    let refuse = |errors: Errors| {
        let edited = Edited {
            values: values.clone(),
            shown: shown.clone(),
            errors: errors.in_words(),
        };
        async move {
            view(
                visit,
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(edited),
            )
            .await
        }
    };
    let (change, mut errors) = match check(&values) {
        Ok(change) => (Some(change), Errors::default()),
        Err(errors) => (None, errors),
    };
    let now = Values::of(&visit.snap.settings);
    if values.work_dir != now.work_dir
        && !unchanged.all(&["work_dir"])
        && work_dir_in_use(visit.app.store()).await
    {
        errors.field("work_dir", WORK_DIR_IN_USE);
    }
    if values.watch_dir != now.watch_dir
        && !unchanged.all(&["watch_dir"])
        && !values.watch_dir.is_empty()
        && let Some(message) = watch_dir_problem(visit.app.writer(), &values.watch_dir).await
    {
        errors.field("watch_dir", message);
    }
    let Some(change) = change.filter(|_| errors.is_empty()) else {
        return refuse(errors).await;
    };
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            let now = file.settings().clone();
            file.edit(|document| apply(document, &change, &now, &unchanged))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, "", &KEYS) {
        Saved::Done => done_at(visit, "/settings/downloads", None, &Done::Saved),
        Saved::Stale => refuse(Errors::one("The settings changed. Reload the page.")).await,
        Saved::Failed(errors) => refuse(errors).await,
    }
}

#[cfg(test)]
mod tests {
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
        let before = settings(text);
        let mut doc: DocumentMut = "[web]\n# keep\nlisten = \"0.0.0.0:7272\"\n"
            .parse()
            .unwrap();
        apply(
            &mut doc,
            &check(&values).unwrap(),
            &Settings::default(),
            &Unchanged::default(),
        );
        let again = settings(&doc.to_string());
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
        assert_eq!(again.downloads.permissions, before.downloads.permissions);
        assert_eq!(again.downloads.no_dupes, before.downloads.no_dupes);
        assert_eq!(
            again.downloads.history_retention,
            before.downloads.history_retention
        );
        assert_eq!(
            again.downloads.default_pp,
            Settings::default().downloads.default_pp,
            "the form does not write the level of a job with no category"
        );
        assert!(doc.to_string().contains("[web]\n# keep\nlisten"));
    }

    #[test]
    fn an_empty_field_takes_its_key_out_and_what_is_as_it_was_is_not_touched() {
        let text = "work_dir = \"/w\"\nrate_limit = \"1MB/s\"\n[downloads]\ncomplete_dir = \"c\"\nwatch_dir = \"w\"\ndefault_pp = 1\nhistory_retention = \"days:3\"\n# comment\n";
        let mut doc: DocumentMut = text.parse().unwrap();
        let values = Values::of(&Settings::default());
        let change = check(&values).unwrap();
        apply(&mut doc, &change, &settings(text), &Unchanged::default());
        let out = doc.to_string();
        for key in [
            "work_dir",
            "rate_limit",
            "complete_dir",
            "watch_dir",
            "no_dupes",
        ] {
            assert!(!out.contains(key), "{key}: {out}");
        }
        assert!(
            out.contains("default_pp = 1"),
            "a key the form does not know stays: {out}"
        );
        assert!(
            out.contains("history_retention = \"all\""),
            "a key that was there is set, not left: {out}"
        );
        assert!(out.contains("# comment"));

        let bare = "# only a comment\n";
        let mut doc: DocumentMut = bare.parse().unwrap();
        apply(
            &mut doc,
            &check(&values).unwrap(),
            &settings(bare),
            &Unchanged::default(),
        );
        assert_eq!(doc.to_string(), bare, "nothing changed, nothing written");
    }

    #[test]
    fn a_value_is_compared_as_the_file_reads_it_and_only_a_different_one_is_written() {
        let text = "[downloads]\nbandwidth_max = \"50MiB/s\"  # line\ndownload_free = \"1 GiB\"\npermissions = \"775\"\n";
        let mut values = Values::of(&settings(text));
        assert_eq!(values.bandwidth_max, "50MiB/s");
        assert_eq!(values.download_free, "1GiB");
        assert_eq!(values.permissions, "0775");
        let mut doc: DocumentMut = text.parse().unwrap();
        apply(
            &mut doc,
            &check(&values).unwrap(),
            &settings(text),
            &Unchanged::default(),
        );
        assert_eq!(doc.to_string(), text);
        "52428800/s".clone_into(&mut values.bandwidth_max);
        apply(
            &mut doc,
            &check(&values).unwrap(),
            &settings(text),
            &Unchanged::default(),
        );
        assert_eq!(doc.to_string(), text, "the same rate, in other words");
        "60MiB/s".clone_into(&mut values.bandwidth_max);
        apply(
            &mut doc,
            &check(&values).unwrap(),
            &settings(text),
            &Unchanged::default(),
        );
        assert_eq!(
            doc.to_string(),
            text.replace("50MiB/s", "60MiB/s"),
            "the comment stays"
        );
    }

    #[test]
    fn every_field_that_is_wrong_is_said_in_one_answer() {
        let mut values = Values::of(&Settings::default());
        values.rate_limit = "fast".into();
        values.bandwidth_max = "100Mbps".into();
        values.download_free = "10 gigs".into();
        values.permissions = "rwx".into();
        values.no_dupes = "explode".into();
        values.retention = "days".into();
        let errors = check(&values).unwrap_err();
        for name in [
            "rate_limit",
            "bandwidth_max",
            "download_free",
            "permissions",
            "no_dupes",
            "retention_count",
        ] {
            assert!(errors.of(name).is_some(), "{name}");
        }
        let words = errors.in_words();
        assert_eq!(
            words.of("rate_limit").unwrap(),
            "Write a speed like 50MB/s."
        );
        assert!(!words.of("download_free").unwrap().contains('`'));
        values.rate_limit = String::new();
        values.bandwidth_max = String::new();
        values.download_free = String::new();
        values.permissions = String::new();
        values.no_dupes = "off".into();
        values.retention = "forever".into();
        assert!(check(&values).unwrap_err().of("retention").is_some());
    }

    #[test]
    fn a_field_left_as_the_page_showed_it_is_not_written_though_the_file_moved_since() {
        let loaded = Settings::default();
        let mut form: Vec<(String, String)> = Vec::new();
        let shown = Values::of(&loaded);
        let mut sent = shown.clone();
        "0775".clone_into(&mut sent.permissions);
        "days".clone_into(&mut sent.retention);
        "3".clone_into(&mut sent.retention_count);
        for (name, was, now) in [
            ("rate_limit", &shown.rate_limit, &sent.rate_limit),
            ("permissions", &shown.permissions, &sent.permissions),
            ("no_dupes", &shown.no_dupes, &sent.no_dupes),
            ("retention", &shown.retention, &sent.retention),
            (
                "retention_count",
                &shown.retention_count,
                &sent.retention_count,
            ),
        ] {
            form.push((name.to_owned(), now.clone()));
            form.push((format!("was_{name}"), was.clone()));
        }
        let text = "rate_limit = \"5MB/s\"\n[downloads]\nno_dupes = \"fail\"\n";
        let mut doc: DocumentMut = text.parse().unwrap();
        apply(
            &mut doc,
            &check(&Values::from_form(&form, "")).unwrap(),
            &settings(text),
            &Unchanged::of(&form),
        );
        assert_eq!(
            doc.to_string(),
            "rate_limit = \"5MB/s\"\n[downloads]\nno_dupes = \"fail\"\npermissions = \"0775\"\nhistory_retention = \"days:3\"\n",
            "the limit and the duplicates set since stay, and the two fields changed are written"
        );
    }

    #[test]
    fn the_form_is_checked_for_its_choices_and_the_count() {
        let mut values = Values::of(&Settings::default());
        values.no_dupes = "explode".into();
        values.retention = "days".into();
        let errors = check(&values).unwrap_err();
        assert!(errors.of("no_dupes").is_some());
        assert!(errors.of("retention_count").is_some());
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
