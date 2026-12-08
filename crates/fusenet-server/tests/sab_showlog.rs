//! `showlog` and `config&name=purge_log_files` through the mapping: who may ask and what each is
//! planned as, the attachment that `showlog` answers, and the text it is made of: the end of the
//! log and the settings file with every secret taken out of them (HP21), by the three rules of
//! 4.5.4 (`api.py`, `_api_showlog`) and the ones this server adds. What is read from the disk is
//! the binary's test (`fusenet-cli`: `serve_showlog.rs`) and `logs.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::{StatusCode, header};
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::showlog::{self, Parts};
use fusenet_server::http::sab::{Need, Plan, SabParams, plan};
use fusenet_server::logging::SETUP_TOKEN_LINE;
use fusenet_server::redact::Redactor;
use sab_support::{Keys, World};

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

fn needs(query: &str) -> Option<Need> {
    match planned(query, Presented::Key(KeyLevel::Full)) {
        Plan::Needs { need, .. } => Some(need),
        Plan::Answer(_) => None,
    }
}

#[test]
fn showlog_and_the_purge_are_read_for_the_full_key_whatever_else_the_request_carries() {
    for query in [
        "mode=showlog",
        "mode=showlog&output=xml",
        "mode=showlog&output=json&name=x&value=y",
    ] {
        assert_eq!(needs(query), Some(Need::ShowLog), "{query}");
    }
    for query in [
        "mode=config&name=purge_log_files",
        "mode=config&name=purge_log_files&output=xml",
        "mode=config&name=purge_log_files&value=1",
    ] {
        assert_eq!(needs(query), Some(Need::PurgeLogs), "{query}");
    }
}

#[test]
fn they_are_matched_as_written_and_a_config_name_that_is_near_is_not_the_purge() {
    for query in [
        "mode=ShowLog",
        "mode=showlogs",
        "mode=show_log",
        "mode=config&name=Purge_Log_Files",
        "mode=config&name=purge_log_file",
        "mode=config&name=purge_log_files2",
        "mode=config&name=purge",
        "mode=queue&name=purge_log_files",
        "mode=status&name=showlog",
    ] {
        let need = needs(query);
        assert!(
            !matches!(need, Some(Need::ShowLog | Need::PurgeLogs)),
            "{query} was planned as {need:?}"
        );
    }
}

#[test]
fn no_credential_but_the_full_key_is_given_the_log_or_may_purge_it() {
    for query in ["mode=showlog", "mode=config&name=purge_log_files"] {
        for (presented, text) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            match planned(query, presented) {
                Plan::Answer(answer) => {
                    assert_eq!(
                        answer.status(),
                        StatusCode::FORBIDDEN,
                        "{query} {presented:?}"
                    );
                    assert_eq!(answer.body(), text.as_bytes(), "{query} {presented:?}");
                }
                other => panic!("{query} {presented:?} was planned as {other:?}"),
            }
        }
    }
}

#[test]
fn the_answer_is_a_download_of_plain_text_that_no_output_changes() {
    for query in [
        "mode=showlog",
        "mode=showlog&output=xml",
        "mode=showlog&output=json",
    ] {
        let params = Params::from_query(Some(query));
        let answer = showlog::answer("some log\n".to_owned()).formatted(&SabParams::new(&params));
        assert_eq!(answer.status(), StatusCode::OK, "{query}");
        assert_eq!(
            answer.content_type(),
            "application/x-download;charset=utf-8",
            "{query}"
        );
        assert_eq!(answer.body(), b"some log\n", "{query}");
        let response = answer.into_response();
        let headers = response.headers();
        assert_eq!(
            headers[header::CONTENT_DISPOSITION],
            r#"attachment;filename="fusenet.log""#,
            "{query}"
        );
        assert_eq!(
            headers[header::CONTENT_TYPE],
            "application/x-download;charset=utf-8"
        );
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "SameOrigin");
        assert_eq!(
            headers[header::CACHE_CONTROL],
            "no-store",
            "a log is not cached"
        );
    }
}

const REDACTED_HEADER: &str = "--------------------------------\n\nThe log includes a copy of your config.toml with\nall usernames, passwords and keys removed.\n\n--------------------------------\n";

fn composed(parts: &Parts<'_>, secrets: &[&str]) -> String {
    let redactor = Redactor::new();
    redactor.replace(secrets);
    showlog::compose(parts, &redactor)
}

fn of(log: Option<&str>, settings: Option<&str>) -> String {
    composed(
        &Parts {
            log,
            settings,
            user: None,
        },
        &[],
    )
}

#[test]
fn the_text_is_the_header_then_the_log_then_the_settings() {
    let text = of(
        Some("one\ntwo\n"),
        Some("[web]\nlisten = \"0.0.0.0:7272\"\n"),
    );
    assert!(text.starts_with(REDACTED_HEADER), "{text}");
    let log = text.find("one\ntwo\n").unwrap();
    let settings = text.find("[web]\nlisten = \"0.0.0.0:7272\"\n").unwrap();
    assert!(REDACTED_HEADER.len() <= log && log < settings, "{text}");
    assert!(text[log..settings].contains("config.toml"), "{text}");
}

#[test]
fn a_missing_log_and_an_unreadable_settings_file_are_said_and_the_rest_is_still_there() {
    let text = of(None, Some("[web]\n"));
    assert!(text.contains("File log disabled or not found."), "{text}");
    assert!(text.contains("[web]\n"));
    let text = of(Some("a line\n"), None);
    assert!(text.contains("a line\n"));
    assert!(
        text.contains("The settings file could not be read or is too big to show."),
        "{text}"
    );
}

#[test]
fn every_line_the_setup_token_is_on_goes_whatever_run_wrote_it() {
    let log = format!(
        "INFO starting\n{SETUP_TOKEN_LINE}aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nINFO listening\n\
         {SETUP_TOKEN_LINE}bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n{SETUP_TOKEN_LINE}\nINFO stopped\n"
    );
    let text = of(Some(&log), None);
    assert!(
        text.contains("INFO starting\nINFO listening\nINFO stopped\n"),
        "{text}"
    );
    assert!(!text.contains("setup token"), "{text}");
    assert!(
        !text.contains("aaaaaaaa") && !text.contains("bbbbbbbb"),
        "{text}"
    );
}

#[test]
fn a_line_that_only_looks_like_the_token_line_is_kept() {
    let log = "INFO a request said setup token: here\nINFO the setup token page was shown\n";
    let text = of(Some(log), None);
    assert!(text.contains(log), "{text}");
}

#[test]
fn a_configured_secret_is_masked_wherever_it_is_in_the_log_and_the_settings() {
    let secrets = ["pa ss&word/1", "indexer-key-aaaa1111", "sh0rtbutlongenough"];
    let log = "x pa ss&word/1 y\nGET /fetch/indexer-key-aaaa1111/a.nzb\nq=pa%20ss%26word%2F1&z=1\nsh0rtbutlongenough\n";
    let settings = "[web]\nlisten = \"1.2.3.4:5\"\nnote = \"indexer-key-aaaa1111\"\n";
    let text = composed(
        &Parts {
            log: Some(log),
            settings: Some(settings),
            user: None,
        },
        &secrets,
    );
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} is in\n{text}");
    }
    assert!(
        text.contains("x *** y\nGET /fetch/***/a.nzb\nq=***&z=1\n***\n"),
        "{text}"
    );
    assert!(
        text.contains("listen = \"1.2.3.4:5\""),
        "what is no secret stays"
    );
}

#[test]
fn the_names_of_the_redactor_blank_the_value_in_the_log() {
    let text = of(
        Some("GET /api?apikey=abc123&mode=queue\n{\"password\":\"hunter22\"} token=zzz\n"),
        None,
    );
    assert!(text.contains("GET /api?apikey=***&mode=queue\n"), "{text}");
    assert!(text.contains(r#"{"password":"***"} token=***"#), "{text}");
}

const SETTINGS: &str = r#"# the file of a server
work_dir = "/data/work"

[web]
listen = "0.0.0.0:7272"   # where
api_key = "k-api-0000"
nzb_key = "k-nzb-1111"
feed_key = "k-feed-2222"
prowlarr_api_key = "k-prow-3333"
password_hash = "pbkdf2$100000$aaaa$bbbb"
api_key_env = "FUSENET_API_KEY"
nzb_key_file = "/run/secrets/nzb_key"
password_hash_env = "FUSENET_HASH"
auth = "required"
allowed_hosts = ["tower"]

[[server]]
name = "news"
host = "news.example.com"
port = 563
username = "me@example.com"
password = "s3cret pass"
password_env = "NEWS_PASSWORD"
connections = 8

[[server]]
name = "second"
host = "second.example.com"
login = "second-login"
secret = "second-secret"
token = "second-token"
passwords = ["a", "b"]
user = "plain-user"
password = ""

[[indexer]]
id = 3
name = "Indexer"
url = "https://indexer.example"
api_key = "indexer-key-aaaa1111"
inline = { name = "x", api_key = "in-line-key", keep = "kept" }

[[app]]
name = "sonarr"
api_key = "app-key-bbbb"
fusenet_url = "http://fusenet:7272"
"#;

const BLANKED: &str = "<REMOVED>";

#[test]
fn every_value_of_a_key_named_for_a_secret_is_removed_and_the_rest_of_the_file_stays_as_it_was() {
    let text = of(None, Some(SETTINGS));
    for secret in [
        "k-api-0000",
        "k-nzb-1111",
        "k-feed-2222",
        "k-prow-3333",
        "pbkdf2$100000$aaaa$bbbb",
        "me@example.com",
        "s3cret pass",
        "second-login",
        "second-secret",
        "second-token",
        "plain-user",
        "indexer-key-aaaa1111",
        "in-line-key",
        "app-key-bbbb",
    ] {
        assert!(!text.contains(secret), "{secret} is in\n{text}");
    }
    for line in [
        "# the file of a server",
        "work_dir = \"/data/work\"",
        "listen = \"0.0.0.0:7272\"   # where",
        "auth = \"required\"",
        "allowed_hosts = [\"tower\"]",
        "host = \"news.example.com\"",
        "port = 563",
        "connections = 8",
        "url = \"https://indexer.example\"",
        "fusenet_url = \"http://fusenet:7272\"",
    ] {
        assert!(text.contains(line), "{line} is not in\n{text}");
    }
    for line in [
        format!("api_key = \"{BLANKED}\""),
        format!("nzb_key = \"{BLANKED}\""),
        format!("password_hash = \"{BLANKED}\""),
        format!("username = \"{BLANKED}\""),
        format!("password = \"{BLANKED}\""),
        format!("login = \"{BLANKED}\""),
        format!("secret = \"{BLANKED}\""),
        format!("token = \"{BLANKED}\""),
        format!("passwords = \"{BLANKED}\""),
        format!("user = \"{BLANKED}\""),
    ] {
        assert!(text.contains(&line), "{line} is not in\n{text}");
    }
    assert!(
        text.contains(&format!(
            "{{ name = \"x\", api_key = \"{BLANKED}\", keep = \"kept\" }}"
        )),
        "an inline table is read too:\n{text}"
    );
}

#[test]
fn a_key_that_names_where_a_secret_comes_from_shows_it_and_an_empty_value_shows_that_it_is_empty() {
    let text = of(None, Some(SETTINGS));
    for line in [
        "api_key_env = \"FUSENET_API_KEY\"",
        "nzb_key_file = \"/run/secrets/nzb_key\"",
        "password_hash_env = \"FUSENET_HASH\"",
        "password_env = \"NEWS_PASSWORD\"",
        "password = \"\"",
    ] {
        assert!(text.contains(line), "{line} is not in\n{text}");
    }
}

#[test]
fn a_settings_file_that_does_not_parse_is_not_shown_at_all() {
    let text = of(
        None,
        Some("[web\napi_key = \"k-api-0000\"\nthis is not toml = =\n"),
    );
    assert!(!text.contains("k-api-0000"), "{text}");
    assert!(!text.contains("this is not toml"), "{text}");
    assert!(
        text.contains("The settings file is not valid TOML now, so it is not shown."),
        "{text}"
    );
}

#[test]
fn a_run_of_25_letters_and_digits_or_more_is_one_hash_and_a_run_of_24_is_not() {
    let r24 = "a1".repeat(12);
    let r25 = format!("{r24}z");
    let r40 = "Zz9".repeat(13) + "x";
    let log = format!(
        "ok {r24} ok\nbad {r25} bad\nlong {r40} long\nsplit {r24}-{r24} split\n\
         edge ({r25}) and {r25}.{r25}\nnot ascii {r24}é{r24}\n"
    );
    let text = of(Some(&log), None);
    assert!(text.contains(&format!("ok {r24} ok\n")), "{text}");
    assert!(text.contains("bad <HASH> bad\n"), "{text}");
    assert!(
        text.contains("long <HASH> long\n"),
        "the whole run goes, where 4.5.4 leaves what follows its first 25: {text}"
    );
    assert!(
        text.contains(&format!("split {r24}-{r24} split\n")),
        "{text}"
    );
    assert!(text.contains("edge (<HASH>) and <HASH>.<HASH>\n"), "{text}");
    assert!(text.contains(&format!("not ascii {r24}é{r24}\n")), "{text}");
}

#[test]
fn the_name_of_the_user_the_process_runs_as_is_replaced_where_it_is_a_word() {
    let log = "path /home/alice/data and alice, alice.\nmalice Alice aliceblue\n/srv/alice/x\nuser=alice\n";
    let text = composed(
        &Parts {
            log: Some(log),
            settings: None,
            user: Some("alice"),
        },
        &[],
    );
    assert!(
        text.contains(
            "path /home/<USERNAME>/data and <USERNAME>, <USERNAME>.\nmalice Alice aliceblue\n/srv/<USERNAME>/x\nuser=<USERNAME>\n"
        ),
        "{text}"
    );
    for nobody in [None, Some("")] {
        let text = composed(
            &Parts {
                log: Some(log),
                settings: None,
                user: nobody,
            },
            &[],
        );
        assert!(text.contains(log), "no user name, nothing replaced: {text}");
    }
}

#[test]
fn the_whole_text_is_one_pass_of_every_rule_and_a_known_secret_is_in_none_of_it() {
    let secrets = [
        "0123456789abcdef0123456789abcdef",
        "news password with spaces",
        "indexer-key-aaaa1111",
        "the-ui-hash-value-xyz",
    ];
    let log = format!(
        "INFO a {} b\nINFO c {}\n{SETUP_TOKEN_LINE}deadbeefdeadbeefdeadbeefdeadbeef\n\
         WARN GET /fetch/{}/x\nINFO password=news%20password%20with%20spaces\n",
        secrets[0], secrets[1], secrets[2]
    );
    let settings = format!(
        "[web]\napi_key = \"{}\"\npassword_hash = \"{}\"\n[[server]]\npassword = \"{}\"\n",
        secrets[0], secrets[3], secrets[1]
    );
    let text = composed(
        &Parts {
            log: Some(&log),
            settings: Some(&settings),
            user: Some("tester"),
        },
        &secrets,
    );
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} is in\n{text}");
    }
    assert!(!text.contains("deadbeef"), "{text}");
    assert!(!text.contains("password%20with"), "{text}");
}
