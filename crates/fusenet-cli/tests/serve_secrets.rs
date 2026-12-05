//! The value-level secret test of HP21: every secret is set to a value the test knows, every
//! endpoint that exists is called with every credential, and the responses, the logs, the output
//! of the process and the database are searched for each value.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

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

/// Every request the test makes, with a name for the failure message.
fn requests(session: &str) -> Vec<(String, Req)> {
    let mut all: Vec<(String, Req)> = Vec::new();
    let paths = [
        "/ping",
        "/",
        "/login",
        "/setup",
        "/queue",
        "/history",
        "/search",
        "/indexers",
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
    let credentials: Vec<(&str, Apply)> = vec![
        ("none", Box::new(|r| r)),
        ("full as header", Box::new(|r| r.header("X-Api-Key", FULL))),
        (
            "full as bearer",
            Box::new(|r| r.header("Authorization", &format!("Bearer {FULL}"))),
        ),
        ("nzb as header", Box::new(|r| r.header("X-Api-Key", NZB))),
        ("feed as header", Box::new(|r| r.header("X-Api-Key", FEED))),
        (
            "prowlarr as header",
            Box::new(|r| r.header("X-Api-Key", PROWLARR)),
        ),
        (
            "session",
            Box::new({
                let session = session.to_owned();
                move |r| r.cookie(&session)
            }),
        ),
    ];
    for path in paths {
        for (name, apply) in &credentials {
            all.push((format!("GET {path} with {name}"), apply(Req::get(path))));
        }
        // The keys in the query, where a request log shows them: by `apikey=`, and by a name
        // no rule knows, and percent-encoded.
        let joiner = if path.contains('?') { '&' } else { '?' };
        for key in [FULL, NZB, FEED, PROWLARR, INDEXER_KEY, APP_KEY] {
            all.push((
                format!("GET {path} apikey={key}"),
                Req::get(&format!("{path}{joiner}apikey={key}")),
            ));
            all.push((
                format!("GET {path} x={key}"),
                Req::get(&format!("{path}{joiner}x={key}")),
            ));
        }
        all.push((
            format!("GET {path} with the password in the query"),
            Req::get(&format!("{path}{joiner}note=ui%20passphrase%20with%20spaces%2077&p=ui+passphrase+with+spaces+77")),
        ));
    }
    for key in [INDEXER_KEY, APP_KEY, FULL] {
        all.push((
            format!("GET /fetch/{key}/x"),
            Req::get(&format!("/fetch/{key}/x")),
        ));
        all.push((
            format!("GET /api?t=get&r={key}"),
            Req::get(&format!("/api?t=get&r={key}")),
        ));
    }
    for (name, apply) in &credentials {
        all.push((
            format!("POST /native/v1/reload with {name}"),
            apply(Req::post("/native/v1/reload")),
        ));
        all.push((
            format!("POST /logout with {name}"),
            apply(Req::post("/logout")),
        ));
        let form = Req::post("/login").form(&[("password", "wrong password")]);
        all.push((format!("POST /login wrong with {name}"), apply(form)));
        let form = Req::post("/setup").form(&[("setup_token", FULL), ("password", UI_PASSWORD)]);
        all.push((format!("POST /setup with {name}"), apply(form)));
        let api =
            Req::post("/api").form(&[("mode", "queue"), ("apikey", FULL), ("note", UI_PASSWORD)]);
        all.push((format!("POST /api form with {name}"), apply(api)));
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
    for (name, request) in &all {
        let response = serve.send(request).await;
        assert_none_in(
            &format!("the response to {name}"),
            &response.everything(),
            &secrets,
        );
        assert!(
            !response.everything().contains(&session) || name.contains("session"),
            "the session token is in the response to {name}"
        );
        checked += 1;
    }
    assert!(checked > 400, "{checked} requests");
    // The ones that opened something did open it, so the test is not all refusals.
    let ok = serve
        .send(&Req::get("/native/v1/status").header("X-Api-Key", FULL))
        .await;
    assert_eq!(ok.status, 200);
    assert_none_in("the status", &ok.everything(), &secrets);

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
    assert!(!refused.text().contains(UI_PASSWORD) && !refused.text().contains(NEWS_PASSWORD));
}
