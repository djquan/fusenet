//! Settings, Import through the real binary: the upload, the preview, the import, and what is
//! done with the file between them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::{Path, PathBuf};

use support::sab::multipart;
use support::serve::{Req, Resp, fusenet};
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, stack};

fn config(stack: &Stack) -> String {
    std::fs::read_to_string(&stack.serve.config).unwrap()
}

/// What htmx sends for a button: the token in its header, and the form's fields.
async fn press(stack: &Stack, visit: &Visit, path: &str, fields: &[(&str, &str)]) -> Resp {
    stack
        .serve
        .send(&visit.htmx(stack, path).form(fields))
        .await
}

/// A form post of a browser: the cookie, the same origin and the token in the `csrf` field.
async fn post(stack: &Stack, visit: &Visit, path: &str, fields: &[(&str, &str)]) -> Resp {
    let mut all: Vec<(&str, &str)> = vec![("csrf", &visit.token)];
    all.extend_from_slice(fields);
    let request = Req::post(path)
        .cookie(&visit.session)
        .header("Origin", &format!("http://{}", stack.serve.addr))
        .form(&all);
    stack.serve.send(&request).await
}

/// The text of the error under the field with this id, as the page printed it.
fn error_of(html: &str, id: &str) -> Option<String> {
    let marker = format!("<span class=\"field-error\" id=\"{id}-note\">");
    let rest = html.split(&marker).nth(1)?;
    Some(rest.split("</span>").next().unwrap().to_owned())
}

async fn page(stack: &Stack, visit: &Visit, path: &str) -> String {
    let response = stack.serve.send(&visit.get(path)).await;
    assert_eq!(response.status, 200, "{path}");
    response.text()
}

fn table(stack: &Stack) -> toml::Table {
    config(stack).parse().unwrap()
}

fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let at = html
        .find(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("no element {id}"));
    let start = html[..at].rfind('<').unwrap();
    let tag: String = html[start + 1..]
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
    let rest = &html[start..];
    let end = rest
        .find(&format!("</{tag}>"))
        .unwrap_or_else(|| panic!("element {id} is never closed"));
    &rest[..end]
}

async fn signed_in(name: &str, no_server: bool, extra: &str) -> (Stack, Visit) {
    let stack = stack(name, no_server, extra).await;
    let visit = Visit::another(&stack, "/settings/servers").await;
    (stack, visit)
}

const INI: &str = "../../fixtures/import/sabnzbd/sabnzbd.ini";
const BACKUP: &str =
    "../../fixtures/import/prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip";

fn fixture(relative: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)).unwrap()
}

/// What the Import page's script sends for a file: a multipart body, the token in its header.
async fn upload(stack: &Stack, visit: &Visit, name: &str, bytes: &[u8]) -> Resp {
    let request = multipart("/settings/import/upload", &[("file", name, bytes)], &[])
        .cookie(&visit.session)
        .header("Origin", &format!("http://{}", stack.serve.addr))
        .header("X-CSRF-Token", &visit.token)
        .header("HX-Request", "true");
    stack.serve.send(&request).await
}

/// The one-time token a preview carries in its hidden field.
fn token_of(html: &str) -> String {
    let at = html
        .find("name=\"upload\" value=\"")
        .unwrap_or_else(|| panic!("no upload token in {html}"))
        + "name=\"upload\" value=\"".len();
    html[at..].split('"').next().unwrap().to_owned()
}

fn staged(stack: &Stack) -> Vec<String> {
    let dir = stack.serve.data_dir().join("import");
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// (kind, name) of each line under the heading that starts with `heading`: `Would import` or
/// `Not imported`.
fn listed(html: &str, heading: &str) -> Vec<(String, String)> {
    let rest = html
        .split(&format!("<h3>{heading}"))
        .nth(1)
        .unwrap_or_else(|| panic!("no {heading} in {html}"));
    let list = rest.split("</ul>").next().unwrap();
    list.split("<li")
        .skip(1)
        .map(|item| {
            let kind = item
                .split("class=\"chip\">")
                .nth(1)
                .unwrap()
                .split('<')
                .next()
                .unwrap();
            let name = item
                .split("class=\"step-subject\">")
                .nth(1)
                .unwrap()
                .split('<')
                .next()
                .unwrap();
            (kind.to_owned(), unescaped(name))
        })
        .collect()
}

fn unescaped(text: &str) -> String {
    text.replace("&#60;", "<")
        .replace("&#62;", ">")
        .replace("&#38;", "&")
        .replace("&#34;", "\"")
        .replace("&#39;", "'")
}

/// What the CLI's dry run said, and the copy of the config it ran on.
struct DryRun {
    would: Vec<(String, String)>,
    not: Vec<(String, String)>,
    config: PathBuf,
}

/// The lines `fusenet import <what> <source> --dry-run` prints under its two headings, run on a
/// copy of the server's own config, which it cannot reach.
fn cli_dry_run(stack: &Stack, what: &str, source: &str, replace: bool) -> DryRun {
    let copy = stack.serve.scratch.root.join("cli-copy");
    std::fs::create_dir_all(&copy).unwrap();
    let text = std::fs::read_to_string(&stack.serve.config)
        .unwrap()
        .replace(&stack.serve.addr.to_string(), "127.0.0.1:1");
    std::fs::write(copy.join("config.toml"), text).unwrap();
    let secrets = stack.serve.data_dir().join("secrets.toml");
    if secrets.exists() {
        std::fs::copy(&secrets, copy.join("secrets.toml")).unwrap();
    }
    let config = copy.join("config.toml");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(source);
    let mut args = vec![
        "import",
        what,
        source.to_str().unwrap(),
        "--config",
        config.to_str().unwrap(),
        "--dry-run",
    ];
    if replace {
        args.push("--replace");
    }
    let output = fusenet(&args, None, &stack.serve.scratch.root);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let (mut would, mut not) = (Vec::new(), Vec::new());
    let mut into = &mut would;
    for line in text.lines() {
        if line.starts_with("Would import") {
            into = &mut would;
        } else if line.starts_with("Not imported") {
            into = &mut not;
        } else if let Some(item) = line.strip_prefix("  ") {
            let (kind, rest) = item.split_at(9);
            let name = rest.trim().split(": ").next().unwrap();
            into.push((kind.trim().to_owned(), name.to_owned()));
        }
    }
    DryRun { would, not, config }
}

fn sorted(mut lines: Vec<(String, String)>) -> Vec<(String, String)> {
    lines.sort();
    lines
}

/// What the CLI imports from the fixture `sabnzbd.ini` and the page does not: `scripts_dir` and a
/// category's script are set only in `config.toml`, and `watch_dir` and the category `software`
/// name a folder that is not there.
const CLI_ONLY: [(&str, &str); 3] = [
    ("setting", "scripts_dir"),
    ("setting", "watch_dir"),
    ("category", "software"),
];

/// What the page calls an item the CLI names by a key of `config.toml`.
const PAGE_NAMES: [(&str, &str, &str); 16] = [
    ("setting", "work_dir", "Downloads in progress"),
    ("setting", "complete_dir", "Finished downloads"),
    ("setting", "watch_dir", "Watched folder"),
    ("setting", "scripts_dir", "Scripts folder"),
    ("setting", "rate_limit", "Speed limit"),
    ("setting", "bandwidth_max", "Line speed"),
    ("setting", "download_free", "Keep disk free"),
    ("setting", "permissions", "Permissions of finished jobs"),
    ("setting", "no_dupes", "Duplicates"),
    ("setting", "history_retention", "History"),
    ("key", "api_key", "API key"),
    ("key", "nzb_key", "NZB key"),
    ("key", "feed_key", "Feed key"),
    ("key", "prowlarr_api_key", "Prowlarr API key"),
    ("password", "web login", "Password"),
    ("category", "*", "Default"),
];

/// The CLI's lines with the names the page gives them.
fn page_names(lines: Vec<(String, String)>) -> Vec<(String, String)> {
    let renamed = lines.into_iter().map(|(kind, name)| {
        let shown = PAGE_NAMES
            .iter()
            .find(|(k, cli, _)| *k == kind && *cli == name)
            .map_or(name, |(.., page)| (*page).to_owned());
        (kind, shown)
    });
    sorted(renamed.collect())
}

/// The CLI's two lists as the page shows them.
fn as_the_page(
    would: Vec<(String, String)>,
    mut not: Vec<(String, String)>,
) -> [Vec<(String, String)>; 2] {
    let cli_only = |line: &(String, String)| CLI_ONLY.contains(&(line.0.as_str(), line.1.as_str()));
    not.extend(would.iter().filter(|line| cli_only(line)).cloned());
    for category in ["audio", "movies"] {
        not.push(("setting".to_owned(), format!("script of {category}")));
    }
    let would = would.into_iter().filter(|line| !cli_only(line)).collect();
    [page_names(would), page_names(not)]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_import_page_has_the_upload_form_and_its_tab_and_no_stub() {
    let (stack, visit) = signed_in("import-page", false, "").await;
    let html = page(&stack, &visit, "/settings/import").await;
    assert!(!html.contains("not built yet"));
    assert!(html.contains("href=\"/settings/import\" aria-current=\"page\""));
    let form = section(&html, "import-form");
    assert!(form.contains("enctype=\"multipart/form-data\""), "{form}");
    assert!(form.contains("type=\"file\"") && form.contains("name=\"file\""));
    assert!(!html.contains("NZBGet"), "nothing supports NZBGet");
    assert!(
        !html.contains("class=\"lede\""),
        "no paragraph of usage text under the heading"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sabnzbd_ini_shows_the_lists_the_cli_dry_run_prints_and_writes_nothing() {
    let (stack, visit) = signed_in("import-ini-preview", false, "").await;
    let before = config(&stack);
    let DryRun { would, not, .. } = cli_dry_run(&stack, "sabnzbd", INI, false);
    assert!(!would.is_empty() && !not.is_empty());
    let [would, not] = as_the_page(would, not);

    let answer = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI)).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let html = answer.text();
    assert_eq!(sorted(listed(&html, "Would import")), would);
    assert_eq!(sorted(listed(&html, "Not imported")), not);
    assert!(html.contains(&format!(
        "<h3>Would import {}",
        listed(&html, "Would import").len()
    )));
    assert!(
        html.contains("name=\"replace_categories\""),
        "the box that replaces what differs"
    );
    assert!(html.contains("Replace what differs"));
    assert!(
        !html.contains("--replace"),
        "the page's own words, not the CLI's flag"
    );
    assert!(html.contains(">Import</button>"));
    assert_eq!(config(&stack), before, "a preview writes nothing");
    assert_eq!(staged(&stack).len(), 1, "the bytes wait under a token");
    assert_eq!(staged(&stack)[0], token_of(&html));
    for secret in ["hunter2", "0123456789abcdef0123456789abcdef"] {
        assert!(!html.contains(secret), "{secret} is on the page");
    }
    assert!(
        !html.contains(&stack.serve.data_dir().display().to_string()),
        "no path of the server's is on the page"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn import_writes_the_config_the_cli_writes_and_removes_the_upload_and_a_second_use_is_refused()
 {
    let (stack, visit) = signed_in("import-ini-apply", false, "").await;
    let copy = cli_dry_run(&stack, "sabnzbd", INI, false).config;
    let html = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    let token = token_of(&html);
    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token)],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());
    let report = done.text();
    assert!(report.contains("<h3>Imported "), "{report}");
    assert!(!report.contains("Would import"));
    assert!(
        staged(&stack).is_empty(),
        "the upload is removed: {:?}",
        staged(&stack)
    );

    let output = fusenet(
        &[
            "import",
            "sabnzbd",
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(INI)
                .to_str()
                .unwrap(),
            "--config",
            copy.to_str().unwrap(),
        ],
        None,
        &stack.serve.scratch.root,
    );
    assert!(output.status.success(), "{output:?}");
    let ours = table(&stack);
    let theirs: toml::Table = std::fs::read_to_string(&copy).unwrap().parse().unwrap();
    let strip = |mut table: toml::Table| {
        if let Some(web) = table.get_mut("web").and_then(|web| web.as_table_mut()) {
            web.remove("listen");
        }
        table
    };
    let mut theirs = strip(theirs);
    for key in ["scripts_dir", "watch_dir"] {
        theirs["downloads"]
            .as_table_mut()
            .unwrap()
            .remove(key)
            .unwrap_or_else(|| panic!("the CLI imports {key}"));
    }
    let categories = theirs["category"].as_array_mut().unwrap();
    categories.retain(|category| category["name"].as_str() != Some("software"));
    for category in categories.iter_mut() {
        category.as_table_mut().unwrap().remove("script");
    }
    assert_eq!(
        strip(ours),
        theirs,
        "the page and the CLI make the same file, but for what the CLI alone imports"
    );
    let servers = page(&stack, &visit, "/settings/servers").await;
    assert!(servers.contains("Primary"), "the imported server is live");

    let again = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token)],
    )
    .await;
    assert_eq!(again.status, 422, "{}", again.text());
    assert!(again.text().contains("already"), "{}", again.text());
    let after = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[("upload", &token)],
    )
    .await;
    assert_eq!(after.status, 422);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_imports_no_script_and_checks_a_category_folder_as_settings_categories_does() {
    let (stack, visit) = signed_in("import-scripts", false, "").await;
    let data = stack.serve.data_dir().display().to_string();
    let ini = format!(
        "[misc]\nscript_dir = /usr/bin\n[categories]\n[[pwn]]\nname = pwn\ndir = pwn\nscript = python3\n[[own]]\nname = own\ndir = {data}\n"
    );
    let preview = upload(&stack, &visit, "sabnzbd.ini", ini.as_bytes()).await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let html = preview.text();
    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token_of(&html))],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());

    let written = table(&stack);
    let downloads = written.get("downloads").and_then(|d| d.as_table());
    assert!(
        downloads.is_none_or(|d| !d.contains_key("scripts_dir")),
        "scripts_dir is set only in config.toml: {written:?}"
    );
    let categories = written["category"].as_array().unwrap();
    let named = |name: &str| {
        categories
            .iter()
            .find(|category| category["name"].as_str() == Some(name))
    };
    let pwn = named("pwn").expect("the category is imported");
    assert!(
        pwn.get("script").is_none(),
        "a category's script is set only in config.toml: {pwn:?}"
    );
    assert!(
        named("own").is_none(),
        "a folder in the data directory is refused as Settings, Categories refuses it"
    );

    let not_imported = [
        ("setting".to_owned(), "Scripts folder".to_owned()),
        ("setting".to_owned(), "script of pwn".to_owned()),
        ("category".to_owned(), "own".to_owned()),
    ];
    for report in [&html, &done.text()] {
        let not = listed(report, "Not imported");
        for item in &not_imported {
            assert!(not.contains(item), "{item:?} not in {not:?}");
        }
        let text = unescaped(report);
        assert!(text.contains("Set only in config.toml."), "{text}");
        assert!(text.contains("fusenet's own data folder"), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_replace_a_category_folder_that_would_not_be_written_is_not_checked() {
    let (stack, visit) = signed_in(
        "import-kept-folder",
        false,
        "\n[[category]]\nname = \"tv\"\ndir = \"shows\"\n",
    )
    .await;
    let data = stack.serve.data_dir().display().to_string();
    let ini = format!("[categories]\n[[tv]]\nname = tv\ndir = {data}\n");
    let uploaded = upload(&stack, &visit, "sabnzbd.ini", ini.as_bytes()).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    let token = token_of(&uploaded.text());
    let keeping = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[("upload", token.as_str())],
    )
    .await;
    let replacing = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[("upload", token.as_str()), ("replace_categories", "on")],
    )
    .await;
    for (preview, why, not) in [
        (&keeping, "differs in folder", "fusenet's own data folder"),
        (&replacing, "fusenet's own data folder", "differs in folder"),
    ] {
        assert_eq!(preview.status, 200, "{}", preview.text());
        let html = preview.text();
        let not_imported = listed(&html, "Not imported");
        assert!(
            not_imported.contains(&("category".to_owned(), "tv".to_owned())),
            "{not_imported:?}"
        );
        let text = unescaped(&html);
        assert!(text.contains(why) && !text.contains(not), "{why}: {text}");
    }
}

/// A category folder is checked, by a file made in it and removed, only when the import would
/// write it. One the config already has, and one that differs without Replace, are not touched:
/// their modification time stays where the test put it.
#[tokio::test(flavor = "multi_thread")]
async fn the_import_looks_into_no_category_folder_it_would_not_write() {
    let (stack, visit) = signed_in(
        "import-untouched-folders",
        false,
        "\n[[category]]\nname = \"movies\"\ndir = \"films\"\n",
    )
    .await;
    let kept = stack.serve.scratch.root.join("kept-shows");
    let other = stack.serve.scratch.root.join("other-films");
    std::fs::create_dir(&kept).unwrap();
    std::fs::create_dir(&other).unwrap();
    let (kept, other) = (kept.to_str().unwrap(), other.to_str().unwrap());
    let first = format!("[categories]\n[[shows]]\nname = shows\ndir = {kept}\n");
    let uploaded = upload(&stack, &visit, "sabnzbd.ini", first.as_bytes()).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token_of(&uploaded.text()))],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());
    let written = table(&stack);
    let shows = written["category"]
        .as_array()
        .unwrap()
        .iter()
        .find(|category| category["name"].as_str() == Some("shows"))
        .expect("the category is imported");
    assert_eq!(shows["dir"].as_str(), Some(kept));

    let long_ago =
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    for dir in [kept, other] {
        std::fs::File::open(dir)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
    }
    let before = config(&stack);
    let second = format!(
        "[categories]\n[[shows]]\nname = shows\ndir = {kept}\n[[movies]]\nname = movies\ndir = {other}\n"
    );
    let uploaded = upload(&stack, &visit, "sabnzbd.ini", second.as_bytes()).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    let token = token_of(&uploaded.text());
    let preview = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[("upload", token.as_str())],
    )
    .await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", token.as_str())],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(config(&stack), before, "nothing is written");
    for dir in [kept, other] {
        let modified = std::fs::metadata(dir).unwrap().modified().unwrap();
        assert_eq!(modified, long_ago, "{dir} was written into");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_checks_the_work_and_watched_folders_as_settings_downloads_does() {
    let (stack, visit) = signed_in("import-folders", false, "").await;
    let work = stack.serve.scratch.root.join("other-work");
    let work = work.to_str().unwrap();
    let missing = stack.serve.scratch.root.join("no/such/watch");
    let missing = missing.to_str().unwrap();
    stack.call("mode=pause").await;
    stack.add("Waiting.Job").await;
    let before = config(&stack);

    let refused = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("work_dir", work),
            ("watch_dir", missing),
            ("no_dupes", "off"),
            ("retention", "all"),
        ],
    )
    .await;
    assert_eq!(refused.status, 422);
    let said = |id: &str| unescaped(&error_of(&refused.text(), id).unwrap());
    let (said_work, said_watch) = (said("d-work_dir"), said("d-watch_dir"));

    let ini = format!("[misc]\ndownload_dir = {work}\ndirscan_dir = {missing}\n");
    let uploaded = upload(&stack, &visit, "sabnzbd.ini", ini.as_bytes()).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    let token = token_of(&uploaded.text());
    // Replace what differs: the config has a work_dir of its own.
    let replacing = [("upload", token.as_str()), ("replace_folders", "on")];
    let preview = press(&stack, &visit, "/settings/import/preview", &replacing).await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let html = preview.text();
    let done = press(&stack, &visit, "/settings/import/apply", &replacing).await;
    assert_eq!(done.status, 200, "{}", done.text());
    let after = config(&stack);
    assert!(
        after == before,
        "what Settings, Downloads refuses is not written: {}",
        after
            .lines()
            .filter(|line| line.contains("_dir"))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    for report in [&html, &done.text()] {
        let not = listed(report, "Not imported");
        for label in ["Downloads in progress", "Watched folder"] {
            assert!(
                not.contains(&("setting".to_owned(), label.to_owned())),
                "{label} not in {not:?}"
            );
        }
        let text = unescaped(report);
        assert!(text.contains(&said_work), "{said_work}: {text}");
        assert!(text.contains(&said_watch), "{said_watch}: {text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prowlarr_backup_zip_imports_through_the_page_and_leaves_nothing_behind() {
    let (stack, visit) = signed_in("import-zip", false, "").await;
    let DryRun { would, not, .. } = cli_dry_run(&stack, "prowlarr", BACKUP, false);
    let answer = upload(&stack, &visit, "backup.zip", &fixture(BACKUP)).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let html = answer.text();
    assert_eq!(sorted(listed(&html, "Would import")), page_names(would));
    assert_eq!(sorted(listed(&html, "Not imported")), page_names(not));
    let token = token_of(&html);
    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token)],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());
    let ids: Vec<i64> = table(&stack)["indexer"]
        .as_array()
        .unwrap()
        .iter()
        .map(|indexer| indexer["id"].as_integer().unwrap())
        .collect();
    assert_eq!(ids, [1, 3, 4], "the indexers keep their numbers");
    assert!(staged(&stack).is_empty(), "{:?}", staged(&stack));
    let leftovers: Vec<String> = std::fs::read_dir(stack.serve.data_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("fusenet-import"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn replace_what_differs_lists_the_replaced_and_changing_the_password_keeps_this_browser_in() {
    let (stack, visit) = signed_in("import-replace", false, "").await;
    let first = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token_of(&first))],
    )
    .await;
    let changed = config(&stack).replace("connections = 30", "connections = 12");
    assert!(changed.contains("connections = 12"), "{changed}");
    std::fs::write(&stack.serve.config, changed).unwrap();
    stack.serve.reload().await;

    let html = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    let token = token_of(&html);
    let not = cli_dry_run(&stack, "sabnzbd", INI, false).not;
    assert!(
        listed(&html, "Not imported")
            .iter()
            .any(|(kind, name)| kind == "server" && name == "Primary"),
        "a server that differs is left alone: {not:?}"
    );
    assert!(
        html.contains("Replace what differs"),
        "the way to use the imported values"
    );

    let with = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[
            ("upload", &token),
            ("replace_secrets", "on"),
            ("replace_sources", "on"),
        ],
    )
    .await;
    assert_eq!(with.status, 200, "{}", with.text());
    let with = with.text();
    assert!(
        listed(&with, "Would import")
            .iter()
            .any(|(kind, name)| kind == "server" && name == "Primary"),
        "{with}"
    );
    assert!(
        with.contains("checked"),
        "the box stays ticked in the preview it made"
    );
    assert!(
        with.contains("hx-confirm=\"Replace"),
        "replacing asks first: {with}"
    );
    assert!(
        with.to_lowercase().contains("other browsers"),
        "a password or key that changes is said: {with}"
    );

    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[
            ("upload", &token),
            ("replace_secrets", "on"),
            ("replace_sources", "on"),
        ],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert!(config(&stack).contains("connections = 30"));
    assert!(
        done.header("hx-redirect")
            .unwrap_or_default()
            .ends_with("/settings/import?done=1"),
        "{:?}",
        done.headers
    );
    let renewed = done
        .session_cookie()
        .expect("this browser gets a new session");
    let old = stack.serve.send(&visit.get("/settings/import")).await;
    assert_eq!(old.status, 303, "the old session ended with the password");
    let fresh = stack
        .serve
        .send(&Req::get("/settings/import?done=1").cookie(&renewed))
        .await;
    assert_eq!(fresh.status, 200);
    assert!(
        fresh.text().contains("id=\"import-done\""),
        "{}",
        fresh.text()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_not_what_it_says_is_refused_in_words_and_leaves_nothing_staged() {
    let (stack, visit) = signed_in("import-refused", false, "").await;
    let png = [
        b"\x89PNG\r\n\x1a\n".as_slice(),
        &[0u8, 159, 146, 150].repeat(900),
    ]
    .concat();
    for (name, bytes) in [
        ("sabnzbd.ini", [0u8, 159, 146, 150, 1, 2, 3].repeat(900)),
        ("notes.txt", b"Remember the milk.\n".to_vec()),
        ("screenshot.png", png),
    ] {
        let refused = upload(&stack, &visit, name, &bytes).await;
        assert_eq!(refused.status, 422, "{name}: {}", refused.text());
        assert_eq!(
            refused.text(),
            "This is not a sabnzbd.ini or a Prowlarr backup.",
            "{name}"
        );
    }

    let climbing =
        support::stored_zip::stored_zip(&[support::stored_zip::Entry::new("../evil", b"x")]);
    let zip = upload(&stack, &visit, "backup.zip", &climbing).await;
    assert_eq!(zip.status, 422, "{}", zip.text());
    assert!(zip.text().contains("outside a folder"), "{}", zip.text());

    let not_prowlarr =
        support::stored_zip::stored_zip(&[support::stored_zip::Entry::new("readme.txt", b"x")]);
    let zip = upload(&stack, &visit, "backup.zip", &not_prowlarr).await;
    assert_eq!(zip.status, 422);
    assert!(
        !zip.text().contains("import/"),
        "the staged path is not in an answer: {}",
        zip.text()
    );
    assert!(staged(&stack).is_empty(), "{:?}", staged(&stack));
    let leftovers = std::fs::read_dir(stack.serve.data_dir().join("import"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(leftovers, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_over_the_cap_is_refused_and_a_hostile_name_is_text_and_never_a_path() {
    let (stack, visit) = signed_in("import-cap", false, "").await;
    let big = vec![b'a'; (100 << 20) + 1];
    let over = upload(&stack, &visit, "sabnzbd.ini", &big).await;
    assert_eq!(over.status, 413, "{}", over.text());
    assert!(staged(&stack).is_empty(), "{:?}", staged(&stack));

    let name = format!("{HOSTILE}../../../etc/x.ini");
    let ok = upload(&stack, &visit, &name, &fixture(INI)).await;
    assert_eq!(ok.status, 200, "{}", ok.text());
    let html = ok.text();
    assert!(!html.contains("<img"), "a file name is text");
    assert!(html.contains(HOSTILE_ESCAPED), "{html}");
    let kept = staged(&stack);
    assert_eq!(kept.len(), 1);
    assert!(
        kept[0].len() == 32 && kept[0].bytes().all(|b| b.is_ascii_hexdigit()),
        "the file is named by its token and nothing the client said: {kept:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_is_not_one_this_server_gave_touches_nothing() {
    let (stack, visit) = signed_in("import-token", false, "").await;
    let before = config(&stack);
    for token in [
        "../config.toml",
        "..%2Fconfig.toml",
        "/etc/passwd",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdef0",
        "0123456789ABCDEF0123456789ABCDEF",
        "",
    ] {
        for path in [
            "/settings/import/preview",
            "/settings/import/apply",
            "/settings/import/cancel",
        ] {
            let answer = press(&stack, &visit, path, &[("upload", token)]).await;
            let wanted = if path.ends_with("/cancel") { 200 } else { 422 };
            assert_eq!(answer.status, wanted, "{path} {token:?}: {}", answer.text());
        }
    }
    assert_eq!(config(&stack), before);
    assert!(staged(&stack).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_removes_the_upload_and_every_post_needs_the_token_and_the_site() {
    let (stack, visit) = signed_in("import-gate", false, "").await;
    let html = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    let token = token_of(&html);
    let origin = format!("http://{}", stack.serve.addr);
    let body = fixture(INI);
    for (path, request) in [
        (
            "upload",
            multipart("/settings/import/upload", &[("file", "a.ini", &body)], &[]),
        ),
        (
            "preview",
            Req::post("/settings/import/preview").form(&[("upload", &token)]),
        ),
        (
            "apply",
            Req::post("/settings/import/apply").form(&[("upload", &token)]),
        ),
        (
            "cancel",
            Req::post("/settings/import/cancel").form(&[("upload", &token)]),
        ),
    ] {
        let no_token = request
            .clone()
            .cookie(&visit.session)
            .header("Origin", &origin);
        assert_eq!(stack.serve.send(&no_token).await.status, 403, "{path}");
        let elsewhere = request
            .clone()
            .cookie(&visit.session)
            .header("Origin", "http://evil.example")
            .header("X-CSRF-Token", &visit.token);
        assert_eq!(stack.serve.send(&elsewhere).await.status, 403, "{path}");
        let signed_out = request
            .header("Origin", &origin)
            .header("X-CSRF-Token", &visit.token);
        assert_ne!(stack.serve.send(&signed_out).await.status, 200, "{path}");
    }
    assert_eq!(
        staged(&stack),
        std::slice::from_ref(&token),
        "nothing was read or removed"
    );

    let cancelled = press(
        &stack,
        &visit,
        "/settings/import/cancel",
        &[("upload", &token)],
    )
    .await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.text());
    assert!(staged(&stack).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_says_when_it_changes_the_password_or_a_key_and_when_there_is_nothing_new() {
    let (stack, visit) = signed_in("import-nothing", false, "").await;
    let html = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    assert!(
        !html.to_lowercase().contains("other browsers"),
        "a password the config has is left alone, so nothing changes it"
    );
    let token = token_of(&html);
    press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token)],
    )
    .await;
    let again = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    assert!(
        again.contains("Nothing new") && again.contains("disabled"),
        "an import of what is there needs no button: {again}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_of_a_sabnzbd_ini_names_what_the_pages_of_settings_name_and_no_key() {
    let (stack, visit) = signed_in("import-words", false, "").await;
    let answer = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI)).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let html = answer.text();
    let preview = unescaped(section(&html, "import-preview"));
    assert!(!preview.contains('`'), "{preview}");
    for key in [
        "work_dir",
        "complete_dir",
        "watch_dir",
        "scripts_dir",
        "bandwidth_max",
        "download_free",
        "no_dupes",
        "history_retention",
        "number:500",
        "api_key",
        "nzb_key",
        "allowed_hosts",
        "--replace",
        "the config",
        "set-password",
    ] {
        assert!(!preview.contains(key), "{key} is on the page: {preview}");
    }
    let lines: Vec<(String, String)> =
        [listed(&html, "Would import"), listed(&html, "Not imported")].concat();
    assert!(
        lines.contains(&("category".to_owned(), "Default".to_owned())),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|(_, name)| name == "*"), "{lines:?}");
    for said in [
        "Downloads in progress",
        "Line speed",
        "50 MiB/s.",
        "Keep disk free",
        "10 GiB.",
        "Duplicates",
        "Add it paused.",
        "History",
        "Keep 500 jobs.",
        "API key",
        "Password",
        "Optional servers are not copied; fusenet has none.",
        "You have another password.",
    ] {
        assert!(preview.contains(said), "no {said} in {preview}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_config_holds_already_is_said_so_and_what_differs_is_named_as_the_page_names_it() {
    let (stack, visit) = signed_in("import-same", false, "").await;
    let first = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    let done = press(
        &stack,
        &visit,
        "/settings/import/apply",
        &[("upload", &token_of(&first))],
    )
    .await;
    assert_eq!(done.status, 200, "{}", done.text());
    let changed = config(&stack).replace("connections = 30", "connections = 12");
    std::fs::write(&stack.serve.config, changed).unwrap();
    assert_eq!(stack.serve.reload().await.status, 200);

    let again = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    let preview = unescaped(section(&again, "import-preview"));
    assert!(preview.contains("Already the same."), "{preview}");
    assert!(
        preview.contains("Yours differs in connections."),
        "{preview}"
    );
    let replacing = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[("upload", &token_of(&again)), ("replace_sources", "on")],
    )
    .await
    .text();
    assert!(
        unescaped(&replacing).contains("Takes the imported connections."),
        "{replacing}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_replace_ticked_the_question_names_the_password_and_the_key_it_changes() {
    let (stack, visit) = signed_in("import-confirm", false, "").await;
    let html = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    assert!(
        !unescaped(&html).contains("your fusenet password"),
        "Password and keys starts unticked: {html}"
    );
    let with = press(
        &stack,
        &visit,
        "/settings/import/preview",
        &[("upload", &token_of(&html)), ("replace_secrets", "on")],
    )
    .await
    .text();
    let question = unescaped(
        with.split("hx-confirm=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("no question in {with}")),
    );
    assert!(
        question.starts_with("Replace what differs? This changes "),
        "{question}"
    );
    for named in [
        "your fusenet password to SABnzbd's",
        "the API key apps use",
        "the NZB key apps use",
    ] {
        assert!(question.contains(named), "{named} not in {question}");
    }
    let preview = unescaped(section(&with, "import-preview"));
    assert!(
        preview.contains("Replaces your fusenet password."),
        "{preview}"
    );
    assert!(
        preview.contains("Replaces the key you have, which apps may use."),
        "{preview}"
    );
}

/// Whether the box `name` is on the page, and ticked.
fn ticked(html: &str, name: &str) -> Option<bool> {
    let at = html.find(&format!("name=\"{name}\""))?;
    let start = html[..at].rfind('<')?;
    let tag = &html[start..start + html[start..].find('>')?];
    Some(tag.contains(" checked"))
}

#[tokio::test(flavor = "multi_thread")]
async fn each_kind_of_setting_has_its_own_replace_box_and_every_box_starts_unticked() {
    let (stack, visit) = signed_in("import-groups", false, "").await;
    let html = upload(&stack, &visit, "sabnzbd.ini", &fixture(INI))
        .await
        .text();
    let form = section(&html, "import-preview");
    for (name, label, state) in [
        ("replace_secrets", "Password and keys", Some(false)),
        ("replace_folders", "Folders", Some(false)),
        ("replace_categories", "Categories", Some(false)),
        ("replace_sources", "Servers, indexers and apps", None),
    ] {
        assert_eq!(ticked(form, name), state, "{name}: {form}");
        assert_eq!(
            form.contains(&format!("> {label}</label>")),
            state.is_some(),
            "{label}"
        );
    }
    assert!(form.contains("Replace what differs"), "{form}");

    let before = table(&stack);
    let token = token_of(&html);
    let only_categories = [("upload", token.as_str()), ("replace_categories", "on")];
    let preview = press(&stack, &visit, "/settings/import/preview", &only_categories)
        .await
        .text();
    assert_eq!(ticked(&preview, "replace_categories"), Some(true));
    assert_eq!(ticked(&preview, "replace_folders"), Some(false));
    assert_eq!(ticked(&preview, "replace_secrets"), Some(false));
    let question = unescaped(&preview);
    assert!(
        question.contains("This changes the category movies and the category tv."),
        "{question}"
    );
    let done = press(&stack, &visit, "/settings/import/apply", &only_categories).await;
    assert_eq!(done.status, 200, "{}", done.text());
    let after = table(&stack);
    for (table_name, key) in [
        ("web", "password_hash"),
        ("web", "api_key"),
        ("web", "nzb_key"),
    ] {
        assert_eq!(
            after[table_name].get(key),
            before[table_name].get(key),
            "{key} stays"
        );
    }
    assert_eq!(
        after.get("work_dir"),
        before.get("work_dir"),
        "the folders stay"
    );
    let dir_of = |table: &toml::Table, name: &str| {
        table["category"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"].as_str() == Some(name))
            .map(|c| c["dir"].as_str().unwrap_or_default().to_owned())
    };
    assert_ne!(
        dir_of(&after, "movies"),
        dir_of(&before, "movies"),
        "the categories are SABnzbd's"
    );
    assert!(
        stack
            .serve
            .send(&visit.get("/settings/import"))
            .await
            .status
            == 200,
        "no password or key changed, so this browser is still in"
    );
}
