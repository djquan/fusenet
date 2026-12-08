//! Who `fusenet serve` lets in, through the real binary: the keys and their levels, the Host
//! allow-list, the auth modes and trusted proxies, the login and its limits, the CSRF check, and
//! `fusenet auth` against a running server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::PATIENCE;
use support::serve::{Opts, Req, Resp, Serve, config_text, fusenet};

const PASSWORD: &str = "a good password 42";

fn with_password(extra: &str) -> Opts {
    Opts {
        config: Some(config_text(extra)),
        password: Some(PASSWORD),
        ..Opts::default()
    }
}

fn is_redirect_to(response: &Resp, location: &str) -> bool {
    response.status == 303 && response.header("location") == Some(location)
}

fn login(serve: &Serve, password: &str) -> Req {
    Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", password)])
}

#[tokio::test]
async fn before_a_password_is_set_a_foreign_host_is_refused_on_every_ui_route_and_a_short_name_is_not()
 {
    let serve = Serve::start("host-first-run", Opts::default()).await;
    for path in [
        "/",
        "/setup",
        "/login",
        "/queue",
        "/settings/general",
        "/system/status",
    ] {
        let response = serve.send(&Req::get(path).host("evil.example.com")).await;
        assert_eq!(response.status, 403, "{path}");
        let page = response.text();
        assert!(
            page.contains("evil.example.com") && page.contains("Names fusenet answers to"),
            "{path}: {page}"
        );
    }
    for host in [
        "tower",
        "tower:7272",
        "192.168.1.9",
        "localhost",
        "[::1]:7272",
        "nas.local",
        "x.home.arpa",
    ] {
        let response = serve.send(&Req::get("/setup").host(host)).await;
        assert_eq!(response.status, 200, "{host}");
    }
    // The page is not a way around the token, whatever the Host says.
    let token = serve.token().await;
    let form = Req::post("/setup").host("evil.example.com").form(&[
        ("setup_token", &token),
        ("password", "another password"),
        ("confirm", "another password"),
    ]);
    assert_eq!(serve.send(&form).await.status, 403);
    assert!(!serve.status().await.get("auth").get("password_set").bool());
}

#[tokio::test]
async fn a_request_with_a_key_or_for_version_auth_ping_and_static_is_never_checked_for_its_host() {
    let serve = Serve::start("host-exempt", Opts::default()).await;
    let key = serve.key("api_key");
    let host = "sonarr-container.example.com";
    let queue = serve
        .send(&Req::get(&format!("/api?mode=queue&apikey={key}")).host(host))
        .await;
    assert_eq!(queue.status, 200, "a key authenticates: {}", queue.text());
    for path in [
        "/api?mode=version",
        "/api?mode=auth",
        "/ping",
        "/static/app.js",
    ] {
        let response = serve.send(&Req::get(path).host("fusenet.example")).await;
        assert_ne!(response.status, 403, "{path}");
    }
    let native = serve
        .send(
            &Req::get("/native/v1/status")
                .host(host)
                .header("X-Api-Key", &key),
        )
        .await;
    assert_eq!(native.status, 200);
}

#[tokio::test]
async fn allowed_hosts_adds_names_and_a_pattern_and_never_means_no_check() {
    let serve = Serve::start(
        "host-allowed",
        Opts {
            config: Some(config_text(
                "allowed_hosts = [\"fusenet.example.org\", \"*.ts.net\"]\n",
            )),
            ..Opts::default()
        },
    )
    .await;
    for host in [
        "fusenet.example.org",
        "FUSENET.example.org:7272",
        "box.tail1234.ts.net",
    ] {
        assert_eq!(
            serve.send(&Req::get("/setup").host(host)).await.status,
            200,
            "{host}"
        );
    }
    for host in ["evil.example.com", "ts.net", "fusenet.example.org.evil.com"] {
        assert_eq!(
            serve.send(&Req::get("/setup").host(host)).await.status,
            403,
            "{host}"
        );
    }
}

#[tokio::test]
async fn with_a_password_set_a_foreign_host_reaches_the_login_and_the_login_works() {
    let serve = Serve::start("host-after", with_password("")).await;
    let evil = "evil.example.com";
    let page = serve.send(&Req::get("/").host(evil)).await;
    assert!(is_redirect_to(&page, "/login"), "{}", page.status);
    assert_eq!(serve.send(&Req::get("/login").host(evil)).await.status, 200);
    let attempt = Req::post("/login")
        .host(evil)
        .header("Origin", &format!("http://{evil}"))
        .form(&[("password", PASSWORD)]);
    let response = serve.send(&attempt).await;
    assert!(is_redirect_to(&response, "/"), "{}", response.text());
    let session = response.session_cookie().unwrap();
    assert_eq!(
        serve
            .send(&Req::get("/").host(evil).cookie(&session))
            .await
            .status,
        200
    );
    // /setup is over once a password is set.
    assert!(is_redirect_to(
        &serve.send(&Req::get("/setup").host(evil)).await,
        "/"
    ));
}

#[tokio::test]
async fn local_bypass_lets_the_loopback_in_with_a_checked_host_and_never_a_proxied_request() {
    let serve = Serve::start(
        "local-bypass",
        with_password("auth = \"local_bypass\"\ntrusted_proxies = [\"127.0.0.5\"]\n"),
    )
    .await;
    let local = serve.send(&Req::get("/").host("localhost")).await;
    assert_eq!(local.status, 200, "no password for this machine");
    assert!(
        !local.text().contains("Log out"),
        "no session, so no log-out button"
    );
    // The address is the only credential here, so the Host is checked.
    let rebound = serve.send(&Req::get("/").host("evil.example.com")).await;
    assert_eq!(rebound.status, 403);
    // A forwarded header makes a request not local, whoever sent it.
    for header in [
        "X-Forwarded-For",
        "X-Real-IP",
        "Forwarded",
        "X-Forwarded-Proto",
    ] {
        let value = if header == "Forwarded" {
            "for=203.0.113.9"
        } else {
            "203.0.113.9"
        };
        let response = serve
            .send(&Req::get("/").host("localhost").header(header, value))
            .await;
        assert!(
            is_redirect_to(&response, "/login"),
            "{header}: {}",
            response.status
        );
    }
    // Even a trusted proxy's own request, which names a local client, is proxied.
    let proxied = Req::get("/")
        .host("localhost")
        .header("X-Forwarded-For", "127.0.0.1");
    assert!(is_redirect_to(
        &serve.send_from("127.0.0.5", &proxied).await,
        "/login"
    ));
    // The APIs are never bypassed.
    let api = serve
        .send(&Req::get("/api?mode=queue").host("localhost"))
        .await;
    assert_eq!(api.status, 403);
    assert_eq!(api.text(), "API Key Required");
    let native = serve
        .send(&Req::get("/native/v1/status").host("localhost"))
        .await;
    assert_eq!(
        native.status, 200,
        "the UI's own JSON follows the UI: this machine is signed in"
    );
}

#[tokio::test]
async fn external_auth_trusts_the_header_of_a_trusted_proxy_and_nobody_else() {
    let serve = Serve::start(
        "external",
        with_password("auth = \"external\"\nauth_header = \"Remote-User\"\ntrusted_proxies = [\"127.0.0.5\"]\n"),
    )
    .await;
    let named = Req::get("/")
        .host("localhost")
        .header("Remote-User", "alice");
    assert_eq!(serve.send_from("127.0.0.5", &named).await.status, 200);
    let unnamed = Req::get("/").host("localhost");
    assert!(is_redirect_to(
        &serve.send_from("127.0.0.5", &unnamed).await,
        "/login"
    ));
    let empty = Req::get("/").host("localhost").header("Remote-User", "  ");
    assert!(is_redirect_to(
        &serve.send_from("127.0.0.5", &empty).await,
        "/login"
    ));
    // The same header from a peer that is not a trusted proxy is only a header.
    assert!(is_redirect_to(&serve.send(&named).await, "/login"));
    assert!(is_redirect_to(
        &serve.send_from("127.0.0.6", &named).await,
        "/login"
    ));
    // Keys are still needed for the APIs.
    let api = serve
        .send_from(
            "127.0.0.5",
            &Req::get("/api?mode=queue").header("Remote-User", "alice"),
        )
        .await;
    assert_eq!(api.status, 403);
}

#[tokio::test]
async fn external_auth_needs_no_password_for_the_proxys_user() {
    let serve = Serve::start(
        "external-no-password",
        Opts {
            config: Some(config_text(
                "auth = \"external\"\nauth_header = \"Remote-User\"\ntrusted_proxies = [\"127.0.0.5\"]\n",
            )),
            ..Opts::default()
        },
    )
    .await;
    let named = Req::get("/")
        .host("localhost")
        .header("Remote-User", "alice");
    assert_eq!(serve.send_from("127.0.0.5", &named).await.status, 200);
    assert!(
        is_redirect_to(&serve.get("/").await, "/setup"),
        "anyone else is sent to setup"
    );
}

fn sab(serve: &Serve, query: &str) -> Req {
    Req::get(&format!("/api?{query}")).host(&format!("{}", serve.addr))
}

#[tokio::test]
async fn each_credential_opens_what_its_level_says_on_every_surface() {
    let serve = Serve::start(
        "grid",
        Opts {
            config: Some(config_text(
                "prowlarr_api_key = \"abababababababababababababababab\"\n",
            )),
            ..Opts::default()
        },
    )
    .await;
    let (full, nzb, feed) = (
        serve.key("api_key"),
        serve.key("nzb_key"),
        serve.key("feed_key"),
    );
    let prowlarr = "abababababababababababababababab";
    let sab_body = |response: &Resp| (response.status, response.text());

    // SABnzbd: no key, a wrong key, and the NZB and feed keys on a level 2 mode.
    for (query, body) in [
        ("mode=queue", "API Key Required"),
        ("mode=queue&apikey=", "API Key Required"),
        ("mode=queue&apikey=wrong", "API Key Incorrect"),
        (&format!("mode=queue&apikey={nzb}"), "API Key Incorrect"),
        (&format!("mode=queue&apikey={feed}"), "API Key Incorrect"),
        (&format!("mode=addurl&apikey={feed}"), "API Key Incorrect"),
        ("mode=get_config&apikey=wrong", "API Key Incorrect"),
        ("mode=bogus", "API Key Required"),
    ] {
        let response = serve.send(&sab(&serve, query)).await;
        assert_eq!(sab_body(&response), (403, body.to_owned()), "{query}");
        assert_eq!(
            response.header("content-type"),
            Some("text/html;charset=utf-8"),
            "{query}"
        );
    }
    // The NZB key opens the modes that add a job as `apikey=` and nowhere else. `addlocalfile`
    // is level 1 in SABnzbd 4.5.4 and the full key's here, because it reads a path the caller
    // chose.
    let local = serve
        .send(&sab(&serve, &format!("mode=addlocalfile&apikey={nzb}")))
        .await;
    assert_eq!(
        sab_body(&local),
        (403, "API Key Incorrect".to_owned()),
        "addlocalfile with the NZB key"
    );
    for mode in ["addurl", "addfile"] {
        let response = serve
            .send(&sab(&serve, &format!("mode={mode}&apikey={nzb}")))
            .await;
        assert_eq!(response.status, 200, "{mode}");
        let by_header = Req::get(&format!("/api?mode={mode}")).header("X-Api-Key", &nzb);
        let response = serve.send(&by_header).await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (403, "API Key Incorrect"),
            "{mode} by header"
        );
    }
    // The full key, and the Prowlarr key, open everything, from the query, a header or a bearer.
    for key in [full.as_str(), prowlarr] {
        let query = serve
            .send(&sab(&serve, &format!("mode=queue&apikey={key}")))
            .await;
        assert_eq!(query.status, 200, "{key}");
        let header = serve
            .send(&Req::get("/api?mode=queue").header("X-Api-Key", key))
            .await;
        assert_eq!(header.status, 200);
        let bearer = serve
            .send(&Req::get("/api?mode=queue").header("Authorization", &format!("Bearer {key}")))
            .await;
        assert_eq!(bearer.status, 200);
    }
    // version and auth answer with no key; auth names the key it was shown.
    let version = serve.send(&sab(&serve, "mode=version")).await;
    assert_eq!(version.status, 200);
    let version = version.json();
    assert_eq!(version.get("version").str(), "4.5.0");
    assert_eq!(
        version.get("fusenet_version").str(),
        env!("CARGO_PKG_VERSION")
    );
    for (key, answer) in [
        (String::new(), "apikey"),
        (format!("&key={full}"), "apikey"),
        (format!("&key={nzb}"), "nzbkey"),
        (format!("&key={feed}"), "badkey"),
        ("&key=wrong".to_owned(), "badkey"),
    ] {
        let response = serve.send(&sab(&serve, &format!("mode=auth{key}"))).await;
        assert_eq!(response.json().get("auth").str(), answer, "{key}");
    }

    // /api/v1 and /metrics: the full key, and 401 with no body for anyone else.
    for path in ["/api/v1/system/status", "/metrics", "/api/v1/"] {
        for key in [None, Some("wrong"), Some(nzb.as_str()), Some(feed.as_str())] {
            let mut request = Req::get(path);
            if let Some(key) = key {
                request = request.header("X-Api-Key", key);
            }
            let response = serve.send(&request).await;
            assert_eq!(
                (response.status, response.body.len()),
                (401, 0),
                "{path} {key:?}"
            );
        }
        let opened = serve.send(&Req::get(path).header("X-Api-Key", &full)).await;
        assert_ne!(opened.status, 401, "{path}");
    }
    // Newznab: a feed key or the full key, error 100 for the rest.
    for path in [
        "/newznab/api?t=caps",
        "/3/api?t=caps",
        "/api?t=caps",
        "/3/download",
    ] {
        for key in [None, Some("wrong"), Some(nzb.as_str())] {
            let join = if path.contains('?') { '&' } else { '?' };
            let url = match key {
                Some(key) => format!("{path}{join}apikey={key}"),
                None => path.to_owned(),
            };
            let response = serve.send(&Req::get(&url)).await;
            assert_eq!(response.status, 401, "{url}");
            assert!(
                response.text().contains("code=\"100\""),
                "{url}: {}",
                response.text()
            );
        }
        for key in [&feed, &full] {
            let join = if path.contains('?') { '&' } else { '?' };
            let response = serve
                .send(&Req::get(&format!("{path}{join}apikey={key}")))
                .await;
            assert_ne!(response.status, 401, "{path}");
        }
        let by_header = serve.send(&Req::get(path).header("X-Api-Key", &feed)).await;
        assert_ne!(by_header.status, 401, "{path} by header");
        let by_bearer = serve
            .send(&Req::get(path).header("Authorization", &format!("Bearer {feed}")))
            .await;
        assert_eq!(
            by_bearer.status, 401,
            "a feed key as a bearer is not accepted"
        );
    }
    // A request with no mode is SABnzbd's, and a missing mode needs the full key: 4.5.4 answers
    // a caller with no key 403 and says "not implemented" only to one it knows.
    let no_mode = serve.send(&Req::get("/api?output=json&foo=bar")).await;
    assert_eq!(
        (no_mode.status, no_mode.text().as_str()),
        (403, "API Key Required")
    );
    assert_eq!(
        no_mode.header("content-type"),
        Some("text/html;charset=utf-8")
    );
    let wrong = serve.send(&Req::get("/api?output=json&apikey=wrong")).await;
    assert_eq!(
        (wrong.status, wrong.text().as_str()),
        (403, "API Key Incorrect")
    );
    for (what, key) in [("the NZB key", &nzb), ("the feed key", &feed)] {
        let refused = serve
            .send(&Req::get(&format!("/sabnzbd/api?output=json&apikey={key}")))
            .await;
        assert_eq!(
            (refused.status, refused.text().as_str()),
            (403, "API Key Incorrect"),
            "{what}"
        );
    }
    let known = serve
        .send(&Req::get(&format!("/api?output=json&apikey={full}")))
        .await;
    assert_eq!(
        (known.status, known.text().as_str()),
        (200, "{\"status\":false,\"error\":\"not implemented\"}")
    );
    assert_eq!(
        known.header("content-type"),
        Some("application/json;charset=UTF-8")
    );
}

#[tokio::test]
async fn the_login_sets_a_strict_cookie_and_logout_ends_the_session() {
    let serve = Serve::start("login", with_password("")).await;
    let page = serve.get("/login").await;
    assert_eq!(page.status, 200);
    assert!(
        page.header("content-security-policy")
            .unwrap()
            .contains("default-src 'self'")
    );
    assert_eq!(page.header("x-frame-options"), Some("SAMEORIGIN"));
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    let wrong = serve.send(&login(&serve, "not the password")).await;
    assert_eq!(wrong.status, 401);
    assert!(wrong.session_cookie().is_none());
    let right = serve.send(&login(&serve, PASSWORD)).await;
    assert!(is_redirect_to(&right, "/"));
    let cookie = right.headers_named("set-cookie")[0].to_owned();
    for part in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=7776000"] {
        assert!(cookie.contains(part), "{part}: {cookie}");
    }
    assert!(!cookie.contains("Secure"), "plain HTTP");
    let session = right.session_cookie().unwrap();
    assert_eq!(session.len(), 64);
    let home = serve.send(&Req::get("/").cookie(&session)).await;
    assert_eq!(home.status, 200);
    assert!(home.text().contains("Log out"));
    assert!(is_redirect_to(
        &serve.send(&Req::get("/login").cookie(&session)).await,
        "/"
    ));
    assert_eq!(
        serve
            .send(&Req::get("/native/v1/status").cookie(&session))
            .await
            .status,
        200,
        "the UI's session opens the UI's own JSON"
    );
    // A cookie that is not a session of ours is not one.
    assert!(is_redirect_to(
        &serve.send(&Req::get("/").cookie(&"0".repeat(64))).await,
        "/login"
    ));
    assert!(is_redirect_to(
        &serve.send(&Req::get("/").cookie("junk")).await,
        "/login"
    ));
    // Logout needs the page's own token, and then ends the session and takes the cookie away.
    let token = {
        let page = home.text();
        let at = page.find("name=\"csrf\" value=\"").unwrap() + "name=\"csrf\" value=\"".len();
        page[at..at + 64].to_owned()
    };
    let out = serve
        .send(
            &Req::post("/logout")
                .cookie(&session)
                .header("Origin", &format!("http://{}", serve.addr))
                .form(&[("csrf", &token)]),
        )
        .await;
    assert!(is_redirect_to(&out, "/login?bye=1"));
    assert!(out.headers_named("set-cookie")[0].contains("Max-Age=0"));
    assert!(is_redirect_to(
        &serve.send(&Req::get("/").cookie(&session)).await,
        "/login"
    ));
}

#[tokio::test]
async fn a_state_change_from_another_origin_is_refused_and_a_key_call_is_exempt() {
    let serve = Serve::start("csrf", with_password("")).await;
    let cross = |request: Req| request.header("Origin", "http://evil.example.com");
    assert_eq!(
        serve
            .send(&cross(Req::post("/login").form(&[("password", PASSWORD)])))
            .await
            .status,
        403
    );
    let referer = Req::post("/login")
        .header("Referer", "http://evil.example.com/page")
        .form(&[("password", PASSWORD)]);
    assert_eq!(serve.send(&referer).await.status, 403);
    let null = Req::post("/login")
        .header("Origin", "null")
        .form(&[("password", PASSWORD)]);
    assert_eq!(serve.send(&null).await.status, 403);
    let same = Req::post("/login")
        .header("Referer", &format!("http://{}/login", serve.addr))
        .form(&[("password", PASSWORD)]);
    assert_eq!(serve.send(&same).await.status, 303);
    // No Origin and no Referer: not a browser's cross-site post.
    let bare = Req::post("/login").form(&[("password", PASSWORD)]);
    assert_eq!(serve.send(&bare).await.status, 303);

    let session = serve
        .send(&login(&serve, PASSWORD))
        .await
        .session_cookie()
        .unwrap();
    let forged = cross(Req::post("/native/v1/reload").cookie(&session));
    assert_eq!(
        serve.send(&forged).await.status,
        403,
        "a session needs the same origin"
    );
    let logout = cross(Req::post("/logout").cookie(&session));
    assert_eq!(serve.send(&logout).await.status, 403);
    assert_eq!(
        serve.send(&Req::get("/").cookie(&session)).await.status,
        200,
        "the forged logout did not end the session"
    );
    let by_key = cross(Req::post("/native/v1/reload").header("X-Api-Key", &serve.key("api_key")));
    assert_eq!(
        serve.send(&by_key).await.status,
        200,
        "a key call carries no cookie to ride on"
    );
}

#[tokio::test]
async fn five_wrong_passwords_from_one_address_refuse_the_sixth_before_hashing_and_only_that_address()
 {
    let cheap = config_text(&format!("password_hash = \"{CHEAP_HASH}\"\n"));
    let serve = Serve::start(
        "throttle",
        Opts {
            config: Some(cheap),
            ..Opts::default()
        },
    )
    .await;
    for n in 0..5 {
        let response = serve
            .send_from("127.0.0.2", &login(&serve, &format!("wrong {n}")))
            .await;
        assert_eq!(response.status, 401, "{n}");
    }
    let other = serve.send_from("127.0.0.3", &login(&serve, PASSWORD)).await;
    assert_eq!(other.status, 303, "another address is not held");

    // The server hashes one password at a time. With a slow hash, three logins from other
    // addresses keep it busy for seconds, and a sixth try that waited for a hash would be answered
    // after at least one of them.
    let file = std::fs::read_to_string(&serve.config).unwrap();
    std::fs::write(&serve.config, file.replace(CHEAP_HASH, SLOW_HASH)).unwrap();
    assert_eq!(serve.reload().await.status, 200);
    let mut busy = Vec::new();
    for n in 4..=6 {
        let source = format!("127.0.0.{n}").parse().unwrap();
        let request = login(&serve, "wrong password");
        busy.push(support::serve::sent(serve.addr, Some(source), &request).await);
    }
    let sixth = serve.send_from("127.0.0.2", &login(&serve, PASSWORD)).await;
    assert_eq!(
        sixth.status, 429,
        "the right password does not get past the limit"
    );
    assert!(sixth.header("retry-after").is_some());
    assert!(
        busy.iter().all(|login| !login.is_finished()),
        "refused before hashing, while the hasher was busy with the other logins"
    );
    for login in busy {
        login.abort();
    }
    // The setup token's tries count the same way.
    let serve = Serve::start("throttle-setup", Opts::default()).await;
    for _ in 0..5 {
        let form = Req::post("/setup").form(&[("setup_token", "0".repeat(32).as_str())]);
        assert_eq!(serve.send_from("127.0.0.2", &form).await.status, 403);
    }
    let token = serve.token().await;
    let form = Req::post("/setup").form(&[("setup_token", &token)]);
    assert_eq!(serve.send_from("127.0.0.2", &form).await.status, 429);
}

/// What a browser posts when a person presses Test on the first-run page, with no news server
/// named, so that the test needs none.
fn setup_test(token: &str, tried_with_htmx: bool) -> Req {
    let request = Req::post("/setup").form(&[
        ("setup_token", token),
        ("password", "a first password"),
        ("confirm", "a first password"),
        ("server_host", ""),
        ("server_port", "563"),
        ("server_tls", "on"),
        ("work_dir", "/tmp/fusenet-setup-test/incomplete"),
        ("complete_dir", "/tmp/fusenet-setup-test/complete"),
        ("action", "test"),
    ]);
    if tried_with_htmx {
        request.header("HX-Request", "true")
    } else {
        request
    }
}

#[tokio::test]
async fn a_test_on_the_first_run_page_with_no_script_says_which_fields_to_type_again() {
    let serve = Serve::start("setup-test-no-script", Opts::default()).await;
    let token = serve.token().await;
    let response = serve.send(&setup_test(&token, false)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let page = response.text();
    assert!(page.contains("There is no news server to test"), "{page}");
    assert!(
        !page.contains("a first password"),
        "the page echoes a password"
    );
    assert!(
        page.contains(&format!("value=\"{token}\"")),
        "the token, which was right, is kept"
    );
    assert!(
        page.contains("value=\"/tmp/fusenet-setup-test/incomplete\""),
        "what is not a secret is kept: {page}"
    );
    assert!(
        !serve.status().await.get("auth").get("password_set").bool(),
        "a test saves nothing"
    );
}

#[tokio::test]
async fn a_test_that_htmx_sends_is_answered_with_the_result_alone_and_a_wrong_token_still_counts() {
    let serve = Serve::start("setup-test-htmx", Opts::default()).await;
    let token = serve.token().await;
    let response = serve.send(&setup_test(&token, true)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let piece = response.text();
    assert!(piece.contains("There is no news server to test"), "{piece}");
    for page_part in ["<html", "<form", "<input", "Type these again"] {
        assert!(!piece.contains(page_part), "{page_part}: {piece}");
    }
    let mistake = Req::post("/setup")
        .header("HX-Request", "true")
        .form(&[("setup_token", "0".repeat(32).as_str()), ("action", "test")]);
    for _ in 0..5 {
        let response = serve.send_from("127.0.0.2", &mistake).await;
        assert_eq!(response.status, 200, "htmx swaps only a 2xx");
        let piece = response.text();
        assert!(piece.contains("That is not the setup token"), "{piece}");
        assert!(!piece.contains("<form"), "{piece}");
    }
    let throttled = serve
        .send_from("127.0.0.2", &setup_test(&token, true))
        .await;
    assert_eq!(throttled.status, 200, "htmx swaps only a 2xx");
    assert!(throttled.header("retry-after").is_some());
    let piece = throttled.text();
    assert!(piece.contains("Too many failed attempts"), "{piece}");
    assert!(!piece.contains("<form"), "{piece}");
    assert!(!piece.contains(&token));
    assert!(
        !serve.status().await.get("auth").get("password_set").bool(),
        "a test saves nothing"
    );
}

/// [`PASSWORD`] hashed with 1,000 rounds where `fusenet auth set-password` uses 600,000, for a
/// test that makes many failures in one minute: thirty full hashes take that minute on a loaded
/// machine. Python's `hashlib.pbkdf2_hmac("sha256", PASSWORD, bytes(range(16)), 1000)`.
const CHEAP_HASH: &str = "pbkdf2-sha256$1000$000102030405060708090a0b0c0d0e0f$\
                          820b31cddc947bf13f1bd1a4fbd035c88bb3bb16067e03dba92b1a5233f0f3a4";

#[tokio::test]
async fn the_first_run_test_needs_the_token_and_the_server_only_and_every_mistake_is_named_at_once()
{
    let serve = Serve::start("setup-test-server-only", Opts::default()).await;
    let token = serve.token().await;
    let test = |token: &str| {
        Req::post("/setup").header("HX-Request", "true").form(&[
            ("setup_token", token),
            ("password", ""),
            ("confirm", ""),
            ("server_host", "127.0.0.1"),
            ("server_port", "1"),
            ("server_username", ""),
            ("server_password", ""),
            ("server_connections", "2"),
            ("work_dir", ""),
            ("complete_dir", ""),
            ("action", "test"),
        ])
    };
    let piece = serve.send(&test(&token)).await.text();
    assert!(piece.contains("Nothing answers at 127.0.0.1:1"), "{piece}");
    assert!(!piece.contains("password"), "{piece}");
    assert!(!piece.contains("folder"), "{piece}");

    let piece = serve.send(&test("")).await.text();
    assert!(
        piece.contains("Enter the setup token fusenet printed when it started."),
        "{piece}"
    );

    let save = Req::post("/setup").form(&[
        ("setup_token", token.as_str()),
        ("password", "short"),
        ("confirm", "short"),
        ("server_host", "127.0.0.1"),
        ("server_port", "abc"),
        ("server_connections", "0"),
        ("work_dir", "/tmp/fusenet-setup-mistakes/incomplete"),
        ("complete_dir", "relative/dir"),
        ("action", "save"),
    ]);
    let refused = serve.send(&save).await;
    assert_eq!(refused.status, 400);
    let page = refused.text();
    for (field, message) in [
        (
            "server_port",
            "The news server&#39;s port is not a number from 1 to 65535.",
        ),
        (
            "server_connections",
            "Connections is a whole number, 1 or more.",
        ),
        (
            "complete_dir",
            "Give a full path, such as /downloads/complete.",
        ),
        ("password", "The password must have at least 8 characters."),
    ] {
        let note = format!("<span class=\"field-error\" id=\"{field}-note\">{message}</span>");
        assert!(page.contains(&note), "{note}\n{page}");
    }
    assert!(
        !serve.status().await.get("auth").get("password_set").bool(),
        "a refused form saves nothing"
    );
}

/// A hash of 2 million rounds that no password matches: each try against it keeps the server's
/// one hasher busy for a second or more, a thousand times as long as a request it refuses.
const SLOW_HASH: &str = "pbkdf2-sha256$2000000$000102030405060708090a0b0c0d0e0f$\
                         0000000000000000000000000000000000000000000000000000000000000000";

#[tokio::test]
async fn thirty_failures_in_all_refuse_every_address() {
    let cheap = config_text(&format!("password_hash = \"{CHEAP_HASH}\"\n"));
    let serve = Serve::start(
        "throttle-total",
        Opts {
            config: Some(cheap),
            ..Opts::default()
        },
    )
    .await;
    for n in 0..30u8 {
        let source = format!("127.0.1.{}", n + 1);
        let response = serve
            .send_from(&source, &login(&serve, "wrong password"))
            .await;
        assert_eq!(response.status, 401, "{source}");
    }
    let response = serve.send_from("127.0.2.1", &login(&serve, PASSWORD)).await;
    assert_eq!(response.status, 429);
}

#[tokio::test]
async fn six_logins_at_once_from_one_address_are_five_tries_and_a_refusal() {
    let cheap = config_text(&format!("password_hash = \"{CHEAP_HASH}\"\n"));
    let serve = Serve::start(
        "throttle-at-once",
        Opts {
            config: Some(cheap),
            ..Opts::default()
        },
    )
    .await;
    let logins: Vec<_> = (0..6)
        .map(|n| login(&serve, &format!("wrong {n}")))
        .collect();
    let source = Some("127.0.4.1".parse().unwrap());
    let mut statuses: Vec<_> = support::serve::send_together(serve.addr, source, &logins)
        .await
        .iter()
        .map(|response| response.status)
        .collect();
    statuses.sort();
    assert_eq!(statuses, [401, 401, 401, 401, 401, 429]);
}

/// The `auth` warning rows that name `source`, once there is one, or none after [`PATIENCE`].
async fn auth_rows(serve: &Serve, source: &str) -> Vec<String> {
    let started = Instant::now();
    loop {
        let db = rusqlite::Connection::open(serve.data_dir().join("fusenet.db")).unwrap();
        let rows: Vec<String> = db
            .prepare("SELECT text FROM warning WHERE kind = 'auth' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<String>, _>>()
            .unwrap()
            .into_iter()
            .filter(|text| text.contains(&format!("from {source}")))
            .collect();
        if !rows.is_empty() || started.elapsed() > PATIENCE {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_login_that_ends_before_its_password_is_checked_is_a_failure_written_down_once() {
    let cheap = config_text(&format!("password_hash = \"{CHEAP_HASH}\"\n"));
    let serve = Serve::start(
        "throttle-logged",
        Opts {
            config: Some(cheap),
            ..Opts::default()
        },
    )
    .await;
    let not_a_form = Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .header("Content-Type", "text/plain")
        .body(format!("password={PASSWORD}").into_bytes());
    assert_eq!(serve.send_from("127.0.5.1", &not_a_form).await.status, 415);

    // A form whose sender goes away a few bytes into it.
    let mut stream = support::serve::connect(serve.addr, Some("127.0.5.2".parse().unwrap())).await;
    let addr = serve.addr;
    let head = format!(
        "POST /login HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: 64\r\n\r\npassword=a"
    );
    tokio::io::AsyncWriteExt::write_all(&mut stream, head.as_bytes())
        .await
        .unwrap();
    drop(stream);

    let mut rows = Vec::new();
    for source in ["127.0.5.1", "127.0.5.2"] {
        rows.push(auth_rows(&serve, source).await);
    }
    assert_eq!(
        rows.iter().map(Vec::len).collect::<Vec<_>>(),
        [1, 1],
        "{rows:?}"
    );
    assert!(
        rows.concat().iter().all(|row| !row.contains("more since")),
        "{rows:?}"
    );
}

#[tokio::test]
async fn a_burst_of_wrong_logins_does_not_hold_up_a_poll() {
    let slow = config_text(&format!("password_hash = \"{SLOW_HASH}\"\n"));
    let serve = Serve::start(
        "hash-vs-poll",
        Opts {
            config: Some(slow),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let poll = Req::get(&format!("/api?mode=queue&apikey={key}"));
    // The server hashes the eight one after another, so between one answer and the next it is
    // busy with a slow hash and has more waiting. A server that hashed them at once would
    // give the answers together, with no time between them to poll in.
    let logins: Vec<_> = (1..=8)
        .map(|n| {
            let request = login(&serve, "wrong password");
            let (addr, source) = (serve.addr, format!("127.0.3.{n}"));
            tokio::spawn(async move {
                let response =
                    support::serve::send(addr, Some(source.parse().unwrap()), &request).await;
                (response.status, Instant::now())
            })
        })
        .collect();
    let mut polls = Vec::new();
    while logins.iter().filter(|login| login.is_finished()).count() < 3 {
        let started = Instant::now();
        let response = serve.send(&poll).await;
        assert_eq!(response.status, 200);
        polls.push((started.elapsed(), Instant::now()));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut answered = Vec::new();
    for login in logins {
        if login.is_finished() {
            let (status, at) = login.await.unwrap();
            assert_eq!(status, 401);
            answered.push(at);
        } else {
            login.abort();
        }
    }
    answered.sort();
    let between: Vec<usize> = answered[..3]
        .windows(2)
        .map(|pair| {
            polls
                .iter()
                .filter(|(_, at)| (pair[0]..pair[1]).contains(at))
                .count()
        })
        .collect();
    let mut took: Vec<_> = polls.iter().map(|(took, _)| *took).collect();
    took.sort();
    println!(
        "polls between the answers to three of eight wrong logins: {between:?}; median {:?}, worst {:?}",
        took[took.len() / 2],
        took[took.len() - 1]
    );
    assert!(
        between.iter().all(|&count| count >= 2),
        "a poll waited for a hash, or the hashes ran together: {between:?} polls between answers"
    );
}

#[tokio::test]
async fn fusenet_auth_set_password_against_a_running_server_changes_the_login_and_ends_sessions() {
    let mut serve = Serve::start("set-password", with_password("")).await;
    let old_session = serve
        .send(&login(&serve, PASSWORD))
        .await
        .session_cookie()
        .unwrap();
    assert_eq!(
        serve.send(&Req::get("/").cookie(&old_session)).await.status,
        200
    );

    let output = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("a brand new password\n"),
        &serve.scratch.root,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("the running server reloaded"), "{stderr}");

    assert_eq!(
        serve.send(&login(&serve, PASSWORD)).await.status,
        401,
        "the old password is gone"
    );
    let new = serve.send(&login(&serve, "a brand new password")).await;
    assert!(is_redirect_to(&new, "/"), "{}", new.status);
    assert!(
        is_redirect_to(
            &serve.send(&Req::get("/").cookie(&old_session)).await,
            "/login"
        ),
        "a password change ends every session"
    );
    assert_eq!(
        serve
            .send(&Req::get("/").cookie(&new.session_cookie().unwrap()))
            .await
            .status,
        200
    );
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn fusenet_auth_reaches_a_server_started_with_listen_when_the_file_names_another_address() {
    // The file says port 9, where nothing listens; the server was started with --listen.
    let mut serve = Serve::start(
        "auth-listen-flag",
        Opts {
            config: Some("[web]\nlisten = \"127.0.0.1:9\"\n".to_owned()),
            password: Some(PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let old_session = serve
        .send(&login(&serve, PASSWORD))
        .await
        .session_cookie()
        .unwrap();

    let output = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("a password for the running one\n"),
        &serve.scratch.root,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("the running server reloaded"),
        "it found the server where it listens, not where the file says: {stderr}"
    );
    assert_eq!(serve.send(&login(&serve, PASSWORD)).await.status, 401);
    assert!(is_redirect_to(
        &serve
            .send(&login(&serve, "a password for the running one"))
            .await,
        "/"
    ));
    assert!(
        is_redirect_to(
            &serve.send(&Req::get("/").cookie(&old_session)).await,
            "/login"
        ),
        "and the sessions ended"
    );

    let old_key = serve.key("api_key");
    let rotated = fusenet(
        &[
            "auth",
            "rotate-key",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        None,
        &serve.scratch.root,
    );
    let stderr = String::from_utf8_lossy(&rotated.stderr);
    assert!(rotated.status.success(), "{stderr}");
    assert!(stderr.contains("the running server reloaded"), "{stderr}");
    let refused = serve
        .send(&sab(&serve, &format!("mode=queue&apikey={old_key}")))
        .await;
    assert_eq!(refused.status, 403, "the old key stopped working at once");

    // A server that stopped leaves its address behind, and the command does not mistake it for
    // one that runs.
    assert!(serve.stop().await.success());
    let after = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("a password for nobody\n"),
        &serve.scratch.root,
    );
    let stderr = String::from_utf8_lossy(&after.stderr);
    assert!(after.status.success(), "{stderr}");
    assert!(!stderr.contains("the running server reloaded"), "{stderr}");
}

#[tokio::test]
async fn a_stream_let_in_by_its_address_ends_once_the_address_lets_nobody_in() {
    let serve = Serve::start(
        "events-bypass-off",
        with_password("auth = \"local_bypass\"\n"),
    )
    .await;
    let mut stream =
        support::sse::Sse::open(&serve, &Req::get("/native/v1/events").host("localhost")).await;
    assert_eq!(stream.status, 200, "let in by its address");
    assert!(stream.event(PATIENCE).await.is_some());

    let text = std::fs::read_to_string(&serve.config).unwrap();
    std::fs::write(
        &serve.config,
        text.replace("auth = \"local_bypass\"", "auth = \"required\""),
    )
    .unwrap();
    assert_eq!(serve.reload().await.status, 200);
    assert_eq!(
        serve.send(&Req::get("/").host("localhost")).await.status,
        303,
        "a new request from the address is sent to the login"
    );
    assert!(
        stream.ends_within(PATIENCE).await,
        "the open stream ends too"
    );
}

#[tokio::test]
async fn a_stream_let_in_by_a_proxys_header_ends_once_that_proxy_is_trusted_no_more() {
    let serve = Serve::start(
        "events-proxy-off",
        with_password(
            "auth = \"external\"\nauth_header = \"Remote-User\"\ntrusted_proxies = [\"127.0.0.5\"]\n",
        ),
    )
    .await;
    let named = Req::get("/native/v1/events")
        .host("localhost")
        .header("Remote-User", "alice");
    let mut stream =
        support::sse::Sse::open_from(&serve, Some("127.0.0.5".parse().unwrap()), &named).await;
    assert_eq!(stream.status, 200, "let in by the proxy's header");
    assert!(stream.event(PATIENCE).await.is_some());

    let text = std::fs::read_to_string(&serve.config).unwrap();
    std::fs::write(
        &serve.config,
        text.replace(
            "trusted_proxies = [\"127.0.0.5\"]",
            "trusted_proxies = [\"127.0.0.6\"]",
        ),
    )
    .unwrap();
    assert_eq!(serve.reload().await.status, 200);
    assert!(
        is_redirect_to(
            &serve
                .send_from(
                    "127.0.0.5",
                    &Req::get("/")
                        .host("localhost")
                        .header("Remote-User", "alice")
                )
                .await,
            "/login"
        ),
        "a new request from the old proxy is sent to the login"
    );
    assert!(
        stream.ends_within(PATIENCE).await,
        "the open stream ends too"
    );
}

#[tokio::test]
async fn a_login_checked_against_the_old_password_gets_no_session_once_the_password_changed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let serve = Serve::start("login-across-a-change", with_password("")).await;
    let body = "password=a+good+password+42";
    let mut stream = tokio::net::TcpStream::connect(serve.addr).await.unwrap();
    let head = format!(
        "POST /login HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\
         Expect: 100-continue\r\n\r\n",
        body.len(),
        addr = serve.addr
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&answer).contains("100 Continue\r\n\r\n") {
        let n = tokio::time::timeout(PATIENCE, stream.read(&mut buf))
            .await
            .expect("the server asks for the body")
            .unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&answer));
        answer.extend_from_slice(&buf[..n]);
    }

    let changed = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("a password made while one logged in\n"),
        &serve.scratch.root,
    );
    let stderr = String::from_utf8_lossy(&changed.stderr);
    assert!(stderr.contains("the running server reloaded"), "{stderr}");

    stream.write_all(body.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    loop {
        let n = tokio::time::timeout(PATIENCE, stream.read(&mut buf))
            .await
            .expect("the server answers the login")
            .unwrap();
        if n == 0 {
            break;
        }
        answer.extend_from_slice(&buf[..n]);
        if String::from_utf8_lossy(&answer).contains("\r\n\r\n") {
            break;
        }
    }
    let answer = String::from_utf8_lossy(&answer).into_owned();
    assert!(
        answer.starts_with("HTTP/1.1 303"),
        "the login was checked against the password it was sent under: {answer}"
    );
    let token = answer
        .lines()
        .find_map(|line| {
            let value = line
                .to_ascii_lowercase()
                .strip_prefix("set-cookie: fusenet_session=")
                .map(|_| line["set-cookie: fusenet_session=".len()..].to_owned())?;
            value.split(';').next().map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("the login set a session cookie: {answer}"));
    assert!(
        is_redirect_to(&serve.send(&Req::get("/").cookie(&token)).await, "/login"),
        "the old password's session opens nothing: {answer}"
    );
}

#[tokio::test]
async fn fusenet_auth_sends_no_key_to_a_program_on_the_port_of_a_server_that_is_not_running() {
    let mut serve = Serve::start("auth-squatter", with_password("")).await;
    let key = serve.key("api_key");
    assert!(serve.stop().await.success());

    let squatter = std::net::TcpListener::bind(serve.addr).unwrap();
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let ear = std::sync::Arc::clone(&heard);
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        while let Ok((mut stream, _)) = squatter.accept() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            ear.lock().unwrap().extend_from_slice(&buf[..n]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        }
    });

    for args in [
        vec!["auth", "set-password"],
        vec!["auth", "rotate-key", "nzb"],
    ] {
        let mut args = args;
        args.extend(["--config", serve.config.to_str().unwrap()]);
        let output = fusenet(&args, Some("a password for nobody\n"), &serve.scratch.root);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        assert!(
            !String::from_utf8_lossy(&heard.lock().unwrap()).contains(&key),
            "{args:?}: the key reached the program on the port"
        );
        assert!(
            stderr.contains("no server is running"),
            "{args:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn fusenet_auth_set_password_refuses_a_short_password_and_with_no_server_says_so() {
    let serve = Serve::start("set-password-short", with_password("")).await;
    let short = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("short\n"),
        &serve.scratch.root,
    );
    assert_eq!(short.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&short.stderr).contains("at least 8 characters"));
    assert_eq!(
        serve.send(&login(&serve, PASSWORD)).await.status,
        303,
        "the password is unchanged"
    );
    let empty = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        None,
        &serve.scratch.root,
    );
    assert_eq!(empty.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&empty.stderr).contains("no password on standard input"));

    // With no server running, the file is changed and the command says the server will notice.
    let dir = support::Scratch::new("set-password-offline");
    let config = dir.root.join("config.toml");
    let output = fusenet(
        &["auth", "set-password", "--config", config.to_str().unwrap()],
        Some("an offline password\n"),
        &dir.root,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("made the config file"), "{stderr}");
    assert!(stderr.contains("no server is running"), "{stderr}");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(
        text.contains("password_hash = \"pbkdf2-sha256$600000$"),
        "{text}"
    );
    assert!(
        text.contains("api_key = "),
        "the keys are made with the file"
    );
    assert!(!text.contains("an offline password"));
}

#[tokio::test]
async fn fusenet_auth_rotate_key_changes_a_running_servers_key_at_once_and_prints_the_new_one() {
    let serve = Serve::start("rotate", with_password("")).await;
    let (old_full, old_nzb) = (serve.key("api_key"), serve.key("nzb_key"));
    let session = serve
        .send(&login(&serve, PASSWORD))
        .await
        .session_cookie()
        .unwrap();
    let before = serve
        .send(&sab(&serve, &format!("mode=queue&apikey={old_full}")))
        .await;
    assert_eq!(before.status, 200);

    let output = fusenet(
        &[
            "auth",
            "rotate-key",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        None,
        &serve.scratch.root,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert_eq!(printed.len(), 32);
    assert_ne!(printed, old_full);
    assert_eq!(serve.key("api_key"), old_full, "the cache is the old one");
    serve.forget_keys();
    assert_eq!(
        serve.key("api_key"),
        printed,
        "the file has the printed key"
    );

    let old = serve
        .send(&sab(&serve, &format!("mode=queue&apikey={old_full}")))
        .await;
    assert_eq!(
        (old.status, old.text().as_str()),
        (403, "API Key Incorrect")
    );
    let new = serve
        .send(&sab(&serve, &format!("mode=queue&apikey={printed}")))
        .await;
    assert_eq!(new.status, 200);
    assert!(
        is_redirect_to(&serve.send(&Req::get("/").cookie(&session)).await, "/login"),
        "sessions ended"
    );
    assert_eq!(serve.key("nzb_key"), old_nzb, "only the one key changed");

    // The NZB key rotates by name, and the old full key is not needed to ask for the reload.
    let output = fusenet(
        &[
            "auth",
            "rotate-key",
            "nzb",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        None,
        &serve.scratch.root,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let nzb = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let addurl = |key: &str| sab(&serve, &format!("mode=addurl&apikey={key}"));
    assert_eq!(serve.send(&addurl(&old_nzb)).await.status, 403);
    assert_eq!(serve.send(&addurl(&nzb)).await.status, 200);
}

#[tokio::test]
async fn a_key_or_password_changed_while_the_server_is_stopped_ends_the_sessions_at_the_next_start()
{
    let mut serve = Serve::start("offline-change", with_password("")).await;
    let session = serve
        .send(&login(&serve, PASSWORD))
        .await
        .session_cookie()
        .unwrap();
    assert_eq!(
        serve.send(&Req::get("/").cookie(&session)).await.status,
        200
    );
    assert!(serve.stop().await.success());
    let output = fusenet(
        &[
            "auth",
            "rotate-key",
            "feed",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        None,
        &serve.scratch.root,
    );
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no server is running"));
    serve.restart().await;
    assert!(is_redirect_to(
        &serve.send(&Req::get("/").cookie(&session)).await,
        "/login"
    ));
    assert_eq!(
        serve.send(&login(&serve, PASSWORD)).await.status,
        303,
        "the password still works"
    );
}

#[tokio::test]
async fn a_config_in_a_directory_that_cannot_be_written_takes_the_password_in_secrets_toml() {
    if std::env::var("USER").as_deref() == Ok("root") || support::serve::is_root() {
        eprintln!("skipped: root can write a read-only directory");
        return;
    }
    let scratch = support::Scratch::new("read-only-config");
    let conf = scratch.root.join("conf");
    let data = scratch.root.join("data");
    std::fs::create_dir_all(&conf).unwrap();
    let port = support::serve::reserve();
    let addr = port.addr;
    let config = conf.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[web]\nlisten = \"{addr}\"\ndata_dir = \"{}\"\n",
            data.display()
        ),
    )
    .unwrap();
    support::serve::set_mode(&config, 0o400);
    support::serve::set_mode(&conf, 0o500);
    let mut serve = Serve::spawn(scratch, addr, config.clone(), Opts::default());
    serve.wait_ready().await;
    let secrets = data.join("secrets.toml");
    assert!(secrets.is_file(), "the keys went to secrets.toml");
    assert_eq!(support::serve::mode_of(&secrets), 0o600);
    let before = std::fs::read_to_string(&config).unwrap();

    let token = serve.token().await;
    let form = Req::post("/setup").form(&[
        ("setup_token", token.as_str()),
        ("password", PASSWORD),
        ("confirm", PASSWORD),
        ("work_dir", data.join("w").to_str().unwrap()),
        ("complete_dir", data.join("c").to_str().unwrap()),
        ("action", "save"),
    ]);
    let saved = serve.send(&form).await;
    assert!(is_redirect_to(&saved, "/"), "{}", saved.text());
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        before,
        "config.toml was not touched"
    );
    let hash = std::fs::read_to_string(&secrets).unwrap();
    assert!(hash.contains("password_hash = \"pbkdf2-sha256$"), "{hash}");
    let log = std::fs::read_to_string(data.join("logs/fusenet.log")).unwrap();
    assert!(
        log.contains("setup saved the password only"),
        "the user is told what was not saved: {log}"
    );
    let attempt = Req::post("/login")
        .header("Origin", &format!("http://{addr}"))
        .form(&[("password", PASSWORD)]);
    assert_eq!(serve.send(&attempt).await.status, 303, "the login works");
    support::serve::set_mode(&conf, 0o700);
    serve.stop().await;
}

/// The `value` of the input named `name` on a page.
fn value_of(page: &str, name: &str) -> String {
    let input = page
        .split(&format!("name=\"{name}\""))
        .nth(1)
        .unwrap_or_else(|| panic!("no input {name}: {page}"));
    let tag = input.split('>').next().unwrap();
    tag.split("value=\"")
        .nth(1)
        .unwrap_or_else(|| panic!("{name} has no value: {tag}"))
        .split('"')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn the_first_run_page_on_a_config_that_names_its_folders_shows_them_and_leaves_the_file_alone()
 {
    let scratch = support::Scratch::new("setup-keeps-folders");
    let conf = scratch.root.join("conf");
    let work = scratch.root.join("my-work");
    let complete = scratch.root.join("my-complete");
    std::fs::create_dir_all(&conf).unwrap();
    let port = support::serve::reserve();
    let addr = port.addr;
    let config = conf.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "# Written by hand before the first visit.\nwork_dir = \"{}\"\n\n\
             [web]\nlisten = \"{addr}\"\n\n\
             [downloads]\ncomplete_dir = \"{}\"\n\n\
             [[server]]\nname = \"Main provider\"\nhost = \"127.0.0.1\"\nport = 1\ntls = false\nconnections = 2\n",
            work.display(),
            complete.display()
        ),
    )
    .unwrap();
    let mut serve = Serve::spawn(scratch, addr, config.clone(), Opts::default());
    serve.wait_ready().await;
    let before = std::fs::read_to_string(&config).unwrap();

    let page = serve.send(&Req::get("/setup")).await.text();
    let shown_work = value_of(&page, "work_dir");
    let shown_complete = value_of(&page, "complete_dir");
    assert_eq!(shown_work, work.display().to_string(), "the file's folder");
    assert_eq!(shown_complete, complete.display().to_string());

    let token = serve.token().await;
    let form = Req::post("/setup").form(&[
        ("setup_token", token.as_str()),
        ("password", PASSWORD),
        ("confirm", PASSWORD),
        ("server_host", ""),
        ("server_port", ""),
        ("server_tls", "on"),
        ("server_connections", "10"),
        ("work_dir", shown_work.as_str()),
        ("complete_dir", shown_complete.as_str()),
        ("action", "save"),
    ]);
    let saved = serve.send(&form).await;
    assert!(is_redirect_to(&saved, "/"), "{}", saved.text());
    let after: String = std::fs::read_to_string(&config)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("password_hash = "))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(
        after, before,
        "setup changed no folder, so config.toml gained the password's hash and nothing else"
    );
    assert!(
        !serve
            .status()
            .await
            .get("engine")
            .get("restart_pending")
            .bool(),
        "nothing waits for a restart"
    );
    drop(port);
    serve.stop().await;
}

#[tokio::test]
async fn a_url_base_nests_every_page_and_cookie_and_a_proxy_that_strips_it_works_too() {
    let serve = Serve::start(
        "url-base",
        Opts {
            config: Some(config_text("url_base = \"/fusenet\"\n")),
            ..Opts::default()
        },
    )
    .await;
    // First run: the printed URL, the redirects and the form all carry the base.
    let printed = serve
        .stdout_line("the first-run line", |line| {
            line.starts_with("fusenet: first run.")
                .then(|| line.to_owned())
        })
        .await;
    assert!(
        printed.contains(&format!("{}/fusenet/setup", serve.addr)),
        "{printed}"
    );
    assert!(is_redirect_to(
        &serve.get("/fusenet/").await,
        "/fusenet/setup"
    ));
    assert!(is_redirect_to(
        &serve.get("/fusenet/queue").await,
        "/fusenet/setup"
    ));
    let stripped = serve.get("/").await;
    assert!(
        is_redirect_to(&stripped, "/setup"),
        "a proxy that strips the base keeps its own addressing"
    );
    let page = serve.get("/fusenet/setup").await;
    assert!(
        page.text().contains("action=\"/fusenet/setup\""),
        "{}",
        page.text()
    );
    assert_eq!(serve.get("/fusenet/ping").await.status, 200);
    let version = serve.get("/fusenet/api?mode=version").await;
    assert_eq!(version.json().get("version").str(), "4.5.0");

    // Set a password the way a user would from the shell, then log in under the base.
    let output = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("a good password 42\n"),
        &serve.scratch.root,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("the running server reloaded"));
    assert!(is_redirect_to(
        &serve.get("/fusenet/").await,
        "/fusenet/login"
    ));
    let attempt = Req::post("/fusenet/login").form(&[("password", "a good password 42")]);
    let response = serve.send(&attempt).await;
    assert!(
        is_redirect_to(&response, "/fusenet/"),
        "{}",
        response.text()
    );
    let cookie = response.headers_named("set-cookie")[0].to_owned();
    assert!(cookie.contains("Path=/fusenet;"), "{cookie}");
    let session = response.session_cookie().unwrap();
    assert_eq!(
        serve
            .send(&Req::get("/fusenet/").cookie(&session))
            .await
            .status,
        200
    );
    let native = serve
        .send(&Req::get("/fusenet/native/v1/status").header("X-Api-Key", &serve.key("api_key")))
        .await;
    assert_eq!(native.status, 200);

    // Without the base, as a proxy that strips it sends the request.
    let attempt = Req::post("/login").form(&[("password", "a good password 42")]);
    let response = serve.send(&attempt).await;
    assert!(is_redirect_to(&response, "/"), "{}", response.text());
    assert_eq!(
        serve.send(&Req::get("/").cookie(&session)).await.status,
        200
    );
}
