//! The Apps page through the real binary (M10): the form that connects Sonarr, Radarr or Lidarr,
//! what each wrong value and each wrong app is told, what is written and what is not, and a key
//! that is never printed. The apps here are real listeners that answer as an app would answer a
//! wrong request, or with what a real Sonarr and a real Radarr said (`fixtures/apps/`); the
//! journey `serve-connect-app` runs the rest against real containers.
//!
//! Run with `cargo test -p fusenet-cli --test serve_ui_apps`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;

use support::origin::{Origin, Page};
use support::serve::{Req, Resp};
use support::stack::{Make, Stack};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password};

const MASK: &str = "**********";
const APP_KEY: &str = "0123456789abcdef0123456789abcdef";

fn recorded(kind: &str, name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/apps")
        .join(kind)
        .join(name);
    std::fs::read(path).unwrap()
}

fn config(stack: &Stack) -> String {
    std::fs::read_to_string(&stack.serve.config).unwrap()
}

fn table(stack: &Stack) -> toml::Table {
    config(stack).parse().unwrap()
}

async fn post(stack: &Stack, visit: &Visit, path: &str, fields: &[(&str, &str)]) -> Resp {
    let mut all: Vec<(&str, &str)> = vec![("csrf", &visit.token)];
    all.extend_from_slice(fields);
    let request = Req::post(path)
        .cookie(&visit.session)
        .header("Origin", &format!("http://{}", stack.serve.addr))
        .form(&all);
    stack.serve.send(&request).await
}

async fn page(stack: &Stack, visit: &Visit) -> String {
    let response = stack.serve.send(&visit.get("/settings/apps")).await;
    assert_eq!(response.status, 200);
    response.text()
}

fn location(response: &Resp) -> String {
    response.header("location").unwrap_or_default().to_owned()
}

/// The part of the page that is the row of the list with this id (`app-0`).
fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let marker = format!("<li class=\"item\" id=\"{id}\">");
    let marker_off = format!("<li class=\"item item--off\" id=\"{id}\">");
    let rest = html
        .split(&marker)
        .nth(1)
        .or_else(|| html.split(&marker_off).nth(1))
        .unwrap_or_else(|| panic!("no row {id}"));
    rest.split("</li>").next().unwrap()
}

/// The box that connects an app: its opening tag and what is in it.
fn add_box(html: &str) -> (&str, &str) {
    let rest = html
        .split("<details class=\"add-box\" id=\"app-new\"")
        .nth(1)
        .expect("the connect box");
    let (tag, body) = rest.split_once('>').unwrap();
    (tag, body.split("</details>").next().unwrap())
}

fn error_of(html: &str, id: &str) -> Option<String> {
    let marker = format!("<span class=\"field-error\" id=\"{id}-note\">");
    let rest = html.split(&marker).nth(1)?;
    Some(rest.split("</span>").next().unwrap().to_owned())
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

/// A stack that has `tables` in its settings from the start (an app, say), with a password set.
async fn with_config(name: &str, tables: &str, env: &[(&str, &str)]) -> (Stack, Visit) {
    let stack = Stack::start(
        name,
        Make {
            files: vec![("a.bin", 300_000)],
            part_size: 100_000,
            downloads: format!("{tables}\n"),
            env: env
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let visit = Visit::another(&stack, "/settings/apps").await;
    (stack, visit)
}

async fn signed_in(name: &str) -> (Stack, Visit) {
    with_config(name, "", &[]).await
}

fn connect_fields<'a>(url: &'a str, key: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("kind", "sonarr"),
        ("name", ""),
        ("url", url),
        ("api_key", key),
        ("fusenet_url", "http://fusenet:7272"),
        ("category", ""),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_apps_page_has_the_form_that_connects_an_app_and_leaves_the_address_of_fusenet_empty_on_a_loopback_visit()
 {
    let (stack, visit) = signed_in("apps-page").await;
    let html = page(&stack, &visit).await;
    assert!(!html.contains("not built yet"), "the Apps page is built");
    assert!(html.contains("href=\"/settings/apps\" aria-current=\"page\""));
    let (opening, form) = add_box(&html);
    assert_eq!(opening, " open", "with no app the connect form is open");
    assert!(form.contains("<option value=\"sonarr\" selected>Sonarr</option>"));
    for kind in ["Radarr", "Lidarr"] {
        assert!(form.contains(&format!(">{kind}</option>")), "{kind}");
    }
    assert_eq!(
        input_value(form, "anew-fusenet_url"),
        "",
        "a visit by a loopback address says nothing of how an app reaches fusenet"
    );
    assert!(
        form.contains("Use the name Sonarr knows fusenet by, for example http://fusenet:7272"),
        "{form}"
    );
    assert_eq!(input_value(form, "anew-api_key"), "", "no key is offered");
    assert!(form.contains("action=\"/settings/apps/new/connect\""));
    assert!(
        form.contains(&format!("name=\"csrf\" value=\"{}\"", visit.token)),
        "the form carries the visitor's token"
    );
    assert!(
        !html.contains("<ul class=\"items\" id=\"apps\">"),
        "no app is connected yet, so there is no list"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_post_of_the_apps_page_is_refused_without_the_token_from_another_site_or_signed_out()
{
    let (stack, visit) = signed_in("apps-csrf").await;
    let before = config(&stack);
    let origin = format!("http://{}", stack.serve.addr);
    for path in [
        "/settings/apps/new/connect",
        "/settings/apps/0/save",
        "/settings/apps/0/sync",
        "/settings/apps/0/test",
        "/settings/apps/0/disconnect",
        "/settings/apps/0/forget",
    ] {
        let no_token = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .form(&[("url", "http://evil.example")]);
        assert_eq!(stack.serve.send(&no_token).await.status, 403, "{path}");
        let other_site = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", "http://evil.example")
            .form(&[("csrf", &visit.token), ("url", "http://evil.example")]);
        assert_eq!(stack.serve.send(&other_site).await.status, 403, "{path}");
        let signed_out = Req::post(path)
            .header("Origin", &origin)
            .form(&[("csrf", &visit.token)]);
        let response = stack.serve.send(&signed_out).await;
        assert_eq!(response.status, 303, "{path}");
        assert!(location(&response).ends_with("/login"), "{path}");
    }
    for path in [
        "/settings/apps/new/save",
        "/settings/apps/x/save",
        "/settings/apps/0",
    ] {
        let response = post(&stack, &visit, path, &[]).await;
        assert_eq!(response.status, 404, "{path}");
    }
    assert_eq!(config(&stack), before, "nothing was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_with_wrong_values_says_what_is_wrong_on_each_field_and_writes_nothing() {
    let (stack, visit) = signed_in("apps-wrong-values").await;
    let before = config(&stack);
    let long_name = "x".repeat(65);
    let response = post(
        &stack,
        &visit,
        "/settings/apps/new/connect",
        &[
            ("kind", "readarr"),
            ("name", &long_name),
            ("url", "ftp://sonarr:8989"),
            ("api_key", ""),
            ("fusenet_url", "ftp://fusenet"),
            ("category", "*"),
        ],
    )
    .await;
    assert_eq!(response.status, 422);
    let html = response.text();
    for (id, text) in [
        ("anew-kind", "Choose Sonarr, Radarr or Lidarr"),
        ("anew-name", "at most 64"),
        ("anew-url", "Start the address with http:// or https://."),
        ("anew-api_key", "Paste the API key"),
        (
            "anew-fusenet_url",
            "Start the address with http:// or https://.",
        ),
        ("anew-category", "not *."),
    ] {
        let error = error_of(&html, id).unwrap_or_else(|| panic!("no error on {id}"));
        assert!(error.contains(text), "{id}: {error}");
        assert!(!error.contains('`'), "{id} is said in words: {error}");
    }
    assert_eq!(
        input_value(&html, "anew-url"),
        "ftp://sonarr:8989",
        "what was typed is still in the form"
    );
    assert_eq!(config(&stack), before, "nothing was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_cannot_be_reached_is_not_the_app_asked_for_or_refuses_the_key_is_not_connected()
 {
    let (stack, visit) = signed_in("apps-refused").await;
    let before = config(&stack);
    let connect = |url: String, key: &'static str| {
        let (stack, visit) = (&stack, &visit);
        async move {
            let response = post(
                stack,
                visit,
                "/settings/apps/new/connect",
                &connect_fields(&url, key),
            )
            .await;
            assert_eq!(response.status, 422, "{url}");
            assert_eq!(
                response.header("cache-control"),
                Some("no-store"),
                "an answer with a typed key in it is kept nowhere"
            );
            response.text()
        }
    };

    let closed = support::ClosedPort::new();
    let dead = closed.url();
    let html = connect(dead.clone(), APP_KEY).await;
    assert_eq!(
        input_value(&html, "anew-api_key"),
        APP_KEY,
        "the key is not pasted twice for a typo in the address"
    );
    assert_eq!(html.matches(APP_KEY).count(), 1, "and is nowhere else");
    assert!(
        !page(&stack, &visit).await.contains(APP_KEY),
        "only the refused answer has it"
    );
    let error = error_of(&html, "anew-url").unwrap();
    assert_eq!(
        error,
        format!(
            "Nothing answers at {}. Is Sonarr running?",
            dead.trim_start_matches("http://")
        ),
        "the words of a person, not of the HTTP library"
    );

    let radarr = Origin::start().await;
    radarr.set(
        "/api/v3/system/status",
        Page::ok(recorded("radarr", "system-status.json")),
    );
    let html = connect(radarr.url(""), APP_KEY).await;
    assert_eq!(
        error_of(&html, "anew-url").as_deref(),
        Some("That address is Radarr, not Sonarr."),
        "a real Radarr's answer"
    );

    let locked = Origin::start().await;
    locked.set("/api/v3/system/status", Page::status(401));
    let html = connect(locked.url(""), APP_KEY).await;
    let error = error_of(&html, "anew-api_key").unwrap();
    assert!(error.contains("did not accept the API key"), "{error}");
    assert_eq!(
        input_value(&html, "anew-api_key"),
        APP_KEY,
        "a key with a wrong letter is mended, not pasted again"
    );
    assert!(
        locked.requests()[0].contains(&format!("apikey={APP_KEY}")),
        "the app got the key it was given"
    );

    let behind = Origin::start().await;
    let target = Origin::start().await;
    target.set(
        "/api/v3/system/status",
        Page::ok(recorded("sonarr", "system-status.json")),
    );
    behind.set(
        "/api/v3/system/status",
        Page::status(302).header("Location", &target.url("/api/v3/system/status")),
    );
    let html = connect(behind.url(""), APP_KEY).await;
    let error = error_of(&html, "anew-url").unwrap();
    assert!(error.contains("redirect"), "{error}");
    assert_eq!(
        target.connections(),
        0,
        "a redirect is not followed: nothing reached where it pointed"
    );

    let login = Origin::start().await;
    login.set(
        "/api/v3/system/status",
        Page::ok(b"<html><body>Please log in</body></html>".to_vec()),
    );
    let html = connect(login.url(""), APP_KEY).await;
    let error = error_of(&html, "anew-url").unwrap();
    assert!(error.contains("not JSON"), "{error}");

    assert_eq!(config(&stack), before, "nothing was written");
    assert!(
        !stack.serve.log().contains(APP_KEY) && !stack.serve.stderr_text().contains(APP_KEY),
        "the app's key is in no log"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_writes_the_app_and_its_category_with_the_comments_kept_and_never_prints_the_key()
 {
    let (stack, visit) = with_config("apps-connect", "", &[]).await;
    std::fs::write(
        &stack.serve.config,
        format!(
            "# my settings\n{}",
            config(&stack).replace("[web]", "[web]  # where")
        ),
    )
    .unwrap();
    stack.serve.reload().await;
    let sonarr = Origin::start().await;
    sonarr.set(
        "/api/v3/system/status",
        Page::ok(recorded("sonarr", "system-status.json")),
    );
    let url = sonarr.url("");
    let mut fields = connect_fields(&url, APP_KEY);
    fields.push(("category", "shows"));
    fields.retain(|(name, value)| !(*name == "category" && value.is_empty()));
    let response = post(&stack, &visit, "/settings/apps/new/connect", &fields).await;
    assert_eq!(response.status, 303, "{}", response.text());
    assert!(
        location(&response).starts_with("/settings/apps?done=connected&name=sonarr#app-0"),
        "{}",
        location(&response)
    );
    let text = config(&stack);
    assert!(text.starts_with("# my settings\n"), "{text}");
    assert!(text.contains("[web]  # where"));
    let apps = &table(&stack)["app"];
    assert_eq!(apps.as_array().unwrap().len(), 1);
    assert_eq!(apps[0]["name"].as_str(), Some("sonarr"));
    assert_eq!(apps[0]["kind"].as_str(), Some("sonarr"));
    assert_eq!(apps[0]["url"].as_str(), Some(sonarr.url("").as_str()));
    assert_eq!(apps[0]["api_key"].as_str(), Some(APP_KEY));
    assert_eq!(apps[0]["fusenet_url"].as_str(), Some("http://fusenet:7272"));
    assert_eq!(apps[0]["category"].as_str(), Some("shows"));
    assert_eq!(
        apps[0]["sync"].as_str(),
        Some("off"),
        "a box that was not checked is sync off"
    );
    let categories = table(&stack)["category"].clone();
    let shows = categories
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"].as_str() == Some("shows"))
        .expect("the category of its downloads is made");
    assert_eq!(shows["dir"].as_str(), Some("shows"));
    assert_eq!(shows["newznab"][0].as_integer(), Some(5000));

    let html = page(&stack, &visit).await;
    let card = section(&html, "app-0");
    assert_eq!(input_value(card, "a0-api_key"), MASK, "the key is the mask");
    assert!(!html.contains(APP_KEY), "the key is nowhere on the page");
    assert!(
        card.contains("<span class=\"item-name\">sonarr</span>"),
        "{card}"
    );

    let again = post(
        &stack,
        &visit,
        "/settings/apps/new/connect",
        &connect_fields(&sonarr.url(""), APP_KEY),
    )
    .await;
    assert_eq!(again.status, 422);
    assert!(
        error_of(&again.text(), "anew-name")
            .unwrap()
            .contains("connected already"),
        "a name is used once"
    );
    assert!(
        !stack.serve.log().contains(APP_KEY) && !stack.serve.stderr_text().contains(APP_KEY),
        "the key is in no log"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_typed_with_no_scheme_is_http() {
    let sonarr = Origin::start().await;
    sonarr.set(
        "/api/v3/system/status",
        Page::ok(recorded("sonarr", "system-status.json")),
    );
    let (stack, visit) = signed_in("apps-no-scheme").await;
    let url = sonarr.url("");
    let bare = url.trim_start_matches("http://");
    let mut fields = connect_fields(bare, APP_KEY);
    fields.retain(|(name, _)| *name != "fusenet_url");
    fields.push(("fusenet_url", "fusenet:7272"));

    let mut spaced = fields.clone();
    spaced.retain(|(name, _)| *name != "url");
    spaced.push(("url", "my sonarr:8989"));
    let refused = post(&stack, &visit, "/settings/apps/new/connect", &spaced).await;
    assert_eq!(refused.status, 422);
    assert_eq!(
        error_of(&refused.text(), "anew-url").as_deref(),
        Some("my sonarr:8989 is not an http or https URL like http://sonarr:8989")
    );

    let connected = post(&stack, &visit, "/settings/apps/new/connect", &fields).await;
    assert_eq!(connected.status, 303, "{}", connected.text());
    let app = table(&stack)["app"][0].clone();
    assert_eq!(app["url"].as_str(), Some(url.as_str()));
    assert_eq!(app["fusenet_url"].as_str(), Some("http://fusenet:7272"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_refuses_what_fusenet_asks_is_connected_and_says_what_failed_on_each_line() {
    let (stack, visit) = signed_in("apps-failing-sync").await;
    let sonarr = Origin::start().await;
    sonarr.set(
        "/api/v3/system/status",
        Page::ok(recorded("sonarr", "system-status.json")),
    );
    sonarr.set(
        "/api/v3/downloadclient",
        Page::status(500).header("Content-Type", "application/json"),
    );
    let url = sonarr.url("");
    let mut fields = connect_fields(&url, APP_KEY);
    fields.push(("sync", "on"));
    let response = post(&stack, &visit, "/settings/apps/new/connect", &fields).await;
    assert_eq!(response.status, 303, "{}", response.text());
    let html = page(&stack, &visit).await;
    let card = section(&html, "app-0");
    assert!(card.contains("chip--bad"), "{card}");
    assert!(card.contains("Needs attention"), "{card}");
    assert!(
        card.contains("Download client fusenet</span> <span class=\"step-text\">failed: Sonarr answered HTTP 500."),
        "{card}"
    );
    assert!(!html.contains(APP_KEY));
    let db = rusqlite::Connection::open_with_flags(
        stack.serve.data_dir().join("fusenet.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let rows: i64 = db
        .query_row("SELECT count(*) FROM app_remote", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0, "nothing is remembered of what was never made");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_app_shows_a_mask_a_key_from_the_environment_is_not_the_forms_and_sync_off_asks_nothing()
 {
    let quiet = Origin::start().await;
    let tables = format!(
        "[[app]]\nname = \"inline\"\nkind = \"radarr\"\nurl = \"{quiet}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"movies\"\nsync = \"off\"\n\n\
         [[app]]\nname = \"from-env\"\nkind = \"lidarr\"\nurl = \"{quiet}\"\napi_key_env = \"LIDARR_KEY_FOR_TEST\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"music\"\nsync = \"off\"\n\n\
         [[app]]\nname = \"{HOSTILE}\"\nkind = \"sonarr\"\nurl = \"{quiet}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n",
        quiet = quiet.url("")
    );
    let (stack, visit) = with_config(
        "apps-existing",
        &tables,
        &[("LIDARR_KEY_FOR_TEST", "env-key-value-1")],
    )
    .await;
    let html = page(&stack, &visit).await;
    assert!(
        !html.contains(APP_KEY) && !html.contains("env-key-value-1"),
        "no key is printed"
    );
    let inline = section(&html, "app-0");
    assert_eq!(input_value(inline, "a0-api_key"), MASK);
    assert!(inline.contains("Sync is off"), "{inline}");
    let env = section(&html, "app-1");
    assert!(env.contains("disabled"), "{env}");
    assert!(
        env.contains("From the environment variable LIDARR_KEY_FOR_TEST. Change it there."),
        "{env}"
    );
    assert_eq!(
        input_value(env, "a1-api_key"),
        "",
        "nothing of the key is in the field"
    );
    assert!(html.contains(HOSTILE_ESCAPED), "a hostile name is text");
    assert!(!html.contains(HOSTILE));

    let before = config(&stack);
    let refused = post(
        &stack,
        &visit,
        "/settings/apps/1/save",
        &[
            ("was", "from-env"),
            ("url", &quiet.url("")),
            ("api_key", "typed-over-the-environment"),
            ("fusenet_url", "http://fusenet:7272"),
            ("category", "music"),
        ],
    )
    .await;
    assert_eq!(refused.status, 422);
    let html = refused.text();
    assert!(
        html.contains("LIDARR_KEY_FOR_TEST"),
        "the refusal names the variable"
    );
    assert!(
        !html.contains("typed-over-the-environment"),
        "a field that is off holds nothing"
    );
    assert_eq!(config(&stack), before, "nothing was written");

    let saved = post(
        &stack,
        &visit,
        "/settings/apps/0/save",
        &[
            ("was", "inline"),
            ("kind", "lidarr"),
            ("name", "renamed"),
            ("url", &quiet.url("")),
            ("api_key", MASK),
            ("fusenet_url", "http://fusenet-elsewhere:7272"),
            ("category", "movies2"),
        ],
    )
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let apps = table(&stack)["app"].clone();
    assert_eq!(
        apps[0]["name"].as_str(),
        Some("inline"),
        "the name does not change"
    );
    assert_eq!(
        apps[0]["kind"].as_str(),
        Some("radarr"),
        "the kind does not change"
    );
    assert_eq!(
        apps[0]["api_key"].as_str(),
        Some(APP_KEY),
        "the mask keeps the key"
    );
    assert_eq!(
        apps[0]["fusenet_url"].as_str(),
        Some("http://fusenet-elsewhere:7272")
    );
    assert_eq!(apps[0]["category"].as_str(), Some("movies2"));
    assert_eq!(
        apps[0]["sync"].as_str(),
        Some("off"),
        "an unchecked box turns sync off"
    );

    assert_eq!(
        quiet.connections(),
        0,
        "an app that is left alone is not asked anything, by the page or by the sweep"
    );
    let stale = post(
        &stack,
        &visit,
        "/settings/apps/0/save",
        &[("was", "someone else"), ("url", &quiet.url(""))],
    )
    .await;
    assert_eq!(
        stale.status, 409,
        "a page that is out of date changes no other app"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mask_is_no_key_at_an_address_the_key_was_not_stored_for() {
    let stored = Origin::start().await;
    let elsewhere = Origin::start().await;
    elsewhere.set(
        "/api/v3/system/status",
        Page::ok(recorded("sonarr", "system-status.json")),
    );
    let tables = format!(
        "[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n",
        stored.url("")
    );
    let (stack, visit) = with_config("apps-mask-elsewhere", &tables, &[]).await;
    let before = config(&stack);
    let moved = elsewhere.url("");
    let refused = post(
        &stack,
        &visit,
        "/settings/apps/0/save",
        &[
            ("was", "sonarr"),
            ("url", &moved),
            ("api_key", MASK),
            ("fusenet_url", "http://fusenet:7272"),
            ("category", "tv"),
        ],
    )
    .await;
    assert!(
        elsewhere.heads().iter().all(|head| !head.contains(APP_KEY)),
        "the key stored for one address never reached another: {:?}",
        elsewhere.heads()
    );
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert_eq!(
        error_of(&refused.text(), "a0-api_key").as_deref(),
        Some("Type the API key again for the new address.")
    );
    assert_eq!(config(&stack), before, "nothing was written");
    assert_eq!(stored.connections(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_whose_key_is_in_the_environment_is_moved_in_the_config_file_and_the_page_says_so() {
    let stored = Origin::start().await;
    let elsewhere = Origin::start().await;
    let tables = format!(
        "[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key_env = \"SONARR_KEY_FOR_TEST\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n",
        stored.url("")
    );
    let (stack, visit) = with_config(
        "apps-env-move",
        &tables,
        &[("SONARR_KEY_FOR_TEST", APP_KEY)],
    )
    .await;
    let before = config(&stack);
    let moved = elsewhere.url("");
    let refused = post(
        &stack,
        &visit,
        "/settings/apps/0/save",
        &[
            ("was", "sonarr"),
            ("url", &moved),
            ("fusenet_url", "http://fusenet:7272"),
            ("category", "tv"),
        ],
    )
    .await;
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert_eq!(
        error_of(&refused.text(), "a0-api_key").as_deref(),
        Some(
            "This API key comes from the environment variable SONARR_KEY_FOR_TEST, so the address is changed in the config file."
        ),
        "{}",
        refused.text()
    );
    assert_eq!(config(&stack), before, "nothing was written");
    assert_eq!(elsewhere.connections(), 0);
    assert_eq!(stored.connections(), 0);
}

/// A Sonarr whose database was made again since fusenet last synced: the user's own qBittorrent
/// client and NZBgeek indexer now hold the numbers fusenet's entries had.
fn reinstalled_sonarr(sonarr: &Origin) {
    sonarr.set(
        "/api/v3/system/status",
        Page::ok(recorded("sonarr", "system-status.json")),
    );
    sonarr.set(
        "/api/v3/downloadclient",
        Page::ok(
            serde_json::json!([{
                "id": 1,
                "name": "qBittorrent",
                "implementation": "QBittorrent",
                "configContract": "QBittorrentSettings",
                "fields": [
                    {"name": "host", "value": "10.0.0.9"},
                    {"name": "port", "value": 8080},
                    {"name": "useSsl", "value": false},
                    {"name": "urlBase", "value": ""},
                    {"name": "tvCategory", "value": "tv-sonarr"}
                ]
            }])
            .to_string()
            .into_bytes(),
        )
        .header("Content-Type", "application/json"),
    );
    sonarr.set(
        "/api/v3/indexer",
        Page::ok(
            serde_json::json!([{
                "id": 2,
                "name": "NZBgeek",
                "implementation": "Newznab",
                "configContract": "NewznabSettings",
                "downloadClientId": 0,
                "fields": [
                    {"name": "baseUrl", "value": "https://api.nzbgeek.info"},
                    {"name": "apiPath", "value": "/api"},
                    {"name": "apiKey", "value": "********"},
                    {"name": "categories", "value": [5030, 5040]}
                ]
            }])
            .to_string()
            .into_bytes(),
        )
        .header("Content-Type", "application/json"),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_and_a_disconnect_leave_alone_the_users_entries_at_numbers_fusenet_once_had() {
    let sonarr = Origin::start().await;
    reinstalled_sonarr(&sonarr);
    let tables = format!(
        "[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"full\"\n\n\
         [[indexer]]\nid = 1\nname = \"Mine\"\nurl = \"http://indexer.invalid\"\napi_key = \"k\"\nenabled = false\n",
        sonarr.url("")
    );
    let (stack, visit) = with_config("apps-reused-ids", &tables, &[]).await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    db.execute_batch(
        "INSERT INTO app_remote (app, kind, local_id, remote_id) VALUES \
         ('sonarr', 'client', 0, 1), ('sonarr', 'indexer', 1, 2)",
    )
    .unwrap();
    let touched = |sonarr: &Origin| -> Vec<String> {
        sonarr
            .requests()
            .into_iter()
            .filter(|line| {
                ["PUT ", "DELETE "]
                    .iter()
                    .any(|method| line.starts_with(method))
            })
            .collect()
    };

    let synced = post(
        &stack,
        &visit,
        "/settings/apps/0/sync",
        &[("was", "sonarr")],
    )
    .await;
    assert_eq!(synced.status, 303, "{}", synced.text());
    assert_eq!(
        touched(&sonarr),
        Vec::<String>::new(),
        "a sync overwrites and deletes nothing of the user's"
    );

    let disconnected = post(
        &stack,
        &visit,
        "/settings/apps/0/disconnect",
        &[("was", "sonarr")],
    )
    .await;
    assert_eq!(disconnected.status, 303, "{}", disconnected.text());
    assert_eq!(
        touched(&sonarr),
        Vec::<String>::new(),
        "a disconnect deletes nothing of the user's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_fusenet_made_nothing_in_is_disconnected_without_asking_it_and_forget_removes_it_too()
 {
    let closed = support::ClosedPort::new();
    let nobody = closed.url();
    let tables = format!(
        "[[app]]\nname = \"gone\"\nkind = \"sonarr\"\nurl = \"{nobody}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n\n\
         [[app]]\nname = \"stays\"\nkind = \"radarr\"\nurl = \"{nobody}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"movies\"\n"
    );
    let (stack, visit) = with_config("apps-disconnect", &tables, &[]).await;
    let response = post(
        &stack,
        &visit,
        "/settings/apps/0/disconnect",
        &[("was", "gone")],
    )
    .await;
    assert_eq!(response.status, 303, "{}", response.text());
    let apps = table(&stack)["app"].clone();
    assert_eq!(apps.as_array().unwrap().len(), 1, "{}", config(&stack));
    assert_eq!(apps[0]["name"].as_str(), Some("stays"));

    let wrong = post(
        &stack,
        &visit,
        "/settings/apps/0/forget",
        &[("was", "gone")],
    )
    .await;
    assert_eq!(
        wrong.status, 409,
        "the app at that place is another one now"
    );
    let forget = post(
        &stack,
        &visit,
        "/settings/apps/0/forget",
        &[("was", "stays")],
    )
    .await;
    assert_eq!(forget.status, 303);
    assert!(
        table(&stack)
            .get("app")
            .is_none_or(|apps| apps.as_array().unwrap().is_empty())
    );
    assert!(
        !config(&stack).contains(APP_KEY),
        "the key left with the app"
    );
    let html = page(&stack, &visit).await;
    assert!(!html.contains("<ul class=\"items\" id=\"apps\">"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connect_form_has_no_example_in_a_placeholder_a_hint_for_each_kind_and_a_busy_button() {
    let (stack, visit) = signed_in("apps-kinds").await;
    let html = page(&stack, &visit).await;
    let (_, form) = add_box(&html);
    for example in [
        "placeholder=\"http://sonarr:8989\"",
        "placeholder=\"tv\"",
        "placeholder=\"sonarr\"",
    ] {
        assert!(!form.contains(example), "{example}: {form}");
    }
    for (kind, category) in [("sonarr", "tv"), ("radarr", "movies"), ("lidarr", "music")] {
        assert!(
            form.contains(&format!("data-kind=\"{kind}\""))
                && form.contains(&format!("Empty: {category}.")),
            "{kind}: {form}"
        );
    }
    assert!(form.contains("data-busy=\"Connecting\u{2026}\""), "{form}");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_app_is_a_row_with_its_form_shut_and_the_connect_form_opens_only_for_no_app_or_a_refusal()
 {
    let quiet = Origin::start().await;
    let tables = format!(
        "[[app]]\nname = \"4k\"\nkind = \"sonarr\"\nurl = \"{quiet}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n\n\
         [[app]]\nname = \"Radarr\"\nkind = \"radarr\"\nurl = \"{quiet}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"movies\"\nsync = \"off\"\n",
        quiet = quiet.url("")
    );
    let (stack, visit) = with_config("apps-rows", &tables, &[]).await;
    let html = page(&stack, &visit).await;
    assert!(html.contains("<ul class=\"items\" id=\"apps\">"));
    let (opening, _) = add_box(&html);
    assert_eq!(
        opening, "",
        "with an app connected, the connect form is shut"
    );

    let named = section(&html, "app-0");
    assert!(
        named.contains("<span class=\"item-name\">4k</span>"),
        "{named}"
    );
    assert!(
        named.contains("class=\"chip\">Sonarr</span>"),
        "the kind is told when the name differs: {named}"
    );
    let same = section(&html, "app-1");
    assert!(
        !same.contains("class=\"chip\">Radarr</span>"),
        "a name that is the kind says it once: {same}"
    );
    for row in [named, same] {
        assert!(row.contains("data-act=\"sync\""), "{row}");
        assert!(row.contains("data-act=\"test\""), "{row}");
        let (before, edit) = row
            .split_once("<details class=\"item-edit-box\">")
            .expect("a shut edit box");
        assert!(
            !before.contains("data-act=\"disconnect\""),
            "Disconnect is inside Edit: {row}"
        );
        assert!(
            edit.contains("<summary class=\"btn btn--quiet\"><span class=\"edit-word\">Edit"),
            "{edit}"
        );
        assert!(edit.contains("data-act=\"disconnect\""), "{edit}");
        assert!(edit.contains("action=\"/settings/apps/"), "{edit}");
    }

    let refused = post(
        &stack,
        &visit,
        "/settings/apps/new/connect",
        &connect_fields("sonarr:8989", APP_KEY),
    )
    .await;
    assert_eq!(refused.status, 422);
    let refused_page = refused.text();
    let (opening, _) = add_box(&refused_page);
    assert_eq!(opening, " open", "a refused connect comes back open");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_that_failed_does_not_say_synced_and_the_last_test_is_a_line_of_its_own() {
    let closed = support::ClosedPort::new();
    let dead = closed.url();
    let tables = format!(
        "[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"{dead}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
    );
    let (stack, visit) = with_config("apps-words", &tables, &[]).await;
    let sync = post(
        &stack,
        &visit,
        "/settings/apps/0/sync",
        &[("was", "sonarr")],
    )
    .await;
    assert_eq!(sync.status, 303);
    let html = page(&stack, &visit).await;
    let row = section(&html, "app-0");
    assert!(row.contains("chip--bad"), "{row}");
    assert!(row.contains("Cannot sync"), "{row}");
    assert!(row.contains("Tried to sync"), "{row}");
    assert!(
        !row.contains("Synced"),
        "a failed sync is not headed Synced: {row}"
    );
    assert!(
        row.contains(&format!(
            "Nothing answers at {}",
            dead.trim_start_matches("http://")
        )),
        "{row}"
    );
    assert!(!row.contains("Last good sync"), "there was none: {row}");

    let test = post(
        &stack,
        &visit,
        "/settings/apps/0/test",
        &[("was", "sonarr")],
    )
    .await;
    assert_eq!(test.status, 303);
    let html = page(&stack, &visit).await;
    let row = section(&html, "app-0");
    assert!(
        row.contains("data-f=\"sync\"") && row.contains("data-f=\"test\""),
        "the sync and the test are two lines, and the test does not hide the sync: {row}"
    );
    assert!(row.contains("Tried to sync"), "{row}");
    assert!(row.contains("Could not test"), "{row}");
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_category_an_app_files_into_names_the_app_and_the_app_then_needs_attention() {
    let quiet = Origin::start().await;
    let tables = format!(
        "[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n",
        quiet.url("")
    );
    let (stack, visit) = with_config("apps-category-gone", &tables, &[]).await;
    let categories = stack
        .serve
        .send(&visit.get("/settings/categories"))
        .await
        .text();
    let tv = table(&stack)["category"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["name"].as_str() == Some("tv"))
        .unwrap();
    let delete = format!("/settings/categories/{tv}/delete");
    let button = categories
        .split(&format!("hx-post=\"{delete}\""))
        .nth(1)
        .unwrap_or_else(|| panic!("no Delete for tv: {categories}"));
    let question = button.split("hx-confirm=\"").nth(1).unwrap();
    assert_eq!(
        question.split('"').next().unwrap(),
        "Delete the category tv? Sonarr sends its downloads to tv; they would land in Default, where Sonarr does not look.",
    );
    let movies = categories
        .split("hx-confirm=\"Delete the category movies?")
        .nth(1)
        .expect("the movies Delete");
    assert!(
        movies.starts_with(" Jobs already in the queue keep its name.\""),
        "no app uses movies: {movies}"
    );

    let deleted = post(&stack, &visit, &delete, &[("was", "tv")]).await;
    assert_eq!(deleted.status, 303, "{}", deleted.text());
    let gone = "Sonarr sends its downloads to the category tv, which fusenet does not have. Add it in Categories.";
    let html = page(&stack, &visit).await;
    let row = section(&html, "app-0");
    assert!(row.contains("chip--bad"), "{row}");
    assert!(!row.contains("In step"), "{row}");
    assert!(row.contains(gone), "{row}");
    let system = stack.serve.send(&visit.get("/system/status")).await.text();
    assert!(system.contains(gone), "System lists it: {system}");
}

/// Whether `origin` was asked who it is.
fn asked_status(origin: &Origin) -> bool {
    origin
        .requests()
        .iter()
        .any(|line| line.contains("/api/v3/system/status"))
}

/// Waits, up to `patience`, until `origin` was asked who it is. Says whether it was.
async fn until_asked(origin: &Origin, patience: std::time::Duration) -> bool {
    tokio::time::timeout(patience, async {
        while !asked_status(origin) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_of_one_app_does_not_wait_for_another_app_that_does_not_answer() {
    let status = || Page::ok(recorded("sonarr", "system-status.json"));
    let slow = Origin::start().await;
    slow.set("/api/v3/system/status", status().held());
    let quick = Origin::start().await;
    quick.set("/api/v3/system/status", status());
    let tables = format!(
        "[[app]]\nname = \"slow\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n\n\
         [[app]]\nname = \"quick\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n",
        slow.url(""),
        quick.url("")
    );
    let (stack, visit) = with_config("apps-apart", &tables, &[]).await;
    let slow_test = post(&stack, &visit, "/settings/apps/0/test", &[("was", "slow")]);
    let quick_test = async {
        assert!(
            until_asked(&slow, support::PATIENCE).await,
            "the slow app was asked"
        );
        let quick_post = post(&stack, &visit, "/settings/apps/1/test", &[("was", "quick")]);
        let reached = async {
            // Half the client's patience, so a server that keeps the quick app waiting gets the
            // slow app's answer, and both pages answer, before the client gives up.
            let reached = until_asked(&quick, support::PATIENCE / 2).await;
            slow.set("/api/v3/system/status", status());
            reached
        };
        tokio::join!(quick_post, reached)
    };
    let (slow_test, (quick_test, reached)) = tokio::join!(slow_test, quick_test);
    assert!(
        reached,
        "the quick app is asked while the slow one has not answered"
    );
    assert_eq!(slow_test.status, 303);
    assert_eq!(quick_test.status, 303);
}
