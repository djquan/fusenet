//! `get_config` in full against the running binary (M11): a real `fusenet serve` on a real
//! settings file answers every key of the recording `get_config_full.body` with the recorded JSON
//! type, the keys that have a setting follow the file the server was started on, a UI password is
//! the mask and its hash is nowhere, and only the full key may ask. The table and the mapping are
//! held key by key in `fusenet-server/tests/sab_config_full.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

/// The harness of `fusenet-server/tests/support`, which the server's own tests use.
#[path = "../../fusenet-server/tests/support/kit.rs"]
mod kit;

use serde_json::{Value, json};
use support::config_edit::{call_with, start_with};
use support::serve::{Opts, Serve, config_text};

const UI_PASSWORD: &str = "a good password 42";

const CONFIG: &str = "\
work_dir = \"~/dl/incomplete\"
rate_limit = \"25MB/s\"

[web]
listen = \"{listen}\"
allowed_hosts = [\"tower\", \"*.ts.net\"]

[downloads]
complete_dir = \"~/dl/complete\"
watch_dir = \"~/watch\"
scripts_dir = \"~/scripts\"
permissions = \"0775\"
bandwidth_max = \"100MB/s\"
no_dupes = \"fail\"
history_retention = \"number:500\"
";

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

async fn config(serve: &Serve, key: &str) -> Value {
    let response = call_with(serve, "mode=get_config", key).await;
    assert_eq!(response.status, 200, "{}", response.text());
    serde_json::from_str(&response.text()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_key_of_the_recording_is_in_the_answer_with_its_type() {
    let serve = start_with("config-full", CONFIG, 0).await;
    let answer = config(&serve, &serve.key("api_key")).await;
    let recorded = kit::fixtures::load_all()
        .unwrap()
        .into_iter()
        .find(|fixture| fixture.name == "get_config_full")
        .unwrap();
    let recorded: Value = serde_json::from_slice(&recorded.response.body).unwrap();
    let mut keys = 0;
    for (section, body) in recorded["config"].as_object().unwrap() {
        let Some(body) = body.as_object() else {
            continue;
        };
        for (key, value) in body {
            keys += 1;
            let ours = &answer["config"][section][key];
            assert_eq!(
                kind(ours),
                kind(value),
                "{section}.{key}: {ours} for {value}"
            );
        }
    }
    assert_eq!(keys, 305);
    // With no news server in the file `servers` is left out, as SABnzbd leaves it out.
    assert_eq!(answer["config"].as_object().unwrap().len(), 11);
    assert!(answer["config"].get("servers").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_keys_that_have_a_setting_say_what_the_file_says() {
    let serve = start_with("config-full-values", CONFIG, 0).await;
    let answer = config(&serve, &serve.key("api_key")).await;
    let misc = &answer["config"]["misc"];
    let data = serve.data_dir();
    for (key, wanted) in [
        ("host", json!("127.0.0.1")),
        ("port", json!(serve.addr.port().to_string())),
        ("api_key", json!(serve.key("api_key"))),
        ("nzb_key", json!(serve.key("nzb_key"))),
        ("password", json!("")),
        ("dirscan_dir", json!("~/watch")),
        ("script_dir", json!("~/scripts")),
        ("admin_dir", json!(data.display().to_string())),
        ("log_dir", json!(data.join("logs").display().to_string())),
        ("permissions", json!("775")),
        ("host_whitelist", json!(["tower", "*.ts.net"])),
        ("bandwidth_max", json!("100000000")),
        ("bandwidth_perc", json!(25)),
        ("no_dupes", json!(3)),
        ("history_retention_option", json!("number-delete")),
        ("history_retention_number", json!(500)),
        ("default_pp", json!(3)),
        ("url_base", json!("")),
    ] {
        assert_eq!(misc[key], wanted, "{key}");
    }
    for key in ["download_dir", "complete_dir"] {
        let path = misc[key].as_str().unwrap();
        assert!(
            path.starts_with('/') && !path.contains('~'),
            "{key} is {path}, a folder the server has resolved"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ui_password_is_the_mask_and_its_hash_is_in_no_answer() {
    let serve = Serve::start(
        "config-full-password",
        Opts {
            config: Some(config_text("")),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let hash = serve.key("password_hash");
    assert!(hash.len() > 20, "the file has a hash: {hash}");
    let key = serve.key("api_key");
    let answer = config(&serve, &key).await;
    assert_eq!(answer["config"]["misc"]["password"], json!("**********"));
    for query in [
        "mode=get_config",
        "mode=get_config&section=misc",
        "mode=get_config&section=misc&keyword=password",
    ] {
        let text = call_with(&serve, query, &key).await.text();
        assert!(
            !text.contains(&hash) && !text.contains(UI_PASSWORD),
            "{query}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_full_key_may_read_it() {
    let serve = start_with("config-full-keys", CONFIG, 0).await;
    for (name, key) in [
        ("nzb", serve.key("nzb_key")),
        ("feed", serve.key("feed_key")),
        ("wrong", "nope".to_owned()),
    ] {
        let response = call_with(&serve, "mode=get_config", &key).await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (403, "API Key Incorrect"),
            "{name}"
        );
    }
}
