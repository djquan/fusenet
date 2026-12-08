//! Who may change anything through the UI, through the real binary: the CSRF token every
//! state-changing request carries, Log out everywhere, a session's expiry, and the same on the
//! UI's routes under a foreign Host, `local_bypass` and a reverse proxy.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use sha2::{Digest, Sha256};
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

/// The CSRF token a page carries for its visitor: the one in the header htmx sends with every
/// request, which is also the value of the hidden field of each form.
fn token_of(page: &str) -> String {
    let at = page
        .find("X-CSRF-Token&#34;:&#34;")
        .expect("the page carries the token for htmx")
        + "X-CSRF-Token&#34;:&#34;".len();
    let token = &page[at..at + 64];
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()), "{token}");
    if page.contains("<form") {
        assert!(
            page.contains(&format!("name=\"csrf\" value=\"{token}\"")),
            "the forms carry the same token"
        );
    }
    token.to_owned()
}

async fn token_for(serve: &Serve, session: &str) -> String {
    let page = serve.send(&Req::get("/queue").cookie(session)).await.text();
    token_of(&page)
}

fn is_redirect_to(response: &Resp, location: &str) -> bool {
    response.status == 303 && response.header("location") == Some(location)
}

async fn is_signed_in(serve: &Serve, session: &str) -> bool {
    serve.send(&Req::get("/queue").cookie(session)).await.status == 200
}

#[tokio::test]
async fn a_post_of_a_session_needs_the_token_of_that_session_in_a_field_or_a_header() {
    let serve = Serve::start("csrf-token", with_password("")).await;
    let session = sign_in(&serve).await;
    let token = token_for(&serve, &session).await;
    let logout = || {
        Req::post("/logout")
            .cookie(&session)
            .header("Origin", &origin(&serve))
    };

    for refused in [
        logout().form(&[]),
        logout().form(&[("csrf", "")]),
        logout().form(&[("csrf", "0".repeat(64).as_str())]),
        logout().form(&[("csrf", &token[..63])]),
        logout().form(&[("csrf", &format!("{token}0"))]),
        logout().header("X-CSRF-Token", &"f".repeat(64)),
    ] {
        let response = serve.send(&refused).await;
        assert_eq!(response.status, 403, "{}", response.text());
        assert!(response.text().contains("reload"), "{}", response.text());
        assert!(response.session_cookie().is_none());
    }
    assert!(
        is_signed_in(&serve, &session).await,
        "no refused post ended the session"
    );

    let by_header = serve
        .send(
            &Req::post("/queue/pause")
                .cookie(&session)
                .header("Origin", &origin(&serve)),
        )
        .await;
    assert_eq!(by_header.status, 403, "no token, no pause");

    let right = serve.send(&logout().form(&[("csrf", &token)])).await;
    assert!(is_redirect_to(&right, "/login?bye=1"), "{}", right.text());
    assert!(!is_signed_in(&serve, &session).await);
}

#[tokio::test]
async fn the_token_goes_in_a_header_as_well_and_a_visitors_token_is_good_for_no_other_session() {
    let serve = Serve::start("csrf-header", with_password("")).await;
    let (first, second) = (sign_in(&serve).await, sign_in(&serve).await);
    let (token_first, token_second) = (
        token_for(&serve, &first).await,
        token_for(&serve, &second).await,
    );
    assert_ne!(token_first, token_second);
    let post = |session: &str, token: &str| {
        Req::post("/logout")
            .cookie(session)
            .header("Origin", &origin(&serve))
            .header("X-CSRF-Token", token)
    };
    assert_eq!(
        serve.send(&post(&first, &token_second)).await.status,
        403,
        "the other session's token"
    );
    assert!(is_signed_in(&serve, &first).await);
    assert_eq!(serve.send(&post(&first, &token_first)).await.status, 303);
    assert!(!is_signed_in(&serve, &first).await);
    assert!(
        is_signed_in(&serve, &second).await,
        "ending one session ends no other"
    );
}

#[tokio::test]
async fn a_token_is_good_across_a_restart() {
    let mut serve = Serve::start("csrf-restart", with_password("")).await;
    let session = sign_in(&serve).await;
    let token = token_for(&serve, &session).await;
    serve.stop().await;
    serve.restart().await;
    assert_eq!(
        token_for(&serve, &session).await,
        token,
        "the same visitor, the same token"
    );
    let logout = Req::post("/logout")
        .cookie(&session)
        .header("Origin", &origin(&serve))
        .header("X-CSRF-Token", &token);
    // A page that stayed open while the server restarted can still post.
    assert_eq!(serve.send(&logout).await.status, 303);
}

#[tokio::test]
async fn a_token_with_a_foreign_origin_or_referer_is_refused_and_a_cross_site_form_has_no_token() {
    let serve = Serve::start("csrf-origin", with_password("")).await;
    let session = sign_in(&serve).await;
    let token = token_for(&serve, &session).await;
    for forged in [
        Req::post("/logout").header("Origin", "http://evil.example.com"),
        Req::post("/logout").header("Origin", "null"),
        Req::post("/logout").header("Referer", "http://evil.example.com/page"),
        Req::post("/logout/everywhere").header("Origin", "http://evil.example.com"),
    ] {
        let forged = forged.cookie(&session).form(&[("csrf", &token)]);
        assert_eq!(serve.send(&forged).await.status, 403);
    }
    // What a page on another site can do is send the cookie and a form, with no token.
    let cross_site_form = Req::post("/logout/everywhere")
        .cookie(&session)
        .header("Origin", "http://evil.example.com")
        .form(&[("anything", "else")]);
    assert_eq!(serve.send(&cross_site_form).await.status, 403);
    assert!(is_signed_in(&serve, &session).await);
    // A GET never changes anything, whatever it carries.
    for path in ["/logout", "/logout/everywhere"] {
        let response = serve.send(&Req::get(path).cookie(&session)).await;
        assert_eq!(response.status, 405, "{path}");
    }
    assert!(is_signed_in(&serve, &session).await);
}

#[tokio::test]
async fn a_post_to_the_uis_json_by_a_session_needs_the_token_and_by_a_key_does_not() {
    let serve = Serve::start("csrf-native", with_password("")).await;
    let session = sign_in(&serve).await;
    let token = token_for(&serve, &session).await;
    let reload = || Req::post("/native/v1/reload").cookie(&session);
    assert_eq!(
        serve
            .send(&reload().header("Origin", &origin(&serve)))
            .await
            .status,
        403,
        "a session without the token"
    );
    assert_eq!(
        serve
            .send(
                &reload()
                    .header("Origin", &origin(&serve))
                    .header("X-CSRF-Token", &token)
            )
            .await
            .status,
        200
    );
    let by_key = Req::post("/native/v1/reload").header("X-Api-Key", &serve.key("api_key"));
    assert_eq!(
        serve.send(&by_key).await.status,
        200,
        "a key call has no cookie to ride on"
    );
}

#[tokio::test]
async fn log_out_everywhere_ends_every_session_and_clears_the_cookie() {
    let serve = Serve::start("everywhere", with_password("")).await;
    let sessions = [
        sign_in(&serve).await,
        sign_in(&serve).await,
        sign_in(&serve).await,
    ];
    for session in &sessions {
        assert!(is_signed_in(&serve, session).await);
    }
    let page = serve
        .send(&Req::get("/queue").cookie(&sessions[0]))
        .await
        .text();
    assert!(
        page.contains("action=\"/logout\"") && !page.contains("Log out everywhere"),
        "the account menu logs this browser out and nothing more"
    );
    let security = serve
        .send(&Req::get("/settings/security").cookie(&sessions[0]))
        .await
        .text();
    assert!(
        security.contains("action=\"/logout/everywhere\""),
        "Security offers it"
    );
    let token = token_of(&page);
    let without = Req::post("/logout/everywhere")
        .cookie(&sessions[0])
        .header("Origin", &origin(&serve));
    assert_eq!(
        serve.send(&without).await.status,
        403,
        "it needs the token too"
    );
    for session in &sessions {
        assert!(
            is_signed_in(&serve, session).await,
            "a refused post ends nothing"
        );
    }
    let done = serve.send(&without.clone().form(&[("csrf", &token)])).await;
    assert!(is_redirect_to(&done, "/login?bye=1"), "{}", done.status);
    let cookie = done.headers_named("set-cookie")[0].to_owned();
    assert!(
        cookie.starts_with("fusenet_session=;") && cookie.contains("Max-Age=0"),
        "{cookie}"
    );
    for session in &sessions {
        assert!(!is_signed_in(&serve, session).await, "{session}");
    }
    let again = sign_in(&serve).await;
    assert!(
        is_signed_in(&serve, &again).await,
        "the password still logs in: only the sessions ended"
    );
}

#[tokio::test]
async fn the_log_out_everywhere_of_a_session_with_no_account_menu_does_not_exist() {
    let serve = Serve::start(
        "everywhere-bypass",
        with_password("auth = \"local_bypass\"\n"),
    )
    .await;
    let page = serve
        .send(&Req::get("/queue").host("localhost"))
        .await
        .text();
    assert!(
        !page.contains("Log out"),
        "a visitor let in by address has no session to end"
    );
}

fn database(serve: &Serve) -> Connection {
    let connection = Connection::open(serve.data_dir().join("fusenet.db")).unwrap();
    connection.busy_timeout(Duration::from_secs(5)).unwrap();
    connection
}

fn token_hash(session: &str) -> Vec<u8> {
    Sha256::digest(session.as_bytes()).to_vec()
}

fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Sets the session's `created` and `last_seen` that many days before now, and gives the
/// `created` it wrote.
fn age(serve: &Serve, session: &str, created_days_ago: i64, seen_days_ago: i64) -> i64 {
    let now = now();
    let created = now - created_days_ago * 86_400;
    let changed = database(serve)
        .execute(
            "UPDATE session SET created = ?2, last_seen = ?3 WHERE token_hash = ?1",
            (token_hash(session), created, now - seen_days_ago * 86_400),
        )
        .unwrap();
    assert_eq!(changed, 1, "the session is in the database");
    created
}

fn session_row(serve: &Serve, session: &str) -> Option<(i64, i64)> {
    database(serve)
        .query_row(
            "SELECT created, last_seen FROM session WHERE token_hash = ?1",
            [token_hash(session)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
}

#[tokio::test]
async fn a_session_ends_after_30_days_idle_or_90_days_old_and_a_good_one_is_touched() {
    let serve = Serve::start("expiry", with_password("")).await;
    let cookie = serve
        .send(
            &Req::post("/login")
                .header("Origin", &origin(&serve))
                .form(&[("password", PASSWORD)]),
        )
        .await;
    let header = cookie.headers_named("set-cookie")[0].to_owned();
    assert!(
        header.contains("Max-Age=7776000"),
        "the cookie lives as long as the longest session: {header}"
    );

    let idle = sign_in(&serve).await;
    age(&serve, &idle, 40, 31);
    assert!(!is_signed_in(&serve, &idle).await, "31 days idle");
    let old = sign_in(&serve).await;
    age(&serve, &old, 91, 0);
    assert!(
        !is_signed_in(&serve, &old).await,
        "91 days old, though in use today"
    );
    let almost = sign_in(&serve).await;
    let created = age(&serve, &almost, 89, 29);
    assert!(
        is_signed_in(&serve, &almost).await,
        "89 days old and 29 idle is still good"
    );
    // last_seen was 29 days ago, and the touch writes the server's now, no earlier than the
    // test's when it aged the session.
    let aged_at = created + 89 * 86_400;
    support::eventually("last_seen is written again", || {
        session_row(&serve, &almost).is_some_and(|(_, seen)| seen >= aged_at)
    })
    .await;
    let row = session_row(&serve, &almost).unwrap();
    assert_eq!(row.0, created, "created is never rewritten");
    // An expired session is removed from the database, not just refused.
    support::eventually("the expired sessions are removed from the database", || {
        session_row(&serve, &idle).is_none() && session_row(&serve, &old).is_none()
    })
    .await;
}

#[tokio::test]
async fn an_expired_session_cannot_post_even_with_its_token() {
    let serve = Serve::start("expiry-post", with_password("")).await;
    let session = sign_in(&serve).await;
    let token = token_for(&serve, &session).await;
    age(&serve, &session, 40, 31);
    let logout = Req::post("/logout/everywhere")
        .cookie(&session)
        .header("Origin", &origin(&serve))
        .header("X-CSRF-Token", &token);
    let response = serve.send(&logout).await;
    assert!(
        is_redirect_to(&response, "/login?bye=1")
            || response.status == 401
            || response.status == 403,
        "{}",
        response.status
    );
    let native = serve
        .send(&Req::get("/native/v1/status").cookie(&session))
        .await;
    assert_eq!(native.status, 401);
}

#[tokio::test]
async fn the_cookie_is_secure_when_the_site_is_https_and_only_a_trusted_proxy_can_say_so() {
    let serve = Serve::start(
        "cookie-secure",
        with_password("public_url = \"https://fusenet.example.org\"\n"),
    )
    .await;
    let login = serve
        .send(
            &Req::post("/login")
                .header("Origin", &origin(&serve))
                .form(&[("password", PASSWORD)]),
        )
        .await;
    assert!(login.headers_named("set-cookie")[0].ends_with("; Secure"));

    let proxied = Serve::start(
        "cookie-proxy",
        with_password("trusted_proxies = [\"127.0.0.5\"]\n"),
    )
    .await;
    let attempt = |proxy: &str| {
        let request = Req::post("/login")
            .header("Origin", "https://fusenet.example.org")
            .header("Host", "fusenet.example.org")
            .header("X-Forwarded-Proto", "https")
            .form(&[("password", PASSWORD)]);
        (proxy.to_owned(), request)
    };
    let (from, request) = attempt("127.0.0.5");
    let trusted = proxied.send_from(&from, &request).await;
    assert!(
        trusted.headers_named("set-cookie")[0].ends_with("; Secure"),
        "a trusted proxy says https"
    );
    let (from, request) = attempt("127.0.0.6");
    let stranger = proxied.send_from(&from, &request).await;
    assert!(
        !stranger.headers_named("set-cookie")[0].contains("Secure"),
        "a peer that is not a trusted proxy is not believed"
    );
}

#[tokio::test]
async fn a_trusted_proxys_forwarded_host_is_the_host_a_post_is_judged_by_and_a_strangers_is_not() {
    let serve = Serve::start(
        "proxy-origin",
        with_password("trusted_proxies = [\"127.0.0.5\"]\n"),
    )
    .await;
    let session = sign_in(&serve).await;
    let token = token_for(&serve, &session).await;
    let post = |proxy: &str| {
        let request = Req::post("/logout/everywhere")
            .cookie(&session)
            .header("Origin", "https://fusenet.example.org")
            .header("X-Forwarded-Host", "fusenet.example.org")
            .form(&[("csrf", &token)]);
        (proxy.to_owned(), request)
    };
    let (from, request) = post("127.0.0.6");
    assert_eq!(
        serve.send_from(&from, &request).await.status,
        403,
        "a peer that is no proxy cannot say what the host is"
    );
    assert!(is_signed_in(&serve, &session).await);
    let (from, request) = post("127.0.0.5");
    assert_eq!(serve.send_from(&from, &request).await.status, 303);
    assert!(!is_signed_in(&serve, &session).await);
}

#[tokio::test]
async fn under_local_bypass_a_foreign_host_and_a_forwarded_request_get_no_page_and_no_post() {
    let serve = Serve::start(
        "bypass-pages",
        with_password("auth = \"local_bypass\"\ntrusted_proxies = [\"127.0.0.5\"]\n"),
    )
    .await;
    for path in [
        "/",
        "/queue",
        "/history",
        "/search",
        "/settings/indexers",
        "/settings/servers",
        "/system/status",
    ] {
        let local = serve.send(&Req::get(path).host("localhost")).await;
        assert_eq!(local.status, 200, "{path}: this machine needs no password");
        let rebound = serve.send(&Req::get(path).host("evil.example.com")).await;
        assert_eq!(
            rebound.status, 403,
            "{path}: the address is the only credential"
        );
        let proxied = serve
            .send(
                &Req::get(path)
                    .host("localhost")
                    .header("X-Forwarded-For", "203.0.113.9"),
            )
            .await;
        let back = match path {
            "/" | "/queue" => "/login".to_owned(),
            other => format!("/login?next={}", other.replace('/', "%2F")),
        };
        assert!(
            is_redirect_to(&proxied, &back),
            "{path}: {} {:?}",
            proxied.status,
            proxied.header("location")
        );
    }
    let page = serve
        .send(&Req::get("/queue").host("localhost"))
        .await
        .text();
    let token = token_of(&page);
    let post = |host: &str, token: &str| {
        Req::post("/logout/everywhere")
            .host(host)
            .header("Origin", &format!("http://{host}"))
            .form(&[("csrf", token)])
    };
    assert_eq!(
        serve.send(&post("evil.example.com", &token)).await.status,
        403,
        "a rebinding page posts to the host it chose"
    );
    assert_eq!(
        serve.send(&post("localhost", "wrong")).await.status,
        403,
        "this machine's visitor needs the token too"
    );
    assert_eq!(serve.send(&post("localhost", &token)).await.status, 303);
}
