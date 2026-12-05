//! `get_config` in full (M11): every key of the recording `get_config_full.body`, SABnzbd 4.5.4's
//! own configuration, is in the answer with the recorded JSON type, section by section. The replay
//! compares type trees and cannot tell an int from a float, so these tests read the recording
//! themselves. A key that fusenet has no setting for has the recorded value, and a key that it has
//! a setting for follows the settings, which these tests change. What a credential below the full
//! key may not read is not there.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use fusenet_server::http::key::KeyLevel;
use fusenet_server::http::sab;
use sab_support::{FEED, FULL, NZB, World};
use serde_json::{Value, json};
use support::fixtures;
use support::shape::{self, Mode, Response};

/// The keys of the recording that fusenet takes from its settings and the facts of a request. Every
/// other key of the recording is a constant of the table.
const FROM_SETTINGS: [&str; 20] = [
    "host",
    "port",
    "url_base",
    "api_key",
    "nzb_key",
    "password",
    "download_dir",
    "complete_dir",
    "dirscan_dir",
    "script_dir",
    "admin_dir",
    "log_dir",
    "permissions",
    "bandwidth_max",
    "bandwidth_perc",
    "download_free",
    "no_dupes",
    "history_retention_option",
    "history_retention_number",
    "host_whitelist",
];

/// The key that fusenet has and 4.5.4 does not: the level a job gets when its category says none.
const NOT_RECORDED: &str = "default_pp";

/// The keys whose recorded value says a feature is on that fusenet does not have: the recording's
/// session had desktop notifications enabled.
const NOT_BUILT: [(&str, &str); 1] = [("ntfosd", "ntfosd_enable")];

/// What only the full key reads.
const SECRETS: [&str; 3] = ["api_key", "nzb_key", "password"];

/// The sections that are built from the settings and not from the table.
const BUILT: [&str; 2] = ["categories", "servers"];

fn recording() -> (Response, Value) {
    let fixture = fixtures::load_all()
        .unwrap()
        .into_iter()
        .find(|fixture| fixture.name == "get_config_full")
        .unwrap();
    let value: Value = serde_json::from_slice(&fixture.response.body).unwrap();
    (fixture.response, value["config"].clone())
}

/// The sections of the recording that have keys, in the order of the recording's text, each with
/// its keys in that order. `Value` keeps its members sorted, so the order is read from the text.
fn recorded_sections() -> Vec<(String, Vec<(String, Value)>)> {
    let (response, config) = recording();
    let text = String::from_utf8(response.body).unwrap();
    let place =
        |from: usize, name: &str| from + text[from..].find(&format!("\"{name}\":")).unwrap();
    let mut sections: Vec<(usize, &String)> = config
        .as_object()
        .unwrap()
        .keys()
        .filter(|name| !BUILT.contains(&name.as_str()))
        .map(|name| (place(0, name), name))
        .collect();
    sections.sort();
    sections
        .into_iter()
        .map(|(start, name)| {
            let body = config[name].as_object().unwrap();
            let mut keys: Vec<(usize, &String)> =
                body.keys().map(|key| (place(start, key), key)).collect();
            keys.sort();
            let keys = keys
                .into_iter()
                .map(|(_, key)| (key.clone(), body[key].clone()))
                .collect();
            (name.clone(), keys)
        })
        .collect()
}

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

fn text(
    world: &World,
    level: Option<KeyLevel>,
    section: Option<&str>,
    key: Option<&str>,
) -> String {
    let answer = sab::config::get_config(&world.facts(), level, section, key);
    assert_eq!(answer.status(), StatusCode::OK);
    String::from_utf8(answer.body().to_vec()).unwrap()
}

fn config(
    world: &World,
    level: Option<KeyLevel>,
    section: Option<&str>,
    key: Option<&str>,
) -> Value {
    serde_json::from_str(&text(world, level, section, key)).unwrap()
}

const FULL_KEY: Option<KeyLevel> = Some(KeyLevel::Full);

/// The default world with a UI password set.
fn with_password() -> World {
    World {
        password_set: true,
        ..World::default()
    }
}

fn misc_of(world: &World, key: &str) -> Value {
    let answer = config(world, FULL_KEY, Some("misc"), Some(key));
    answer["config"]["misc"][key].clone()
}

mod the_recording {
    use super::*;

    #[test]
    fn every_key_of_every_section_is_there_with_the_type_the_recording_has() {
        let world = World::default();
        let sections = recorded_sections();
        assert_eq!(sections.len(), 10, "the recording's sections have changed");
        assert_eq!(
            sections.iter().map(|(_, keys)| keys.len()).sum::<usize>(),
            305
        );
        for (section, keys) in &sections {
            let answer = config(&world, FULL_KEY, Some(section.as_str()), None);
            let ours = answer["config"][section.as_str()].as_object().unwrap();
            for (key, recorded) in keys {
                let value = ours
                    .get(key)
                    .unwrap_or_else(|| panic!("{section}.{key} is missing"));
                assert_eq!(
                    kind(value),
                    kind(recorded),
                    "{section}.{key} is {value}, the recording has {recorded}"
                );
                if let (Some(first), Some(recorded_first)) = (
                    value.as_array().and_then(|items| items.first()),
                    recorded.as_array().and_then(|items| items.first()),
                ) {
                    assert_eq!(kind(first), kind(recorded_first), "{section}.{key}");
                }
            }
            let recorded: BTreeSet<&String> = keys.iter().map(|(key, _)| key).collect();
            let extra: Vec<&String> = ours.keys().filter(|key| !recorded.contains(key)).collect();
            let wanted: Vec<&str> = if section == "misc" {
                vec![NOT_RECORDED]
            } else {
                vec![]
            };
            assert_eq!(extra, wanted, "{section} has keys the recording lacks");
        }
    }

    #[test]
    fn the_sections_and_their_keys_come_in_the_order_the_recording_has() {
        let world = World::default();
        let sections = recorded_sections();
        let all = text(&world, FULL_KEY, None, None);
        let mut after = 0;
        for name in sections.iter().map(|(name, _)| name.as_str()).chain(BUILT) {
            let at = all[after..]
                .find(&format!("\"{name}\":"))
                .unwrap_or_else(|| panic!("{name} is out of order or missing in {all}"));
            after += at;
        }
        for (section, keys) in &sections {
            let body = text(&world, FULL_KEY, Some(section.as_str()), None);
            let mut after = 0;
            for (key, _) in keys {
                let at = body[after..]
                    .find(&format!("\"{key}\":"))
                    .unwrap_or_else(|| panic!("{section}.{key} is out of order in {body}"));
                after += at;
            }
        }
        let misc = text(&world, FULL_KEY, Some("misc"), None);
        assert!(
            misc.find("\"default_pp\":") > misc.find("\"email_cats\":"),
            "the key the recording lacks comes last"
        );
    }

    #[test]
    fn a_key_with_no_setting_behind_it_has_the_value_the_recording_has() {
        let world = World::default();
        let mut constants = 0;
        for (section, keys) in recorded_sections() {
            let answer = config(&world, FULL_KEY, Some(section.as_str()), None);
            for (key, recorded) in keys {
                if section == "misc" && FROM_SETTINGS.contains(&key.as_str()) {
                    continue;
                }
                constants += 1;
                if NOT_BUILT.contains(&(section.as_str(), key.as_str())) {
                    continue;
                }
                assert_eq!(
                    answer["config"][&section][&key], recorded,
                    "{section}.{key}"
                );
            }
        }
        assert_eq!(constants, 305 - FROM_SETTINGS.len());
    }

    #[test]
    fn no_notification_feature_says_it_is_on() {
        let world = World::default();
        for section in [
            "ncenter",
            "acenter",
            "ntfosd",
            "prowl",
            "pushover",
            "pushbullet",
            "apprise",
            "nscript",
        ] {
            let answer = config(&world, FULL_KEY, Some(section), None);
            let enable = format!("{section}_enable");
            assert_eq!(
                answer["config"][section][&enable],
                json!(0),
                "{enable}: fusenet sends no notification"
            );
        }
    }

    #[test]
    fn the_types_clients_decode_strictly_are_the_ones_the_recording_has() {
        let world = World::default();
        for (section, key, want) in [
            ("misc", "port", "string"),
            ("misc", "req_completion_rate", "float"),
            ("misc", "switchinterval", "float"),
            ("misc", "cleanup_list", "array"),
            ("misc", "config_lock", "int"),
            ("misc", "auto_browser", "bool"),
            ("misc", "history_retention_number", "int"),
            ("misc", "bandwidth_perc", "int"),
            ("misc", "bandwidth_max", "string"),
            ("misc", "download_free", "string"),
            ("misc", "host_whitelist", "array"),
            ("logging", "max_log_size", "int"),
            ("pushover", "pushover_emergency_expire", "int"),
            ("apprise", "apprise_target_complete", "string"),
            ("ncenter", "ncenter_cats", "array"),
        ] {
            let answer = config(&world, FULL_KEY, Some(section), Some(key));
            assert_eq!(
                kind(&answer["config"][section][key]),
                want,
                "{section}.{key}: {answer}"
            );
        }
    }

    #[test]
    fn the_only_differences_from_the_whole_recording_are_the_servers_fields_and_the_one_extra_key()
    {
        let (recorded, _) = recording();
        // The recording's session had a name in its host whitelist, and an empty list stands for
        // no list that has an item.
        let world = World::new(
            &sab_support::CONFIG.replace("[web]\n", "[web]\nallowed_hosts = [\"box1\"]\n"),
        );
        let ours = Response {
            status: 200,
            content_type: Some("application/json;charset=UTF-8".to_owned()),
            body: text(&world, FULL_KEY, None, None).into_bytes(),
            body_not_recorded: false,
        };
        let mut found: Vec<String> = shape::compare(&recorded, &ours, Mode::Exact)
            .iter()
            .map(ToString::to_string)
            .collect();
        found.sort();
        let mut wanted = vec!["$.config.misc.default_pp: ExtraKey".to_owned()];
        wanted.extend(
            [
                "expire_date",
                "notes",
                "optional",
                "quota",
                "required",
                "retention",
                "ssl_ciphers",
                "ssl_verify",
                "timeout",
                "usage_at_start",
            ]
            .map(|field| format!("$.config.servers[].{field}: MissingKey")),
        );
        wanted.sort();
        assert_eq!(found, wanted);
    }
}

mod asking_for_a_part {
    use super::*;

    #[test]
    fn a_section_is_its_keys_and_a_keyword_picks_one_of_them() {
        let world = World::default();
        let logging = config(&world, FULL_KEY, Some("logging"), None);
        assert_eq!(
            logging,
            json!({"config": {"logging": {"log_level": 1, "max_log_size": 5242880, "log_backups": 5}}})
        );
        let one = config(
            &world,
            FULL_KEY,
            Some("ncenter"),
            Some("ncenter_prio_complete"),
        );
        assert_eq!(
            one,
            json!({"config": {"ncenter": {"ncenter_prio_complete": 1}}})
        );
        let list = config(&world, FULL_KEY, Some("misc"), Some("rss_odd_titles"));
        assert_eq!(
            list,
            json!({"config": {"misc": {"rss_odd_titles": ["nzbindex.nl/", "nzbindex.com/", "nzbclub.com/"]}}})
        );
        for (section, keyword) in [
            ("prowl", "prowl_enable"),
            ("pushover", "pushover_token"),
            ("pushbullet", "pushbullet_device"),
            ("apprise", "apprise_urls"),
            ("nscript", "nscript_script"),
            ("acenter", "acenter_enable"),
            ("ntfosd", "ntfosd_cats"),
        ] {
            let one = config(&world, FULL_KEY, Some(section), Some(keyword));
            assert_eq!(one["config"].as_object().unwrap().len(), 1, "{section}");
            let keys: Vec<&str> = one["config"][section]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(keys, [keyword], "{section}");
        }
    }

    #[test]
    fn a_keyword_that_is_in_another_section_or_in_none_or_in_another_case_is_nothing() {
        let world = World::default();
        for (section, keyword) in [
            ("misc", "log_level"),
            ("logging", "host"),
            ("logging", "LOG_LEVEL"),
            ("ncenter", "prowl_enable"),
            ("nscript", "nope"),
            ("misc", "tv_categories"),
            ("misc", "enable_tv_sorting"),
        ] {
            assert_eq!(
                config(&world, FULL_KEY, Some(section), Some(keyword)),
                json!({"config": {}}),
                "{section}.{keyword}"
            );
        }
    }

    #[test]
    fn the_sections_4_5_4_has_only_when_something_is_in_them_and_the_ones_it_never_has_are_nothing()
    {
        let world = World::default();
        for section in [
            "rss", "sorters", "email", "Logging", "LOGGING", "special", "",
        ] {
            assert_eq!(
                config(&world, FULL_KEY, Some(section), None),
                json!({"config": {}}),
                "{section:?}"
            );
        }
        let all = config(&world, FULL_KEY, None, None);
        let names: BTreeSet<&str> = all["config"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            names,
            BTreeSet::from([
                "misc",
                "logging",
                "ncenter",
                "acenter",
                "ntfosd",
                "prowl",
                "pushover",
                "pushbullet",
                "apprise",
                "nscript",
                "categories",
                "servers"
            ])
        );
    }

    #[test]
    fn a_keyword_with_no_section_changes_nothing() {
        let world = World::default();
        assert_eq!(
            text(&world, FULL_KEY, None, Some("log_level")),
            text(&world, FULL_KEY, None, None)
        );
    }
}

mod what_follows_the_settings {
    use super::*;

    fn cases() -> Vec<(&'static str, Vec<(&'static str, Value)>)> {
        vec![
            (
                "host",
                vec![
                    ("[web]\nlisten = \"127.0.0.1:7272\"\n", json!("127.0.0.1")),
                    (
                        "[web]\nlisten = \"192.168.1.5:9000\"\n",
                        json!("192.168.1.5"),
                    ),
                    ("[web]\nlisten = \"[::1]:9000\"\n", json!("::1")),
                    ("", json!("0.0.0.0")),
                ],
            ),
            (
                "port",
                vec![
                    ("[web]\nlisten = \"127.0.0.1:7272\"\n", json!("7272")),
                    ("[web]\nlisten = \"[::1]:9000\"\n", json!("9000")),
                    ("", json!("7272")),
                ],
            ),
            (
                "url_base",
                vec![
                    ("[web]\nurl_base = \"/fusenet\"\n", json!("/fusenet")),
                    ("", json!("")),
                ],
            ),
            (
                "dirscan_dir",
                vec![
                    ("[downloads]\nwatch_dir = \"/watch\"\n", json!("/watch")),
                    ("", json!("")),
                ],
            ),
            (
                "script_dir",
                vec![
                    (
                        "[downloads]\nscripts_dir = \"/scripts\"\n",
                        json!("/scripts"),
                    ),
                    ("", json!("")),
                ],
            ),
            (
                "permissions",
                vec![
                    ("[downloads]\npermissions = \"0775\"\n", json!("775")),
                    ("[downloads]\npermissions = \"750\"\n", json!("750")),
                    ("", json!("")),
                ],
            ),
            (
                "host_whitelist",
                vec![
                    (
                        "[web]\nallowed_hosts = [\"tower\", \"*.ts.net\"]\n",
                        json!(["tower", "*.ts.net"]),
                    ),
                    ("", json!([])),
                ],
            ),
            (
                "download_free",
                vec![
                    (
                        "[downloads]\ndownload_free = \"10GiB\"\n",
                        json!("10737418240"),
                    ),
                    ("", json!("")),
                ],
            ),
            (
                "bandwidth_max",
                vec![
                    (
                        "[downloads]\nbandwidth_max = \"100MB/s\"\n",
                        json!("100000000"),
                    ),
                    ("", json!("")),
                ],
            ),
            (
                "bandwidth_perc",
                vec![
                    (
                        "rate_limit = \"25MB/s\"\n[downloads]\nbandwidth_max = \"100MB/s\"\n",
                        json!(25),
                    ),
                    ("rate_limit = \"25MB/s\"\n", json!(100)),
                    ("[downloads]\nbandwidth_max = \"100MB/s\"\n", json!(100)),
                    ("", json!(100)),
                ],
            ),
            (
                "no_dupes",
                vec![
                    ("", json!(0)),
                    ("[downloads]\nno_dupes = \"discard\"\n", json!(1)),
                    ("[downloads]\nno_dupes = \"pause\"\n", json!(2)),
                    ("[downloads]\nno_dupes = \"fail\"\n", json!(3)),
                    ("[downloads]\nno_dupes = \"tag\"\n", json!(4)),
                ],
            ),
            (
                "history_retention_option",
                vec![
                    ("", json!("all")),
                    (
                        "[downloads]\nhistory_retention = \"days:7\"\n",
                        json!("days-delete"),
                    ),
                    (
                        "[downloads]\nhistory_retention = \"number:500\"\n",
                        json!("number-delete"),
                    ),
                ],
            ),
            (
                "history_retention_number",
                vec![
                    ("", json!(0)),
                    ("[downloads]\nhistory_retention = \"days:7\"\n", json!(7)),
                    (
                        "[downloads]\nhistory_retention = \"number:500\"\n",
                        json!(500),
                    ),
                ],
            ),
            (
                NOT_RECORDED,
                vec![
                    ("", json!(3)),
                    ("[downloads]\ndefault_pp = 1\n", json!(1)),
                    ("[downloads]\ndefault_pp = 0\n", json!(0)),
                ],
            ),
        ]
    }

    #[test]
    fn each_key_that_has_a_setting_changes_when_the_setting_does() {
        for (key, scenes) in cases() {
            for (settings, wanted) in scenes {
                let world = World::new(settings);
                assert_eq!(misc_of(&world, key), wanted, "{key} from {settings:?}");
            }
        }
    }

    #[test]
    fn the_folders_and_the_keys_are_what_the_request_was_judged_by() {
        let world = World::default();
        for (key, wanted) in [
            ("download_dir", json!("/data/incomplete")),
            ("complete_dir", json!("/data/complete")),
            ("admin_dir", json!("/data")),
            ("log_dir", json!("/data/logs")),
            ("api_key", json!(FULL)),
            ("nzb_key", json!(NZB)),
        ] {
            assert_eq!(misc_of(&world, key), wanted, "{key}");
        }
    }

    #[test]
    fn the_password_is_the_mask_when_one_is_set_and_nothing_when_none_is() {
        assert_eq!(misc_of(&World::default(), "password"), json!(""));
        let world = with_password();
        assert_eq!(misc_of(&world, "password"), json!("**********"));
        assert_eq!(misc_of(&world, "username"), json!(""));
    }

    #[test]
    fn every_key_the_table_takes_from_the_settings_has_a_case_here() {
        let mut covered: BTreeSet<&str> = cases().iter().map(|(key, _)| *key).collect();
        covered.extend([
            "download_dir",
            "complete_dir",
            "admin_dir",
            "log_dir",
            "api_key",
            "nzb_key",
            "password",
        ]);
        let mut wanted: BTreeSet<&str> = FROM_SETTINGS.into_iter().collect();
        wanted.insert(NOT_RECORDED);
        assert_eq!(covered, wanted);
    }
}

mod who_may_read_what {
    use super::*;

    fn without(mut value: Value, keys: &[&str]) -> Value {
        if let Some(misc) = value["config"]["misc"].as_object_mut() {
            for key in keys {
                misc.remove(*key);
            }
        }
        if let Some(servers) = value["config"]["servers"].as_array_mut() {
            for server in servers {
                if let Some(server) = server.as_object_mut() {
                    server.remove("password");
                }
            }
        }
        value
    }

    #[test]
    fn a_credential_below_the_full_key_sees_the_answer_without_the_keys_and_the_passwords() {
        let world = with_password();
        let full = config(&world, FULL_KEY, None, None);
        assert_eq!(full["config"]["misc"]["password"], json!("**********"));
        for level in [None, Some(KeyLevel::Nzb), Some(KeyLevel::Feed)] {
            let theirs = config(&world, level, None, None);
            assert_eq!(theirs, without(full.clone(), &SECRETS), "{level:?}");
            let body = text(&world, level, None, None);
            for secret in [FULL, NZB, FEED, "**********", "hunter2"] {
                assert!(!body.contains(secret), "{level:?} reads {secret}");
            }
            for secret in SECRETS {
                let one = config(&world, level, Some("misc"), Some(secret));
                assert_eq!(one, json!({"config": {}}), "{level:?} {secret}");
            }
        }
    }

    #[test]
    fn the_full_key_reads_both_keys_and_the_mask_and_never_a_server_password() {
        let world = with_password();
        let body = text(&world, FULL_KEY, None, None);
        assert!(body.contains(FULL) && body.contains(NZB));
        assert!(!body.contains("hunter2"), "{body}");
        assert!(!body.contains(FEED));
        let full = config(&world, FULL_KEY, Some("misc"), None);
        for secret in SECRETS {
            assert!(full["config"]["misc"].get(secret).is_some(), "{secret}");
        }
    }

    #[test]
    fn a_key_is_in_the_answer_once_for_the_full_key_and_never_below_it() {
        let world = with_password();
        for (level, keys) in [(FULL_KEY, 1), (None, 0), (Some(KeyLevel::Nzb), 0)] {
            for (section, secret) in [
                (None, FULL),
                (None, NZB),
                (Some("misc"), FULL),
                (Some("misc"), NZB),
            ] {
                let body = text(&world, level, section, None);
                assert_eq!(body.matches(secret).count(), keys, "{level:?} {section:?}");
            }
        }
    }
}
