//! The Settings pages through the real binary: each form posts, changes `config.toml` with its
//! comments kept, and takes effect with no restart; what the file refuses is shown on the field it
//! is about; a secret is never printed; every form carries the visitor's token.
//!
//! Run with `cargo test -p fusenet-cli --test serve_ui_settings`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::{Path, PathBuf};

use support::sab::multipart;
use support::serve::{Req, Resp, fusenet};
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, PASSWORD as UI_PASSWORD, Visit, stack};
use support::{PASSWORD as NEWS_PASSWORD, USER};

const MASK: &str = "**********";

fn config(stack: &Stack) -> String {
    std::fs::read_to_string(&stack.serve.config).unwrap()
}

fn table(stack: &Stack) -> toml::Table {
    config(stack).parse().unwrap()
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

/// What htmx sends for a button: the token in its header, and the form's fields.
async fn press(stack: &Stack, visit: &Visit, path: &str, fields: &[(&str, &str)]) -> Resp {
    stack
        .serve
        .send(&visit.htmx(stack, path).form(fields))
        .await
}

async fn page(stack: &Stack, visit: &Visit, path: &str) -> String {
    let response = stack.serve.send(&visit.get(path)).await;
    assert_eq!(response.status, 200, "{path}");
    response.text()
}

/// The text of the error under the field with this id, as the page printed it.
fn error_of(html: &str, id: &str) -> Option<String> {
    let marker = format!("<span class=\"field-error\" id=\"{id}-note\">");
    let rest = html.split(&marker).nth(1)?;
    Some(rest.split("</span>").next().unwrap().to_owned())
}

/// The element of the page with this id, from its opening tag to its closing tag: a list item of
/// a server or a category, or the box that adds one. Neither nests an element of its own kind.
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

/// The opening tag of the first `<details>` in `html`.
fn details_tag(html: &str) -> &str {
    let start = html
        .find("<details")
        .unwrap_or_else(|| panic!("no <details> in {html}"));
    let rest = &html[start..];
    &rest[..rest.find('>').unwrap()]
}

/// Whether the disclosure that edits an item is open: the first `<details>` of its list item.
fn edit_open(html: &str, id: &str) -> bool {
    details_tag(section(html, id))
        .split_whitespace()
        .any(|word| word == "open")
}

/// Whether the box that adds an item is open: it is a `<details>` with this id.
fn add_open(html: &str, id: &str) -> bool {
    let at = html.find(&format!("id=\"{id}\"")).unwrap();
    let start = html[..at].rfind('<').unwrap();
    let rest = &html[start..];
    assert!(rest.starts_with("<details"), "{id} is a disclosure");
    rest[..rest.find('>').unwrap()]
        .split_whitespace()
        .any(|word| word == "open")
}

/// The text of the `<dd>` of the fact labelled `label` in `html`, with its tags taken off.
fn fact(html: &str, label: &str) -> String {
    let marker = format!("<dt>{label}</dt><dd>");
    let rest = html
        .split(&marker)
        .nth(1)
        .unwrap_or_else(|| panic!("no fact {label} in {html}"));
    let text = rest.split("</dd>").next().unwrap();
    text.replace("<code>", "").replace("</code>", "")
}

/// The words of the `<summary>` of the first disclosure in `html`, with its tags taken off.
/// What a shut `<summary>` says: its words with no tags, and not the Close of an open one.
fn summary(html: &str) -> String {
    let rest = html.split("<summary").nth(1).expect("a summary");
    let inner = rest
        .split_once('>')
        .unwrap()
        .1
        .split("</summary>")
        .next()
        .unwrap()
        .replace("<span class=\"close-word\">Close</span>", "");
    let mut out = String::new();
    let mut in_tag = false;
    for c in inner.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn input_value(html: &str, id: &str) -> String {
    let at = html
        .find(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("no field {id}"));
    let tag = &html[html[..at].rfind('<').unwrap()..];
    let tag = &tag[..tag.find('>').unwrap()];
    tag.split("value=\"")
        .nth(1)
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .unwrap_or_default()
}

fn location(response: &Resp) -> String {
    response.header("location").unwrap_or_default().to_owned()
}

async fn signed_in(name: &str, no_server: bool, extra: &str) -> (Stack, Visit) {
    let stack = stack(name, no_server, extra).await;
    let visit = Visit::another(&stack, "/settings/servers").await;
    (stack, visit)
}

const PAGES: [&str; 7] = [
    "/settings/servers",
    "/settings/categories",
    "/settings/downloads",
    "/settings/apps",
    "/settings/security",
    "/settings/import",
    "/system/status",
];

#[tokio::test(flavor = "multi_thread")]
async fn every_page_has_its_tabs_the_headers_and_a_token_in_each_form() {
    let (stack, visit) = signed_in("settings-pages", false, "").await;
    for path in PAGES {
        let response = stack.serve.send(&visit.get(path)).await;
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(response.header("cache-control"), Some("no-store"));
        assert!(
            response
                .header("content-security-policy")
                .unwrap()
                .contains("script-src 'self'")
        );
        let html = response.text();
        assert!(
            !html.contains(" style=\"") && !html.contains("<style"),
            "{path}"
        );
        assert!(
            !html.contains("onclick=") && !html.contains("javascript:"),
            "{path}"
        );
        assert!(
            html.contains("aria-current=\"page\""),
            "{path}: the current tab"
        );
        let forms = html.matches("<form").count();
        let posting = html.matches("method=\"post\"").count();
        assert_eq!(forms, posting, "{path}: every form posts");
        for chunk in html.split("<form").skip(1) {
            let form = chunk.split("</form>").next().unwrap();
            assert!(
                form.contains(&format!("name=\"csrf\" value=\"{}\"", visit.token)),
                "{path}: a form without the visitor's token: {form}"
            );
        }
    }
    for tab in [
        "servers",
        "categories",
        "downloads",
        "apps",
        "security",
        "import",
    ] {
        let html = page(&stack, &visit, &format!("/settings/{tab}")).await;
        assert!(
            html.contains(&format!("href=\"/settings/{tab}\" aria-current=\"page\"")),
            "{tab}"
        );
    }
}

/// The labels of the tab row of a page.
fn tab_labels(html: &str) -> Vec<String> {
    let nav = html.split("<nav class=\"tabs\"").nth(1).unwrap();
    let nav = nav.split("</nav>").next().unwrap();
    nav.split("</a>")
        .filter_map(|link| link.rsplit('>').next())
        .filter(|label| !label.is_empty())
        .map(str::to_owned)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_settings_tabs_are_pages_that_exist_and_advanced_is_not_one_of_them() {
    let (stack, visit) = signed_in("settings-tabs", false, "").await;
    for path in PAGES.iter().filter(|path| path.starts_with("/settings/")) {
        let labels = tab_labels(&page(&stack, &visit, path).await);
        assert!(
            !labels.iter().any(|label| label == "Advanced"),
            "{path}: {labels:?}"
        );
    }
    let advanced = stack.serve.send(&visit.get("/settings/advanced")).await;
    assert_eq!(advanced.status, 404, "Advanced has no page and no tab");
    assert!(!advanced.text().contains("not built yet"));
}

#[tokio::test(flavor = "multi_thread")]
async fn every_post_of_every_page_is_refused_without_the_visitors_token_or_from_another_site() {
    let (stack, visit) = signed_in("settings-csrf", false, "").await;
    let paths = [
        "/settings/servers/new/save",
        "/settings/servers/0/save",
        "/settings/servers/0/delete",
        "/settings/servers/0/disable",
        "/settings/servers/0/test",
        "/settings/categories/new/save",
        "/settings/categories/0/save",
        "/settings/categories/0/delete",
        "/settings/downloads/save",
        "/settings/security/password",
        "/settings/security/access",
        "/settings/security/rotate/api",
        "/settings/reload",
        "/system/warnings/clear",
        "/system/reload",
        "/system/restart",
    ];
    let before = config(&stack);
    let origin = format!("http://{}", stack.serve.addr);
    for path in paths {
        let no_token = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .form(&[("host", "evil.example")]);
        assert_eq!(stack.serve.send(&no_token).await.status, 403, "{path}");
        let wrong = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .form(&[("csrf", &"0".repeat(64)), ("host", "evil.example")]);
        assert_eq!(stack.serve.send(&wrong).await.status, 403, "{path}");
        let other_site = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", "http://evil.example")
            .form(&[("csrf", &visit.token), ("host", "evil.example")]);
        assert_eq!(stack.serve.send(&other_site).await.status, 403, "{path}");
        let signed_out = Req::post(path)
            .header("Origin", &origin)
            .form(&[("csrf", &visit.token)]);
        let response = stack.serve.send(&signed_out).await;
        assert_eq!(response.status, 303, "{path}");
        assert!(location(&response).ends_with("/login"), "{path}");
    }
    assert_eq!(config(&stack), before, "nothing was written");
}

/// A path as a row prints it: a line may break after each `/`.
fn broken(path: &str) -> String {
    path.replace('/', "/<wbr>")
}

/// The words of the item `id`'s list row, which the page shows before anything is opened.
fn name_of(html: &str, id: &str) -> String {
    let item = section(html, id);
    let rest = item.split("<span class=\"item-name\">").nth(1).unwrap();
    rest.split("</span>").next().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_servers_page_is_a_list_first_with_the_add_form_behind_its_button() {
    let (stack, visit) = signed_in("settings-list-servers", false, "").await;
    let id = stack.add("Counted.Job").await;
    stack.completed(&id).await;
    let html = page(&stack, &visit, "/settings/servers").await;

    assert!(
        html.contains("<ul class=\"items\" id=\"servers\">"),
        "the servers are a list"
    );
    assert_eq!(html.matches("<li class=\"item").count(), 1);
    let item = section(&html, "server-0");
    assert_eq!(name_of(&html, "server-0"), "news");
    let port = stack.news.addr().port();
    assert!(
        item.contains(&format!("127.0.0.1:{port}")),
        "the row names the host and the port: {item}"
    );
    assert!(item.contains(">On<"));
    assert_eq!(fact(item, "Connections"), "4");
    assert_eq!(fact(item, "Priority"), "0");
    let today = fact(item, "Today");
    assert!(
        !today.starts_with("0 "),
        "the bytes the server sent today are counted: {today}"
    );
    assert_eq!(fact(item, "This week"), today);
    assert_eq!(fact(item, "In total"), today);
    let system = page(&stack, &visit, "/system/status").await;
    assert!(
        system.contains(&format!(">{today}<")),
        "the same figure as the System page: {today}"
    );

    assert!(
        !edit_open(&html, "server-0"),
        "the form of an item is closed: {item}"
    );
    assert_eq!(summary(item), "Edit news", "the toggle says what it edits");
    assert!(
        !add_open(&html, "server-new"),
        "the add form is closed while there are servers"
    );
    assert_eq!(summary(section(&html, "server-new")), "Add server");
    assert!(
        section(&html, "server-new").contains("action=\"/settings/servers/new/save\""),
        "the form is in the page, behind the button"
    );
    assert!(
        !item.contains("Add server"),
        "the add form is not the list's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_server_the_page_says_so_and_has_the_add_form_open() {
    let (stack, visit) = signed_in("settings-list-first-run", true, "").await;
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(
        add_open(&html, "server-new"),
        "a first run has nothing to list, so the form to add is the page"
    );
    assert!(
        !html.contains("<ul class=\"items\""),
        "no list of nothing: {html}"
    );
    assert!(html.contains("No news server is in use."));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_form_that_comes_back_with_errors_is_open_with_what_was_typed() {
    let (stack, visit) = signed_in("settings-list-server-errors", false, "").await;
    let port = stack.news.addr().port().to_string();

    let new = post(
        &stack,
        &visit,
        "/settings/servers/new/save",
        &[
            ("name", "second"),
            ("host", "typed.example"),
            ("port", "99999"),
            ("connections", "4"),
            ("priority", "1"),
        ],
    )
    .await;
    assert_eq!(new.status, 422);
    let html = new.text();
    assert!(
        add_open(&html, "server-new"),
        "the add form shows its error"
    );
    assert!(
        !edit_open(&html, "server-0"),
        "and the form of the other server stays closed"
    );
    assert_eq!(
        input_value(section(&html, "server-new"), "snew-host"),
        "typed.example"
    );
    assert!(error_of(&html, "snew-port").unwrap().contains("1 to 65535"));
    assert!(
        section(&html, "server-new").contains("autofocus"),
        "focus goes to the field that is wrong"
    );

    let edit = post(
        &stack,
        &visit,
        "/settings/servers/0/save",
        &[
            ("was", "news"),
            ("name", "news"),
            ("host", "127.0.0.1"),
            ("port", &port),
            ("username", USER),
            ("password", MASK),
            ("connections", "0"),
            ("priority", "0"),
            ("enabled", "on"),
        ],
    )
    .await;
    assert_eq!(edit.status, 422);
    let html = edit.text();
    assert!(
        edit_open(&html, "server-0"),
        "the server that was edited shows its error"
    );
    assert!(
        !add_open(&html, "server-new"),
        "and the add form stays closed"
    );
    assert!(
        error_of(&html, "s0-connections")
            .unwrap()
            .contains("1 or more")
    );
    assert_eq!(
        input_value(section(&html, "server-0"), "s0-connections"),
        "0",
        "the typed value comes back"
    );
    assert_eq!(
        fact(section(&html, "server-0"), "Connections"),
        "4",
        "while the row above it still says what is saved"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_save_the_list_shows_the_change_with_its_form_closed_and_a_new_server_is_in_it() {
    let (stack, visit) = signed_in("settings-list-saved", false, "").await;
    let port = stack.news.addr().port().to_string();

    let edited = post(
        &stack,
        &visit,
        "/settings/servers/0/save",
        &[
            ("was", "news"),
            ("name", "news"),
            ("host", "127.0.0.1"),
            ("port", &port),
            ("username", USER),
            ("password", MASK),
            ("connections", "7"),
            ("priority", "3"),
            ("enabled", "on"),
        ],
    )
    .await;
    assert_eq!(edited.status, 303);
    assert!(location(&edited).ends_with("?saved=1#server-0"));
    let html = page(&stack, &visit, "/settings/servers?saved=1").await;
    let item = section(&html, "server-0");
    assert_eq!(fact(item, "Connections"), "7");
    assert_eq!(fact(item, "Priority"), "3");
    assert!(!edit_open(&html, "server-0"), "a saved form is closed");
    assert!(!add_open(&html, "server-new"));

    let added = post(
        &stack,
        &visit,
        "/settings/servers/new/save",
        &[
            ("name", "backup"),
            ("host", "backup.example"),
            ("connections", "2"),
            ("priority", "9"),
            ("tls", "on"),
        ],
    )
    .await;
    assert_eq!(added.status, 303, "{}", added.text());
    assert!(
        location(&added).ends_with("?saved=1#server-1"),
        "the page goes to the server just added: {}",
        location(&added)
    );
    let html = page(&stack, &visit, "/settings/servers?saved=1").await;
    assert_eq!(name_of(&html, "server-1"), "backup");
    let item = section(&html, "server-1");
    assert!(item.contains("backup.example:563"), "{item}");
    assert_eq!(fact(item, "Priority"), "9");
    assert_eq!(fact(item, "Today"), "0 B", "nothing sent yet");
    assert!(!edit_open(&html, "server-1"));
    assert!(
        !add_open(&html, "server-new"),
        "the add form is closed again"
    );
    assert!(
        html.find("id=\"server-0\"").unwrap() < html.find("id=\"server-1\"").unwrap(),
        "in the file's order"
    );

    let off = post(
        &stack,
        &visit,
        "/settings/servers/1/disable",
        &[("was", "backup")],
    )
    .await;
    assert_eq!(off.status, 303);
    assert!(location(&off).ends_with("?done=off&name=backup#server-1"));
    let html = page(&stack, &visit, "/settings/servers?done=off&name=backup").await;
    assert!(html.contains("data-done>Turned off backup.</p>"), "{html}");
    let item = section(&html, "server-1");
    assert!(item.contains(">Off<") && item.contains("item--off"));
    assert!(
        item.contains("action=\"/settings/servers/1/enable\""),
        "the row turns it back on"
    );
    assert!(!edit_open(&html, "server-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_of_a_server_without_a_script_comes_back_with_its_form_open() {
    let (stack, visit) = signed_in("settings-list-test-open", false, "").await;
    let port = stack.news.addr().port().to_string();
    let answer = post(
        &stack,
        &visit,
        "/settings/servers/0/test",
        &[
            ("was", "news"),
            ("host", "127.0.0.1"),
            ("port", &port),
            ("username", USER),
            ("password", MASK),
            ("connections", "10"),
            ("priority", "0"),
        ],
    )
    .await;
    assert_eq!(answer.status, 200);
    let html = answer.text();
    assert!(html.contains("Connected and logged in ("), "{html}");
    assert!(
        edit_open(&html, "server-0"),
        "the answer is in the form, which is open"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_categories_page_is_a_list_first_with_the_add_form_behind_its_button() {
    let (stack, visit) = signed_in("settings-list-categories", true, "").await;
    let saved = post(
        &stack,
        &visit,
        "/settings/categories/0/save",
        &[
            ("was", "tv"),
            ("dir", "shows/tv"),
            ("pp", "2"),
            ("priority", "high"),
            ("newznab", "5000, 5040"),
        ],
    )
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert!(location(&saved).ends_with("?saved=1#category-0"));

    let html = page(&stack, &visit, "/settings/categories?saved=1").await;
    assert!(html.contains("<ul class=\"items items--table\" id=\"categories\">"));
    assert_eq!(name_of(&html, "category-0"), "tv");
    let item = section(&html, "category-0");
    assert!(
        fact(item, "Folder")
            .replace("<wbr>", "")
            .ends_with("shows/tv"),
        "{}",
        fact(item, "Folder")
    );
    assert!(
        fact(item, "After downloading").contains("unpack"),
        "{}",
        fact(item, "After downloading")
    );
    assert_eq!(fact(item, "Priority"), "High");
    assert_eq!(fact(item, "Indexer categories"), "5000 TV, 5040 TV/HD");
    assert_eq!(summary(item), "Edit tv");
    assert!(!edit_open(&html, "category-0"), "a saved form is closed");

    let default = section(&html, "category-default");
    assert_eq!(name_of(&html, "category-default"), "Default");
    assert!(!default.contains("Delete"), "the default stays");
    assert!(!edit_open(&html, "category-default"));
    assert!(
        !add_open(&html, "category-new"),
        "the add form is closed while the list has categories"
    );
    assert_eq!(summary(section(&html, "category-new")), "Add category");
    assert!(section(&html, "category-new").contains("action=\"/settings/categories/new/save\""));

    let added = post(
        &stack,
        &visit,
        "/settings/categories/new/save",
        &[
            ("name", "Books"),
            ("priority", "default"),
            ("newznab", "7000"),
        ],
    )
    .await;
    assert_eq!(added.status, 303);
    assert!(
        location(&added).ends_with("?saved=1#category-3"),
        "the page goes to the category just added: {}",
        location(&added)
    );
    let html = page(&stack, &visit, "/settings/categories?saved=1").await;
    assert_eq!(name_of(&html, "category-3"), "Books");
    assert_eq!(
        fact(section(&html, "category-3"), "Indexer categories"),
        "7000 Books"
    );
    assert!(!edit_open(&html, "category-3"));
    assert!(!add_open(&html, "category-new"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_form_that_comes_back_with_errors_is_open_with_what_was_typed() {
    let (stack, visit) = signed_in("settings-list-category-errors", true, "").await;
    let new = post(
        &stack,
        &visit,
        "/settings/categories/new/save",
        &[
            ("name", "Books"),
            ("dir", "../../etc"),
            ("priority", "default"),
        ],
    )
    .await;
    assert_eq!(new.status, 422);
    let html = new.text();
    assert!(add_open(&html, "category-new"));
    assert_eq!(
        input_value(section(&html, "category-new"), "cnew-name"),
        "Books"
    );
    assert!(error_of(&html, "cnew-dir").unwrap().contains("no .."));
    assert!(section(&html, "category-new").contains("autofocus"));
    for id in ["category-default", "category-0", "category-1", "category-2"] {
        assert!(!edit_open(&html, id), "{id} stays closed");
    }

    let edit = post(
        &stack,
        &visit,
        "/settings/categories/1/save",
        &[
            ("was", "movies"),
            ("dir", "../../etc"),
            ("priority", "default"),
            ("newznab", "2000"),
        ],
    )
    .await;
    assert_eq!(edit.status, 422);
    let html = edit.text();
    assert!(edit_open(&html, "category-1"));
    assert_eq!(
        input_value(section(&html, "category-1"), "c1-dir"),
        "../../etc"
    );
    assert!(!edit_open(&html, "category-0"));
    assert!(!add_open(&html, "category-new"));
    assert_ne!(
        fact(section(&html, "category-1"), "Folder"),
        "../../etc",
        "the row says where the files land now"
    );

    let default = post(
        &stack,
        &visit,
        "/settings/categories/new/save",
        &[("name", "*"), ("dir", "../../etc"), ("priority", "default")],
    )
    .await;
    assert_eq!(default.status, 422);
    let html = default.text();
    assert!(edit_open(&html, "category-default"));
    assert!(!add_open(&html, "category-new"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_from_outside_is_text_in_the_rows_the_toggles_and_the_sentences_of_the_lists() {
    let (stack, visit) = signed_in("settings-list-hostile", true, "").await;
    let mut text = config(&stack);
    text.push_str(&format!(
        "\n[[server]]\nname = \"{HOSTILE}\"\nhost = \"h.example\"\n\n[[category]]\nname = \"{HOSTILE}\"\n"
    ));
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;

    let html = page(&stack, &visit, "/settings/servers").await;
    assert_eq!(name_of(&html, "server-0"), HOSTILE_ESCAPED);
    assert_eq!(
        summary(section(&html, "server-0")),
        format!("Edit {}", HOSTILE_ESCAPED),
        "the toggle names it as text"
    );
    assert!(!html.contains("<img"));
    let html = page(&stack, &visit, "/settings/categories").await;
    assert_eq!(name_of(&html, "category-3"), HOSTILE_ESCAPED);
    assert!(!html.contains("<img"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_is_added_edited_turned_off_and_deleted_with_the_comments_kept() {
    let (stack, visit) = signed_in("settings-servers", true, "").await;
    let original = config(&stack);
    std::fs::write(
        &stack.serve.config,
        format!(
            "# my settings\n{}",
            original.replace("[web]", "[web]  # where")
        ),
    )
    .unwrap();
    stack.serve.reload().await;
    let status = stack.serve.status().await;
    assert!(!status.get("engine").get("running").bool());

    let port = stack.news.addr().port().to_string();
    let added = post(
        &stack,
        &visit,
        "/settings/servers/new/save",
        &[
            ("name", "primary"),
            ("host", "127.0.0.1"),
            ("port", &port),
            ("username", USER),
            ("password", NEWS_PASSWORD),
            ("connections", "4"),
            ("priority", "0"),
            ("enabled", "on"),
        ],
    )
    .await;
    assert_eq!(added.status, 303, "{}", added.text());
    assert!(
        location(&added).contains("/settings/servers?saved=1"),
        "{}",
        location(&added)
    );
    let text = config(&stack);
    assert!(text.starts_with("# my settings\n"), "{text}");
    assert!(text.contains("[web]  # where"));
    let servers = &table(&stack)["server"];
    assert_eq!(servers.as_array().unwrap().len(), 1);
    assert_eq!(servers[0]["name"].as_str(), Some("primary"));
    assert_eq!(servers[0]["tls"].as_bool(), Some(false));
    assert_eq!(servers[0]["connections"].as_integer(), Some(4));
    assert_eq!(servers[0]["password"].as_str(), Some(NEWS_PASSWORD));

    let status = stack.serve.status().await;
    assert!(
        status.get("engine").get("running").bool(),
        "the first server starts the engine with no restart"
    );
    assert_eq!(
        status.get("engine").get("servers").arr()[0].str(),
        "primary"
    );

    let saved = page(&stack, &visit, "/settings/servers?saved=1").await;
    assert!(saved.contains("Saved."), "the page says it was saved");
    let card = section(&saved, "server-0");
    assert!(card.contains(">On<"));
    assert_eq!(input_value(card, "s0-host"), "127.0.0.1");
    assert_eq!(input_value(card, "s0-connections"), "4");
    assert_eq!(input_value(card, "s0-password"), MASK);

    let edited = post(
        &stack,
        &visit,
        "/settings/servers/0/save",
        &[
            ("was", "primary"),
            ("name", "primary"),
            ("host", "127.0.0.1"),
            ("port", &port),
            ("username", USER),
            ("password", MASK),
            ("connections", "8"),
            ("priority", "1"),
            ("enabled", "on"),
        ],
    )
    .await;
    assert_eq!(edited.status, 303);
    let servers = table(&stack)["server"].clone();
    assert_eq!(servers[0]["connections"].as_integer(), Some(8));
    assert_eq!(servers[0]["priority"].as_integer(), Some(1));
    assert_eq!(
        servers[0]["password"].as_str(),
        Some(NEWS_PASSWORD),
        "the mask keeps the stored password"
    );

    let off = post(
        &stack,
        &visit,
        "/settings/servers/0/disable",
        &[("was", "primary")],
    )
    .await;
    assert_eq!(off.status, 303);
    assert_eq!(table(&stack)["server"][0]["enabled"].as_bool(), Some(false));
    assert!(
        page(&stack, &visit, "/settings/servers")
            .await
            .contains(">Off<")
    );
    let on = post(
        &stack,
        &visit,
        "/settings/servers/0/enable",
        &[("was", "primary")],
    )
    .await;
    assert_eq!(on.status, 303);
    assert!(
        config(&stack).contains("enabled = true"),
        "a key that is there is set, not dropped"
    );

    let gone = press(
        &stack,
        &visit,
        "/settings/servers/0/delete",
        &[("was", "primary")],
    )
    .await;
    assert_eq!(
        gone.status,
        200,
        "htmx is told where to go: {}",
        gone.text()
    );
    let to = gone.header("hx-redirect").unwrap();
    assert!(
        to.contains("/settings/servers?done=deleted&name=primary"),
        "the note says what was done: {to}"
    );
    assert!(
        !to.contains('#'),
        "a page already at this address with another part would only scroll: {to}"
    );
    assert!(
        table(&stack)
            .get("server")
            .is_none_or(|s| s.as_array().unwrap().is_empty())
    );
    let text = config(&stack);
    assert!(
        text.starts_with("# my settings\n") && text.contains("[web]  # where"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_the_file_refuses_is_shown_with_the_files_message_on_its_field_and_nothing_is_written()
 {
    let (stack, visit) = signed_in("settings-server-errors", false, "").await;
    let before = config(&stack);
    let port = stack.news.addr().port().to_string();
    let form = |overrides: &[(&'static str, &'static str)]| {
        let mut fields: Vec<(&str, &str)> = vec![
            ("name", "second"),
            ("host", "news.example"),
            ("port", ""),
            ("connections", "4"),
            ("priority", "1"),
            ("enabled", "on"),
            ("tls", "on"),
        ];
        for (key, value) in overrides {
            fields.retain(|(k, _)| k != key);
            fields.push((key, value));
        }
        fields
    };

    for (what, fields, id, wanted) in [
        (
            "a port out of range",
            form(&[("port", "99999")]),
            "snew-port",
            "1 to 65535",
        ),
        (
            "a port that is no number",
            form(&[("port", "http")]),
            "snew-port",
            "1 to 65535",
        ),
        (
            "no connections",
            form(&[("connections", "0")]),
            "snew-connections",
            "1 or more",
        ),
        ("no host", form(&[("host", "")]), "snew-host", "host name"),
        (
            "a user name and no password",
            form(&[("username", "u")]),
            "snew-password",
            "password",
        ),
        (
            "a password and no user name",
            form(&[("password", "p")]),
            "snew-username",
            "user name",
        ),
        (
            "the name of another server",
            form(&[("name", "news")]),
            "snew-name",
            "also used",
        ),
    ] {
        let response = post(&stack, &visit, "/settings/servers/new/save", &fields).await;
        assert_eq!(response.status, 422, "{what}");
        let html = response.text();
        let message = error_of(&html, id).unwrap_or_else(|| panic!("{what}: no message at {id}"));
        assert!(message.contains(wanted), "{what}: {message}");
        assert!(
            html.contains("value=\"news.example\"") || what == "no host",
            "{what}: what was typed is still in the form"
        );
        assert_eq!(config(&stack), before, "{what}");
    }

    let stale = post(
        &stack,
        &visit,
        "/settings/servers/0/save",
        &[
            ("was", "not the name"),
            ("host", "x"),
            ("port", &port),
            ("username", USER),
            ("password", MASK),
        ],
    )
    .await;
    assert_eq!(
        stale.status, 409,
        "a page made for another server is not applied"
    );
    let gone = press(
        &stack,
        &visit,
        "/settings/servers/0/delete",
        &[("was", "other")],
    )
    .await;
    assert_eq!(gone.status, 409);
    assert!(gone.text().contains("Reload the page"), "{}", gone.text());
    let missing = post(
        &stack,
        &visit,
        "/settings/servers/7/save",
        &[("was", "x"), ("host", "h")],
    )
    .await;
    assert_eq!(missing.status, 409);
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_news_servers_password_is_never_printed_and_one_from_the_environment_cannot_be_changed() {
    let mut stack = stack("settings-secrets", false, "").await;
    let mut text = config(&stack);
    text.push_str(
        "\n[[server]]\nname = \"fill\"\nhost = \"fill.example\"\nusername = \"u\"\npassword_env = \"FILL_PASSWORD\"\n",
    );
    std::fs::write(&stack.serve.config, &text).unwrap();
    // The variable is not set for this process, so the server cannot read the password: the page
    // still has to say where it comes from. A reload refuses such a file and a start takes it.
    stack.serve.stop().await;
    stack.serve.restart().await;
    let visit = Visit::another(&stack, "/settings/servers").await;
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(!html.contains(NEWS_PASSWORD), "the password is the mask");
    let own = section(&html, "server-0");
    assert_eq!(input_value(own, "s0-password"), MASK);
    let fill = section(&html, "server-1");
    assert!(fill.contains("FILL_PASSWORD is not set."), "{fill}");
    assert!(
        fill.contains("disabled"),
        "the field is not the form's to change"
    );

    let before = config(&stack);
    let tried = post(
        &stack,
        &visit,
        "/settings/servers/1/save",
        &[
            ("was", "fill"),
            ("name", "fill"),
            ("host", "fill.example"),
            ("username", "u"),
            ("password", "attempt-to-set-it"),
            ("connections", "10"),
            ("priority", "0"),
            ("enabled", "on"),
            ("tls", "on"),
        ],
    )
    .await;
    assert_eq!(tried.status, 422);
    let message = tried.text();
    assert!(
        message.contains("FILL_PASSWORD") && message.contains("change it there"),
        "{message}"
    );
    assert!(
        !message.contains("attempt-to-set-it"),
        "a refused secret is not echoed"
    );
    assert_eq!(config(&stack), before);

    let kept = post(
        &stack,
        &visit,
        "/settings/servers/1/save",
        &[
            ("was", "fill"),
            ("name", "fill"),
            ("host", "fill.example"),
            ("username", "u"),
            ("connections", "3"),
            ("priority", "2"),
            ("enabled", "on"),
            ("tls", "on"),
        ],
    )
    .await;
    assert_eq!(
        kept.status, 303,
        "a form with no password field leaves it where it is"
    );
    let table = table(&stack);
    assert_eq!(
        table["server"][1]["password_env"].as_str(),
        Some("FILL_PASSWORD")
    );
    assert_eq!(table["server"][1]["connections"].as_integer(), Some(3));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_password_is_in_the_environment_is_moved_in_the_config_file_and_the_page_says_so()
 {
    let stack = Stack::start(
        "settings-env-move",
        support::stack::Make {
            files: vec![("a.bin", 300_000)],
            part_size: 100_000,
            env: vec![(
                "FILL_PASSWORD".to_owned(),
                "from-the-environment".to_owned(),
            )],
            ..support::stack::Make::default()
        },
    )
    .await;
    support::ui::set_password(&stack);
    let mut text = config(&stack);
    text.push_str(
        "\n[[server]]\nname = \"fill\"\nhost = \"fill.example\"\nusername = \"u\"\npassword_env = \"FILL_PASSWORD\"\n",
    );
    std::fs::write(&stack.serve.config, &text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::another(&stack, "/settings/servers").await;
    let before = config(&stack);
    let moved = post(
        &stack,
        &visit,
        "/settings/servers/1/save",
        &[
            ("was", "fill"),
            ("name", "fill"),
            ("host", "fill.example.net"),
            ("username", "u"),
            ("connections", "10"),
            ("priority", "0"),
            ("enabled", "on"),
            ("tls", "on"),
        ],
    )
    .await;
    assert_eq!(moved.status, 422, "{}", moved.text());
    assert_eq!(
        error_of(&moved.text(), "s1-password").as_deref(),
        Some(
            "This password comes from the environment variable FILL_PASSWORD, so the address is changed in the config file."
        ),
        "{}",
        moved.text()
    );
    assert_eq!(config(&stack), before, "nothing was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_server_logs_in_with_what_the_form_holds_and_with_the_stored_password_for_the_mask() {
    let (stack, visit) = signed_in("settings-test-server", false, "").await;
    let port = stack.news.addr().port().to_string();
    let base = [
        ("host", "127.0.0.1"),
        ("port", port.as_str()),
        ("username", USER),
    ];
    let logins = |stack: &Stack| stack.news.stats().auth_successes;
    let before = logins(&stack);

    let mut good = base.to_vec();
    good.push(("password", NEWS_PASSWORD));
    let answer = press(&stack, &visit, "/settings/servers/new/test", &good).await;
    assert_eq!(answer.status, 200);
    let html = answer.text();
    assert!(
        html.contains("<p class=\"alert alert--ok\" role=\"status\">Connected and logged in ("),
        "a pass is green: {html}"
    );
    assert!(html.contains(" ms)."), "{html}");
    assert!(!html.contains(NEWS_PASSWORD));
    assert!(!html.contains("<html"), "htmx gets the piece, not a page");

    let mut wrong = base.to_vec();
    wrong.push(("password", "not the password"));
    let html = press(&stack, &visit, "/settings/servers/new/test", &wrong)
        .await
        .text();
    assert!(
        html.contains("<p class=\"alert\" role=\"alert\">Wrong user name or password."),
        "a failure is red and says it in plain words: {html}"
    );
    assert!(!html.contains("alert--info"), "{html}");

    let mut masked = base.to_vec();
    masked.push(("password", MASK));
    let html = press(&stack, &visit, "/settings/servers/0/test", &masked)
        .await
        .text();
    assert!(html.contains("Connected and logged in ("), "{html}");
    assert_eq!(
        logins(&stack),
        before + 2,
        "two good logins reached the server"
    );

    let mut closed = base.to_vec();
    closed.push(("password", "x"));
    closed.retain(|(k, _)| *k != "port");
    closed.push(("port", "1"));
    let html = press(&stack, &visit, "/settings/servers/new/test", &closed)
        .await
        .text();
    assert!(
        html.contains("Nothing answers at 127.0.0.1:1.")
            && html.contains("Check the port (563 with TLS, 119 without)."),
        "{html}"
    );
    assert!(
        html.contains("<small class=\"muted\">"),
        "the raw detail is muted under the words: {html}"
    );

    let lost = press(
        &stack,
        &visit,
        "/settings/servers/new/test",
        &[
            ("host", "nothing.invalid"),
            ("port", "119"),
            ("username", USER),
            ("password", "x"),
        ],
    )
    .await
    .text();
    assert!(
        lost.contains("The name nothing.invalid does not resolve."),
        "{lost}"
    );

    let mut tls = base.to_vec();
    tls.push(("password", NEWS_PASSWORD));
    tls.push(("tls", "on"));
    let html = press(&stack, &visit, "/settings/servers/new/test", &tls)
        .await
        .text();
    assert!(
        html.contains(&format!("127.0.0.1:{port} does not speak TLS.")),
        "{html}"
    );

    let nothing = press(
        &stack,
        &visit,
        "/settings/servers/new/test",
        &[("host", "")],
    )
    .await
    .text();
    assert!(nothing.contains("Fix the form first."), "{nothing}");

    let plain = post(&stack, &visit, "/settings/servers/new/test", &good).await;
    assert_eq!(plain.status, 200);
    let html = plain.text();
    assert!(
        html.contains("<html") && html.contains("Connected and logged in ("),
        "a form with no script gets the page"
    );
    assert_eq!(
        input_value(section(&html, "server-new"), "snew-host"),
        "127.0.0.1"
    );
    assert!(!html.contains(NEWS_PASSWORD));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mask_is_no_password_at_an_address_the_password_was_not_stored_for() {
    use fusenet_testserver::{ServerConfig, TestServer};

    let (stack, visit) = signed_in("settings-mask-elsewhere", false, "").await;
    let elsewhere = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), NEWS_PASSWORD.into())),
        ..ServerConfig::new(support::files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap();
    let port = elsewhere.addr().port().to_string();
    let form = [
        ("was", "news"),
        ("name", "news"),
        ("host", "127.0.0.1"),
        ("port", port.as_str()),
        ("username", USER),
        ("password", MASK),
        ("connections", "4"),
        ("priority", "0"),
        ("enabled", "on"),
    ];

    let tested = press(&stack, &visit, "/settings/servers/0/test", &form).await;
    assert!(
        tested
            .text()
            .contains("Type the password again for the new address."),
        "{}",
        tested.text()
    );
    assert_eq!(
        elsewhere.stats().connections_opened,
        0,
        "a test at another address neither logs in with the stored password nor connects without it"
    );

    let before = config(&stack);
    let refused = post(&stack, &visit, "/settings/servers/0/save", &form).await;
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert_eq!(
        error_of(&refused.text(), "s0-password").as_deref(),
        Some("Type the password again for the new address.")
    );
    assert_eq!(config(&stack), before, "nothing was written");
    assert_eq!(elsewhere.stats().auth_attempts, 0);

    let mut typed = form.to_vec();
    typed.retain(|(name, _)| *name != "password");
    typed.push(("password", NEWS_PASSWORD));
    let moved = post(&stack, &visit, "/settings/servers/0/save", &typed).await;
    assert_eq!(moved.status, 303, "{}", moved.text());
    assert_eq!(
        table(&stack)["server"][0]["port"].as_integer(),
        Some(i64::from(elsewhere.addr().port()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_is_added_edited_and_deleted_and_the_default_cannot_be() {
    let (stack, visit) = signed_in("settings-categories", true, "").await;
    // The first start seeded tv, movies and music, so these are the categories 0, 1 and 2.
    let seeded = config(&stack);
    assert!(seeded.contains("name = \"tv\""), "{seeded}");
    let by_hand = seeded.replacen(
        "name = \"tv\"\n",
        "name = \"tv\"  # shows\nscript = \"x.sh\"\n",
        1,
    );
    std::fs::write(&stack.serve.config, format!("# mine\n{by_hand}")).unwrap();
    stack.serve.reload().await;

    let html = page(&stack, &visit, "/settings/categories").await;
    assert!(
        html.contains("id=\"category-default\""),
        "the default category is listed though the file has none"
    );
    assert!(!section(&html, "category-default").contains("Delete"));
    let first = html.find("id=\"category-default\"").unwrap();
    assert!(
        first < html.find("id=\"category-0\"").unwrap(),
        "it is the first"
    );

    let tv_form = [
        ("was", "tv"),
        ("dir", "shows/tv"),
        ("pp", "2"),
        ("priority", "high"),
        ("newznab", "5000, 5040"),
    ];
    let saved = post(&stack, &visit, "/settings/categories/0/save", &tv_form).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let text = config(&stack);
    assert!(
        text.starts_with("# mine\n") && text.contains("name = \"tv\"  # shows"),
        "{text}"
    );
    let tv = table(&stack)["category"][0].clone();
    assert_eq!(tv["dir"].as_str(), Some("shows/tv"));
    assert_eq!(tv["pp"].as_integer(), Some(2));
    assert_eq!(tv["priority"].as_str(), Some("high"));
    assert_eq!(tv["newznab"].as_array().unwrap().len(), 2);
    assert_eq!(
        tv["script"].as_str(),
        Some("x.sh"),
        "what the form does not know stays"
    );

    let api = stack.call("mode=get_cats").await;
    assert!(api.get("categories").arr().iter().any(|c| c.str() == "tv"));
    let html = page(&stack, &visit, "/settings/categories").await;
    let card = section(&html, "category-0");
    assert_eq!(input_value(card, "c0-dir"), "shows/tv");
    assert_eq!(input_value(card, "c0-newznab"), "5000, 5040");

    let movies = [
        ("name", "Movies HD"),
        ("dir", ""),
        ("pp", ""),
        ("priority", "default"),
        ("newznab", "2000"),
    ];
    let added = post(&stack, &visit, "/settings/categories/new/save", &movies).await;
    assert_eq!(added.status, 303);
    let categories = table(&stack)["category"].clone();
    assert_eq!(categories[3]["name"].as_str(), Some("Movies HD"));
    assert!(categories[3].get("pp").is_none() && categories[3].get("priority").is_none());

    let star = [
        ("name", "*"),
        ("dir", ""),
        ("pp", "1"),
        ("priority", "normal"),
        ("newznab", ""),
    ];
    let default = post(&stack, &visit, "/settings/categories/new/save", &star).await;
    assert_eq!(default.status, 303, "{}", default.text());
    let categories = table(&stack)["category"].clone();
    assert_eq!(categories[4]["name"].as_str(), Some("*"));
    assert_eq!(categories[4]["pp"].as_integer(), Some(1));
    let html = page(&stack, &visit, "/settings/categories").await;
    assert_eq!(
        html.matches("id=\"category-default\"").count(),
        0,
        "the file has it now"
    );
    assert!(html.find("id=\"category-4\"").unwrap() < html.find("id=\"category-0\"").unwrap());

    let refused = press(
        &stack,
        &visit,
        "/settings/categories/4/delete",
        &[("was", "*")],
    )
    .await;
    assert_eq!(refused.status, 422);
    assert!(
        refused
            .text()
            .contains("default category cannot be deleted")
    );
    let gone = press(
        &stack,
        &visit,
        "/settings/categories/3/delete",
        &[("was", "Movies HD")],
    )
    .await;
    assert_eq!(gone.status, 200);
    let names: Vec<String> = table(&stack)["category"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["tv", "movies", "music", "*"]);
}

/// The choices of the select `id`: each one's value and words, in the order the page lists them.
fn options(html: &str, id: &str) -> Vec<(String, String)> {
    let at = html
        .find(&format!("<select id=\"{id}\""))
        .unwrap_or_else(|| panic!("no select {id}"));
    let select = &html[at..at + html[at..].find("</select>").unwrap()];
    select
        .split("<option value=\"")
        .skip(1)
        .map(|option| {
            let (value, rest) = option.split_once('"').unwrap();
            let words = rest
                .split_once('>')
                .unwrap()
                .1
                .split("</option>")
                .next()
                .unwrap();
            (value.to_owned(), words.to_owned())
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_category_is_called_default_and_a_level_has_words_and_no_number() {
    let (stack, visit) = signed_in("settings-category-words", true, "").await;
    let html = page(&stack, &visit, "/settings/categories").await;
    let star = section(&html, "category-default");
    assert_eq!(name_of(&html, "category-default"), "Default");
    assert!(
        !star.contains("item-sub"),
        "its name says what it is, and the row says no more: {star}"
    );
    for gone in [
        ">0 Download only<",
        ">1 Download and repair<",
        ">2 Download, repair and unpack<",
        ">3 Download, repair, unpack and delete the archives<",
        "Same as Settings, Downloads",
        "Same as the default category",
        "(the default category)",
        "Whatever the job has",
    ] {
        assert!(!html.contains(gone), "{gone}");
    }

    let levels = [
        ("0", "Download only"),
        ("1", "Repair"),
        ("2", "Repair and unpack"),
        ("3", "Repair, unpack, delete archives"),
    ];
    let own: Vec<(String, String)> = levels
        .iter()
        .map(|(value, words)| ((*value).to_owned(), (*words).to_owned()))
        .collect();
    assert_eq!(
        options(&html, "cdef-pp"),
        own,
        "the default category has no empty choice: it is the one place the level is set"
    );
    assert_eq!(chosen(&html, "cdef-pp"), "3", "the level a job gets now");
    let mut inherit = vec![(
        String::new(),
        "Default (Repair, unpack, delete archives)".to_owned(),
    )];
    inherit.extend(own.clone());
    assert_eq!(options(&html, "c0-pp"), inherit);
    assert_eq!(chosen(&html, "c0-pp"), "");

    // One order of priority on every form: the strongest first.
    let order = |list: Vec<(String, String)>| -> Vec<String> {
        list.into_iter().map(|(value, _)| value).collect()
    };
    assert_eq!(
        order(options(&html, "cdef-priority")),
        ["force", "high", "default", "low"]
    );
    assert_eq!(
        options(&html, "cdef-priority")[2].1,
        "Normal",
        "on the default there is nothing to inherit: no priority is Normal"
    );
    assert_eq!(
        options(&html, "c0-priority"),
        [
            ("default", "Default (Normal)"),
            ("force", "Force"),
            ("high", "High"),
            ("normal", "Normal"),
            ("low", "Low"),
        ]
        .map(|(value, words)| (value.to_owned(), words.to_owned()))
    );
    assert_eq!(
        fact(section(&html, "category-0"), "After downloading"),
        "Default (Repair, unpack, delete archives)"
    );
    assert_eq!(
        fact(section(&html, "category-0"), "Priority"),
        "Default (Normal)"
    );
    assert_eq!(
        fact(star, "After downloading"),
        "Repair, unpack, delete archives"
    );

    // The level of a job with no category is the default category's `pp`: the key the engine
    // reads first. The Downloads page has no second place for it, and the file's own
    // `default_pp` stays as the file has it.
    let before = config(&stack);
    let saved = post(
        &stack,
        &visit,
        "/settings/categories/new/save",
        &[
            ("name", "*"),
            ("dir", ""),
            ("pp", "3"),
            ("priority", "default"),
            ("newznab", ""),
        ],
    )
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let star = table(&stack)["category"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"].as_str() == Some("*"))
        .unwrap()
        .clone();
    assert!(
        star.get("pp").is_none(),
        "choosing what the default already gets writes nothing: {star:?}"
    );
    assert!(!config(&stack).contains("default_pp"), "{before}");
    let post_star = post(
        &stack,
        &visit,
        "/settings/categories/3/save",
        &[
            ("was", "*"),
            ("dir", ""),
            ("pp", "1"),
            ("priority", "high"),
            ("newznab", ""),
        ],
    )
    .await;
    assert_eq!(post_star.status, 303, "{}", post_star.text());
    let html = page(&stack, &visit, "/settings/categories").await;
    assert_eq!(
        fact(section(&html, "category-0"), "After downloading"),
        "Default (Repair)"
    );
    assert_eq!(
        fact(section(&html, "category-0"), "Priority"),
        "Default (High)"
    );
    assert_eq!(chosen(&html, "c3-pp"), "1");
    let saved = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("no_dupes", "off"),
            ("retention", "all"),
            ("default_pp", "0"),
        ],
    )
    .await;
    assert_eq!(saved.status, 303);
    assert!(
        !config(&stack).contains("default_pp"),
        "the Downloads form no longer writes the level"
    );

    let job = stack.add("Plain.Job").await;
    let slot = stack.until(&job, "queued", |_, _| true).await;
    assert_eq!(
        slot.get("unpackopts").str(),
        "1",
        "a job with no category is repaired and nothing more: the default category's level"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_categories_are_a_table_on_a_wide_page_with_the_default_first_and_the_rest_by_name() {
    let (stack, visit) = signed_in("settings-category-table", true, "").await;
    let mut text = config(&stack);
    text.push_str(
        "\n[[category]]\nname = \"zeta\"\nnewznab = [5000, 5045, 100005]\n\n[[category]]\nname = \"Alpha\"\n\n[[category]]\nname = \"beta\"\n",
    );
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;
    let html = page(&stack, &visit, "/settings/categories").await;

    let head = section(&html, "categories-head");
    let at: Vec<usize> = [
        "Name",
        "Folder",
        "After downloading",
        "Priority",
        "Indexer categories",
    ]
    .iter()
    .map(|label| {
        head.find(&format!(">{label}<"))
            .unwrap_or_else(|| panic!("{label}: {head}"))
    })
    .collect();
    assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{head}");
    assert!(head.contains("aria-hidden=\"true\""), "{head}");

    for id in ["category-default", "category-0", "category-3"] {
        let labels: Vec<&str> = section(&html, id)
            .split("<dt>")
            .skip(1)
            .map(|dt| dt.split("</dt>").next().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "Folder",
                "After downloading",
                "Priority",
                "Indexer categories"
            ],
            "{id}"
        );
    }
    assert_eq!(
        fact(section(&html, "category-3"), "Indexer categories"),
        "5000 TV, 5045 TV/UHD, 100005"
    );
    assert_eq!(
        fact(section(&html, "category-0"), "Indexer categories"),
        "5000 TV",
        "a category the first start made covers TV"
    );
    assert_eq!(
        fact(section(&html, "category-default"), "Indexer categories"),
        "None"
    );

    // tv, movies, music, zeta, Alpha, beta in the file; the page lists Default, then by name.
    let places: Vec<usize> = [
        "category-default",
        "category-4",
        "category-5",
        "category-1",
        "category-2",
        "category-0",
        "category-3",
    ]
    .iter()
    .map(|id| html.find(&format!("id=\"{id}\"")).unwrap())
    .collect();
    assert!(
        places.windows(2).all(|pair| pair[0] < pair[1]),
        "Default, Alpha, beta, movies, music, tv, zeta: {places:?}"
    );

    // A name is how apps ask for a category, so it is shown and not edited: the row names it,
    // and the form has no box for it.
    let tv = section(&html, "category-0");
    assert!(tv.contains("<span class=\"item-name\">tv</span>"), "{tv}");
    assert!(!tv.contains("c0-name"), "{tv}");
    assert!(!section(&html, "category-default").contains("cdef-name"));
    let saved = post(
        &stack,
        &visit,
        "/settings/categories/0/save",
        &[("was", "tv"), ("dir", "shows"), ("priority", "default")],
    )
    .await;
    assert_eq!(saved.status, 303, "a form with no name field still saves");
    assert_eq!(table(&stack)["category"][0]["name"].as_str(), Some("tv"));

    assert!(
        !html.contains("class=\"lede\""),
        "no paragraph under the heading"
    );
    let add = section(&html, "category-new");
    assert_eq!(summary(add), "Add category");
    assert!(add.contains(">Add</button>"), "{add}");
    assert!(!add.contains(">Add category</button>"));
    assert_eq!(
        html.matches("placeholder=\"").count(),
        html.matches("placeholder=\"\"").count(),
        "a placeholder is never a value"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_the_form_or_the_file_refuses_is_shown_on_its_field_and_nothing_is_written() {
    let (stack, visit) = signed_in("settings-category-errors", true, "").await;
    let before = config(&stack);
    for (what, fields, id, wanted) in [
        (
            "a folder that leaves the finished folder",
            vec![("name", "x"), ("dir", "../../etc")],
            "cnew-dir",
            "no ..",
        ),
        (
            "an absolute folder that is not there",
            vec![("name", "x"), ("dir", "/no-such-fusenet-folder")],
            "cnew-dir",
            "no folder",
        ),
        (
            "a Newznab category that is no number",
            vec![("name", "x"), ("newznab", "tv")],
            "cnew-newznab",
            "numbers like 5000",
        ),
        (
            "a Newznab number the file refuses",
            vec![("name", "x"), ("newznab", "999")],
            "cnew-newznab",
            "1000",
        ),
        (
            "no name",
            vec![("name", "")],
            "cnew-name",
            "Give the category a name.",
        ),
        (
            "a name with a slash",
            vec![("name", "a/b")],
            "cnew-name",
            "The name cannot contain / or \\.",
        ),
        (
            "a name with a backslash",
            vec![("name", "a\\b")],
            "cnew-name",
            "The name cannot contain / or \\.",
        ),
        (
            "a level that is not one",
            vec![("name", "x"), ("pp", "7")],
            "cnew-pp",
            "list",
        ),
    ] {
        let mut all = fields.clone();
        if !all.iter().any(|(k, _)| *k == "priority") {
            all.push(("priority", "default"));
        }
        let response = post(&stack, &visit, "/settings/categories/new/save", &all).await;
        assert_eq!(response.status, 422, "{what}");
        let message =
            error_of(&response.text(), id).unwrap_or_else(|| panic!("{what}: no message at {id}"));
        assert!(message.contains(wanted), "{what}: {message}");
        assert_eq!(config(&stack), before, "{what}");
    }
    let twice = post(
        &stack,
        &visit,
        "/settings/categories/new/save",
        &[("name", "TV"), ("priority", "default")],
    )
    .await;
    assert_eq!(twice.status, 422);
    assert!(
        twice
            .text()
            .contains("There is already a category named tv."),
        "the message quotes the name that is there"
    );
    assert!(!twice.text().contains("named TV"));
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_downloads_form_round_trips_through_the_file_and_each_empty_field_takes_its_key_out() {
    let (stack, visit) = signed_in("settings-downloads", true, "").await;
    let complete = stack.serve.scratch.root.join("elsewhere/complete");
    let complete = complete.to_str().unwrap();
    let watch = stack.serve.scratch.root.join("nzb-watch");
    std::fs::create_dir_all(&watch).unwrap();
    let watch = watch.to_str().unwrap();
    let all = [
        ("complete_dir", complete),
        ("watch_dir", watch),
        ("rate_limit", "50MB/s"),
        ("bandwidth_max", "100MiB/s"),
        ("download_free", "10GB"),
        ("permissions", "0775"),
        ("no_dupes", "pause"),
        ("retention", "days"),
        ("retention_count", "30"),
        ("work_dir", ""),
    ];
    let saved = post(&stack, &visit, "/settings/downloads/save", &all).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let table = table(&stack);
    let downloads = table["downloads"].as_table().unwrap();
    assert_eq!(downloads["complete_dir"].as_str(), Some(complete));
    assert_eq!(downloads["download_free"].as_str(), Some("10GB"));
    assert_eq!(downloads["bandwidth_max"].as_str(), Some("100MiB/s"));
    assert!(
        downloads.get("default_pp").is_none(),
        "the default level is the default category's now"
    );
    assert_eq!(downloads["no_dupes"].as_str(), Some("pause"));
    assert_eq!(downloads["history_retention"].as_str(), Some("days:30"));
    assert_eq!(downloads["permissions"].as_str(), Some("0775"));
    assert_eq!(table["rate_limit"].as_str(), Some("50MB/s"));
    assert!(
        table.get("work_dir").is_none(),
        "an empty folder is the default"
    );

    let config_api = stack.call("mode=get_config").await;
    assert_eq!(
        config_api
            .get("config")
            .get("misc")
            .get("complete_dir")
            .str(),
        complete,
        "the SABnzbd API reads what the page wrote, with no restart"
    );
    let html = page(&stack, &visit, "/settings/downloads").await;
    assert_eq!(input_value(&html, "d-rate_limit"), "50MB/s");
    assert_eq!(input_value(&html, "d-download_free"), "10GB");
    assert_eq!(input_value(&html, "d-bandwidth_max"), "100MiB/s");
    assert_eq!(input_value(&html, "d-retention_count"), "30");
    assert!(html.contains("<option value=\"pause\" selected>"));

    let cleared = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("rate_limit", ""),
            ("bandwidth_max", ""),
            ("download_free", ""),
            ("complete_dir", ""),
            ("watch_dir", ""),
            ("permissions", ""),
            ("no_dupes", "off"),
            ("retention", "all"),
            ("retention_count", ""),
        ],
    )
    .await;
    assert_eq!(cleared.status, 303);
    let text = config(&stack);
    for key in [
        "rate_limit",
        "download_free",
        "complete_dir",
        "watch_dir",
        "permissions",
    ] {
        assert!(!text.contains(key), "{key}: {text}");
    }
    assert!(
        text.contains("history_retention = \"all\""),
        "a key that was there is set: {text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloads_value_the_file_refuses_is_shown_on_its_field_with_the_files_words() {
    let (stack, visit) = signed_in("settings-downloads-errors", true, "").await;
    let before = config(&stack);
    let base = [("no_dupes", "off"), ("retention", "all")];
    for (what, key, value, id, wanted) in [
        (
            "a size",
            "download_free",
            "ten",
            "d-download_free",
            "Write a size like 10GB.",
        ),
        (
            "a rate in bits",
            "rate_limit",
            "50Mbps",
            "d-rate_limit",
            "50Mbps is megabits; rates are in bytes, so write 6.25MB/s.",
        ),
        (
            "a rate in the full speed field",
            "bandwidth_max",
            "fast",
            "d-bandwidth_max",
            "Write a speed like 50MB/s.",
        ),
        (
            "a mode",
            "permissions",
            "rwx",
            "d-permissions",
            "Write permissions as three digits from 0 to 7, like 775.",
        ),
    ] {
        let mut fields = base.to_vec();
        fields.push((key, value));
        let response = post(&stack, &visit, "/settings/downloads/save", &fields).await;
        assert_eq!(response.status, 422, "{what}");
        let html = response.text();
        let message = error_of(&html, id).unwrap_or_else(|| panic!("{what}: none at {id}"));
        assert_eq!(message, wanted, "{what}");
        assert_eq!(
            input_value(&html, id),
            value,
            "{what}: what was typed stays"
        );
        assert_eq!(config(&stack), before, "{what}");
    }
    let mut counts = base.to_vec();
    counts.retain(|(k, _)| *k != "retention");
    counts.push(("retention", "number"));
    counts.push(("retention_count", "0"));
    let html = post(&stack, &visit, "/settings/downloads/save", &counts)
        .await
        .text();
    assert!(
        error_of(&html, "d-retention_count")
            .unwrap()
            .contains("1 or more")
    );
    let mut policy = base.to_vec();
    policy.retain(|(k, _)| *k != "no_dupes");
    policy.push(("no_dupes", "explode"));
    let html = post(&stack, &visit, "/settings/downloads/save", &policy)
        .await
        .text();
    assert!(error_of(&html, "d-no_dupes").is_some());
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folder_for_jobs_in_progress_waits_for_a_restart_and_is_refused_while_a_job_waits() {
    let (stack, visit) = signed_in("settings-work-dir", false, "").await;
    let other = stack.serve.scratch.root.join("other-work");
    let other = other.to_str().unwrap();
    let base = [("no_dupes", "off"), ("retention", "all")];
    let mut with = base.to_vec();
    with.push(("work_dir", other));
    let before = config(&stack);

    stack.call("mode=pause").await;
    let id = stack.add("Waiting.Job").await;
    let refused = post(&stack, &visit, "/settings/downloads/save", &with).await;
    assert_eq!(refused.status, 422);
    let message = error_of(&refused.text(), "d-work_dir").unwrap();
    assert!(message.contains("waiting or running"), "{message}");
    assert_eq!(config(&stack), before);

    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    let saved = post(&stack, &visit, "/settings/downloads/save", &with).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert!(config(&stack).contains(other));
    assert!(
        stack
            .serve
            .status()
            .await
            .get("engine")
            .get("restart_pending")
            .bool()
    );
    let html = page(&stack, &visit, saved.header("location").unwrap())
        .await
        .replace("<wbr>", "");
    assert!(
        html.contains("Saved. It takes effect when fusenet restarts."),
        "{html}"
    );
    assert!(
        !html.contains("fusenet is using it now"),
        "the two notes do not contradict each other: {html}"
    );
    assert!(
        html.contains(&format!(
            "The folder for downloads in progress changes to {other} after a restart."
        )),
        "the cause is named: {html}"
    );
    assert!(!html.contains("only after a restart"), "{html}");
    let restart = html
        .split("action=\"/system/restart\"")
        .nth(1)
        .expect("a Restart now form");
    let form = restart.split("</form>").next().unwrap();
    assert!(form.contains(">Restart now</button>"), "{form}");
    assert!(
        form.contains("data-confirm=\"Restart fusenet? Docker or systemd starts it again; if you started it by hand, start it again yourself.\""),
        "{form}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_adds_no_restart_cause_says_saved_while_another_cause_waits() {
    let (stack, visit) = signed_in("settings-saved-alone", false, "").await;
    let other = stack.serve.scratch.root.join("other-work");
    let other = other.to_str().unwrap();
    let base = [("no_dupes", "off"), ("retention", "all")];
    let mut with = base.to_vec();
    with.push(("work_dir", other));
    let saved = post(&stack, &visit, "/settings/downloads/save", &with).await;
    assert_eq!(saved.status, 303, "{}", saved.text());

    with.push(("rate_limit", "5MB/s"));
    let saved = post(&stack, &visit, "/settings/downloads/save", &with).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let html = page(&stack, &visit, saved.header("location").unwrap())
        .await
        .replace("<wbr>", "");
    let note = html
        .split(" data-done>")
        .nth(1)
        .unwrap_or_else(|| panic!("no note: {html}"));
    assert_eq!(note.split("</p>").next().unwrap(), "Saved.", "{html}");
    assert!(
        html.contains(&format!(
            "The folder for downloads in progress changes to {other} after a restart."
        )),
        "the waiting cause is still named: {html}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_settings_lists_hold_no_example_say_tls_both_ways_and_name_when_a_server_failed() {
    let (stack, visit) = signed_in("settings-plain-words", false, "").await;
    let mut text = config(&stack);
    text.push_str(
        "\n[[server]]\nname = \"secure\"\nhost = \"127.0.0.1\"\nport = 1\ntls = true\nconnections = 2\n",
    );
    std::fs::write(&stack.serve.config, &text).unwrap();
    stack.serve.reload().await;
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(
        html.contains("<title>Servers - Settings - fusenet</title>"),
        "the tab's own name"
    );
    for placeholder in html.split("placeholder=\"").skip(1) {
        assert!(
            placeholder.starts_with('"'),
            "a placeholder holds no example: {}",
            &placeholder[..placeholder.len().min(40)]
        );
    }
    assert!(
        section(&html, "server-0").contains(", no TLS</span>"),
        "{}",
        section(&html, "server-0")
    );
    assert!(
        section(&html, "server-1").contains("127.0.0.1:1, TLS</span>"),
        "{}",
        section(&html, "server-1")
    );

    let tested = press(
        &stack,
        &visit,
        "/settings/servers/1/test",
        &[
            ("was", "secure"),
            ("name", "secure"),
            ("host", "127.0.0.1"),
            ("port", "1"),
            ("tls", "on"),
            ("connections", "2"),
            ("priority", "0"),
            ("where", "row"),
        ],
    )
    .await;
    assert_eq!(tested.status, 200);
    let row = tested.text();
    assert!(
        row.starts_with("<li class=\"item\" id=\"server-1\">"),
        "{row}"
    );
    assert!(row.contains("Nothing answers at 127.0.0.1:1"), "{row}");
    let html = page(&stack, &visit, "/settings/servers").await;
    let health = section(&html, "server-1")
        .split("data-f=\"health\">")
        .nth(1)
        .unwrap()
        .split("</span>")
        .next()
        .unwrap()
        .to_owned();
    assert!(health.starts_with("Cannot connect, <time "), "{health}");
    assert!(
        health.contains("</time>: Nothing answers at 127.0.0.1:1."),
        "the time, then the problem: {health}"
    );

    let html = page(&stack, &visit, "/settings/categories").await;
    assert!(
        !section(&html, "category-0").contains("id=\"c0-name\""),
        "the row names the category; its form has no name box to grey out"
    );

    let html = page(&stack, &visit, "/settings/downloads").await;
    assert!(html.contains("data-when=\"days\">days</span>"), "{html}");
    assert!(html.contains("data-when=\"number\">jobs</span>"), "{html}");

    let html = page(&stack, &visit, "/settings/apps").await;
    assert!(
        html.contains("data-kind=\"sonarr\">Empty: Sonarr.</span>")
            && html.contains("data-kind=\"lidarr\">Empty: Lidarr.</span>"),
        "the Name hint is the chosen kind's name"
    );
    assert!(!html.contains("Empty: the kind of app."));

    let other = stack.serve.scratch.root.join("other-work");
    let saved = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("no_dupes", "off"),
            ("retention", "all"),
            ("work_dir", other.to_str().unwrap()),
        ],
    )
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let html = page(&stack, &visit, "/settings/servers").await;
    let notice = html
        .split("<div class=\"alert alert--info\" role=\"status\">")
        .nth(1)
        .unwrap();
    assert!(
        notice.contains("other-work") && notice.contains("/<wbr>"),
        "a long folder may break after each slash: {notice}"
    );
}

/// The `<option>` of the select `id` that is chosen, as its value.
fn chosen(html: &str, id: &str) -> String {
    let at = html
        .find(&format!("<select id=\"{id}\""))
        .unwrap_or_else(|| panic!("no select {id}"));
    let select = &html[at..at + html[at..].find("</select>").unwrap()];
    let option = select
        .split("<option value=\"")
        .skip(1)
        .find(|option| option.split_once('>').unwrap().0.contains("selected"))
        .unwrap_or_else(|| panic!("nothing is chosen in {id}"));
    option.split('"').next().unwrap().to_owned()
}

/// The opening tag of the element with this id.
fn tag_of<'a>(html: &'a str, id: &str) -> &'a str {
    let at = html
        .find(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("no field {id}"));
    let tag = &html[html[..at].rfind('<').unwrap()..];
    &tag[..tag.find('>').unwrap()]
}

/// What a browser posts from the Downloads page as it is: every text field with the value it
/// shows, each select with the choice it has, and no field that is turned off.
fn downloads_as_shown(html: &str) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    for name in [
        "work_dir",
        "rate_limit",
        "complete_dir",
        "watch_dir",
        "download_free",
        "bandwidth_max",
        "permissions",
    ] {
        fields.push((name.to_owned(), input_value(html, &format!("d-{name}"))));
    }
    for name in ["no_dupes", "retention"] {
        fields.push((name.to_owned(), chosen(html, &format!("d-{name}"))));
    }
    if !tag_of(html, "d-retention_count").contains(" disabled") {
        fields.push((
            "retention_count".to_owned(),
            input_value(html, "d-retention_count"),
        ));
    }
    fields
}

async fn post_shown(stack: &Stack, visit: &Visit, fields: &[(String, String)]) -> Resp {
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    post(stack, visit, "/settings/downloads/save", &fields).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_size_in_binary_units_is_shown_as_the_file_wrote_it_and_a_save_changes_nothing_else() {
    let (stack, visit) = signed_in("settings-downloads-binary", true, "").await;
    // A file written by hand: units and spellings the page would not write itself, with
    // comments beside them.
    let text = format!(
        "# my own notes\nrate_limit = \"2 MiB/s\"  # night time\n{}",
        config(&stack).replacen(
            "[downloads]\n",
            "[downloads]\nbandwidth_max = \"50MiB/s\"\ndownload_free = \"1GiB\"  # the guard\npermissions = \"755\"\nno_dupes = \"pause\"\nhistory_retention = \"days:14\"\n",
            1
        )
    );
    std::fs::write(&stack.serve.config, &text).unwrap();
    stack.serve.reload().await;

    let html = page(&stack, &visit, "/settings/downloads").await;
    assert_eq!(input_value(&html, "d-bandwidth_max"), "50MiB/s");
    assert_eq!(input_value(&html, "d-download_free"), "1GiB");
    assert_eq!(input_value(&html, "d-rate_limit"), "2MiB/s");
    assert_eq!(input_value(&html, "d-permissions"), "0755");

    let saved = post_shown(&stack, &visit, &downloads_as_shown(&html)).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(
        config(&stack),
        text,
        "a save of a form nobody touched leaves the file as the user wrote it, byte for byte"
    );

    let mut changed = downloads_as_shown(&html);
    for (name, value) in &mut changed {
        match name.as_str() {
            "rate_limit" => "5MB/s".clone_into(value),
            "bandwidth_max" => "52428800/s".clone_into(value),
            _ => {}
        }
    }
    let saved = post_shown(&stack, &visit, &changed).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(
        config(&stack),
        text.replace("rate_limit = \"2 MiB/s\"", "rate_limit = \"5MB/s\""),
        "only the key whose value changed is written, and 52428800/s is the 50MiB/s that was there"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_with_no_downloads_table_gains_none_from_a_save_of_the_untouched_form() {
    let (stack, visit) = signed_in("settings-downloads-untouched", true, "").await;
    let bare: String = config(&stack)
        .lines()
        .filter(|line| !line.starts_with("[downloads]") && !line.starts_with("complete_dir"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&stack.serve.config, &bare).unwrap();
    stack.serve.reload().await;
    let html = page(&stack, &visit, "/settings/downloads").await;
    let saved = post_shown(&stack, &visit, &downloads_as_shown(&html)).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(config(&stack), bare);
}

/// Every field a browser posts from the form whose action ends in `action`, hidden ones
/// included, with the value the page gave it: no field that is turned off, no box left unticked,
/// and no `csrf`, which [`post`] adds.
fn form_as_sent(html: &str, action: &str) -> Vec<(String, String)> {
    let start = html
        .match_indices("<form ")
        .map(|(at, _)| at)
        .find(|at| {
            let tag = &html[*at..*at + html[*at..].find('>').unwrap()];
            tag.contains(&format!("{action}\""))
        })
        .unwrap_or_else(|| panic!("no form posts to {action}"));
    let form = &html[start..start + html[start..].find("</form>").unwrap()];
    let mut fields = Vec::new();
    for (at, _) in form.match_indices('<') {
        let rest = &form[at + 1..];
        let tag = &rest[..rest.find('>').unwrap()];
        let Some(kind) = ["input ", "select ", "textarea "]
            .into_iter()
            .find(|kind| tag.starts_with(kind))
        else {
            continue;
        };
        let Some(name) = support::markup::attr(tag, "name") else {
            continue;
        };
        if tag.contains(" disabled")
            || name == "csrf"
            || (tag.contains("type=\"checkbox\"") && !tag.contains(" checked"))
        {
            continue;
        }
        let value = match kind {
            "input " => support::markup::attr(tag, "value").unwrap_or_default(),
            "select " => {
                let options = &rest[..rest.find("</select>").unwrap()];
                support::markup::attr(
                    options
                        .split("<option")
                        .find(|option| option.split_once('>').unwrap().0.contains(" selected"))
                        .unwrap_or_else(|| panic!("nothing is chosen in {name}")),
                    "value",
                )
                .unwrap()
            }
            _ => {
                let body = &rest[rest.find('>').unwrap() + 1..];
                body[..body.find("</textarea>").unwrap()].to_owned()
            }
        };
        fields.push((
            support::markup::unescape(&name),
            support::markup::unescape(&value),
        ));
    }
    fields
}

fn set(fields: &mut [(String, String)], name: &str, value: &str) {
    let field = fields
        .iter_mut()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("no field {name}"));
    value.clone_into(&mut field.1);
}

async fn post_sent(stack: &Stack, visit: &Visit, path: &str, fields: &[(String, String)]) -> Resp {
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    post(stack, visit, path, &fields).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloads_save_keeps_a_speed_limit_set_elsewhere_after_the_page_was_loaded() {
    let (stack, visit) = signed_in("settings-downloads-lost-update", true, "").await;
    let html = page(&stack, &visit, "/settings/downloads").await;
    let mut fields = form_as_sent(&html, "/settings/downloads/save");
    assert!(
        !table(&stack).contains_key("rate_limit"),
        "the page was loaded with no limit"
    );

    let speed = stack
        .serve
        .send(&visit.htmx(&stack, "/queue/speed").form(&[("value", "5M")]))
        .await;
    assert!(speed.status < 400, "{}", speed.text());
    let limit = table(&stack)["rate_limit"].clone();

    set(&mut fields, "permissions", "0775");
    let saved = post_sent(&stack, &visit, "/settings/downloads/save", &fields).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let table = table(&stack);
    assert_eq!(
        table["downloads"]["permissions"].as_str(),
        Some("0775"),
        "the field that was changed is saved"
    );
    assert_eq!(
        table.get("rate_limit"),
        Some(&limit),
        "the limit the Queue page set after the Downloads page was loaded stays"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_save_keeps_what_the_api_set_after_the_page_was_loaded() {
    let (stack, visit) = signed_in("settings-categories-lost-update", true, "").await;
    let html = page(&stack, &visit, "/settings/categories").await;
    let mut fields = form_as_sent(&html, "/settings/categories/0/save");
    assert!(fields.contains(&("was".to_owned(), "tv".to_owned())));

    stack
        .call("mode=set_config&section=categories&name=tv&dir=shows/elsewhere&priority=1&pp=1")
        .await;
    let before = table(&stack)["category"][0].clone();
    assert_eq!(before["pp"].as_integer(), Some(1), "{before:?}");

    set(&mut fields, "newznab", "5030");
    let saved = post_sent(&stack, &visit, "/settings/categories/0/save", &fields).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let after = table(&stack)["category"][0].clone();
    assert_eq!(
        after["newznab"].as_array().map(Vec::len),
        Some(1),
        "the field that was changed is saved: {after:?}"
    );
    for key in ["dir", "pp", "priority"] {
        assert_eq!(
            after.get(key),
            before.get(key),
            "{key}, which the API set after the page was loaded, stays"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_bad_field_of_the_downloads_form_is_said_at_once_in_plain_words() {
    let (stack, visit) = signed_in("settings-downloads-three", true, "").await;
    let before = config(&stack);
    let response = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("rate_limit", "fast"),
            ("download_free", "10 gigs"),
            ("permissions", "rwx"),
            ("no_dupes", "off"),
            ("retention", "days"),
            ("retention_count", "lots"),
        ],
    )
    .await;
    assert_eq!(response.status, 422);
    let html = response.text();
    let messages: Vec<String> = [
        "d-rate_limit",
        "d-download_free",
        "d-permissions",
        "d-retention_count",
    ]
    .into_iter()
    .map(|id| {
        error_of(&html, id).unwrap_or_else(|| panic!("one answer says what is wrong at {id}"))
    })
    .collect();
    for message in &messages {
        assert!(
            !message.contains('`'),
            "a message is words, not config syntax: {message}"
        );
    }
    assert_eq!(
        &messages[..3],
        [
            "Write a speed like 50MB/s.",
            "Write a size like 10GB.",
            "Write permissions as three digits from 0 to 7, like 775."
        ],
        "a field error says what to write"
    );
    assert_eq!(
        input_value(&html, "d-rate_limit"),
        "fast",
        "what was typed stays"
    );
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watched_folder_that_is_not_there_is_refused_when_new_and_left_alone_when_old() {
    let (stack, visit) = signed_in("settings-downloads-watch", true, "").await;
    let before = config(&stack);
    let post_watch = |watch: String| {
        let (stack, visit) = (&stack, &visit);
        async move {
            post(
                stack,
                visit,
                "/settings/downloads/save",
                &[
                    ("watch_dir", watch.as_str()),
                    ("no_dupes", "off"),
                    ("retention", "all"),
                ],
            )
            .await
        }
    };
    let missing = stack.serve.scratch.root.join("no/such/watch");
    let missing = missing.to_str().unwrap().to_owned();
    let refused = post_watch(missing.clone()).await;
    assert_eq!(refused.status, 422);
    assert_eq!(
        error_of(&refused.text(), "d-watch_dir").unwrap(),
        format!(
            "There is no folder at {missing}. Make it first. If fusenet runs in Docker, mount it into the container too."
        )
    );
    assert_eq!(config(&stack), before);

    let file = stack.serve.scratch.root.join("a-file");
    std::fs::write(&file, "x").unwrap();
    let refused = post_watch(file.to_str().unwrap().to_owned()).await;
    assert_eq!(refused.status, 422);
    assert!(
        error_of(&refused.text(), "d-watch_dir")
            .unwrap()
            .ends_with("is not a folder.")
    );

    // A file written by hand, or by an import, may name a folder that is gone. Saving some other
    // setting is not held up by it.
    let old = before.replacen(
        "[downloads]\n",
        &format!("[downloads]\nwatch_dir = \"{missing}\"\n"),
        1,
    );
    std::fs::write(&stack.serve.config, &old).unwrap();
    stack.serve.reload().await;
    let html = page(&stack, &visit, "/settings/downloads").await;
    assert_eq!(input_value(&html, "d-watch_dir"), missing);
    let mut shown = downloads_as_shown(&html);
    for (name, value) in &mut shown {
        if name == "no_dupes" {
            "pause".clone_into(value);
        }
    }
    let saved = post_shown(&stack, &visit, &shown).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert!(config(&stack).contains(&format!("watch_dir = \"{missing}\"")));

    let there = stack.serve.scratch.root.join("watch-there");
    std::fs::create_dir_all(&there).unwrap();
    let saved = post_watch(there.to_str().unwrap().to_owned()).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_downloads_page_has_nothing_that_looks_like_a_saved_value_and_one_row_for_history() {
    let (stack, visit) = signed_in("settings-downloads-words", true, "").await;
    let html = page(&stack, &visit, "/settings/downloads").await;
    assert!(
        !html.contains("class=\"lede\""),
        "no paragraph under the heading"
    );
    assert_eq!(
        html.matches("placeholder=\"").count(),
        html.matches("placeholder=\"\"").count(),
        "a placeholder is never a value: every one is empty"
    );
    for hint in [
        "Empty: no limit. For example 50MB/s.",
        "Apps that set the limit as a percentage use this as 100%.",
        "Empty: never pause. For example 10GB.",
    ] {
        assert!(html.contains(hint), "{hint}");
    }
    for gone in [
        "NZB files saved here are added, then moved to its added folder.",
        "Same name or NZB as a job in the queue or history.",
    ] {
        assert!(
            !html.contains(gone),
            "a hint that restates the label: {gone}"
        );
    }
    for label in [">Line speed<", ">Keep disk free<", ">Duplicates<"] {
        assert!(html.contains(label), "{label}");
    }
    assert!(html.contains("Add it, labelled DUPLICATE"));
    for gone in [
        "Full speed",
        "A job that is a duplicate",
        "Is added and marked",
        "d-default_pp",
        "After downloading",
        "The Queue&#39;s speed limit",
    ] {
        assert!(!html.contains(gone), "{gone}");
    }

    assert!(
        section(&html, "d-folders").contains("fields--paths"),
        "the folders get the page's width, one to a row"
    );

    // One row says how much history to keep, and the number waits for a choice that has one.
    let keep = section(&html, "d-history");
    assert!(keep.contains("<select id=\"d-retention\""), "{keep}");
    assert!(keep.contains("id=\"d-retention_count\""), "{keep}");
    for option in ["Every job", "Last N days", "Last N jobs"] {
        assert!(keep.contains(&format!(">{option}</option>")), "{option}");
    }
    assert!(
        tag_of(&html, "d-retention_count").contains(" disabled"),
        "every job has no number"
    );
    let days = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("no_dupes", "off"),
            ("retention", "days"),
            ("retention_count", "30"),
        ],
    )
    .await;
    assert_eq!(days.status, 303);
    let html = page(&stack, &visit, "/settings/downloads").await;
    assert!(!tag_of(&html, "d-retention_count").contains(" disabled"));
    assert_eq!(input_value(&html, "d-retention_count"), "30");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_security_page_shows_the_three_keys_and_no_other_page_or_secret_does() {
    let stack = stack("settings-keys", false, "").await;
    let mut text = config(&stack);
    text = text.replace(
        "[web]\n",
        "[web]\nprowlarr_api_key = \"prowlarr-secret-value-123\"\n",
    );
    std::fs::write(&stack.serve.config, &text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::another(&stack, "/settings/security").await;
    let (api, nzb, feed) = (
        stack.serve.key("api_key"),
        stack.serve.key("nzb_key"),
        stack.serve.key("feed_key"),
    );
    let hash_start = "pbkdf2-sha256$";
    let security = page(&stack, &visit, "/settings/security").await;
    for key in [&api, &nzb, &feed] {
        assert!(security.contains(key.as_str()), "a session sees the keys");
    }
    for path in PAGES {
        let html = page(&stack, &visit, path).await;
        for secret in [
            NEWS_PASSWORD,
            "prowlarr-secret-value-123",
            hash_start,
            UI_PASSWORD,
        ] {
            assert!(!html.contains(secret), "{path} shows {secret}");
        }
        if path != "/settings/security" {
            for key in [&api, &nzb, &feed] {
                assert!(!html.contains(key.as_str()), "{path} shows a key");
            }
        }
    }
    assert!(security.contains("Make a new API key"));
    assert!(!security.contains("Make a new Prowlarr"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_security_page_has_no_example_that_looks_like_a_setting_and_asks_before_it_cuts_anyone_off()
 {
    let stack = stack("settings-security-words", false, "").await;
    let visit = Visit::another(&stack, "/settings/security").await;
    let html = page(&stack, &visit, "/settings/security").await;
    assert_eq!(
        html.matches("placeholder=\"").count(),
        html.matches("placeholder=\"\"").count(),
        "a placeholder is never a value: a user reads one as a bypass that is set"
    );
    for hint in [
        "One per line, like 192.168.1.0/24. Empty: everyone needs the password.",
        "One per line. Never a whole Docker network.",
    ] {
        assert!(html.contains(hint), "{hint}");
    }
    assert!(
        !html.contains("class=\"lede\""),
        "no paragraph under the heading"
    );
    assert!(
        html.contains("hx-confirm=\"Make a new API key? Apps on the Apps page get it by themselves; any other app stops working until you paste the new key. Other browsers are logged out; this one stays in.\""),
        "{html}"
    );
    for gone in [
        "Every app that uses the old one stops working",
        "Making a new one ends every browser",
    ] {
        assert!(!html.contains(gone), "{gone}");
    }
    assert_eq!(
        html.matches("data-copy").count(),
        3,
        "each key has a Copy button"
    );
    assert!(
        html.contains("data-confirm=\"Log out every browser, this one too?\""),
        "Log out everywhere asks first"
    );
    let logout = section(&html, "sessions");
    assert!(logout.contains(">Log out everywhere</button>"), "{logout}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_and_a_password_change_name_every_mistake_at_once() {
    let (stack, visit) = signed_in("settings-all-at-once", true, "").await;
    let before = config(&stack);
    let missing = stack.serve.scratch.root.join("no/such/folder");
    let refused = post(
        &stack,
        &visit,
        "/settings/categories/0/save",
        &[
            ("was", "tv"),
            ("dir", missing.to_str().unwrap()),
            ("pp", "2"),
            ("priority", "high"),
            ("newznab", "5000, tv"),
        ],
    )
    .await;
    assert_eq!(refused.status, 422);
    let html = refused.text();
    assert!(error_of(&html, "c0-newznab").is_some(), "{html}");
    assert!(
        error_of(&html, "c0-dir").is_some(),
        "the folder is named in the same answer: {html}"
    );

    let refused = post(
        &stack,
        &visit,
        "/settings/security/password",
        &[("current", "nope"), ("new", "short"), ("confirm", "short")],
    )
    .await;
    assert_eq!(refused.status, 422);
    let html = refused.text();
    assert!(error_of(&html, "pw-current").is_some(), "{html}");
    assert_eq!(
        error_of(&html, "pw-new").as_deref(),
        Some("The password must have at least 8 characters."),
        "the new password is judged in the same answer"
    );
    assert_eq!(config(&stack), before);

    let html = page(&stack, &visit, "/settings/security").await;
    assert!(
        tag_of(&html, "pw-new").contains(" minlength=\"8\""),
        "the browser checks the length first, as the first-run page does"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_password_needs_the_current_one_ends_the_other_sessions_and_keeps_this_one() {
    let (stack, visit) = signed_in("settings-password", true, "").await;
    let elsewhere = Visit::another(&stack, "/queue").await;
    let before = config(&stack);
    let change = |current: &'static str, new: &'static str, confirm: &'static str| {
        vec![("current", current), ("new", new), ("confirm", confirm)]
    };
    for (what, fields, id, wanted) in [
        (
            "a wrong current password",
            change("nope", "a new password 99", "a new password 99"),
            "pw-current",
            "not the current password",
        ),
        (
            "a short one",
            change(UI_PASSWORD, "short", "short"),
            "pw-new",
            "at least 8",
        ),
        (
            "two that differ",
            change(UI_PASSWORD, "a new password 99", "a new password 98"),
            "pw-confirm",
            "not the same",
        ),
    ] {
        let response = post(&stack, &visit, "/settings/security/password", &fields).await;
        assert_eq!(response.status, 422, "{what}");
        let html = response.text();
        let message = error_of(&html, id).unwrap_or_else(|| panic!("{what}: none at {id}"));
        assert!(message.contains(wanted), "{what}: {message}");
        assert!(
            !html.contains("a new password 99"),
            "{what}: a password is not sent back"
        );
        assert_eq!(config(&stack), before, "{what}");
    }

    let done = post(
        &stack,
        &visit,
        "/settings/security/password",
        &change(UI_PASSWORD, "a new password 99", "a new password 99"),
    )
    .await;
    assert_eq!(done.status, 303, "{}", done.text());
    assert!(location(&done).contains("/settings/security?saved=1"));
    let renewed = done
        .session_cookie()
        .expect("the visitor who changed it gets a new session");
    assert_ne!(renewed, visit.session);
    let text = config(&stack);
    assert!(text.contains("password_hash = \"pbkdf2-sha256$"));
    assert!(
        !text.contains("a new password 99"),
        "only the hash is stored"
    );

    let old = stack.serve.send(&visit.get("/queue")).await;
    assert_eq!(old.status, 303, "the old session ended");
    let other = stack.serve.send(&elsewhere.get("/queue")).await;
    assert_eq!(other.status, 303, "so did every other browser's");
    let page = stack
        .serve
        .send(&Req::get("/settings/security?saved=1").cookie(&renewed))
        .await;
    assert_eq!(page.status, 200, "the new one works");
    assert!(page.text().contains("Saved."));

    let origin = format!("http://{}", stack.serve.addr);
    let login = |password: &'static str| {
        Req::post("/login")
            .header("Origin", &origin)
            .form(&[("password", password)])
    };
    assert_eq!(stack.serve.send(&login(UI_PASSWORD)).await.status, 401);
    assert_eq!(
        stack.serve.send(&login("a new password 99")).await.status,
        303
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_replaced_on_its_own_and_the_old_one_stops_working_while_this_browser_stays_in() {
    let (stack, visit) = signed_in("settings-rotate", true, "").await;
    let elsewhere = Visit::another(&stack, "/queue").await;
    let old = stack.serve.key("api_key");
    let nzb = stack.serve.key("nzb_key");
    let feed = stack.serve.key("feed_key");

    let rotated = press(&stack, &visit, "/settings/security/rotate/api", &[]).await;
    assert_eq!(rotated.status, 200);
    assert!(
        rotated
            .header("hx-redirect")
            .unwrap()
            .contains("/settings/security?saved=1")
    );
    let renewed = rotated
        .session_cookie()
        .expect("a new session for this browser");
    stack.serve.forget_keys();
    let new = stack.serve.key("api_key");
    assert_ne!(new, old);
    assert_eq!(new.len(), 32);
    assert_eq!(
        stack.serve.key("nzb_key"),
        nzb,
        "the other keys are as they were"
    );
    assert_eq!(stack.serve.key("feed_key"), feed);
    let refused = stack
        .serve
        .get(&format!("/api?mode=get_config&apikey={old}&output=json"))
        .await;
    assert_eq!(refused.status, 403, "{}", refused.text());
    assert_eq!(
        stack
            .serve
            .get(&format!("/api?mode=get_config&apikey={new}&output=json"))
            .await
            .status,
        200
    );
    assert_eq!(stack.serve.send(&elsewhere.get("/queue")).await.status, 303);
    let page = stack
        .serve
        .send(&Req::get("/settings/security").cookie(&renewed))
        .await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains(&new));

    let feed_rotated = post(
        &stack,
        &visit_for(&stack, &renewed).await,
        "/settings/security/rotate/feed",
        &[],
    )
    .await;
    assert_eq!(feed_rotated.status, 303, "{}", feed_rotated.text());
    stack.serve.forget_keys();
    assert_ne!(stack.serve.key("feed_key"), feed);
    assert_eq!(stack.serve.key("api_key"), new);
}

/// The visitor of a session already made.
async fn visit_for(stack: &Stack, session: &str) -> Visit {
    let html = stack
        .serve
        .send(&Req::get("/settings/security").cookie(session))
        .await
        .text();
    let at = html.find("X-CSRF-Token&#34;:&#34;").unwrap() + "X-CSRF-Token&#34;:&#34;".len();
    Visit {
        token: html[at..at + 64].to_owned(),
        session: session.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_comes_from_the_environment_is_not_the_pages_to_replace() {
    let serve_env = vec![("SETTINGS_TEST_NZB".to_owned(), "n".repeat(32))];
    let stack = support::stack::Stack::start(
        "settings-env-key",
        support::stack::Make {
            files: vec![("a.bin", 1000)],
            part_size: 1000,
            no_server: true,
            env: serve_env,
            ..support::stack::Make::default()
        },
    )
    .await;
    support::ui::set_password(&stack);
    let text: String = config(&stack)
        .lines()
        .filter(|line| !line.starts_with("nzb_key"))
        .map(|line| format!("{line}\n"))
        .collect();
    let text = text.replace("[web]\n", "[web]\nnzb_key_env = \"SETTINGS_TEST_NZB\"\n");
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::another(&stack, "/settings/security").await;
    let html = page(&stack, &visit, "/settings/security").await;
    assert!(
        html.contains("SETTINGS_TEST_NZB"),
        "the page says where it comes from"
    );
    assert!(!html.contains("Make a new NZB key"));
    let before = config(&stack);
    let tried = post(&stack, &visit, "/settings/security/rotate/nzb", &[]).await;
    assert_eq!(tried.status, 422);
    let html = tried.text();
    assert!(
        html.contains("SETTINGS_TEST_NZB") && html.contains("change it there"),
        "{html}"
    );
    assert_eq!(config(&stack), before);
    let by_htmx = press(&stack, &visit, "/settings/security/rotate/nzb", &[]).await;
    assert_eq!(by_htmx.status, 422);
    assert!(by_htmx.text().contains("change it there"));
}

#[tokio::test(flavor = "multi_thread")]
async fn who_can_get_in_is_saved_with_its_lists_and_what_the_file_refuses_is_said_on_the_field() {
    let (stack, visit) = signed_in("settings-access", true, "").await;
    let saved = post(
        &stack,
        &visit,
        "/settings/security/access",
        &[
            ("auth", "local_bypass"),
            ("local_networks", "192.168.1.0/24\n10.0.0.0/8"),
            ("auth_header", ""),
            ("trusted_proxies", "192.168.1.5, 192.168.1.6"),
            ("allowed_hosts", "fusenet.example.com"),
        ],
    )
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let web = table(&stack)["web"].clone();
    assert_eq!(web["auth"].as_str(), Some("local_bypass"));
    assert_eq!(web["local_networks"].as_array().unwrap().len(), 2);
    assert_eq!(web["trusted_proxies"].as_array().unwrap().len(), 2);
    assert_eq!(
        web["allowed_hosts"][0].as_str(),
        Some("fusenet.example.com")
    );
    let html = page(&stack, &visit, "/settings/security").await;
    assert!(html.contains("<option value=\"local_bypass\" selected>"));
    assert!(
        html.contains("192.168.1.0/24\n10.0.0.0/8"),
        "one entry to a line"
    );

    let before = config(&stack);
    // From here this machine skips the password, so the page's token is another visitor's.
    let visit = Visit::another(&stack, "/settings/security").await;
    for (what, fields, id, wanted) in [
        (
            "a range that is none",
            vec![("auth", "required"), ("local_networks", "300.1.1.1/8")],
            "ac-local_networks",
            "300.1.1.1",
        ),
        (
            "a proxy that is a name",
            vec![("auth", "required"), ("trusted_proxies", "nginx")],
            "ac-trusted_proxies",
            "nginx",
        ),
        (
            "a mode that is not one",
            vec![("auth", "anyone")],
            "ac-auth",
            "choices",
        ),
        (
            "a header that is not a header name",
            vec![("auth", "required"), ("auth_header", "Remote User!")],
            "ac-auth_header",
            "header name",
        ),
    ] {
        let response = post(&stack, &visit, "/settings/security/access", &fields).await;
        assert_eq!(response.status, 422, "{what}");
        let message =
            error_of(&response.text(), id).unwrap_or_else(|| panic!("{what}: none at {id}"));
        assert!(message.contains(wanted), "{what}: {message}");
        assert_eq!(config(&stack), before, "{what}");
    }
    let external = post(
        &stack,
        &visit,
        "/settings/security/access",
        &[("auth", "external"), ("auth_header", "Remote-User")],
    )
    .await;
    assert_eq!(external.status, 422);
    assert!(
        external.text().contains("trusted_proxies"),
        "external needs a proxy"
    );
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_from_outside_is_text_on_every_settings_page() {
    let (stack, visit) = signed_in("settings-hostile", true, "").await;
    let mut text = config(&stack);
    text.push_str(&format!(
        "\n[[server]]\nname = \"{HOSTILE}\"\nhost = \"h.example\"\n\n[[category]]\nname = \"{HOSTILE}\"\n"
    ));
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;
    for path in [
        "/settings/servers",
        "/settings/categories",
        "/system/status",
    ] {
        let html = page(&stack, &visit, path).await;
        assert!(!html.contains("<img"), "{path}");
        assert!(!html.contains("onerror=alert(1)>"), "{path}");
        assert!(html.contains(HOSTILE_ESCAPED), "{path}: {html}");
    }
    let bad = post(
        &stack,
        &visit,
        "/settings/servers/new/save",
        &[
            ("name", HOSTILE),
            ("host", HOSTILE),
            ("port", HOSTILE),
            ("username", HOSTILE),
        ],
    )
    .await;
    assert_eq!(bad.status, 422);
    let html = bad.text();
    assert!(!html.contains("<img"), "what was typed comes back as text");
    assert!(html.contains(HOSTILE_ESCAPED));
    let bad = post(
        &stack,
        &visit,
        "/settings/categories/new/save",
        &[
            ("name", "x"),
            ("dir", HOSTILE),
            ("newznab", HOSTILE),
            ("priority", HOSTILE),
        ],
    )
    .await;
    assert!(!bad.text().contains("<img"));
    let tested = press(
        &stack,
        &visit,
        "/settings/servers/new/test",
        &[("host", HOSTILE), ("port", "1")],
    )
    .await;
    assert!(!tested.text().contains("<img"), "{}", tested.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_changed_outside_is_found_on_the_page_refuses_a_save_and_is_taken_up_by_reload() {
    let (stack, visit) = signed_in("settings-outside-edit", true, "").await;
    let clean = page(&stack, &visit, "/settings/servers").await;
    assert!(!clean.contains("Reload config"));

    let mut text = config(&stack);
    text.push_str("\n# edited by hand\n[[category]]\nname = \"by-hand\"\n");
    std::fs::write(&stack.serve.config, &text).unwrap();
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(html.contains("changed outside fusenet"), "{html}");
    assert!(html.contains("Reload config"));
    assert!(html.contains("action=\"/settings/reload/servers\""));

    let refused = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[("no_dupes", "pause"), ("retention", "all")],
    )
    .await;
    assert_eq!(refused.status, 422);
    let html = refused.text();
    assert!(
        html.contains("config.toml was changed outside fusenet, so nothing was saved."),
        "{html}"
    );
    assert!(
        html.contains(
            "name=\"reload_first\" value=\"1\">Reload the file and save my change</button>"
        ),
        "one button reads the file again and saves what was typed: {html}"
    );
    assert!(
        html.contains("class=\"form-changed\""),
        "the page-top note gives way: {html}"
    );
    assert_eq!(config(&stack), text, "the outside edit stands");

    let both = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("no_dupes", "pause"),
            ("retention", "all"),
            ("reload_first", "1"),
        ],
    )
    .await;
    assert_eq!(both.status, 303, "{}", both.text());
    let saved = config(&stack);
    assert!(
        saved.contains("# edited by hand")
            && saved.contains("by-hand")
            && saved.contains("no_dupes = \"pause\""),
        "the outside edit and the typed change are both in the file: {saved}"
    );
    std::fs::write(&stack.serve.config, &text).unwrap();

    let reloaded = post(&stack, &visit, "/settings/reload/downloads", &[]).await;
    assert_eq!(reloaded.status, 303);
    assert!(location(&reloaded).ends_with("/settings/downloads?done=reloaded"));
    assert!(
        page(&stack, &visit, "/settings/downloads?done=reloaded")
            .await
            .contains("data-done>Read config.toml again.</p>")
    );
    assert!(
        !page(&stack, &visit, "/settings/servers")
            .await
            .contains("Reload config")
    );
    let again = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[("no_dupes", "pause"), ("retention", "all")],
    )
    .await;
    assert_eq!(again.status, 303);
    let text = config(&stack);
    assert!(
        text.contains("# edited by hand") && text.contains("by-hand"),
        "{text}"
    );
    assert!(text.contains("no_dupes = \"pause\""));

    std::fs::write(&stack.serve.config, "[web]\nlisten = 3\n").unwrap();
    let bad = post(&stack, &visit, "/settings/reload", &[]).await;
    assert_eq!(bad.status, 422);
    assert!(bad.text().contains("old settings stay"), "{}", bad.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_servers_page_says_so_when_the_downloader_has_no_server() {
    let (stack, visit) = signed_in("settings-no-server", true, "").await;
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(html.contains("No news server is in use."), "{html}");
    assert!(html.contains("Add server"));
}

#[tokio::test(flavor = "multi_thread")]
async fn under_a_url_base_every_link_form_and_redirect_of_the_pages_carries_it() {
    use support::serve::{Opts, Serve, config_text};
    let serve = Serve::start(
        "settings-url-base",
        Opts {
            config: Some(config_text("url_base = \"/fusenet\"\n")),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let origin = format!("http://{}", serve.addr);
    let login = Req::post("/fusenet/login")
        .header("Origin", &origin)
        .form(&[("password", UI_PASSWORD)]);
    let session = serve.send(&login).await.session_cookie().unwrap();
    let get = |path: &str| Req::get(path).cookie(&session);
    for path in [
        "/fusenet/settings/servers",
        "/fusenet/settings/categories",
        "/fusenet/settings/downloads",
        "/fusenet/settings/security",
        "/fusenet/system/status",
    ] {
        let html = serve.send(&get(path)).await.text();
        for attribute in ["action=\"", "hx-post=\"", "formaction=\""] {
            for (at, _) in html.match_indices(attribute) {
                let value = &html[at + attribute.len()..];
                let value = &value[..value.find('"').unwrap()];
                assert!(value.starts_with("/fusenet/"), "{path}: {attribute}{value}");
            }
        }
        assert!(
            html.contains("href=\"/fusenet/settings/servers\""),
            "{path}"
        );
    }
    let html = serve.send(&get("/fusenet/settings/servers")).await.text();
    let at = html.find("X-CSRF-Token&#34;:&#34;").unwrap() + "X-CSRF-Token&#34;:&#34;".len();
    let token = &html[at..at + 64];
    let saved = serve
        .send(
            &Req::post("/fusenet/settings/servers/new/save")
                .cookie(&session)
                .header("Origin", &origin)
                .form(&[
                    ("csrf", token),
                    ("host", "news.example"),
                    ("tls", "on"),
                    ("enabled", "on"),
                    ("connections", "5"),
                    ("priority", "0"),
                ]),
        )
        .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert!(
        location(&saved).starts_with("/fusenet/settings/servers?saved=1"),
        "{}",
        location(&saved)
    );
    let failed = serve
        .send(
            &Req::post("/fusenet/settings/servers/new/save")
                .cookie(&session)
                .header("Origin", &origin)
                .form(&[("csrf", token), ("host", "")]),
        )
        .await;
    assert_eq!(failed.status, 422);
    assert!(
        failed
            .text()
            .contains("action=\"/fusenet/settings/servers/new/save\"")
    );
}

/// A category's folder that is a full path: what a session may set and the API may not, and where
/// a job in such a category lands.
mod category_folders {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use super::*;
    use support::Scratch;
    use support::arr::import_path;
    use support::config_edit::call;
    use support::sab::{added, upload, urlencode};

    /// The seeded categories are tv, movies and music, so movies is the second.
    const MOVIES: usize = 1;

    /// A folder made under `scratch`, which is outside the data directory of the stack.
    fn made(scratch: &Scratch, name: &str) -> PathBuf {
        let path = scratch.root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn text(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    /// The form of the movies card with `dir`, as a browser posts it.
    async fn set_movies(stack: &Stack, visit: &Visit, dir: &str) -> Resp {
        post(
            stack,
            visit,
            &format!("/settings/categories/{MOVIES}/save"),
            &[
                ("was", "movies"),
                ("dir", dir),
                ("pp", "2"),
                ("priority", "default"),
                ("newznab", ""),
            ],
        )
        .await
    }

    fn movies_dir(stack: &Stack) -> Option<String> {
        table(stack)["category"][MOVIES]["dir"]
            .as_str()
            .map(str::to_owned)
    }

    async fn add_in(stack: &Stack, cat: &str, name: &str, extra: &str) -> String {
        let query = format!("mode=addfile&cat={cat}&nzbname={}{extra}", urlencode(name));
        added(
            &upload(
                &stack.serve,
                &query,
                &stack.key(),
                &[("name", &format!("{name}.nzb"), stack.nzb.as_bytes())],
            )
            .await,
        )
    }

    async fn storage_of(stack: &Stack, id: &str) -> String {
        stack
            .call("mode=history&limit=0")
            .await
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
            .map(|slot| slot.get("storage").str().to_owned())
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_sets_a_category_folder_outside_the_finished_folder_and_the_page_says_where_files_land()
     {
        let (stack, visit) = signed_in("catdir-set", true, "").await;
        let outside = Scratch::new("catdir-set-outside");
        let books = made(&outside, "media/books");

        let saved = set_movies(&stack, &visit, text(&books)).await;
        assert_eq!(saved.status, 303, "{}", saved.text());
        assert_eq!(movies_dir(&stack).as_deref(), Some(text(&books)));
        assert_eq!(
            std::fs::read_dir(&books).unwrap().count(),
            0,
            "the write probe is removed"
        );

        let html = page(&stack, &visit, "/settings/categories").await;
        assert_eq!(input_value(&html, "c1-dir"), text(&books));
        assert!(
            section(&html, "category-1").contains(&format!(
                "<code>{}</code>",
                broken(&books.display().to_string())
            )),
            "an absolute folder is where the files land"
        );
        assert!(
            section(&html, "category-0").contains(&format!(
                "<code>{}</code>",
                broken(&format!("{}/tv", stack.complete.display()))
            )),
            "a relative folder is below the finished folder"
        );
        assert!(
            section(&html, "category-default").contains(&format!(
                "<code>{}</code>",
                broken(&stack.complete.display().to_string())
            )),
            "the default category has no subfolder"
        );

        let other = made(&outside, "media/other");
        let slash = format!("{}/", other.display());
        let saved = set_movies(&stack, &visit, &slash).await;
        assert_eq!(saved.status, 303, "{}", saved.text());
        assert_eq!(
            movies_dir(&stack).as_deref(),
            Some(text(&other)),
            "a slash at the end is not part of the folder"
        );

        let below = made(&outside, "media/other/deeper");
        let saved = set_movies(&stack, &visit, text(&below)).await;
        assert_eq!(saved.status, 303, "{}", saved.text());

        let relative = set_movies(&stack, &visit, "films").await;
        assert_eq!(relative.status, 303);
        assert_eq!(
            movies_dir(&stack).as_deref(),
            Some("films"),
            "a relative folder still works"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_folder_below_the_finished_folder_is_taken_even_when_the_finished_folder_is_in_the_data_directory()
     {
        let (stack, visit) = signed_in("catdir-below", true, "").await;
        let data = stack.serve.data_dir();
        let complete = data.join("complete");
        let moved = config(&stack).replace("~/dl/complete", text(&complete));
        std::fs::write(&stack.serve.config, moved).unwrap();
        stack.serve.reload().await;

        let below = complete.join("books");
        std::fs::create_dir_all(&below).unwrap();
        let saved = set_movies(&stack, &visit, text(&below)).await;
        assert_eq!(saved.status, 303, "{}", saved.text());
        assert_eq!(movies_dir(&stack).as_deref(), Some(text(&below)));
        let beside = data.join("elsewhere");
        std::fs::create_dir_all(&beside).unwrap();
        let refused = set_movies(&stack, &visit, text(&beside)).await;
        assert_eq!(
            refused.status, 422,
            "the rest of the data directory stays out"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_folder_that_is_unsafe_missing_not_a_folder_not_writable_or_fusenets_own_is_refused_on_its_field()
     {
        let (stack, visit) = signed_in("catdir-refused", true, "").await;
        let outside = Scratch::new("catdir-refused-outside");
        let before = config(&stack);
        std::fs::create_dir_all(&stack.work).unwrap();
        let data = stack.serve.data_dir();
        let a_file = outside.root.join("a-file");
        std::fs::write(&a_file, b"x").unwrap();
        let link = outside.root.join("link-to-data");
        std::os::unix::fs::symlink(&data, &link).unwrap();
        let missing = outside.root.join("not-there");

        let mut cases: Vec<(&str, String, &str)> = vec![
            ("the root", "/".into(), "No ., no .. and no empty part"),
            (
                "a dot dot",
                "/media/../etc".into(),
                "No ., no .. and no empty part",
            ),
            (
                "a dot",
                "/media/./books".into(),
                "No ., no .. and no empty part",
            ),
            (
                "an empty part",
                "/media//books".into(),
                "No ., no .. and no empty part",
            ),
            (
                "a relative dot dot",
                "../x".into(),
                "No ., no .. and no empty part",
            ),
            (
                "a backslash",
                "a\\b".into(),
                "No ., no .. and no empty part",
            ),
            (
                "a control character",
                "/media/a\u{1}b".into(),
                "No ., no .. and no empty part",
            ),
            (
                "a folder that is not there",
                text(&missing).into(),
                "no folder",
            ),
            ("a file", text(&a_file).into(), "is not a folder"),
            ("the work folder", text(&stack.work).into(), "work folder"),
            ("the data folder", text(&data).into(), "data folder"),
            (
                "the stored NZBs",
                text(&data.join("nzb")).into(),
                "data folder",
            ),
            (
                "a link to the data folder",
                text(&link).into(),
                "data folder",
            ),
        ];
        let read_only = made(&outside, "read-only");
        std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::File::create(read_only.join("probe")).is_ok() {
            eprintln!("the test runs as a user who can write anywhere: no read-only case");
        } else {
            cases.push((
                "a folder it cannot write",
                text(&read_only).into(),
                "cannot write",
            ));
        }
        for (what, dir, wanted) in cases {
            let response = set_movies(&stack, &visit, &dir).await;
            assert_eq!(response.status, 422, "{what}");
            let html = response.text();
            let message = error_of(&html, "c1-dir").unwrap_or_else(|| panic!("{what}: no message"));
            assert!(message.contains(wanted), "{what}: {message}");
            assert_eq!(config(&stack), before, "{what}: nothing is written");
            assert_eq!(
                input_value(&html, "c1-dir"),
                dir,
                "{what}: the field keeps what was typed"
            );
        }
        std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o755)).unwrap();
        for entry in [&read_only, &outside.root, &data.join("nzb")] {
            assert!(
                std::fs::read_dir(entry)
                    .map(|mut entries| entries.all(|e| !e
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .contains("probe")))
                    .unwrap_or(true),
                "{}: no probe file is left",
                entry.display()
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_folder_the_form_does_not_touch_is_kept_even_when_it_cannot_be_reached_now() {
        let (stack, visit) = signed_in("catdir-kept", true, "").await;
        let outside = Scratch::new("catdir-kept-outside");
        let books = made(&outside, "books");
        assert_eq!(set_movies(&stack, &visit, text(&books)).await.status, 303);
        std::fs::remove_dir(&books).unwrap();

        let again = post(
            &stack,
            &visit,
            &format!("/settings/categories/{MOVIES}/save"),
            &[
                ("was", "movies"),
                ("dir", text(&books)),
                ("pp", "3"),
                ("priority", "high"),
                ("newznab", "2000"),
            ],
        )
        .await;
        assert_eq!(again.status, 303, "{}", again.text());
        let movies = table(&stack)["category"][MOVIES].clone();
        assert_eq!(movies["dir"].as_str(), Some(text(&books)));
        assert_eq!(movies["pp"].as_integer(), Some(3));
        assert_eq!(movies["priority"].as_str(), Some("high"));

        let elsewhere = outside.root.join("elsewhere");
        let moved = set_movies(&stack, &visit, text(&elsewhere)).await;
        assert_eq!(moved.status, 422, "a changed folder is looked at");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_api_and_a_key_cannot_set_an_absolute_folder_and_the_api_leaves_the_one_a_session_set()
     {
        let (stack, visit) = signed_in("catdir-api", true, "").await;
        let outside = Scratch::new("catdir-api-outside");
        let books = made(&outside, "books");
        assert_eq!(set_movies(&stack, &visit, text(&books)).await.status, 303);
        let before = config(&stack);

        for dir in ["/media/other", text(&made(&outside, "other"))] {
            let response = call(
                &stack.serve,
                &format!(
                    "mode=set_config&section=categories&name=movies&dir={}",
                    urlencode(dir)
                ),
            )
            .await;
            assert_eq!(response.status, 200);
            assert_eq!(
                response.text(),
                r#"{"status":false,"error":"invalid value"}"#,
                "{dir}"
            );
            assert_eq!(config(&stack), before, "{dir}");
        }

        let response = call(
            &stack.serve,
            "mode=set_config&section=categories&name=movies&priority=2",
        )
        .await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(
            movies_dir(&stack).as_deref(),
            Some(text(&books)),
            "a change of another field keeps the folder"
        );

        let key = stack.key();
        let other = made(&outside, "key-other");
        let fields = [
            ("csrf", visit.token.as_str()),
            ("was", "movies"),
            ("dir", text(&other)),
            ("priority", "default"),
        ];
        let origin = format!("http://{}", stack.serve.addr);
        let after = config(&stack);
        for path in [
            format!("/settings/categories/{MOVIES}/save?apikey={key}"),
            format!("/settings/categories/{MOVIES}/save"),
        ] {
            let by_key = Req::post(&path)
                .header("X-Api-Key", &key)
                .header("Origin", &origin)
                .form(&fields);
            let response = stack.serve.send(&by_key).await;
            assert_eq!(response.status, 303, "{path}");
            assert!(
                location(&response).ends_with("/login"),
                "{path}: {}",
                location(&response)
            );
            assert_eq!(config(&stack), after, "{path}: a key is not a session");
        }
    }

    /// Adds `name` in `cat` and gives its history slot once it is completed.
    async fn completed_in(stack: &Stack, cat: &str, name: &str) -> (String, String) {
        let id = add_in(stack, cat, name, "").await;
        stack.completed(&id).await;
        let storage = storage_of(stack, &id).await;
        (id, storage)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_in_a_category_with_a_full_path_publishes_there_and_history_and_the_import_rule_find_it()
     {
        let stack = stack("catdir-job", false, "").await;
        let visit = Visit::another(&stack, "/settings/servers").await;
        let outside = Scratch::new("catdir-job-outside");
        let books = made(&outside, "media/books");
        assert_eq!(set_movies(&stack, &visit, text(&books)).await.status, 303);

        let (_, in_tv) = completed_in(&stack, "tv", "Plain.Show").await;
        let (_, storage) = completed_in(&stack, "movies", "Some.Movie").await;
        let folder = books.join("Some.Movie");
        assert_eq!(storage, text(&folder), "storage is the absolute folder");
        assert_eq!(import_path(&storage, "Some.Movie"), folder);
        assert_eq!(
            support::sha256_file(&folder.join("a.bin")),
            support::sha256_file(&Path::new(&in_tv).join("a.bin")),
            "the same bytes as in a category below the finished folder"
        );
        assert!(
            !stack.complete.join("movies").join("Some.Movie").exists(),
            "and not below the finished folder"
        );
        assert!(
            std::fs::read_dir(&stack.work).map_or(0, Iterator::count) == 0,
            "the work folder is empty again"
        );

        let (_, again) = completed_in(&stack, "movies", "Some.Movie").await;
        assert_eq!(
            again,
            text(&books.join("Some.Movie.1")),
            "a taken name is numbered"
        );
        std::fs::create_dir(books.join("Taken")).unwrap();
        let (_, numbered) = completed_in(&stack, "movies", "Taken").await;
        assert_eq!(
            numbered,
            text(&books.join("Taken.1")),
            "a folder on the disk is taken too"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_keeps_the_folder_it_was_added_with_when_its_category_changes_after() {
        let stack = stack("catdir-later", false, "").await;
        let visit = Visit::another(&stack, "/settings/servers").await;
        let outside = Scratch::new("catdir-later-outside");
        let first = made(&outside, "first");
        let second = made(&outside, "second");
        assert_eq!(set_movies(&stack, &visit, text(&first)).await.status, 303);

        let id = add_in(&stack, "movies", "Waits", "&priority=-2").await;
        assert_eq!(set_movies(&stack, &visit, text(&second)).await.status, 303);
        stack
            .call(&format!("mode=queue&name=resume&value={id}"))
            .await;
        stack.completed(&id).await;
        assert_eq!(storage_of(&stack, &id).await, text(&first.join("Waits")));

        let (_, next) = completed_in(&stack, "movies", "Added.After").await;
        assert_eq!(
            next,
            text(&second.join("Added.After")),
            "the next job takes the new folder"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_publishes_to_a_folder_on_another_filesystem() {
        let shm = Path::new("/dev/shm");
        let stack = stack("catdir-other-fs", false, "").await;
        std::fs::create_dir_all(&stack.complete).unwrap();
        if !shm.is_dir()
            || std::fs::metadata(shm).unwrap().dev()
                == std::fs::metadata(&stack.complete).unwrap().dev()
        {
            eprintln!("no second filesystem: /dev/shm is not a separate mount here");
            return;
        }
        let visit = Visit::another(&stack, "/settings/servers").await;
        let other = Scratch::new("catdir-other-fs-dir");
        let off_disk = shm.join(format!(
            "fusenet-catdir-{}",
            other.root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::create_dir_all(&off_disk).unwrap();
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _remove = Remove(off_disk.clone());
        assert_eq!(
            set_movies(&stack, &visit, text(&off_disk)).await.status,
            303
        );

        let (_, in_tv) = completed_in(&stack, "tv", "On.Disk").await;
        let (_, storage) = completed_in(&stack, "movies", "Off.Disk").await;
        assert_eq!(storage, text(&off_disk.join("Off.Disk")));
        assert_ne!(
            std::fs::metadata(&storage).unwrap().dev(),
            std::fs::metadata(&in_tv).unwrap().dev()
        );
        assert_eq!(
            support::sha256_file(&Path::new(&storage).join("a.bin")),
            support::sha256_file(&Path::new(&in_tv).join("a.bin")),
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deleting_a_history_row_with_its_files_removes_a_folder_in_a_category_folder_and_no_other()
     {
        let stack = stack("catdir-delete", false, "").await;
        let visit = Visit::another(&stack, "/settings/servers").await;
        let outside = Scratch::new("catdir-delete-outside");
        let books = made(&outside, "books");
        assert_eq!(set_movies(&stack, &visit, text(&books)).await.status, 303);

        let (id, storage) = completed_in(&stack, "movies", "Goes.Away").await;
        let answer = stack
            .call(&format!("mode=history&name=delete&value={id}&del_files=1"))
            .await;
        assert!(answer.get("status").bool(), "{answer:?}");
        assert!(!Path::new(&storage).exists(), "the folder is deleted");
        assert!(books.is_dir(), "the category's folder stays");

        let (id, storage) = completed_in(&stack, "movies", "Stays").await;
        let gone = press(
            &stack,
            &visit,
            &format!("/settings/categories/{MOVIES}/delete"),
            &[("was", "movies")],
        )
        .await;
        assert_eq!(gone.status, 200);
        let answer = stack
            .call(&format!("mode=history&name=delete&value={id}&del_files=1"))
            .await;
        assert!(answer.get("status").bool(), "{answer:?}");
        assert!(
            Path::new(&storage).is_dir(),
            "a folder that no setting names any more is not the server's to delete"
        );
    }
}

// Import: the upload, the preview, the import, and what is done with the file between them.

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
    [sorted(would), sorted(not)]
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
        html.contains("name=\"replace\""),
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
        ("setting".to_owned(), "scripts_dir".to_owned()),
        ("setting".to_owned(), "script of pwn".to_owned()),
        ("category".to_owned(), "own".to_owned()),
    ];
    for report in [&html, &done.text()] {
        let not = listed(report, "Not imported");
        for item in &not_imported {
            assert!(not.contains(item), "{item:?} not in {not:?}");
        }
        let text = unescaped(report);
        assert!(text.contains("set only in config.toml"), "{text}");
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
        &[("upload", token.as_str()), ("replace", "on")],
    )
    .await;
    for (preview, why, not) in [
        (&keeping, "differs in dir", "fusenet's own data folder"),
        (&replacing, "fusenet's own data folder", "differs in dir"),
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
    let replacing = [("upload", token.as_str()), ("replace", "on")];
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
        for key in ["work_dir", "watch_dir"] {
            assert!(
                not.contains(&("setting".to_owned(), key.to_owned())),
                "{key} not in {not:?}"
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
    assert_eq!(sorted(listed(&html, "Would import")), sorted(would));
    assert_eq!(sorted(listed(&html, "Not imported")), sorted(not));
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
        &[("upload", &token), ("replace", "on")],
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
        &[("upload", &token), ("replace", "on")],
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
    let garbage = upload(
        &stack,
        &visit,
        "sabnzbd.ini",
        &[0u8, 159, 146, 150, 1, 2, 3].repeat(900),
    )
    .await;
    assert_eq!(garbage.status, 422, "{}", garbage.text());
    assert!(
        garbage.text().contains("not a SABnzbd"),
        "{}",
        garbage.text()
    );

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
async fn a_page_says_what_was_done_in_fixed_words_and_a_made_up_note_says_nothing() {
    let (stack, visit) = signed_in("settings-done-words", false, "").await;
    for (query, wanted) in [
        ("saved=1", "Saved."),
        ("done=deleted&name=Old+provider", "Deleted Old provider."),
        ("done=on&name=news", "Turned on news."),
        ("done=off&name=news", "Turned off news."),
        ("done=connected&name=Sonarr+4K", "Connected Sonarr 4K."),
        ("done=disconnected&name=Sonarr", "Disconnected Sonarr."),
        ("done=removed&name=Sonarr", "Removed Sonarr from fusenet."),
    ] {
        let html = page(&stack, &visit, &format!("/settings/servers?{query}")).await;
        assert!(
            html.contains(&format!("data-done>{wanted}</p>")),
            "{query}: {html}"
        );
    }
    let hostile = page(
        &stack,
        &visit,
        "/settings/servers?done=deleted&name=%3Cb%3Ex%3C%2Fb%3E",
    )
    .await;
    assert!(
        hostile.contains("Deleted &#60;b&#62;x&#60;/b&#62;."),
        "{hostile}"
    );
    for made_up in ["done=invented&name=x", "name=x", "done="] {
        let html = page(&stack, &visit, &format!("/settings/servers?{made_up}")).await;
        assert!(!html.contains("data-done"), "{made_up}");
    }
    let plain = page(&stack, &visit, "/settings/servers").await;
    assert!(!plain.contains("data-done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_form_has_host_first_the_name_last_no_use_this_server_box_and_a_row_that_says_close()
 {
    let (stack, visit) = signed_in("settings-server-form", false, "").await;
    let html = page(&stack, &visit, "/settings/servers").await;
    let add = section(&html, "server-new");
    let order: Vec<usize> = [
        "host",
        "port",
        "tls",
        "username",
        "password",
        "connections",
        "priority",
        "name",
    ]
    .iter()
    .map(|field| {
        add.find(&format!("id=\"snew-{field}\""))
            .unwrap_or_else(|| panic!("no field {field}"))
    })
    .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    assert!(
        !html.contains("name=\"enabled\""),
        "the row's Turn off is the one way: {html}"
    );
    assert!(
        !add.contains("Kept as it is unless you change it."),
        "{add}"
    );
    let row = section(&html, "server-0");
    assert!(
        row.contains("<span class=\"edit-word\">Edit</span>"),
        "{row}"
    );

    let off = post(
        &stack,
        &visit,
        "/settings/servers/0/disable",
        &[("was", "news")],
    )
    .await;
    assert_eq!(off.status, 303);
    let saved = post(
        &stack,
        &visit,
        "/settings/servers/0/save",
        &[
            ("was", "news"),
            ("host", "127.0.0.1"),
            ("port", &stack.news.addr().port().to_string()),
            ("username", USER),
            ("password", MASK),
            ("connections", "3"),
            ("priority", "0"),
        ],
    )
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(
        table(&stack)["server"][0]["enabled"].as_bool(),
        Some(false),
        "a save leaves a server that is off off"
    );
}
