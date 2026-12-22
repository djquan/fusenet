//! The value-level secret test of HP21: every secret is set to a value the test knows, every
//! endpoint that exists is called with every credential, and the responses, the logs, the output
//! of the process and the database are searched for each value.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::serve::{Opts, Req, Resp, Serve, config_text};
use support::{PASSWORD as NEWS_PASSWORD, USER};

const FULL: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const NZB: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
const FEED: &str = "11223344556677889900aabbccddeeff";
const PROWLARR: &str = "ffeeddccbbaa00998877665544332211";
const UI_PASSWORD: &str = "ui passphrase with spaces 77";
const INDEXER_KEY: &str = "indexer-key-aaaa1111bbbb2222";
const APP_KEY: &str = "app-key-cccc3333dddd4444";

fn config() -> String {
    config_text(&format!(
        "api_key = \"{FULL}\"\nnzb_key = \"{NZB}\"\nfeed_key = \"{FEED}\"\nprowlarr_api_key = \"{PROWLARR}\"\n\n\
         [[server]]\nhost = \"127.0.0.1\"\nport = 9\ntls = false\nusername = \"{USER}\"\npassword = \"{NEWS_PASSWORD}\"\n\n\
         [[indexer]]\nid = 3\nname = \"Test indexer\"\nurl = \"https://indexer.example\"\napi_key = \"{INDEXER_KEY}\"\n\n\
         [[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
    ))
}

/// A way of showing a credential: it changes a request to carry it.
type Apply = Box<dyn Fn(Req) -> Req>;

/// One request of the test, with a name for the failure message.
struct Case {
    name: String,
    request: Req,
    /// Whether the plan's "Secret fields" lets this one read the three keys: the full key (or
    /// the imported Prowlarr key, which is one) shown to `get_config` or `fullstatus`. Nothing
    /// else may see a key's value, and no request may see any other secret.
    keys_allowed: bool,
}

/// The SABnzbd modes that print the keys, on the two paths that reach them.
fn prints_keys(path: &str) -> bool {
    let sabnzbd = path.starts_with("/api?") || path.starts_with("/sabnzbd/api?");
    sabnzbd
        && ["mode=get_config", "mode=fullstatus"]
            .iter()
            .any(|mode| path.contains(mode))
}

/// Every request the test makes.
fn requests(session: &str) -> Vec<Case> {
    let mut all: Vec<Case> = Vec::new();
    let mut push = |name: String, request: Req, keys_allowed: bool| {
        all.push(Case {
            name,
            request,
            keys_allowed,
        });
    };
    let paths = [
        "/ping",
        "/",
        "/login",
        "/setup",
        "/queue",
        "/history",
        "/search",
        "/settings/indexers",
        "/settings/general",
        "/system/status",
        "/static/app.js",
        "/api?mode=version",
        "/api?mode=auth",
        "/api?mode=queue",
        "/api?mode=get_config",
        "/api?mode=fullstatus",
        "/api?mode=addurl&name=http://x.example/a.nzb",
        "/sabnzbd/api?mode=queue&output=json",
        "/api",
        "/api?t=caps",
        "/api?t=search&q=x",
        "/newznab/api?t=caps",
        "/3/api?t=caps",
        "/3/download?file=x",
        "/api/v1/system/status",
        "/api/v1/",
        "/api/v1/indexer/3/download",
        "/metrics",
        "/native/v1/status",
        "/native/v1/nothing",
        "/nothing/here",
    ];
    let credentials: Vec<(&str, bool, Apply)> = vec![
        ("none", false, Box::new(|r| r)),
        (
            "full as header",
            true,
            Box::new(|r| r.header("X-Api-Key", FULL)),
        ),
        (
            "full as bearer",
            true,
            Box::new(|r| r.header("Authorization", &format!("Bearer {FULL}"))),
        ),
        (
            "nzb as header",
            false,
            Box::new(|r| r.header("X-Api-Key", NZB)),
        ),
        (
            "feed as header",
            false,
            Box::new(|r| r.header("X-Api-Key", FEED)),
        ),
        (
            "prowlarr as header",
            true,
            Box::new(|r| r.header("X-Api-Key", PROWLARR)),
        ),
        (
            "session",
            false,
            Box::new({
                let session = session.to_owned();
                move |r| r.cookie(&session)
            }),
        ),
    ];
    for path in paths {
        for (name, full, apply) in &credentials {
            push(
                format!("GET {path} with {name}"),
                apply(Req::get(path)),
                *full && prints_keys(path),
            );
        }
        // The keys in the query, where a request log shows them: by `apikey=`, and by a name
        // no rule knows, and percent-encoded.
        let joiner = if path.contains('?') { '&' } else { '?' };
        for key in [FULL, NZB, FEED, PROWLARR, INDEXER_KEY, APP_KEY] {
            push(
                format!("GET {path} apikey={key}"),
                Req::get(&format!("{path}{joiner}apikey={key}")),
                [FULL, PROWLARR].contains(&key) && prints_keys(path),
            );
            push(
                format!("GET {path} x={key}"),
                Req::get(&format!("{path}{joiner}x={key}")),
                false,
            );
        }
        push(
            format!("GET {path} with the password in the query"),
            Req::get(&format!(
                "{path}{joiner}note=ui%20passphrase%20with%20spaces%2077&p=ui+passphrase+with+spaces+77"
            )),
            false,
        );
    }
    for key in [INDEXER_KEY, APP_KEY, FULL] {
        push(
            format!("GET /fetch/{key}/x"),
            Req::get(&format!("/fetch/{key}/x")),
            false,
        );
        push(
            format!("GET /api?t=get&r={key}"),
            Req::get(&format!("/api?t=get&r={key}")),
            false,
        );
    }
    for (name, _, apply) in &credentials {
        push(
            format!("POST /native/v1/reload with {name}"),
            apply(Req::post("/native/v1/reload")),
            false,
        );
        push(
            format!("POST /logout with {name}"),
            apply(Req::post("/logout")),
            false,
        );
        let form = Req::post("/login").form(&[("password", "wrong password")]);
        push(format!("POST /login wrong with {name}"), apply(form), false);
        let form = Req::post("/setup").form(&[("setup_token", FULL), ("password", UI_PASSWORD)]);
        push(format!("POST /setup with {name}"), apply(form), false);
        let api =
            Req::post("/api").form(&[("mode", "queue"), ("apikey", FULL), ("note", UI_PASSWORD)]);
        push(format!("POST /api form with {name}"), apply(api), false);
    }
    all
}

fn secrets(hash: &str) -> Vec<(&'static str, String)> {
    vec![
        ("the full key", FULL.to_owned()),
        ("the NZB key", NZB.to_owned()),
        ("the feed key", FEED.to_owned()),
        ("the Prowlarr key", PROWLARR.to_owned()),
        ("the UI password", UI_PASSWORD.to_owned()),
        ("the password hash", hash.to_owned()),
        ("the news server's password", NEWS_PASSWORD.to_owned()),
        ("the indexer's key", INDEXER_KEY.to_owned()),
        ("the app's key", APP_KEY.to_owned()),
    ]
}

fn assert_none_in(place: &str, text: &str, secrets: &[(&'static str, String)]) {
    for (name, value) in secrets {
        assert!(!text.contains(value.as_str()), "{name} is in {place}");
    }
}

/// The secrets a response may hold: all but the three keys, unless the request is one that may
/// read them.
fn assert_response_holds_only(case: &Case, text: &str, secrets: &[(&'static str, String)]) {
    let allowed = [FULL, NZB, FEED];
    let rest: Vec<(&'static str, String)> = secrets
        .iter()
        .filter(|(_, value)| !(case.keys_allowed && allowed.contains(&value.as_str())))
        .cloned()
        .collect();
    assert_none_in(&format!("the response to {}", case.name), text, &rest);
}

#[tokio::test]
async fn no_secret_value_reaches_a_response_a_log_the_process_output_or_the_database() {
    let mut serve = Serve::start(
        "secrets",
        Opts {
            config: Some(config()),
            password: Some(UI_PASSWORD),
            verbose: 2,
            ..Opts::default()
        },
    )
    .await;
    let file = std::fs::read_to_string(&serve.config).unwrap();
    let hash = file
        .lines()
        .find_map(|line| line.strip_prefix("password_hash = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap()
        .to_owned();
    assert!(hash.starts_with("pbkdf2-sha256$"));
    assert!(
        !file.contains(UI_PASSWORD),
        "the file keeps a hash, not the password"
    );
    let secrets = secrets(&hash);

    // A session, whose token is a secret of its own.
    let login = Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", UI_PASSWORD)]);
    let logged_in = serve.send(&login).await;
    assert_eq!(logged_in.status, 303);
    let session = logged_in.session_cookie().unwrap();
    // Only the one header that gives the cookie to the client who logged in may hold it.
    let mut kept = Resp {
        headers: logged_in
            .headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("set-cookie"))
            .cloned()
            .collect(),
        ..logged_in
    };
    kept.body.clear();
    assert_none_in("the login's response", &kept.everything(), &secrets);

    let all = requests(&session);
    let mut checked = 0;
    let mut shown = 0;
    for case in &all {
        let response = serve.send(&case.request).await;
        assert_response_holds_only(case, &response.everything(), &secrets);
        assert!(
            !response.everything().contains(&session) || case.name.contains("session"),
            "the session token is in the response to {}",
            case.name
        );
        shown += usize::from(response.text().contains(FULL));
        checked += 1;
    }
    assert!(checked > 400, "{checked} requests");
    assert!(
        shown > 0,
        "the test never saw the full key read the keys it may read"
    );
    // The ones that opened something did open it, so the test is not all refusals.
    let ok = serve
        .send(&Req::get("/native/v1/status").header("X-Api-Key", FULL))
        .await;
    assert_eq!(ok.status, 200);
    assert_none_in("the status", &ok.everything(), &secrets);
    // The full key reads the keys through the SABnzbd API (Mylar reads api_key), and nothing
    // else of the secrets, not a server's password.
    let config = serve
        .send(&Req::get("/api?mode=get_config").header("X-Api-Key", FULL))
        .await;
    assert_eq!(config.status, 200);
    let config = config.json();
    let misc = config.get("config").get("misc");
    assert_eq!(misc.get("api_key").str(), FULL);
    assert_eq!(misc.get("nzb_key").str(), NZB);
    let fullstatus = serve
        .send(&Req::get("/api?mode=fullstatus").header("X-Api-Key", FULL))
        .await;
    assert_eq!(fullstatus.json().get("status").get("apikey").str(), FULL);
    // Every other credential is refused, so it reads no key at all.
    for credential in [NZB, FEED, "wrong"] {
        for mode in ["get_config", "fullstatus"] {
            let response = serve
                .send(&Req::get(&format!("/api?mode={mode}")).header("X-Api-Key", credential))
                .await;
            assert_eq!(response.status, 403, "{mode} with {credential}");
        }
    }

    let status = serve.stop().await;
    assert!(status.success());

    // What the process said.
    let log = serve.log();
    assert!(
        log.matches("request").count() > 400,
        "the debug log has the requests: {} lines",
        log.lines().count()
    );
    assert!(
        log.contains("apikey=***"),
        "the requests are in the log, with their keys blanked"
    );
    assert!(
        log.contains("x=***"),
        "a key by value, in a parameter no rule names"
    );
    assert!(log.contains("/fetch/***/x"), "a key in a path");
    assert_none_in("the log file", &log, &secrets);
    assert!(!log.contains(&session), "the session token is in the log");
    assert_none_in("stderr", &serve.stderr_text(), &secrets);
    assert_none_in("stdout", &serve.stdout_text(), &secrets);

    // What is on disk besides the settings file.
    let data = serve.data_dir();
    for name in ["fusenet.db", "fusenet.db-wal", "fusenet.db-shm"] {
        let Ok(bytes) = std::fs::read(data.join(name)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        assert_none_in(name, &text, &secrets);
        assert!(!text.contains(&session), "the session token is in {name}");
    }
    assert!(
        !data.join("backups").exists()
            || std::fs::read_dir(data.join("backups")).unwrap().count() == 0
    );
}

#[tokio::test]
async fn the_setup_page_holds_no_secret_and_the_setup_form_is_not_logged() {
    let serve = Serve::start(
        "secrets-setup",
        Opts {
            config: Some(config()),
            verbose: 2,
            ..Opts::default()
        },
    )
    .await;
    let token = serve.token().await;
    let page = serve.get("/setup").await;
    assert_eq!(page.status, 200);
    let hash_like = "pbkdf2-sha256";
    for secret in [
        FULL,
        NZB,
        FEED,
        PROWLARR,
        NEWS_PASSWORD,
        INDEXER_KEY,
        APP_KEY,
        hash_like,
        token.as_str(),
    ] {
        assert!(
            !page.text().contains(secret),
            "the setup page shows {secret}"
        );
    }
    let form = Req::post("/setup").form(&[
        ("setup_token", "00000000000000000000000000000000"),
        ("password", UI_PASSWORD),
        ("confirm", UI_PASSWORD),
        ("server_password", NEWS_PASSWORD),
    ]);
    let refused = serve.send(&form).await;
    assert_eq!(refused.status, 403);
    let log = serve.log();
    assert!(
        !log.contains(UI_PASSWORD) && !log.contains(NEWS_PASSWORD),
        "{log}"
    );
    assert_eq!(refused.header("cache-control"), Some("no-store"));
    let after = serve.get("/setup").await.text();
    assert!(
        !after.contains(UI_PASSWORD) && !after.contains(NEWS_PASSWORD),
        "what one refused answer gives back to who typed it, no other page has"
    );
}

#[tokio::test]
async fn a_value_given_to_set_config_is_not_logged_refused_or_accepted() {
    const FRESH: &str = "fresh-passphrase-9137";
    let mut serve = Serve::start(
        "secrets-set-config",
        Opts {
            config: Some(config()),
            verbose: 2,
            ..Opts::default()
        },
    )
    .await;
    let refused = serve
        .send(
            &Req::get(&format!(
                "/api?mode=set_config&section=misc&keyword=password&value={FRESH}"
            ))
            .header("X-Api-Key", FULL),
        )
        .await;
    assert!(
        !refused.everything().contains(FRESH),
        "the refusal says what it was given"
    );
    let accepted = serve
        .send(
            &Req::get("/api?mode=set_config&section=misc&keyword=no_dupes&value=3&output=json")
                .header("X-Api-Key", FULL),
        )
        .await;
    assert_eq!(accepted.status, 200);
    assert_eq!(
        accepted
            .json()
            .get("config")
            .get("misc")
            .get("no_dupes")
            .uint(),
        3,
        "the change was made"
    );
    assert!(serve.stop().await.success());

    let log = serve.log();
    assert!(
        log.contains("keyword=password&value=***"),
        "the refused request is in the log, with its value blanked: {log}"
    );
    assert!(
        log.contains("keyword=no_dupes&value=***&output=json"),
        "the accepted request is in the log, with its value blanked: {log}"
    );
    assert!(!log.contains(FRESH), "a refused value is in the log");
    assert!(!log.contains("value=3"), "an accepted value is in the log");
}

#[tokio::test]
async fn a_reload_of_a_file_that_names_a_variable_that_is_not_set_keeps_the_key_and_the_login() {
    const UNSET: &str = "FUSENET_TEST_KEY_NEVER_SET";
    let said = format!(
        "Not reloaded: the environment variable {UNSET} is not set. Set it and restart fusenet, or put the value back in config.toml."
    );
    let serve = Serve::start(
        "secrets-reload-unset",
        Opts {
            config: Some(config()),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let origin = format!("http://{}", serve.addr);
    let login = Req::post("/login")
        .header("Origin", &origin)
        .form(&[("password", UI_PASSWORD)]);
    let session = serve.send(&login).await.session_cookie().unwrap();
    let html = serve
        .send(&Req::get("/settings/servers").cookie(&session))
        .await
        .text();
    let at = html.find("X-CSRF-Token&#34;:&#34;").unwrap() + "X-CSRF-Token&#34;:&#34;".len();
    let token = html[at..at + 64].to_owned();
    let app_asks = || {
        Req::get("/api?mode=queue&output=json")
            .header("X-Api-Key", FULL)
            .header("User-Agent", "Sonarr/4.0")
    };
    let still_running = || async {
        let queue = serve.send(&app_asks()).await;
        assert_eq!(queue.status, 200, "{}", queue.text());
        assert!(queue.text().contains("\"queue\""), "{}", queue.text());
        let page = serve.send(&Req::get("/queue").cookie(&session)).await;
        assert_eq!(page.status, 200, "the browser is still logged in");
    };

    let ended = |log: String| log.matches("every session ended").count();
    let ended_at_start = ended(serve.log());
    let text = std::fs::read_to_string(&serve.config).unwrap();
    let moved = text.replace(
        &format!("api_key = \"{FULL}\""),
        &format!("api_key_env = \"{UNSET}\""),
    );
    assert_ne!(moved, text);
    std::fs::write(&serve.config, &moved).unwrap();

    let reload = Req::post("/settings/reload/servers")
        .cookie(&session)
        .header("Origin", &origin)
        .header("X-CSRF-Token", &token)
        .header("HX-Request", "true");
    let refused = serve.send(&reload).await;
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert!(refused.text().contains(&said), "{}", refused.text());
    still_running().await;

    let refused = serve.reload().await;
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert_eq!(refused.json().get("error").str(), said);
    still_running().await;

    serve.signal("HUP");
    support::eventually("SIGHUP's refusal in the log", || {
        serve
            .log()
            .lines()
            .any(|line| line.contains("SIGHUP") && line.contains(&said))
    })
    .await;
    still_running().await;
    assert_eq!(
        ended(serve.log()),
        ended_at_start,
        "no reload ended the sessions: {}",
        serve.log()
    );
}
