//! Every sentence the UI says to its reader, pinned in `tests/ui_prose.txt`: the text of each
//! hint, note, empty state and paragraph, each placeholder and each tooltip, on every page in the
//! states a test reaches cheaply. A sentence that is added or changed fails this test until it is
//! blessed with `FUSENET_BLESS=1`, so it lands in the diff of that file, where a reviewer sees it.
//! The operator wants no usage text where the page already makes things obvious; the file is
//! where that is checked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use fusenet_testserver::{FakeMovie, FakeShow, TmdbConfig, TmdbServer, TvmazeConfig, TvmazeServer};
use support::indexers::{Opts as WorldOpts, World};
use support::markup::unescape;
use support::sab::multipart;
use support::serve::{Opts, Req, Serve};
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password, stack};

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ui_prose.txt");

/// The most sentences the UI may say. Blessing does not raise it: lower it when a sentence goes,
/// and raise it only when the operator asks for that sentence by name. The one exception is a line
/// made of data, such as a count (the operator allowed it on 2026-12-08): 61 sentences, the counts of
/// the Series pages (`N series`, `N wanted`, `N in N days`, and `N shows` on the two searches of the
/// Add page), the same five of the Movies pages, and the notice TMDB's terms ask for, on Settings,
/// Movies.
const CEILING: usize = 72;

const HEADER: &str = "\
# Every sentence the UI shows a reader, page by page: `<page> <kind>: <text>`, where the kind is
# the element's class, its tag, `placeholder` or `title`. Digits are N and the data folder <dir>.
# Written by serve_ui_prose.rs with FUSENET_BLESS=1. Review the diff: each line is on screen.
";

/// The classes of the elements whose text is written for the reader rather than read from the
/// data: hints, notes, empty states and the like.
const CLASSES: [&str; 8] = [
    "hint",
    "muted",
    "empty",
    "lede",
    "result-note",
    "drop-hint",
    "job-note",
    "item-sub",
];

/// The elements whose text is prose whatever their class.
const TAGS: [&str; 2] = ["p", "small"];

/// The elements that end a run of text: what follows one is not the text of the element it is in.
const STOPS: [&str; 26] = [
    "div", "p", "ul", "ol", "li", "h1", "h2", "h3", "h4", "h5", "h6", "form", "table", "dl",
    "section", "details", "summary", "fieldset", "header", "nav", "label", "button", "input",
    "select", "textarea", "dialog",
];

/// The pages a signed-in visitor opens, in every state.
const PAGES: [&str; 29] = [
    "/",
    "/more/upcoming",
    "/more",
    "/queue",
    "/history",
    "/search",
    "/series",
    "/series/wanted",
    "/series/upcoming",
    "/movies",
    "/movies/wanted",
    "/movies/upcoming",
    "/settings/servers",
    "/settings/indexers",
    "/settings/categories",
    "/settings/downloads",
    "/settings/downloads/backups",
    "/settings/series",
    "/settings/movies",
    "/settings/notifications",
    "/settings/apps",
    "/settings/security",
    "/settings/import",
    "/system/status",
    "/system/library",
    "/system/storage",
    "/system/log",
    "/system/orphans",
    "/settings/no-such-tab",
];

/// What `read_page` calls the text around a page's `<main>`, which every page of the app has.
const CHROME: &str = "(every page)";

/// The pieces of prose of `html`, each as `<page> <kind>: <text>`.
struct Prose {
    lines: BTreeSet<String>,
}

impl Prose {
    /// The prose of a page: its `<main>` under `page`, and what is around it under [`CHROME`].
    fn read_page(&mut self, page: &str, html: &str, root: &Path) {
        let Some((before, rest)) = html.split_once("<main") else {
            return self.read(page, html, root);
        };
        let (main, after) = rest.split_once("</main>").unwrap();
        self.read(page, &format!("<main{main}</main>"), root);
        self.read(CHROME, &format!("{before}{after}"), root);
    }

    fn read(&mut self, page: &str, html: &str, root: &Path) {
        let root = root.to_str().unwrap();
        let mut rest = html;
        while let Some(at) = rest.find('<') {
            rest = &rest[at + 1..];
            let Some(end) = rest.find('>') else { break };
            let tag = &rest[..end];
            if tag.starts_with(['/', '!']) {
                continue;
            }
            let name = name_of(tag);
            let class = attr_of(tag, "class").unwrap_or_default();
            let kind = class
                .split_whitespace()
                .find(|class| CLASSES.contains(class))
                .or_else(|| TAGS.contains(&name.as_str()).then_some(name.as_str()));
            if let Some(kind) = kind {
                self.add(page, kind, &text_of(&rest[end + 1..], &name), root);
            }
            for attr in ["placeholder", "title"] {
                if let Some(value) = attr_of(tag, attr) {
                    self.add(page, attr, &value, root);
                }
            }
        }
    }

    fn add(&mut self, page: &str, kind: &str, text: &str, root: &str) {
        let text = unescape(text).replace(root, "<dir>");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return;
        }
        let mut tidy = String::new();
        for c in text.chars() {
            if !c.is_ascii_digit() {
                tidy.push(c);
            } else if !tidy.ends_with('N') {
                tidy.push('N');
            }
        }
        self.lines.insert(format!("{page} {kind}: {tidy}"));
    }
}

/// The lower-case name of the tag whose inside is `tag`.
fn name_of(tag: &str) -> String {
    tag.trim_start_matches('/')
        .split(|c: char| c.is_ascii_whitespace() || c == '/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// The value of attribute `name` in the inside of a tag, as the page escaped it.
fn attr_of(tag: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let rest = tag.split(&marker).nth(1)?;
    Some(rest.split('"').next().unwrap().to_owned())
}

/// The text of an element named `name` whose inside starts `inner`: up to its end, or to the
/// first element of its own (`STOPS`) inside it. Inline tags give no text, and `<br>` a space.
fn text_of(inner: &str, name: &str) -> String {
    let mut text = String::new();
    let mut depth = 0;
    let mut rest = inner;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let inside = name_of(tag);
        if tag.starts_with('/') {
            if inside == name {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
        } else if STOPS.contains(&inside.as_str()) {
            break;
        } else if inside == "br" {
            text.push(' ');
        } else if inside == name {
            depth += 1;
        }
    }
    text
}

async fn page(stack: &Stack, visit: &Visit, path: &str) -> String {
    let response = stack.serve.send(&visit.get(path)).await;
    assert!(
        response.status == 200 || path == "/settings/no-such-tab",
        "{path}: {}",
        response.status
    );
    response.text()
}

/// Every page of a signed-in visitor of `stack`, read into `prose`.
async fn every_page(prose: &mut Prose, stack: &Stack) {
    let visit = Visit::of(stack).await;
    for path in PAGES {
        prose.read_page(
            path,
            &page(stack, &visit, path).await,
            &stack.serve.scratch.root,
        );
    }
}

async fn read_the_ui() -> BTreeSet<String> {
    let mut prose = Prose {
        lines: BTreeSet::new(),
    };

    let first_run = Serve::start("prose-first-run", Opts::default()).await;
    let setup = first_run.get("/setup").await;
    assert_eq!(setup.status, 200);
    prose.read_page("/setup", &setup.text(), &first_run.scratch.root);
    let refused = first_run
        .send(&Req::get("/setup").host("elsewhere.example.com"))
        .await;
    assert_eq!(refused.status, 403, "{}", refused.text());
    prose.read_page(
        "(a request for another host name)",
        &refused.text(),
        &first_run.scratch.root,
    );

    // Nothing yet: no news server, no indexer, no job. Signed out first.
    let empty = stack("prose-empty", true, "").await;
    for path in ["/login", "/login?bye=1"] {
        let response = empty.serve.get(path).await;
        assert_eq!(response.status, 200, "{path}");
        prose.read_page(path, &response.text(), &empty.serve.scratch.root);
    }
    every_page(&mut prose, &empty).await;

    // A news server, an indexer, a category, a finished job and a waiting one, and a watched
    // show.
    let tvmaze = TvmazeServer::start(TvmazeConfig::new(vec![
        FakeShow::new(526, "The Office", Some("2005-03-24"))
            .network("NBC")
            .episode(1, 1, "Pilot", Some(1_111_000_000))
            .episode(1, 2, "Diversity Day", Some(4_000_000_000)),
        FakeShow::new(527, "The Office (UK)", Some("2001-07-09")),
    ]))
    .await
    .unwrap();
    let tmdb = TmdbServer::start(TmdbConfig::new(
        "key",
        vec![
            FakeMovie::new(603, "Quiet Harbor", Some("2019-02-10")),
            FakeMovie::new(604, "Low Tide", Some("2097-02-10")),
        ],
    ))
    .await
    .unwrap();
    let world = World::start(
        "prose-full",
        WorldOpts {
            make: Make {
                downloads: format!(
                    "[[category]]\nname = \"tv\"\ndir = \"tv\"\n\n[series]\nmetadata_url = \"{}\"\n\n\
                     [movies]\nmetadata_url = \"{}\"\napi_key = \"key\"\n",
                    tvmaze.url(),
                    tmdb.url(),
                ),
                ..Make::default()
            },
            ..WorldOpts::default()
        },
    )
    .await;
    let full = &world.stack;
    set_password(full);
    let done = full.add("Finished.Job").await;
    full.completed(&done).await;
    full.add_nzb("Waiting.Job", full.nzb.as_bytes(), "&priority=-2")
        .await;
    let visit = Visit::of(full).await;
    prose.read_page(
        "/series",
        &page(full, &visit, "/series").await,
        &full.serve.scratch.root,
    );
    let added = full
        .serve
        .send(&visit.htmx(full, "/series/add/526").form(&[]))
        .await;
    assert_eq!(added.status, 200, "{}", added.text());
    for id in [603, 604] {
        let added = visit.htmx(full, &format!("/movies/add/{id}")).form(&[]);
        let added = full.serve.send(&added).await;
        assert_eq!(added.status, 200, "{}", added.text());
    }
    every_page(&mut prose, full).await;
    for path in [
        "/movies/add",
        "/movies/add?q=quiet",
        "/movies/add?q=nothing+has+this",
        "/movies/1",
        "/series/add",
        "/series/add?q=office",
        "/series/add?q=nothing+has+this",
        "/series/1",
    ] {
        prose.read_page(
            path,
            &page(full, &visit, path).await,
            &full.serve.scratch.root,
        );
    }
    for path in ["/search?q=Show", "/search?q=nothing+has+this"] {
        prose.read_page(
            path,
            &page(full, &visit, path).await,
            &full.serve.scratch.root,
        );
        let results = full.serve.send(&visit.htmx_get(path)).await;
        assert_eq!(results.status, 200, "{path}");
        prose.read_page(path, &results.text(), &full.serve.scratch.root);
    }
    let ini = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/import/sabnzbd/sabnzbd.ini"),
    )
    .unwrap();
    let upload = multipart(
        "/settings/import/upload",
        &[("file", "sabnzbd.ini", &ini)],
        &[],
    )
    .cookie(&visit.session)
    .header("Origin", &format!("http://{}", full.serve.addr))
    .header("X-CSRF-Token", &visit.token)
    .header("HX-Request", "true");
    let preview = full.serve.send(&upload).await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    prose.read(
        "/settings/import/upload",
        &preview.text(),
        &full.serve.scratch.root,
    );
    let preview = preview.text();
    let token = preview
        .split("name=\"upload\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let apply = visit
        .htmx(full, "/settings/import/apply")
        .form(&[("upload", token), ("file_name", "sabnzbd.ini")]);
    let imported = full.serve.send(&apply).await;
    assert_eq!(imported.status, 200, "{}", imported.text());
    prose.read(
        "/settings/import/apply",
        &imported.text(),
        &full.serve.scratch.root,
    );

    prose.lines
}

#[tokio::test]
async fn every_sentence_the_ui_says_is_in_the_reviewed_list() {
    let lines = read_the_ui().await;
    assert!(
        lines.len() <= CEILING,
        "the UI says {} sentences, over the ceiling of {CEILING}. The operator wants no hint, \
         empty state or next step the page already makes obvious: cut a sentence, don't bless it.",
        lines.len()
    );
    if std::env::var_os("FUSENET_BLESS").is_some() {
        let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(GOLDEN, format!("{HEADER}{body}")).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(GOLDEN)
        .unwrap_or_else(|_| panic!("{GOLDEN} is missing; run with FUSENET_BLESS=1"));
    let pinned: BTreeSet<String> = golden
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let new: Vec<&String> = lines.difference(&pinned).collect();
    let gone: Vec<&String> = pinned.difference(&lines).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "the UI's sentences differ from {GOLDEN}.\nnew on screen:\n{}\nno longer on screen:\n{}\n\
         If the change is deliberate, rerun with FUSENET_BLESS=1 and review the diff of that file. \
         A sentence that says what the page already shows does not belong in the UI.",
        lines_of(&new),
        lines_of(&gone)
    );
}

fn lines_of(lines: &[&String]) -> String {
    lines.iter().map(|line| format!("  {line}\n")).collect()
}

#[test]
fn the_text_of_an_element_ends_at_its_end_or_at_an_element_of_its_own() {
    assert_eq!(
        text_of("Run <code>fusenet</code> now.</p><p>Other</p>", "p"),
        "Run fusenet now."
    );
    assert_eq!(
        text_of("<p>Two jobs.</p></div>", "div"),
        "",
        "the paragraph inside is read as a paragraph"
    );
    assert_eq!(
        text_of("a <span>b</span> c</span> d", "span"),
        "a b c",
        "a nested element of the same name does not end it"
    );
    assert_eq!(text_of("one<br>two</p>", "p"), "one two");
}

#[test]
fn prose_is_read_with_digits_and_the_data_folder_replaced() {
    let mut prose = Prose {
        lines: BTreeSet::new(),
    };
    prose.read(
        "/x",
        "<span class=\"btn hint\">At /tmp/a1/dl, 42 of 7.5 &#38; more</span>\
         <input placeholder=\"news.example.com\"><input placeholder=\"\">\
         <div class=\"panel\">not prose</div>",
        Path::new("/tmp/a1"),
    );
    let lines: Vec<&str> = prose.lines.iter().map(String::as_str).collect();
    assert_eq!(
        lines,
        [
            "/x hint: At <dir>/dl, N of N.N & more",
            "/x placeholder: news.example.com"
        ]
    );
}
