//! The frame of the UI through the real binary: where the bare addresses go, what an address that
//! is no page answers, how a visitor who is not signed in is sent to the login and back, what
//! the login page says, and what the server writes down about a request that carried an old
//! cookie.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use crate::serve_ui_series::World;
use support::serve::{Opts, Req, Resp, Serve, config_text};

const PASSWORD: &str = "a good password 42";

fn with_password(extra: &str) -> Opts {
    Opts {
        config: Some(config_text(extra)),
        password: Some(PASSWORD),
        ..Opts::default()
    }
}

fn origin(serve: &Serve) -> String {
    format!("http://{}", serve.addr)
}

async fn sign_in(serve: &Serve) -> String {
    let attempt = Req::post("/login")
        .header("Origin", &origin(serve))
        .form(&[("password", PASSWORD)]);
    serve
        .send(&attempt)
        .await
        .session_cookie()
        .expect("the login gives a session")
}

fn goes_to(response: &Resp, status: u16, location: &str) -> bool {
    response.status == status && response.header("location") == Some(location)
}

/// What a browser sends when a person types an address.
fn page(path: &str) -> Req {
    Req::get(path).header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8")
}

#[tokio::test]
async fn a_section_root_goes_to_its_first_page_and_a_trailing_slash_is_taken_off() {
    let serve = Serve::start("frame-roots", with_password("")).await;
    let session = sign_in(&serve).await;
    for (path, status, to) in [
        ("/settings", 303, "/settings/servers"),
        ("/system", 303, "/system/status"),
        ("/settings/", 308, "/settings"),
        ("/system/", 308, "/system"),
        ("/queue/", 308, "/queue"),
        ("/history/", 308, "/history"),
        ("/search/", 308, "/search"),
        ("/settings/indexers/", 308, "/settings/indexers"),
        ("/indexers", 308, "/settings/indexers"),
        ("/indexers/", 308, "/settings/indexers"),
        (
            "/indexers?x=1&y=a%20b",
            308,
            "/settings/indexers?x=1&y=a%20b",
        ),
        ("/indexers/?x=1", 308, "/settings/indexers?x=1"),
        ("/settings/servers/", 308, "/settings/servers"),
        ("/system/status/", 308, "/system/status"),
        (
            "/history/?failed=1&q=a%20b",
            308,
            "/history?failed=1&q=a%20b",
        ),
    ] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert!(
            goes_to(&response, status, to),
            "{path}: {} {:?}",
            response.status,
            response.header("location")
        );
    }
    for path in ["/", "/queue", "/settings/servers", "/system/status"] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert_eq!(response.status, 200, "{path} is a page");
    }
}

#[tokio::test]
async fn the_redirects_keep_a_base_the_client_used() {
    let serve = Serve::start(
        "frame-roots-base",
        with_password("url_base = \"/fusenet\"\n"),
    )
    .await;
    let session = sign_in_at(&serve, "/fusenet").await;
    for (path, status, to) in [
        ("/fusenet/settings", 303, "/fusenet/settings/servers"),
        ("/fusenet/system", 303, "/fusenet/system/status"),
        ("/fusenet/queue/", 308, "/fusenet/queue"),
        ("/fusenet/settings/", 308, "/fusenet/settings"),
    ] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert!(
            goes_to(&response, status, to),
            "{path}: {} {:?}",
            response.status,
            response.header("location")
        );
    }
    // A proxy that strips the base is answered without it.
    let response = serve.send(&page("/settings").cookie(&session)).await;
    assert!(goes_to(&response, 303, "/settings/servers"));
}

async fn sign_in_at(serve: &Serve, prefix: &str) -> String {
    let attempt = Req::post(&format!("{prefix}/login"))
        .header("Origin", &origin(serve))
        .form(&[("password", PASSWORD)]);
    serve
        .send(&attempt)
        .await
        .session_cookie()
        .expect("the login gives a session")
}

#[tokio::test]
async fn an_address_that_is_no_page_is_a_styled_not_found_in_the_frame_for_a_signed_in_browser() {
    let serve = Serve::start("frame-404", with_password("")).await;
    let session = sign_in(&serve).await;
    for path in [
        "/nothing",
        "/queue/nonsense",
        "/history/x/y",
        "/settings/nothing",
        "/settings/servers/extra/",
        "/system/Status",
        "/a/b/c",
    ] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert_eq!(response.status, 404, "{path}");
        let html = response.text();
        assert!(
            html.contains("<title>Not found - fusenet</title>"),
            "{path}"
        );
        assert!(html.contains("<h1>Not found</h1>"), "{path}");
        assert!(
            html.contains("aria-label=\"Main\"") && html.contains("href=\"/queue\""),
            "{path}: the navigation is there"
        );
        assert_eq!(response.header("cache-control"), Some("no-store"), "{path}");
    }
}

#[tokio::test]
async fn a_client_that_does_not_ask_for_a_page_and_a_visitor_who_is_not_signed_in_get_the_plain_404()
 {
    let serve = Serve::start("frame-404-plain", with_password("")).await;
    let session = sign_in(&serve).await;
    // An app or a script, signed in or not: no markup.
    for request in [
        Req::get("/nothing").cookie(&session),
        Req::get("/nothing"),
        Req::get("/api/x"),
    ] {
        let response = serve.send(&request).await;
        assert_eq!(response.status, 404);
        assert_eq!(response.text(), "not found");
    }
    // A browser that is not signed in learns nothing about which addresses exist.
    let response = serve.send(&page("/nothing")).await;
    assert_eq!(response.status, 404);
    assert_eq!(response.text(), "not found");
    assert!(response.header("set-cookie").is_none());
}

/// `/login?next=...` with the page encoded as a form field is: everything but letters, digits and
/// `*-._` as %XX.
fn login_url(next: &str) -> String {
    let encoded: String = next
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("/login?next={encoded}")
}

#[tokio::test]
async fn a_visitor_who_is_not_signed_in_is_sent_to_the_login_with_the_page_they_asked_for() {
    let serve = Serve::start("frame-next", with_password("")).await;
    let here = origin(&serve);
    for (path, next) in [
        ("/settings/downloads", "/settings/downloads"),
        ("/history?failed=1", "/history"),
        ("/settings", "/settings"),
        ("/search?q=a+b", "/search"),
        ("/system/status", "/system/status"),
    ] {
        let response = serve.send(&page(path)).await;
        assert!(
            goes_to(&response, 303, &login_url(next)),
            "{path}: {} {:?}",
            response.status,
            response.header("location")
        );
    }
    // The query is left behind: a key can ride in it, and a Location is logged and cached.
    let response = serve
        .send(&page(
            "/settings/downloads?apikey=a1b2c3d4e5f60718293a4b5c6d7e8f90&x=1",
        ))
        .await;
    assert!(
        goes_to(&response, 303, &login_url("/settings/downloads")),
        "{:?}",
        response.header("location")
    );
    // The first page is where a login goes anyway.
    let response = serve.send(&page("/")).await;
    assert!(goes_to(&response, 303, "/login"));
    let response = serve.send(&page("/queue")).await;
    assert!(goes_to(&response, 303, &login_url("/queue")));
    // What is not a page is not asked for again.
    for path in ["/settings/servers/save", "/queue/upload"] {
        let response = serve.send(&page(path)).await;
        assert!(goes_to(&response, 303, "/login"), "{path}");
    }

    // A button of htmx names the page it was on, in the header htmx sends.
    let button = |current: Option<&str>| {
        let request = Req::post("/settings/indexers/3/test")
            .header("HX-Request", "true")
            .header("Origin", &here);
        match current {
            Some(url) => request.header("HX-Current-URL", url),
            None => request,
        }
    };
    let on_security = format!("{here}/settings/security?x=1#top");
    let response = serve.send(&button(Some(&on_security))).await;
    assert_eq!(response.status, 401);
    assert_eq!(
        response.header("hx-redirect"),
        Some(login_url("/settings/security").as_str())
    );
    for (current, what) in [
        (None, "no header"),
        (
            Some("http://evil.example/settings/security"),
            "another site",
        ),
        (Some("not a url"), "no url"),
    ] {
        let response = serve.send(&button(current)).await;
        assert_eq!(response.header("hx-redirect"), Some("/login"), "{what}");
    }

    // So does a form that a browser posts, in its Referer.
    let form = |referer: &str| {
        Req::post("/settings/downloads/save")
            .header("Origin", &here)
            .header("Referer", referer)
            .form(&[("x", "1")])
    };
    let response = serve
        .send(&form(&format!("{here}/settings/downloads")))
        .await;
    assert!(goes_to(&response, 303, &login_url("/settings/downloads")));
    let response = serve
        .send(&form("http://evil.example/settings/downloads"))
        .await;
    assert!(goes_to(&response, 303, "/login"));
}

#[tokio::test]
async fn the_page_asked_for_under_a_base_is_asked_for_again_with_its_base() {
    let serve = Serve::start(
        "frame-next-base",
        with_password("url_base = \"/fusenet\"\n"),
    )
    .await;
    let response = serve.send(&page("/fusenet/settings/apps")).await;
    assert!(goes_to(
        &response,
        303,
        &format!("/fusenet{}", login_url("/fusenet/settings/apps"))
    ));
    let session = sign_in_at(&serve, "/fusenet").await;
    let attempt = Req::post("/fusenet/login")
        .header("Origin", &origin(&serve))
        .form(&[("password", PASSWORD), ("next", "/fusenet/settings/apps")]);
    let _ = session;
    let response = serve.send(&attempt).await;
    assert!(goes_to(&response, 303, "/fusenet/settings/apps"));
    // The base is not another place: /settings/apps is not under it.
    let attempt = Req::post("/fusenet/login")
        .header("Origin", &origin(&serve))
        .form(&[("password", PASSWORD), ("next", "/settings/apps")]);
    let response = serve.send(&attempt).await;
    assert!(
        goes_to(&response, 303, "/fusenet/"),
        "{:?}",
        response.header("location")
    );
}

#[tokio::test]
async fn the_login_page_says_why_it_is_there_and_keeps_the_page_the_visitor_asked_for() {
    let serve = Serve::start("frame-login", with_password("")).await;
    // A browser whose session has ended still sends its cookie: its login ended, and it is told.
    let session = sign_in(&serve).await;
    let page = serve
        .send(&Req::get("/queue").cookie(&session))
        .await
        .text();
    let at = page.find("name=\"csrf\" value=\"").unwrap() + "name=\"csrf\" value=\"".len();
    let out = serve
        .send(
            &Req::post("/logout/everywhere")
                .cookie(&session)
                .header("Origin", &origin(&serve))
                .form(&[("csrf", &page[at..at + 64])]),
        )
        .await;
    assert_eq!(out.status, 303);
    let ended = serve
        .send(&Req::get("/login?next=%2Fsettings%2Fdownloads").cookie(&session))
        .await;
    assert_eq!(ended.status, 200);
    let html = ended.text();
    assert!(
        html.contains("Your login ended. Log in again to continue."),
        "{html}"
    );
    assert!(
        html.contains("name=\"next\" value=\"/settings/downloads\""),
        "the form carries it: {html}"
    );
    assert!(!html.contains("You are logged out."));

    // A browser with no cookie never had a login to end: the page is carried, and nothing said.
    let first = serve
        .send(&Req::get("/login?next=%2Fsettings%2Fdownloads"))
        .await
        .text();
    assert!(!first.contains("Your login ended"), "{first}");
    assert!(
        first.contains("name=\"next\" value=\"/settings/downloads\""),
        "{first}"
    );

    // Nothing else is carried: not another site, not a path that is no page, not a command.
    for next in [
        "https%3A%2F%2Fevil.example%2F",
        "%2F%2Fevil.example%2Fx",
        "%2F%5Cevil.example",
        "javascript%3Aalert(1)",
        "%2Fnative%2Fv1%2Fstatus",
        "%2Flogout",
        "%2Fsettings%2Fnope",
        "settings%2Fdownloads",
        "%2Fsettings%2Fdownloads%0D%0ASet-Cookie%3Ax%3Dy",
        "%2Fhistory%3Ffailed%3D1",
        "",
    ] {
        let html = serve
            .send(&Req::get(&format!("/login?next={next}")))
            .await
            .text();
        assert!(!html.contains("name=\"next\""), "{next}: {html}");
        assert!(!html.contains("Your login ended"), "{next}");
    }

    let plain = serve.send(&Req::get("/login")).await.text();
    assert!(!plain.contains("Your login ended") && !plain.contains("You are logged out."));
    assert!(
        !plain.contains("class=\"hint\""),
        "the login is one field and says no more: {plain}"
    );

    let bye = serve.send(&Req::get("/login?bye=1")).await.text();
    assert!(bye.contains("You are logged out."), "{bye}");
    let both = serve
        .send(&Req::get("/login?bye=1&next=%2Fsettings%2Fdownloads"))
        .await
        .text();
    assert!(both.contains("You are logged out.") && !both.contains("Your login ended"));
}

#[tokio::test]
async fn a_login_goes_to_the_page_that_was_asked_for_and_never_to_another_site() {
    let serve = Serve::start("frame-login-post", with_password("")).await;
    let login = |next: Option<&str>, password: &str| {
        let mut fields = vec![("password", password)];
        if let Some(next) = next {
            fields.push(("next", next));
        }
        Req::post("/login")
            .header("Origin", &origin(&serve))
            .form(&fields)
    };
    for (next, to) in [
        ("/settings/downloads", "/settings/downloads"),
        ("/settings", "/settings"),
    ] {
        let response = serve.send(&login(Some(next), PASSWORD)).await;
        assert!(
            goes_to(&response, 303, to),
            "{next}: {:?}",
            response.header("location")
        );
        assert!(response.session_cookie().is_some());
    }
    for next in [
        "https://evil.example/",
        "//evil.example/settings/servers",
        "/\\evil.example",
        "javascript:alert(1)",
        "/native/v1/status",
        "/logout",
        "/settings/nope",
        "settings/downloads",
        "/settings/downloads\r\nSet-Cookie: x=y",
        "/history?failed=1",
        "/history#top",
        "",
    ] {
        let response = serve.send(&login(Some(next), PASSWORD)).await;
        assert!(
            goes_to(&response, 303, "/"),
            "{next:?}: {:?}",
            response.header("location")
        );
    }
    assert!(goes_to(&serve.send(&login(None, PASSWORD)).await, 303, "/"));

    // A wrong password shows the form again with the same destination in it.
    let response = serve
        .send(&login(Some("/settings/downloads"), "not it"))
        .await;
    assert_eq!(response.status, 401);
    let html = response.text();
    assert!(
        html.contains(
            "That is not the password. If you forgot it, run fusenet auth set-password on the server."
        ),
        "the error says what to do next: {html}"
    );
    assert!(
        html.contains("name=\"next\" value=\"/settings/downloads\""),
        "{html}"
    );
}

#[tokio::test]
async fn logging_out_says_so_on_the_login_page() {
    let serve = Serve::start("frame-bye", with_password("")).await;
    for path in ["/logout", "/logout/everywhere"] {
        let session = sign_in(&serve).await;
        let page = serve
            .send(&Req::get("/queue").cookie(&session))
            .await
            .text();
        let at = page.find("name=\"csrf\" value=\"").unwrap() + "name=\"csrf\" value=\"".len();
        let token = &page[at..at + 64];
        let out = serve
            .send(
                &Req::post(path)
                    .cookie(&session)
                    .header("Origin", &origin(&serve))
                    .form(&[("csrf", token)]),
            )
            .await;
        assert!(
            goes_to(&out, 303, "/login?bye=1"),
            "{path}: {:?}",
            out.header("location")
        );
    }
}

#[tokio::test]
async fn a_request_that_carries_a_session_that_has_ended_writes_no_warning_and_a_keyless_one_does()
{
    let serve = Serve::start("frame-expired", with_password("")).await;
    let viewer = sign_in(&serve).await;
    let ended = sign_in(&serve).await;
    let page = serve.send(&Req::get("/queue").cookie(&ended)).await.text();
    let at = page.find("name=\"csrf\" value=\"").unwrap() + "name=\"csrf\" value=\"".len();
    let out = serve
        .send(
            &Req::post("/logout")
                .cookie(&ended)
                .header("Origin", &origin(&serve))
                .form(&[("csrf", &page[at..at + 64])]),
        )
        .await;
    assert_eq!(out.status, 303);

    // What the page's script asks when its stream stops, with the cookie the browser still has.
    for _ in 0..3 {
        let response = serve
            .send(&Req::get("/native/v1/status").cookie(&ended))
            .await;
        assert_eq!(response.status, 401);
    }
    // Said as the request is handled, so a short wait is a long time for a line that is coming.
    let warning = "a /native/v1 request without a key or a session was refused";
    let log = || serve.log() + &serve.stderr_text();
    let started = std::time::Instant::now();
    // timing: this only ends a wait, it asserts nothing; a slow machine can make the wait too short
    // to see a line (a pass that missed it), never a failure of a line that is not there.
    while started.elapsed() < std::time::Duration::from_millis(300) {
        assert!(
            !log().contains(warning),
            "an old cookie is the user's own browser, not a stranger: {}",
            log()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // A request with no cookie and no key is what the warning is for, and the slot of one a
    // minute for this address was not used up by the others.
    let response = serve.send(&Req::get("/native/v1/status")).await;
    assert_eq!(response.status, 401);
    let started = std::time::Instant::now();
    while !log().contains(warning) {
        assert!(started.elapsed() < support::PATIENCE, "never said");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let started = std::time::Instant::now();
    loop {
        let html = serve
            .send(&Req::get("/system/status").cookie(&viewer))
            .await
            .text();
        if html.contains(warning) {
            assert_eq!(html.matches(warning).count(), 1);
            break;
        }
        assert!(
            started.elapsed() < support::PATIENCE,
            "the keyless request was never written down"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_rails_log_out_logs_this_browser_out_and_security_alone_logs_every_browser_out() {
    let serve = Serve::start("frame-account", with_password("")).await;
    let session = sign_in(&serve).await;
    for path in ["/queue", "/history", "/system/status", "/settings/servers"] {
        let html = serve.send(&Req::get(path).cookie(&session)).await.text();
        let rail = html
            .split("<header class=\"rail\">")
            .nth(1)
            .and_then(|rest| rest.split("</header>").next())
            .unwrap_or_else(|| panic!("{path}: no rail"));
        assert!(
            !rail.contains("<details") && !rail.contains("Account"),
            "{path}: one button, not a menu of one item: {rail}"
        );
        assert_eq!(rail.matches("<form").count(), 1, "{path}: {rail}");
        assert!(rail.contains("action=\"/logout\""), "{path}: {rail}");
        assert!(rail.contains(">Log out</button>"), "{path}: {rail}");
        assert!(!rail.contains("everywhere"), "{path}: {rail}");
    }
    let security = serve
        .send(&Req::get("/settings/security").cookie(&session))
        .await
        .text();
    assert!(security.contains("action=\"/logout/everywhere\""));
}

#[tokio::test]
async fn the_rails_badge_is_named_with_its_entry_and_what_it_counts() {
    // No news server: System counts one thing that needs attention.
    let serve = Serve::start("frame-badge", with_password("")).await;
    let session = sign_in(&serve).await;
    let html = serve
        .send(&Req::get("/queue").cookie(&session))
        .await
        .text();
    let nav = html
        .split("aria-label=\"Main\">")
        .nth(1)
        .and_then(|rest| rest.split("</nav>").next())
        .unwrap();
    let system = nav
        .split("<a ")
        .find(|link| link.contains("href=\"/system/status\""))
        .unwrap_or_else(|| panic!("no System link: {nav}"));
    assert!(
        system.contains("aria-label=\"System, 1 need attention\""),
        "a screen reader hears what the number is, not \"System1\": {system}"
    );
    assert!(!nav.contains("to look at"), "{nav}");
}

#[tokio::test]
async fn the_refusal_of_a_host_says_where_in_the_page_to_add_it() {
    // The check holds until a password is set: the first run is what a rebinding page would use.
    let serve = Serve::start("frame-host", Opts::default()).await;
    let response = serve
        .send(&page("/setup").host("elsewhere.example.com"))
        .await;
    assert_eq!(response.status, 403);
    let html = response.text();
    assert!(
        html.contains(
            "Open fusenet by its address, then add <code>elsewhere.example.com</code> in Settings, Security, Names fusenet answers to."
        ),
        "{html}"
    );
    assert!(
        !html.contains("allowed_hosts") && !html.contains("config.toml"),
        "the page names the setting a visitor sees, not the file's key: {html}"
    );
}

#[tokio::test]
async fn the_indexers_are_a_page_of_settings_and_their_old_address_sends_anyone_there() {
    let serve = Serve::start("frame-indexers-moved", with_password("")).await;
    // Where the page went is no secret: a stranger is sent on too, and the login waits there.
    let response = serve.send(&page("/indexers?x=1")).await;
    assert!(
        goes_to(&response, 308, "/settings/indexers?x=1"),
        "{} {:?}",
        response.status,
        response.header("location")
    );
    let response = serve.send(&page("/settings/indexers")).await;
    assert!(goes_to(&response, 303, &login_url("/settings/indexers")));

    let session = sign_in(&serve).await;
    let here = origin(&serve);
    // The page's buttons moved with it: an old one is no button, a new one meets the gate.
    let old = serve
        .send(
            &Req::post("/indexers/1/test")
                .cookie(&session)
                .header("Origin", &here),
        )
        .await;
    assert_eq!(old.status, 404, "the old address of a button is nothing");
    let new = serve
        .send(
            &Req::post("/settings/indexers/1/test")
                .cookie(&session)
                .header("Origin", &here),
        )
        .await;
    assert_eq!(
        new.status, 403,
        "the new one is a button, refused for want of a token"
    );
    let html = serve
        .send(&page("/settings/indexers").cookie(&session))
        .await
        .text();
    assert!(
        html.contains("<title>Indexers - Settings - fusenet</title>"),
        "{html}"
    );
    let tabs = html
        .split("<nav class=\"tabs\" aria-label=\"Settings pages\">")
        .nth(1)
        .and_then(|rest| rest.split("</nav>").next())
        .unwrap_or_else(|| panic!("no Settings tabs: {html}"));
    let labels: Vec<&str> = tabs
        .split("</a>")
        .filter_map(|link| link.rsplit('>').next())
        .filter(|label| !label.is_empty())
        .collect();
    assert_eq!(
        labels,
        [
            "Servers",
            "Indexers",
            "Categories",
            "Downloads",
            "Series",
            "Movies",
            "Notifications",
            "Apps",
            "Security",
            "Import"
        ]
    );
    assert!(
        tabs.contains("<a href=\"/settings/indexers\" aria-current=\"page\">Indexers</a>"),
        "{tabs}"
    );
}

/// A commit takes as long as the disk does, and a download or a copy may have it busy for seconds. A
/// page that is only looked at writes nothing it waits for.
#[tokio::test]
async fn no_page_waits_for_a_commit() {
    let world = World::start("frame-writer-held").await;
    let show = world.add(526, "any", "none").await;
    let pages = [
        "/",
        "/queue",
        "/history",
        "/search",
        "/series",
        "/series/wanted",
        "/series/upcoming",
        &format!("/series/{show}"),
        &format!("/series/{show}/live"),
        "/movies",
        "/movies/wanted",
        "/movies/upcoming",
        "/more",
        "/settings/servers",
        "/settings/indexers",
        "/settings/categories",
        "/settings/notifications",
        "/system/status",
        "/system/log",
    ];
    for path in pages {
        world.get(path).await;
    }
    let db = world.db();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for path in pages {
        let answer = world.get(path).await;
        assert!(answer.status < 300, "{path}: {}", answer.status);
    }
    let log = world.stack.serve.log();
    let refused: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("database is locked"))
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
    db.execute_batch("ROLLBACK").unwrap();
}

#[tokio::test]
async fn a_job_is_the_only_query_that_round_trips_through_login_under_a_base() {
    let serve = Serve::start("frame-next-job", with_password("url_base = \"/fusenet\"\n")).await;
    let id = "SABnzbd_nzo_a0000001";
    let target = format!("/fusenet/history?job={id}");
    let next = format!("{target}#job-{id}");
    let response = serve.send(&page(&target)).await;
    assert!(goes_to(
        &response,
        303,
        &format!("/fusenet{}", login_url(&next))
    ));
    let login = Req::post("/fusenet/login")
        .header("Origin", &origin(&serve))
        .form(&[("password", PASSWORD), ("next", &next)]);
    assert!(goes_to(&serve.send(&login).await, 303, &next));
    for extra in [
        "&apikey=secret",
        "&job=SABnzbd_nzo_b0000001",
        "%23fragment",
        "/retry",
    ] {
        let rejected = serve.send(&page(&format!("{target}{extra}"))).await;
        assert!(goes_to(
            &rejected,
            303,
            &format!("/fusenet{}", login_url("/fusenet/history"))
        ));
    }
}
