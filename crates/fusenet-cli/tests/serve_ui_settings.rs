//! The Settings pages through the real binary: each form posts, changes `config.toml` with its
//! comments kept, and takes effect with no restart; what the file refuses is shown on the field it
//! is about; a secret is never printed; every form carries the visitor's token.
//!
//! Run with `cargo test -p fusenet-cli --test serve_ui_settings`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::serve::{Req, Resp};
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

/// The part of the page that is the section with this id.
fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let marker = format!("<section class=\"panel\" id=\"{id}\">");
    let rest = html
        .split(&marker)
        .nth(1)
        .unwrap_or_else(|| panic!("no section {id}"));
    rest.split("</section>").next().unwrap()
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

const PAGES: [&str; 6] = [
    "/settings/servers",
    "/settings/categories",
    "/settings/downloads",
    "/settings/apps",
    "/settings/security",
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
    for tab in ["servers", "categories", "downloads", "apps", "security"] {
        let html = page(&stack, &visit, &format!("/settings/{tab}")).await;
        assert!(
            html.contains(&format!("href=\"/settings/{tab}\" aria-current=\"page\"")),
            "{tab}"
        );
    }
    let import = page(&stack, &visit, "/settings/import").await;
    assert!(import.contains("This page is not built yet."));
    assert!(
        import.contains("href=\"/settings/servers\""),
        "a stub still has the tabs"
    );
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
    assert!(card.contains(">In use<"));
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
            .contains(">Turned off<")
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
    assert!(to.contains("/settings/servers?saved=1"), "{to}");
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
    let stack = stack("settings-secrets", false, "").await;
    let mut text = config(&stack);
    text.push_str(
        "\n[[server]]\nname = \"fill\"\nhost = \"fill.example\"\nusername = \"u\"\npassword_env = \"FILL_PASSWORD\"\n",
    );
    std::fs::write(&stack.serve.config, &text).unwrap();
    // The variable is not set for this process, so the server cannot read the password: the page
    // still has to say where it comes from.
    stack.serve.reload().await;
    let visit = Visit::another(&stack, "/settings/servers").await;
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(!html.contains(NEWS_PASSWORD), "the password is the mask");
    let own = section(&html, "server-0");
    assert_eq!(input_value(own, "s0-password"), MASK);
    let fill = section(&html, "server-1");
    assert!(fill.contains("FILL_PASSWORD"), "{fill}");
    assert!(fill.contains("Change it there."));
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
        html.contains("accepted the connection and the login"),
        "{html}"
    );
    assert!(!html.contains(NEWS_PASSWORD));
    assert!(!html.contains("<html"), "htmx gets the piece, not a page");

    let mut wrong = base.to_vec();
    wrong.push(("password", "not the password"));
    let html = press(&stack, &visit, "/settings/servers/new/test", &wrong)
        .await
        .text();
    assert!(html.contains("did not work"), "{html}");

    let mut masked = base.to_vec();
    masked.push(("password", MASK));
    let html = press(&stack, &visit, "/settings/servers/0/test", &masked)
        .await
        .text();
    assert!(
        html.contains("accepted the connection and the login"),
        "{html}"
    );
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
        html.contains("did not work") || html.contains("did not answer"),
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
        html.contains("<html") && html.contains("accepted the connection"),
        "a form with no script gets the page"
    );
    assert_eq!(
        input_value(section(&html, "server-new"), "snew-host"),
        "127.0.0.1"
    );
    assert!(!html.contains(NEWS_PASSWORD));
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
            "an absolute folder",
            vec![("name", "x"), ("dir", "/etc")],
            "cnew-dir",
            "no / at the start",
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
        ("no name", vec![("name", "")], "cnew-name", "name"),
        (
            "a name with a slash",
            vec![("name", "a/b")],
            "cnew-name",
            "cannot hold",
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
            .contains("There is a category named TV already.")
    );
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_downloads_form_round_trips_through_the_file_and_each_empty_field_takes_its_key_out() {
    let (stack, visit) = signed_in("settings-downloads", true, "").await;
    let complete = stack.serve.scratch.root.join("elsewhere/complete");
    let complete = complete.to_str().unwrap();
    let all = [
        ("complete_dir", complete),
        ("watch_dir", "/srv/nzb-watch"),
        ("rate_limit", "50MB/s"),
        ("bandwidth_max", "100MB/s"),
        ("download_free", "10GB"),
        ("default_pp", "2"),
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
    assert_eq!(downloads["default_pp"].as_integer(), Some(2));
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
    assert_eq!(input_value(&html, "d-retention_count"), "30");
    assert!(html.contains("<option value=\"pause\" selected>"));
    assert!(html.contains("<option value=\"2\" selected>"));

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
            ("default_pp", "3"),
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
    let base = [
        ("default_pp", "3"),
        ("no_dupes", "off"),
        ("retention", "all"),
    ];
    for (what, key, value, id, wanted) in [
        ("a size", "download_free", "ten", "d-download_free", "size"),
        ("a rate", "rate_limit", "50Mbps", "d-rate_limit", "bits"),
        (
            "a rate in the full speed field",
            "bandwidth_max",
            "fast",
            "d-bandwidth_max",
            "rate",
        ),
        (
            "a mode",
            "permissions",
            "rwx",
            "d-permissions",
            "permission bits",
        ),
    ] {
        let mut fields = base.to_vec();
        fields.push((key, value));
        let response = post(&stack, &visit, "/settings/downloads/save", &fields).await;
        assert_eq!(response.status, 422, "{what}");
        let html = response.text();
        let message = error_of(&html, id).unwrap_or_else(|| panic!("{what}: none at {id}"));
        assert!(message.contains(wanted), "{what}: {message}");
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
    let mut level = base.to_vec();
    level.retain(|(k, _)| *k != "default_pp");
    level.push(("default_pp", "9"));
    let html = post(&stack, &visit, "/settings/downloads/save", &level)
        .await
        .text();
    assert!(error_of(&html, "d-default_pp").is_some());
    assert_eq!(config(&stack), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folder_for_jobs_in_progress_waits_for_a_restart_and_is_refused_while_a_job_waits() {
    let (stack, visit) = signed_in("settings-work-dir", false, "").await;
    let other = stack.serve.scratch.root.join("other-work");
    let other = other.to_str().unwrap();
    let base = [
        ("default_pp", "3"),
        ("no_dupes", "off"),
        ("retention", "all"),
    ];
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
    let html = page(&stack, &visit, "/settings/downloads?saved=1").await;
    assert!(html.contains("only after a restart"), "{html}");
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
        &[
            ("default_pp", "2"),
            ("no_dupes", "off"),
            ("retention", "all"),
        ],
    )
    .await;
    assert_eq!(refused.status, 422);
    let html = refused.text();
    assert!(html.contains("changed on disk"), "{html}");
    assert!(html.contains("Reload config"));
    assert_eq!(config(&stack), text, "the outside edit stands");

    let reloaded = post(&stack, &visit, "/settings/reload/downloads", &[]).await;
    assert_eq!(reloaded.status, 303);
    assert!(location(&reloaded).ends_with("/settings/downloads"));
    assert!(
        !page(&stack, &visit, "/settings/servers")
            .await
            .contains("Reload config")
    );
    let again = post(
        &stack,
        &visit,
        "/settings/downloads/save",
        &[
            ("default_pp", "2"),
            ("no_dupes", "off"),
            ("retention", "all"),
        ],
    )
    .await;
    assert_eq!(again.status, 303);
    let text = config(&stack);
    assert!(
        text.contains("# edited by hand") && text.contains("by-hand"),
        "{text}"
    );
    assert!(text.contains("default_pp = 2"));

    std::fs::write(&stack.serve.config, "[web]\nlisten = 3\n").unwrap();
    let bad = post(&stack, &visit, "/settings/reload", &[]).await;
    assert_eq!(bad.status, 422);
    assert!(bad.text().contains("old settings stay"), "{}", bad.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_servers_page_says_so_when_the_downloader_has_no_server() {
    let (stack, visit) = signed_in("settings-no-server", true, "").await;
    let html = page(&stack, &visit, "/settings/servers").await;
    assert!(html.contains("No news server is in use yet"), "{html}");
    assert!(html.contains("Add a news server"));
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
