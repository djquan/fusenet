//! `showlog` and `config&name=purge_log_files` against the running binary: the attachment on the
//! wire, the proof of HP21 (every secret set to a value the test knows, written into the log the
//! answer is made of, and searched for in the answer), the setup token that the log must show
//! and the answer must not, the end of a big log and never the whole, and the purge of a real
//! log directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::Path;

use support::serve::{Opts, Req, Resp, Serve, config_text};
use support::{PASSWORD as NEWS_PASSWORD, USER};

const FULL: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const NZB: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
const FEED: &str = "11223344556677889900aabbccddeeff";
const PROWLARR: &str = "ffeeddccbbaa00998877665544332211";
const UI_PASSWORD: &str = "ui passphrase with spaces 77";
const INDEXER_KEY: &str = "indexer-key-aaaa1111bbbb2222";
const APP_KEY: &str = "app-key-cccc3333dddd4444";
/// The name the process runs as, as `getpass` finds it.
const USER_NAME: &str = "fusenetuser9";

const DISPOSITION: &str = r#"attachment;filename="fusenet.log""#;
const TYPE: &str = "application/x-download;charset=utf-8";

fn config() -> String {
    let body = config_text(&format!(
        "api_key = \"{FULL}\"\nnzb_key = \"{NZB}\"\nfeed_key = \"{FEED}\"\nprowlarr_api_key = \"{PROWLARR}\"\n\n\
         [[server]]\nhost = \"127.0.0.1\"\nport = 9\ntls = false\nusername = \"{USER}\"\npassword = \"{NEWS_PASSWORD}\"\n\n\
         [[indexer]]\nid = 3\nname = \"Test indexer\"\nurl = \"https://indexer.example\"\napi_key = \"{INDEXER_KEY}\"\n\n\
         [[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
    ));
    format!("work_dir = \"~/{USER_NAME}/work\"\n\n{body}")
}

fn as_user() -> Vec<(String, String)> {
    vec![
        ("USER".to_owned(), USER_NAME.to_owned()),
        ("LOGNAME".to_owned(), USER_NAME.to_owned()),
    ]
}

async fn ask(serve: &Serve, query: &str) -> Resp {
    serve
        .send(&Req::get(&format!("/api?{query}")).header("X-Api-Key", &serve.key("api_key")))
        .await
}

fn append(path: &Path, text: &str) {
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn log_path(serve: &Serve) -> std::path::PathBuf {
    serve.data_dir().join("logs").join("fusenet.log")
}

fn percent_encoded(secret: &str) -> String {
    secret
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The ways a secret gets into a log that the log's own redaction did not see: written by an
/// older version, by hand, or by a tool. A secret the server holds is found wherever it is. One
/// it does not hold, the UI password, which it keeps only as a hash, is found only after a name.
fn lines_with(secret: &str, held: bool) -> String {
    let encoded = percent_encoded(secret);
    let mut lines = format!(
        "WARN seeded form password={encoded}&z=1\n\
         WARN seeded {{\"password\":\"{secret}\"}}\n\
         WARN seeded field password=\"{secret}\" end\n"
    );
    if held {
        lines.push_str(&format!(
            "WARN seeded bare {secret} end\n\
             WARN seeded GET /api?apikey={secret}&mode=queue\n\
             WARN seeded GET /fetch/{secret}/a.nzb\n\
             WARN seeded q={encoded}&z=1\n\
             WARN seeded field token={secret}\n"
        ));
    }
    lines.push_str(&format!(
        "WARN seeded in /home/{USER_NAME}/data and {USER_NAME}\n"
    ));
    lines
}

#[tokio::test]
async fn nothing_secret_is_in_the_answer_though_the_log_it_is_made_of_holds_every_secret() {
    let mut serve = Serve::start(
        "showlog-secrets",
        Opts {
            config: Some(config()),
            password: Some(UI_PASSWORD),
            env: as_user(),
            ..Opts::default()
        },
    )
    .await;
    let hash = serve.key("password_hash");
    assert!(hash.starts_with("pbkdf2-sha256$"), "{hash}");
    let secrets = [
        ("the full key", FULL.to_owned()),
        ("the NZB key", NZB.to_owned()),
        ("the feed key", FEED.to_owned()),
        ("the Prowlarr key", PROWLARR.to_owned()),
        ("the UI password", UI_PASSWORD.to_owned()),
        ("the password hash", hash),
        ("the news server's password", NEWS_PASSWORD.to_owned()),
        ("the indexer's key", INDEXER_KEY.to_owned()),
        ("the app's key", APP_KEY.to_owned()),
    ];

    assert!(serve.stop().await.success());
    for (name, secret) in &secrets {
        append(
            &log_path(&serve),
            &lines_with(secret, *name != "the UI password"),
        );
    }
    serve.restart().await;
    let seeded = serve.log();
    for (name, secret) in &secrets {
        assert!(
            seeded.contains(secret.as_str()),
            "the control failed: {name} is not in the log the answer is made of"
        );
    }

    let response = ask(&serve, "mode=showlog").await;
    assert_eq!(response.status, 200, "{}", response.text());
    let everything = response.everything();
    for (name, secret) in &secrets {
        assert!(
            !everything.contains(secret.as_str()),
            "{name} is in the answer:\n{everything}"
        );
        let encoded = percent_encoded(secret);
        assert!(
            !everything.contains(&encoded),
            "{name} is in the answer, percent-encoded:\n{everything}"
        );
    }
    let text = response.text();
    let settings = text.split_once("config.toml (usernames").unwrap().1;
    assert!(
        !settings.contains(&format!("username = \"{USER}\"")),
        "a server's user name is not shown:\n{settings}"
    );

    assert!(
        !text.contains(USER_NAME),
        "the name of the user the process runs as is in the answer:\n{text}"
    );
    assert!(
        text.contains("/home/<USERNAME>/data and <USERNAME>"),
        "{text}"
    );
    for shown in [
        "WARN seeded",
        "listening",
        "host = \"127.0.0.1\"",
        "[[indexer]]",
        "name = \"Test indexer\"",
        "url = \"https://indexer.example\"",
        "api_key = \"<REMOVED>\"",
        "password_hash = \"<REMOVED>\"",
    ] {
        assert!(text.contains(shown), "{shown} is not in\n{text}");
    }
    assert!(
        text.contains("work_dir = \"~/<USERNAME>"),
        "the user's name in the settings: {text}"
    );
    assert!(serve.stop().await.success());
}

/// An app that sends a link to `addurl` sends the link's own key with it, which may be a key of
/// an indexer the settings do not have, so only its name says that it is one.
#[tokio::test]
async fn the_key_in_a_link_given_to_addurl_is_not_in_the_debug_log() {
    const LINK_KEY: &str = "link-key-eeee5555ffff6666";
    let mut serve = Serve::start(
        "showlog-addurl",
        Opts {
            config: Some(config()),
            verbose: 1,
            ..Opts::default()
        },
    )
    .await;
    let link = percent_encoded(&format!(
        "http://127.0.0.1:9/api?t=get&id=1&apikey={LINK_KEY}"
    ));
    let added = ask(&serve, &format!("mode=addurl&name={link}")).await;
    assert!(added.text().contains("nzo_ids"), "{}", added.text());
    assert!(serve.stop().await.success());
    let log = serve.log();
    assert!(
        log.contains("mode=addurl&name=http%3A%2F%2F127.0.0.1%3A9%2Fapi"),
        "the control failed: the request is not in the log\n{log}"
    );
    assert!(!log.contains(LINK_KEY), "{log}");
}

#[tokio::test]
async fn the_setup_token_is_in_the_log_and_in_no_answer_and_an_earlier_runs_token_is_not_either() {
    let mut serve = Serve::start(
        "showlog-token",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let first = serve.token().await;
    assert!(serve.stop().await.success());
    serve.restart().await;
    let second = serve.token().await;
    assert_ne!(first, second);

    let log = serve.log();
    for token in [&first, &second] {
        assert!(
            log.contains(&format!("fusenet: setup token: {token}")),
            "the control failed: the log does not show {token}"
        );
    }
    for (query, header) in [
        ("mode=showlog", None),
        ("mode=showlog&output=xml", None),
        ("mode=showlog", Some("bytes=0-200")),
    ] {
        let mut request =
            Req::get(&format!("/api?{query}")).header("X-Api-Key", &serve.key("api_key"));
        if let Some(range) = header {
            request = request.header("Range", range);
        }
        let response = serve.send(&request).await;
        assert_eq!(response.status, 200, "{query}");
        let everything = response.everything();
        for token in [&first, &second] {
            assert!(
                !everything.contains(token.as_str()),
                "{query}: the token is in\n{everything}"
            );
        }
        assert!(
            !everything.contains("setup token:"),
            "{query}:\n{everything}"
        );
        assert!(
            everything.contains("fusenet: first run."),
            "the line before it stays"
        );
    }
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn the_answer_is_a_whole_download_for_the_full_key_in_every_output_and_a_range_is_not_honoured()
 {
    let mut serve = Serve::start(
        "showlog-wire",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let plain = ask(&serve, "mode=showlog").await;
    assert_eq!(plain.status, 200);
    assert_eq!(plain.header("content-type"), Some(TYPE));
    assert_eq!(plain.header("content-disposition"), Some(DISPOSITION));
    assert_eq!(plain.header("access-control-allow-origin"), Some("*"));
    assert_eq!(plain.header("x-frame-options"), Some("SameOrigin"));
    assert_eq!(plain.header("cache-control"), Some("no-store"));
    assert_eq!(
        plain.header("content-length"),
        Some(plain.body.len().to_string().as_str())
    );
    let text = plain.text();
    assert!(
        text.starts_with(
            "--------------------------------\n\nThe log includes a copy of your config.toml with\n"
        ),
        "{text}"
    );
    let log = text.find("starting").unwrap();
    let settings = text.find("config.toml (usernames").unwrap();
    assert!(log < settings, "the log comes before the settings file");
    assert!(text.contains("listen = "), "{text}");

    for query in ["mode=showlog&output=xml", "mode=showlog&output=json"] {
        let other = ask(&serve, query).await;
        assert_eq!(other.status, 200, "{query}");
        assert_eq!(other.header("content-type"), Some(TYPE), "{query}");
        assert_eq!(
            other.header("content-disposition"),
            Some(DISPOSITION),
            "{query}"
        );
        assert!(
            other
                .text()
                .starts_with("--------------------------------\n"),
            "{query}: not XML and not JSON, whatever was asked"
        );
        assert!(!other.text().contains("<result>"), "{query}");
    }

    let ranged = serve
        .send(
            &Req::get("/api?mode=showlog")
                .header("X-Api-Key", &serve.key("api_key"))
                .header("Range", "bytes=0-200"),
        )
        .await;
    assert_eq!(
        ranged.status, 200,
        "4.5.4 answers the whole file, as the recording shows"
    );
    assert!(ranged.body.len() > 201, "{}", ranged.body.len());

    let form = serve
        .send(&Req::post("/api").form(&[("mode", "showlog"), ("apikey", &serve.key("api_key"))]))
        .await;
    assert_eq!(form.status, 200);
    assert_eq!(form.header("content-disposition"), Some(DISPOSITION));
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn the_nzb_key_the_feed_key_a_wrong_key_and_none_are_given_no_log_and_purge_nothing() {
    let mut serve = Serve::start(
        "showlog-refused",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    append(
        &log_path(&serve),
        "WARN seeded line that a purge would take\n",
    );
    let nzb = serve.key("nzb_key");
    let feed = serve.key("feed_key");
    for query in ["mode=showlog", "mode=config&name=purge_log_files"] {
        for (what, key, text) in [
            ("no key", String::new(), "API Key Required"),
            ("a wrong key", "wrong".to_owned(), "API Key Incorrect"),
            ("the NZB key", nzb.clone(), "API Key Incorrect"),
            ("the feed key", feed.clone(), "API Key Incorrect"),
        ] {
            let response = serve.get(&format!("/api?{query}&apikey={key}")).await;
            assert_eq!(response.status, 403, "{query} with {what}");
            assert_eq!(response.text(), text, "{query} with {what}");
            assert!(response.header("content-disposition").is_none());
        }
    }
    assert!(
        serve
            .log()
            .contains("WARN seeded line that a purge would take"),
        "a refused purge took the log"
    );
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn a_log_of_6_mib_gives_its_last_4_and_starts_at_a_whole_line() {
    let mut serve = Serve::start(
        "showlog-big",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    assert!(serve.stop().await.success());
    let mut big = String::new();
    for n in 0..52_000u32 {
        big.push_str(&format!("INFO seeded line {n:07} {}\n", "-".repeat(90)));
    }
    assert!(big.len() > 6_000_000, "{}", big.len());
    append(&log_path(&serve), &big);
    serve.restart().await;

    let response = ask(&serve, "mode=showlog").await;
    assert_eq!(response.status, 200);
    let text = response.text();
    assert!(
        text.len() < 4 * 1024 * 1024 + 64 * 1024,
        "{} bytes",
        text.len()
    );
    assert!(text.len() > 3 * 1024 * 1024, "{} bytes", text.len());
    let first = text
        .lines()
        .find(|line| line.starts_with("INFO seeded line "))
        .unwrap();
    assert!(
        first.ends_with(&"-".repeat(90)),
        "the first line is whole: {first}"
    );
    assert!(text.contains("seeded line 0051999"), "the end is there");
    assert!(!text.contains("seeded line 0000000"), "the start is not");
    assert!(
        text.contains("listening"),
        "and the lines written after the seed"
    );
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn the_purge_empties_the_log_and_removes_what_rolled_over_and_nothing_outside_the_directory()
{
    let mut serve = Serve::start(
        "showlog-purge",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let logs = serve.data_dir().join("logs");
    let outside = serve.scratch.root.join("outside.txt");
    std::fs::write(&outside, "precious\n").unwrap();
    for rolled in ["fusenet.log.1", "fusenet.log.2"] {
        std::fs::write(logs.join(rolled), "WARN seeded in a rolled-over file\n").unwrap();
    }
    std::fs::write(logs.join("notes.txt"), "mine\n").unwrap();
    symlink(&outside, logs.join("fusenet.log.3")).unwrap();
    append(&log_path(&serve), "WARN seeded line that the purge takes\n");

    let answer = ask(&serve, "mode=config&name=purge_log_files").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.text(), r#"{"status":true}"#);
    assert_eq!(
        answer.header("content-type"),
        Some("application/json;charset=UTF-8")
    );

    let mut names: Vec<String> = std::fs::read_dir(&logs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["fusenet.log", "notes.txt"]);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "precious\n");
    let current = std::fs::read_to_string(log_path(&serve)).unwrap();
    assert!(
        !current.contains("seeded") && !current.contains("starting"),
        "only what was written after the purge is in the file:\n{current}"
    );

    let after = ask(&serve, "mode=showlog").await.text();
    assert!(
        !after.contains("seeded") && !after.contains("listening"),
        "{after}"
    );
    assert!(
        after.contains("[web]"),
        "the settings are still in the answer"
    );

    // The server goes on writing to the same file, from the start of it.
    let refused = serve.get("/api?mode=queue&apikey=wrong").await;
    assert_eq!(refused.status, 403);
    let mut current = String::new();
    for _ in 0..100 {
        current = std::fs::read_to_string(log_path(&serve)).unwrap();
        if current.contains("wrong key") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        current.contains("wrong key"),
        "the refusal is in the log: {current:?}"
    );
    assert!(!current.contains('\0'), "a hole of zeroes in the log");

    let xml = serve
        .get(&format!(
            "/api?mode=config&name=purge_log_files&output=xml&apikey={}",
            serve.key("api_key")
        ))
        .await;
    assert_eq!(
        xml.text(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>True</status>\n</result>\n\n"
    );
    assert!(serve.stop().await.success());
}
