//! Settings, Notifications through the binary, against a fake Pushover: a destination added,
//! tested, edited, turned off and deleted, what is refused, and that no key leaves the file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_config::{MASK, Settings};
use fusenet_testserver::{PushoverConfig, PushoverServer};
use support::markup::unescape;
use support::serve::{Req, Resp};
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, stack};

pub const USER: &str = "uleakuserkey000000000000000000";
pub const TOKEN: &str = "aleakapptoken00000000000000000";
const PAGE: &str = "/settings/notifications";

/// A server whose notifications go to a fake Pushover, with these `[[notify]]` tables.
pub struct World {
    pub stack: Stack,
    pub visit: Visit,
    pub pushover: PushoverServer,
}

pub fn destination(name: &str, more: &str) -> String {
    format!(
        "[[notify]]\nname = \"{name}\"\nkind = \"pushover\"\nuser_key = \"{USER}\"\n\
         app_token = \"{TOKEN}\"\n{more}\n"
    )
}

impl World {
    pub async fn start(name: &str, destinations: &str) -> Self {
        let pushover = PushoverServer::start(PushoverConfig::new(TOKEN, USER))
            .await
            .unwrap();
        let extra = format!(
            "\n[pushover]\nurl = \"{}\"\n\n{destinations}",
            pushover.url()
        );
        let stack = stack(name, true, &extra).await;
        let visit = Visit::another(&stack, PAGE).await;
        Self {
            stack,
            visit,
            pushover,
        }
    }

    async fn page(&self) -> String {
        let response = self.stack.serve.send(&self.visit.get(PAGE)).await;
        assert_eq!(response.status, 200);
        response.text()
    }

    /// A form a browser posts with no script.
    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let mut all = vec![("csrf", self.visit.token.as_str())];
        all.extend(fields);
        let request = Req::post(&format!("{PAGE}/{path}"))
            .cookie(&self.visit.session)
            .header("Origin", &format!("http://{}", self.stack.serve.addr))
            .form(&all);
        self.stack.serve.send(&request).await
    }

    async fn htmx(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let request = self.visit.htmx(&self.stack, &format!("{PAGE}/{path}"));
        self.stack.serve.send(&request.form(fields)).await
    }

    fn config(&self) -> String {
        std::fs::read_to_string(&self.stack.serve.config).unwrap()
    }

    fn settings(&self) -> Settings {
        Settings::parse(&self.config()).unwrap()
    }

    /// A message to `name` was given up, as the task writes it down half a minute after an event.
    pub fn gave_up(&self, name: &str, why: &str) {
        let path = self.stack.serve.data_dir().join("fusenet.db");
        let db = rusqlite::Connection::open(path).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
        db.execute(
            "INSERT INTO notice_message (destination, data, at, due, tries, ended, error) \
             VALUES (?1, '{}', 1, 1, 1, 1, ?2)",
            [name, why],
        )
        .unwrap();
    }
}

/// The element `id` and what follows it, up to the end of its list item or details.
fn row(html: &str) -> &str {
    let at = html.find("<li class=\"item").expect("a row");
    &html[at..at + html[at..].find("</li>").unwrap()]
}

const NEW: [(&str, &str); 6] = [
    ("name", "Phone"),
    ("user_key", USER),
    ("app_token", TOKEN),
    ("device", ""),
    ("sound", ""),
    ("episode", "on"),
];

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_server_shows_the_form_to_add_one_for_each_service_and_says_nothing() {
    let world = World::start("notify-fresh", "").await;
    let html = world.page().await;
    let refusal = Settings::parse("[[notify]]\nname = \"x\"\nkind = \"?\"\n").unwrap_err();
    let refusal = refusal.to_string();
    let services = refusal.split("it must be ").nth(1).unwrap().split(", ");
    assert_eq!(html.matches("class=\"add-box\"").count(), services.count());
    assert!(html.contains("id=\"destination-new\" open>"));
    assert!(!html.contains("<li class=\"item"));
    let ticked: Vec<&str> = [
        "episode",
        "movie",
        "failed",
        "stopped",
        "attention",
        "finished",
    ]
    .into_iter()
    .filter(|kind| html.contains(&format!("name=\"{kind}\" value=\"on\" checked")))
    .collect();
    assert_eq!(ticked, ["episode", "movie", "failed", "stopped"]);
    for said in ["class=\"hint\"", "placeholder"] {
        let main = html.split("<main").nth(1).unwrap().split("</main>").next();
        assert!(!main.unwrap().contains(said), "{said}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_destination_is_added_and_its_keys_are_in_the_file_and_nowhere_else() {
    let world = World::start("notify-add", "").await;
    let response = world.post("add", &NEW).await;
    assert_eq!(response.status, 303, "{}", response.text());
    let to = response.header("location").unwrap();
    assert_eq!(to, "/settings/notifications?saved=1#destination-0");
    let table = format!(
        "[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\nuser_key = \"{USER}\"\n\
         app_token = \"{TOKEN}\"\nevents = [\"episode\"]\n"
    );
    assert!(world.config().contains(&table), "{}", world.config());
    let html = world.page().await;
    let row = row(&html);
    assert!(
        row.contains("<span class=\"item-name\">Phone</span>"),
        "{row}"
    );
    assert!(row.contains("<dt>Sends</dt><dd>Episodes</dd>"), "{row}");
    assert_eq!(row.matches(&format!("value=\"{MASK}\"")).count(), 2);
    assert!(html.contains("id=\"destination-new\">"), "the form is shut");
    world
        .htmx("0/test", &[("where", "row"), ("was", "Phone")])
        .await;
    assert_eq!(world.pushover.messages().len(), 1);
    let log = world.stack.serve.log();
    for key in [USER, TOKEN] {
        assert!(!html.contains(key), "a key is on the page");
        assert!(!log.contains(key), "a key is in the log");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_that_is_refused_says_so_on_the_field_and_writes_nothing() {
    let world = World::start("notify-refused", &destination("Phone", "")).await;
    let before = world.config();
    let with = |name: &'static str, value: &'static str| {
        NEW.map(|(key, had)| (key, if key == name { value } else { had }))
    };
    for (fields, field, message) in [
        (with("user_key", ""), "nnew-user_key", "Give the user key."),
        (
            with("app_token", MASK),
            "nnew-app_token",
            "Give the application token.",
        ),
        (with("name", ""), "nnew-name", "Give a name."),
        (with("device", "a/b"), "nnew-device", "device"),
        (with("sound", "a b"), "nnew-sound", "sound"),
    ] {
        let response = world.post("add", &fields).await;
        assert_eq!(response.status, 422, "{field}");
        assert_eq!(response.header("cache-control"), Some("no-store"));
        let html = unescape(&response.text());
        let note = format!("<span class=\"field-error\" id=\"{field}-note\">");
        let said = html
            .split(&note)
            .nth(1)
            .unwrap_or_else(|| panic!("{field}: {html}"));
        let said = said.split("</span>").next().unwrap();
        assert!(said.contains(message), "{field}: {said}");
        assert!(!said.contains('`'), "{said}");
    }
    let taken = world.post("add", &with("name", "PHONE")).await;
    assert_eq!(taken.status, 422, "a name is one destination's");
    assert_eq!(world.config(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_sends_through_what_the_form_holds_and_says_what_is_wrong() {
    let world = World::start("notify-test", "").await;
    let before = world.config();
    let form = |user, token, device| [("user_key", user), ("app_token", token), ("device", device)];
    for (fields, said) in [
        (form(USER, TOKEN, ""), "Sent."),
        (form(USER, TOKEN, "phone"), "Sent."),
        (form(TOKEN, TOKEN, ""), "The user key is not valid."),
        (form(USER, USER, ""), "The application token is not valid."),
        (
            form(USER, TOKEN, "tablet"),
            "The device is not one of this user.",
        ),
        (form("", TOKEN, ""), "Give the user key."),
    ] {
        let response = world.htmx("test", &fields).await;
        assert_eq!(response.status, 200);
        let text = response.text();
        assert!(text.contains(said), "{said}: {text}");
        assert!(!text.contains(USER) && !text.contains(TOKEN));
    }
    let messages = world.pushover.messages();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].field("title"), Some("fusenet"));
    assert_eq!(messages[0].field("url"), None, "no address is known");
    assert_eq!(messages[1].field("device"), Some("phone"));
    assert_eq!(world.config(), before, "a Test writes nothing");

    let page = world.post("test", &form(TOKEN, TOKEN, "")).await.text();
    assert!(page.contains("The user key is not valid."));
    assert!(!page.contains(TOKEN), "a typed key does not come back");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_the_masked_keys_and_the_comments_and_another_name_is_the_same_one() {
    let text = destination("Phone", "sound = \"custom\" # mine");
    let world = World::start("notify-edit", &text).await;
    let html = world.page().await;
    assert!(html.contains("<option value=\"custom\" selected>custom</option>"));
    let fields = [
        ("was", "Phone"),
        ("name", "Tablet"),
        ("user_key", MASK),
        ("app_token", MASK),
        ("device", "one, two"),
        ("sound", "custom"),
        ("failed", "on"),
    ];
    let response = world.post("0/save", &fields).await;
    assert_eq!(response.status, 303, "{}", response.text());
    let config = world.config();
    assert!(
        config.contains(&format!("user_key = \"{USER}\"")),
        "{config}"
    );
    assert!(config.contains("sound = \"custom\" # mine"), "{config}");
    for line in ["device = \"one,two\"\n", "events = [\"failed\"]\n"] {
        assert!(config.contains(line), "{line}: {config}");
    }
    let html = world.page().await;
    let row = row(&html);
    assert!(
        row.contains("<dt>Sends</dt><dd>Failed downloads</dd>"),
        "{row}"
    );
    assert!(row.contains("<dt>Device</dt><dd>one, two</dd>"), "{row}");
    let stale = world.post("0/save", &fields).await;
    assert_eq!(stale.status, 409, "the page named it Phone");
    assert_eq!(world.config(), config);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_destination_is_turned_off_and_on_and_deleted() {
    let world = World::start("notify-off", &destination("Phone", "")).await;
    let was = [("was", "Phone")];
    let off = world.htmx("0/off", &was).await;
    assert_eq!(off.status, 200);
    assert!(off.text().contains("item--off") && off.text().contains(">Turn on<"));
    assert!(
        off.header("hx-trigger")
            .unwrap()
            .contains("Turned off Phone.")
    );
    assert!(!world.settings().notify[0].enabled);
    world.post("0/on", &was).await;
    assert!(world.settings().notify[0].enabled);
    for path in ["0/off", "0/delete", "0/test", "7/delete"] {
        let response = world
            .htmx(path, &[("was", "Other"), ("where", "row")])
            .await;
        assert_eq!(response.status, 409, "{path} of another destination");
    }
    let gone = world.post("0/delete", &was).await;
    assert_eq!(gone.status, 303);
    assert!(world.settings().notify.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_from_the_environment_is_named_and_not_the_forms_to_change() {
    let text = format!(
        "[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\nenabled = false\n\
         user_key_env = \"NO_SUCH_KEY\"\napp_token = \"{TOKEN}\"\n"
    );
    let world = World::start("notify-env", &text).await;
    let html = world.page().await;
    assert!(html.contains("NO_SUCH_KEY is not set."), "{html}");
    let field = html.split("id=\"n0-user_key\"").nth(1).unwrap();
    assert!(field.split('>').next().unwrap().contains(" disabled"));
    let row = [("where", "row"), ("was", "Phone")];
    let tested = world.htmx("0/test", &row).await.text();
    assert!(tested.contains("There is no user key."), "{tested}");
    assert!(world.pushover.requests().is_empty());
    let forced = [
        ("was", "Phone"),
        ("name", "Phone"),
        ("user_key", USER),
        ("app_token", MASK),
    ];
    let response = world.post("0/save", &forced).await;
    assert_eq!(response.status, 422);
    assert!(response.text().contains("NO_SUCH_KEY"));
    assert!(!world.config().contains(USER));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_given_up_shows_on_the_row_and_under_needs_attention_until_a_test_arrives() {
    let both = [destination("Phone", ""), destination("Tablet", "")].concat();
    let world = World::start("notify-trouble", &both).await;
    world.gave_up("Phone", "The user key is not valid.");
    let status = || async {
        let request = world.visit.get("/system/status");
        world.stack.serve.send(&request).await.text()
    };
    let html = status().await;
    assert!(html.contains("Phone: The user key is not valid."), "{html}");
    assert!(html.contains("href=\"/settings/notifications#destination-0\""));
    let html = world.page().await;
    let said = "data-f=\"trouble\">The user key is not valid.<";
    assert_eq!(html.matches(said).count(), 1);
    assert!(row(&html).contains(said), "it is on Phone's row");

    let tablet = [("where", "row"), ("was", "Tablet")];
    world.htmx("1/test", &tablet).await;
    assert!(
        world.page().await.contains(said),
        "Tablet's Test is not Phone's"
    );
    let phone = [("where", "row"), ("was", "Phone")];
    let tested = world.htmx("0/test", &phone).await.text();
    assert!(
        tested.contains("Sent.") && !tested.contains(said),
        "{tested}"
    );
    assert!(!world.page().await.contains(said));
    assert!(!status().await.contains("The user key is not valid."));

    world.gave_up("Phone", "The user key is not valid.");
    let saved = [
        ("was", "Phone"),
        ("name", "Phone"),
        ("user_key", USER),
        ("app_token", MASK),
    ];
    assert_eq!(world.post("0/save", &saved).await.status, 303);
    assert!(!world.page().await.contains(said), "it was changed since");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_name_is_text_and_every_button_wants_the_token() {
    let name = HOSTILE.replace('"', "\\\"");
    let world = World::start("notify-hostile", &destination(&name, "")).await;
    world.gave_up(HOSTILE, HOSTILE);
    let html = world.page().await;
    assert!(!html.contains(HOSTILE));
    assert!(row(&html).contains(&format!("data-f=\"trouble\">{HOSTILE_ESCAPED}<")));
    let before = world.config();
    for path in [
        "add", "test", "0/save", "0/test", "0/off", "0/on", "0/delete",
    ] {
        let request = Req::post(&format!("{PAGE}/{path}"))
            .cookie(&world.visit.session)
            .header("Origin", &format!("http://{}", world.stack.serve.addr))
            .form(&[("was", HOSTILE)]);
        assert_eq!(world.stack.serve.send(&request).await.status, 403, "{path}");
    }
    assert_eq!(world.config(), before);
    assert!(world.pushover.requests().is_empty());
}

#[tokio::test]
async fn a_local_hook_is_tested_added_and_edited_without_revealing_its_url() {
    let receiver = fusenet_testserver::NotificationServer::start()
        .await
        .unwrap();
    let w = World::start("notify-hook", "").await;
    let endpoint = format!("{}/sensitive-hook-secret", receiver.url());
    let fields = [
        ("kind", "webhook"),
        ("name", "Local"),
        ("endpoint", endpoint.as_str()),
        ("allow_private", "on"),
        ("finished", "on"),
    ];
    let page = w.page().await;
    for name in ["Webhook", "Discord", "Telegram", "Plex"] {
        assert!(page.contains(&format!("Add {name}")), "{name}");
    }
    assert!(w.htmx("test", &fields).await.text().contains("Sent."));
    assert_eq!(receiver.calls()[0].json["kind"], "test");
    assert_eq!(w.post("add", &fields).await.status, 303);
    assert!(w.config().contains(&endpoint));
    let edit = [
        ("kind", "webhook"),
        ("name", "Another"),
        ("was", "Local"),
        ("endpoint", MASK),
        ("allow_private", "on"),
        ("movie", "on"),
    ];
    assert_eq!(w.post("0/save", &edit).await.status, 303);
    assert!(w.config().contains(&endpoint));
    assert!(!w.page().await.contains("sensitive-hook-secret"));
    assert!(!w.stack.serve.log().contains("sensitive-hook-secret"));
    assert!(
        w.htmx("0/test", &[("where", "row"), ("was", "Another")])
            .await
            .text()
            .contains("Sent.")
    );
    assert_eq!(receiver.calls().len(), 2);
}

#[tokio::test]
async fn a_media_server_test_reads_the_section_and_cannot_send_a_saved_token_to_another_host() {
    let receiver = fusenet_testserver::NotificationServer::start()
        .await
        .unwrap();
    let other = fusenet_testserver::NotificationServer::start()
        .await
        .unwrap();
    let w = World::start("notify-library", "").await;
    let server = receiver.url();
    let fields = [
        ("kind", "plex"),
        ("name", "TV"),
        ("server_url", server.as_str()),
        ("section", "5"),
        ("plex_token", TOKEN),
        ("episode", "on"),
    ];
    assert_eq!(w.post("add", &fields).await.status, 303);
    let reply = w.htmx("0/test", &[("where", "row"), ("was", "TV")]).await;
    assert!(reply.text().contains("Sent."));
    assert_eq!(receiver.calls()[0].path, "/library/sections/5");
    assert_eq!(receiver.calls()[0].token.as_deref(), Some(TOKEN));
    let url = other.url();
    let changed = [
        ("kind", "plex"),
        ("name", "TV"),
        ("was", "TV"),
        ("server_url", url.as_str()),
        ("section", "5"),
        ("plex_token", MASK),
        ("episode", "on"),
    ];
    assert_eq!(w.post("0/save", &changed).await.status, 422);
    assert!(!w.htmx("0/test", &changed).await.text().contains("Sent."));
    assert!(other.calls().is_empty());
    assert!(!w.page().await.contains(TOKEN));
    assert!(!w.stack.serve.log().contains(TOKEN));
}

#[tokio::test]
async fn bot_and_channel_tests_use_their_saved_credentials_and_hide_the_destinations() {
    let receiver = fusenet_testserver::NotificationServer::start()
        .await
        .unwrap();
    let provider = format!(
        r#"[[notify]]
name = "Bot"
kind = "telegram"
bot_token = "777:private-bot"
chat_id = "-7711223"
api_url = "{}"
"#,
        receiver.url()
    );
    let w = World::start("notify-bot-and-channel", &provider).await;
    let endpoint = format!("{}/discord/hook", receiver.url());
    let add = [
        ("kind", "discord"),
        ("name", "Channel"),
        ("allow_private", "on"),
        ("endpoint", endpoint.as_str()),
        ("movie", "on"),
    ];
    assert_eq!(w.post("add", &add).await.status, 303);
    for (row, name) in [(0, "Bot"), (1, "Channel")] {
        let res = w
            .htmx(&format!("{row}/test"), &[("where", "row"), ("was", name)])
            .await;
        assert!(res.text().contains("Sent."));
    }
    let calls = receiver.calls();
    assert_eq!(calls[0].path, "/bot777:private-bot/sendMessage");
    assert_eq!(calls[1].path, "/discord/hook");
    let page = w.page().await;
    for secret in ["private-bot", "-7711223", endpoint.as_str()] {
        assert!(!page.contains(secret));
        assert!(!w.stack.serve.log().contains(secret));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unresolved_alerts_are_optional_for_each_destination() {
    let world = World::start("notify-unresolved", "").await;
    let mut fields = NEW.to_vec();
    fields.extend([("failed", "on"), ("unresolved_only", "on")]);
    let response = world.post("add", &fields).await;
    assert_eq!(response.status, 303, "{}", response.text());
    assert!(world.config().contains("unresolved_only = true"));
    let html = world.page().await;
    assert!(row(&html).contains("name=\"unresolved_only\" value=\"on\" checked"));
    let edit = [
        ("was", "Phone"),
        ("name", "Phone"),
        ("user_key", MASK),
        ("app_token", MASK),
        ("failed", "on"),
    ];
    assert_eq!(world.post("0/save", &edit).await.status, 303);
    assert!(!world.config().contains("unresolved_only = true"));
    assert!(!row(&world.page().await).contains("name=\"unresolved_only\" value=\"on\" checked"));
}

#[tokio::test]
async fn timing_is_optional_and_snooze_changes_only_the_selected_destination() {
    let world = World::start("notify-timing", &destination("First", "")).await;
    let mut add = NEW.to_vec();
    add.extend([
        ("quiet_start", "21:30"),
        ("quiet_end", "06:00"),
        ("digest_at", "07:45"),
    ]);
    let before = world.config();
    for (field, value) in [
        ("quiet_start", ""),
        ("quiet_end", "21:30"),
        ("quiet_start", "7:00"),
        ("digest_at", "24:00"),
    ] {
        let mut bad = add.clone();
        bad.iter_mut().find(|(key, _)| *key == field).unwrap().1 = value;
        let reply = world.post("add", &bad).await;
        assert_eq!(reply.status, 422, "{field}");
        assert_eq!(world.config(), before);
    }
    let reply = world.post("add", &add).await;
    assert_eq!(reply.status, 303, "{}", reply.text());
    let saved = world.config();
    let page = world.page().await;
    for key in ["quiet_start", "quiet_end", "digest_at"] {
        assert!(saved.contains(&format!("{key} = ")));
        assert!(
            page.contains(&format!("type=\"time\" name=\"{key}\"")),
            "{key}"
        );
    }
    let snooze = [("was", "Phone"), ("hours", "8")];
    assert_eq!(world.post("0/snooze", &snooze).await.status, 409);
    assert_eq!(
        world
            .post("1/snooze", &[("was", "Phone"), ("hours", "-1")])
            .await
            .status,
        400
    );
    assert_eq!(world.config(), saved);
    assert_eq!(world.post("1/snooze", &snooze).await.status, 303);
    let snoozed = world.config();
    let unchanged: Vec<_> = snoozed
        .lines()
        .filter(|line| !line.starts_with("snooze_until = "))
        .collect();
    assert_eq!(unchanged, saved.lines().collect::<Vec<_>>());
    let settings = world.settings();
    assert!(settings.notify[0].snooze_until.is_none());
    assert!(settings.notify[1].snooze_until.is_some());
    let page = world.page().await;
    assert!(page.contains("Snoozed until"));
    assert!(!page.contains(USER) && !page.contains(TOKEN));
    assert_eq!(
        world
            .post("1/snooze", &[("was", "Phone"), ("hours", "0")])
            .await
            .status,
        303
    );
    assert_eq!(world.config(), saved);
    assert!(!world.page().await.contains("Snoozed until"));
    let mut remove = NEW.to_vec();
    remove.push(("was", "Phone"));
    assert_eq!(world.post("1/save", &remove).await.status, 303);
    for key in ["quiet_start", "quiet_end", "digest_at"] {
        assert!(!world.config().contains(key), "{key}");
    }
}
