//! What the SABnzbd mapping answers for the M2 modes: `version`, `auth`, `get_config`,
//! `get_cats` and `fullstatus`, from a `Settings` and the facts around it. The recorded
//! fixtures check the shapes (`sab_conformance.rs`); these check the values, and who may read
//! a secret.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![recursion_limit = "256"]

mod sab_support;
mod support;

use axum::http::StatusCode;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{self, SabAnswer};
use sab_support::{FEED, FULL, Keys, NZB, PASSWORD, World};
use serde_json::{Value, json};

const FULL_KEY: Presented = Presented::Key(KeyLevel::Full);
const NZB_KEY: Presented = Presented::Key(KeyLevel::Nzb);

fn answer_for(world: &World, query: &str, presented: Presented) -> SabAnswer {
    let params = Params::from_query(Some(query));
    sab_support::answer(&params, presented, &Keys, &world.facts())
}

fn json_of(answer: &SabAnswer) -> Value {
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
    serde_json::from_slice(answer.body()).unwrap()
}

fn body(answer: &SabAnswer) -> &str {
    std::str::from_utf8(answer.body()).unwrap()
}

fn get(query: &str) -> Value {
    json_of(&answer_for(&World::default(), query, FULL_KEY))
}

mod gate {
    use super::*;

    #[test]
    fn version_and_auth_answer_with_no_key_and_with_a_wrong_one() {
        let world = World::default();
        for presented in [
            Presented::Nothing,
            Presented::Wrong,
            NZB_KEY,
            Presented::Key(KeyLevel::Feed),
        ] {
            for mode in ["version", "auth"] {
                let answer = answer_for(&world, &format!("mode={mode}"), presented);
                assert_eq!(answer.status(), StatusCode::OK, "{mode} {presented:?}");
            }
        }
    }

    #[test]
    fn a_full_mode_refuses_a_missing_key_a_wrong_key_and_the_nzb_key() {
        let world = World::default();
        for mode in [
            "get_config",
            "get_cats",
            "fullstatus",
            "status",
            "queue",
            "bogus",
            "",
        ] {
            for (presented, text) in [
                (Presented::Nothing, "API Key Required"),
                (Presented::Wrong, "API Key Incorrect"),
                (NZB_KEY, "API Key Incorrect"),
                (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
            ] {
                let answer = answer_for(&world, &format!("mode={mode}"), presented);
                assert_eq!(
                    answer.status(),
                    StatusCode::FORBIDDEN,
                    "{mode} {presented:?}"
                );
                assert_eq!(answer.content_type(), "text/html;charset=utf-8");
                assert_eq!(body(&answer), text, "{mode} {presented:?}");
            }
        }
    }

    #[test]
    fn the_refusal_is_plain_text_whatever_the_output() {
        let world = World::default();
        for output in ["json", "xml", "text"] {
            let answer = answer_for(
                &world,
                &format!("mode=get_cats&output={output}"),
                Presented::Wrong,
            );
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{output}");
            assert_eq!(body(&answer), "API Key Incorrect");
        }
    }

    #[test]
    fn an_unknown_blank_or_missing_mode_with_the_full_key_is_not_implemented() {
        for query in ["mode=bogus", "mode=", "apikey=x", "mode=qstatus"] {
            assert_eq!(
                get(query),
                json!({"status": false, "error": "not implemented"}),
                "{query}"
            );
        }
    }

    #[test]
    fn a_mode_that_is_not_built_yet_answers_not_implemented_after_the_key_check() {
        let world = World::default();
        let answer = answer_for(&world, "mode=rss_now", FULL_KEY);
        assert_eq!(
            json_of(&answer),
            json!({"status": false, "error": "not implemented"})
        );
        let answer = answer_for(&world, "mode=queue&name=delete&value=all", FULL_KEY);
        assert_eq!(
            json_of(&answer),
            json!({"status": false, "error": "not implemented"})
        );
        let answer = answer_for(&world, "mode=rss_now", Presented::Nothing);
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn a_priority_that_is_not_a_number_is_the_error_of_the_fixture() {
        assert_eq!(
            get("mode=queue&name=priority&value=SABnzbd_nzo_tkyrysbl&value2=high"),
            json!({"status": false, "error": "expects integer value"})
        );
    }

    #[test]
    fn output_xml_is_the_xml_of_the_json_for_every_mode_that_needs_nothing_of_the_store() {
        let world = World::default();
        for mode in [
            "version",
            "auth",
            "get_config",
            "get_cats",
            "fullstatus",
            "bogus",
        ] {
            let json = answer_for(&world, &format!("mode={mode}"), FULL_KEY);
            let xml = answer_for(&world, &format!("mode={mode}&output=xml"), FULL_KEY);
            assert_eq!(xml.status(), StatusCode::OK, "{mode}");
            assert_eq!(xml.content_type(), "text/xml;charset=utf-8", "{mode}");
            let root = support::xml::parse(xml.body()).unwrap_or_else(|e| panic!("{mode}: {e}"));
            let mut value = json_of(&json);
            if mode == "version" {
                value.as_object_mut().unwrap().remove("fusenet_version");
            }
            support::xml::is_document_of(&value, &root, false)
                .unwrap_or_else(|error| panic!("{mode}: {error}"));
        }
    }

    #[test]
    fn any_other_output_is_json() {
        for output in ["json", "text", "", "bogus", "XML"] {
            assert_eq!(
                get(&format!("mode=get_cats&output={output}")),
                json!({"categories": ["*", "tv", "movies", "music"]}),
                "{output}"
            );
        }
    }
}

mod version_and_auth {
    use super::*;

    #[test]
    fn version_is_4_5_0_with_fusenets_own_version_beside_it() {
        let world = World::default();
        for query in [
            "mode=version",
            "mode=version&output=json",
            "mode=version&key=x",
        ] {
            let answer = answer_for(&world, query, Presented::Nothing);
            assert_eq!(
                body(&answer),
                format!(
                    r#"{{"version":"4.5.0","fusenet_version":"{}"}}"#,
                    env!("CARGO_PKG_VERSION")
                ),
                "{query}"
            );
        }
    }

    #[test]
    fn the_version_is_a_numeric_dotted_string_clients_can_split() {
        let value = get("mode=version");
        let version = value["version"].as_str().unwrap();
        let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
        assert_eq!(parts, [4, 5, 0]);
    }

    #[test]
    fn auth_names_the_key_it_was_given() {
        for (key, expected) in [
            (FULL, "apikey"),
            (NZB, "nzbkey"),
            (FEED, "badkey"),
            ("wrong", "badkey"),
        ] {
            let world = World::default();
            let answer = answer_for(&world, &format!("mode=auth&key={key}"), Presented::Nothing);
            assert_eq!(json_of(&answer), json!({"auth": expected}), "key={key}");
        }
    }

    #[test]
    fn auth_with_no_key_or_an_empty_one_says_apikey_as_sabnzbd_does() {
        let world = World::default();
        for query in ["mode=auth", "mode=auth&key=", "mode=auth&apikey=wrong"] {
            let answer = answer_for(&world, query, Presented::Nothing);
            assert_eq!(json_of(&answer), json!({"auth": "apikey"}), "{query}");
        }
    }

    #[test]
    fn auth_reads_the_key_parameter_only() {
        let world = World::default();
        let answer = answer_for(
            &world,
            &format!("mode=auth&apikey={NZB}"),
            Presented::Nothing,
        );
        assert_eq!(json_of(&answer), json!({"auth": "apikey"}));
    }
}

mod categories {
    use super::*;

    #[test]
    fn get_cats_lists_the_default_first_and_the_rest_in_the_files_order() {
        assert_eq!(
            get("mode=get_cats"),
            json!({"categories": ["*", "tv", "movies", "music"]})
        );
    }

    #[test]
    fn the_default_category_is_there_when_the_file_has_no_category() {
        let world = World::new("[[server]]\nhost = \"h\"\n");
        let answer = answer_for(&world, "mode=get_cats", FULL_KEY);
        assert_eq!(json_of(&answer), json!({"categories": ["*"]}));
    }

    #[test]
    fn an_explicit_default_category_goes_first_wherever_the_file_puts_it() {
        let world = World::new(
            "[[category]]\nname = \"tv\"\n[[category]]\nname = \"*\"\n[[category]]\nname = \"b\"\n",
        );
        let answer = answer_for(&world, "mode=get_cats", FULL_KEY);
        assert_eq!(json_of(&answer), json!({"categories": ["*", "tv", "b"]}));
    }
}

mod config {
    use super::*;

    fn tv() -> Value {
        json!({"name": "tv", "order": 1, "pp": "2", "script": "post.sh", "dir": "tv",
               "newzbin": "", "priority": 1})
    }

    fn categories() -> Value {
        json!([
            {"name": "*", "order": 0, "pp": "3", "script": "Default", "dir": "",
             "newzbin": "", "priority": 0},
            tv(),
            {"name": "movies", "order": 2, "pp": "", "script": "Default", "dir": "movies",
             "newzbin": "", "priority": -100},
            {"name": "music", "order": 3, "pp": "0", "script": "Default", "dir": "/music",
             "newzbin": "", "priority": 2},
        ])
    }

    fn servers() -> Value {
        json!([
            {"name": "news", "displayname": "news", "host": "news.example.com", "port": 563,
             "username": "me", "password": "**********", "connections": 8, "ssl": 1,
             "enable": 1, "priority": 1},
            {"name": "backup", "displayname": "backup", "host": "backup.example.com",
             "port": 119, "username": "", "password": "", "connections": 2, "ssl": 0,
             "enable": 0, "priority": 3},
        ])
    }

    fn misc() -> Value {
        json!({
            "complete_dir": "/data/complete",
            "download_dir": "/data/incomplete",
            "history_retention": "",
            "history_retention_option": "days-delete",
            "history_retention_number": 30,
            "pre_check": 0,
            "api_key": FULL,
            "nzb_key": NZB,
            "url_base": "/fusenet",
            "no_dupes": 2,
            "replace_spaces": 0,
            "replace_dots": 0,
            "download_free": "",
            "bandwidth_max": "100000000",
            "default_pp": 3,
        })
    }

    /// `actual` has every key of `wanted` with its value, and may have more: the rest of the keys
    /// of `misc` are the table's (`sab_config_full.rs`).
    fn has_all(actual: &Value, wanted: &Value) {
        for (key, value) in wanted.as_object().unwrap() {
            assert_eq!(actual.get(key), Some(value), "{key}");
        }
    }

    #[test]
    fn with_no_section_it_is_every_section_and_misc_has_the_values_the_settings_give_it() {
        let value = get("mode=get_config");
        has_all(&value["config"]["misc"], &misc());
        assert_eq!(value["config"]["categories"], categories());
        assert_eq!(value["config"]["servers"], servers());
        assert_eq!(value["config"].as_object().unwrap().len(), 12);
    }

    #[test]
    fn a_keyword_with_no_section_changes_nothing() {
        assert_eq!(
            get("mode=get_config&keyword=api_key"),
            get("mode=get_config")
        );
    }

    #[test]
    fn misc_has_the_pinned_keys_and_never_the_category_lists_sonarr_cannot_read() {
        let value = get("mode=get_config&section=misc");
        has_all(&value["config"]["misc"], &misc());
        let misc = value["config"]["misc"].as_object().unwrap();
        for key in ["tv_categories", "movie_categories", "date_categories"] {
            assert!(!misc.contains_key(key), "{key}");
        }
    }

    #[test]
    fn a_misc_keyword_picks_one_key_and_keeps_its_type() {
        for (keyword, expected) in [
            ("api_key", json!(FULL)),
            ("nzb_key", json!(NZB)),
            ("history_retention_number", json!(30)),
            ("history_retention_option", json!("days-delete")),
            ("pre_check", json!(0)),
            ("no_dupes", json!(2)),
            ("url_base", json!("/fusenet")),
            ("complete_dir", json!("/data/complete")),
            ("download_dir", json!("/data/incomplete")),
            ("replace_spaces", json!(0)),
            ("replace_dots", json!(0)),
            ("history_retention", json!("")),
            ("download_free", json!("")),
            ("bandwidth_max", json!("100000000")),
            ("default_pp", json!(3)),
        ] {
            assert_eq!(
                get(&format!("mode=get_config&section=misc&keyword={keyword}")),
                json!({"config": {"misc": {keyword: expected}}}),
                "{keyword}"
            );
        }
    }

    #[test]
    fn an_unknown_keyword_an_unknown_section_and_a_keyword_in_the_wrong_case_are_empty() {
        for query in [
            "mode=get_config&section=misc&keyword=nope",
            "mode=get_config&section=misc&keyword=API_KEY",
            "mode=get_config&section=misc&keyword=Host",
            "mode=get_config&section=categories&keyword=TV",
            "mode=get_config&section=servers&keyword=NEWS",
            "mode=get_config&section=bogus",
            "mode=get_config&section=sorters",
            "mode=get_config&section=rss",
            "mode=get_config&section=Logging",
            "mode=get_config&section=Misc",
        ] {
            assert_eq!(get(query), json!({"config": {}}), "{query}");
        }
    }

    #[test]
    fn categories_are_in_order_with_the_default_first_and_every_field_set() {
        assert_eq!(
            get("mode=get_config&section=categories"),
            json!({"config": {"categories": categories()}})
        );
        assert_eq!(
            get("mode=get_config&section=categories&keyword=tv"),
            json!({"config": {"categories": [tv()]}})
        );
        assert_eq!(
            get("mode=get_config&section=categories&keyword=*"),
            json!({"config": {"categories": [categories()[0].clone()]}})
        );
    }

    #[test]
    fn no_category_dir_is_null_or_ends_in_a_star() {
        let value = get("mode=get_config&section=categories");
        for category in value["config"]["categories"].as_array().unwrap() {
            let dir = category["dir"].as_str().unwrap();
            assert!(!dir.ends_with('*'), "{category}");
        }
    }

    #[test]
    fn servers_list_every_server_with_a_masked_password() {
        assert_eq!(
            get("mode=get_config&section=servers"),
            json!({"config": {"servers": servers()}})
        );
        assert_eq!(
            get("mode=get_config&section=servers&keyword=backup"),
            json!({"config": {"servers": [servers()[1].clone()]}})
        );
        let all = body(&answer_for(&World::default(), "mode=get_config", FULL_KEY)).to_owned();
        assert!(!all.contains(PASSWORD));
    }

    #[test]
    fn with_no_server_the_servers_section_is_left_out_as_sabnzbd_leaves_it() {
        let world = World::new("[downloads]\ncomplete_dir = \"/data/complete\"\n");
        let value = json_of(&answer_for(&world, "mode=get_config", FULL_KEY));
        assert!(value["config"].get("servers").is_none());
        assert!(value["config"].get("misc").is_some());
        let value = json_of(&answer_for(
            &world,
            "mode=get_config&section=servers",
            FULL_KEY,
        ));
        assert_eq!(value, json!({"config": {}}));
    }

    #[test]
    fn the_default_category_comes_from_the_file_when_the_file_has_one() {
        let world = World::new(
            r#"
[downloads]
default_pp = 1
[[category]]
name = "tv"
[[category]]
name = "*"
pp = 2
priority = "low"
script = "all.sh"
[[category]]
name = "x"
"#,
        );
        let value = json_of(&answer_for(
            &world,
            "mode=get_config&section=categories",
            FULL_KEY,
        ));
        let list = value["config"]["categories"].as_array().unwrap();
        assert_eq!(
            list[0],
            json!({"name": "*", "order": 0, "pp": "2", "script": "all.sh", "dir": "",
                   "newzbin": "", "priority": -1})
        );
        assert_eq!(list[1]["name"], "tv");
        assert_eq!(list[1]["order"], 1);
        assert_eq!(list[2]["name"], "x");
        assert_eq!(list[2]["order"], 2);
    }

    #[test]
    fn a_default_category_with_no_pp_takes_the_default_pp_and_no_priority_means_normal() {
        let world = World::new("[downloads]\ndefault_pp = 1\n[[category]]\nname = \"*\"\n");
        let value = json_of(&answer_for(
            &world,
            "mode=get_config&section=categories",
            FULL_KEY,
        ));
        let first = &value["config"]["categories"][0];
        assert_eq!(first["pp"], "1");
        assert_eq!(first["priority"], 0);
    }

    #[test]
    fn every_priority_and_every_duplicate_rule_has_its_number() {
        for (priority, number) in [
            ("default", -100),
            ("low", -1),
            ("normal", 0),
            ("high", 1),
            ("force", 2),
        ] {
            let world = World::new(&format!(
                "[[category]]\nname = \"c\"\npriority = \"{priority}\"\n"
            ));
            let value = json_of(&answer_for(
                &world,
                "mode=get_config&section=categories&keyword=c",
                FULL_KEY,
            ));
            assert_eq!(
                value["config"]["categories"][0]["priority"], number,
                "{priority}"
            );
        }
        for (rule, number) in [
            ("off", 0),
            ("discard", 1),
            ("pause", 2),
            ("fail", 3),
            ("tag", 4),
        ] {
            let world = World::new(&format!("[downloads]\nno_dupes = \"{rule}\"\n"));
            let value = json_of(&answer_for(
                &world,
                "mode=get_config&section=misc&keyword=no_dupes",
                FULL_KEY,
            ));
            assert_eq!(value["config"]["misc"]["no_dupes"], number, "{rule}");
        }
    }

    #[test]
    fn history_retention_is_split_as_sonarr_reads_it() {
        for (setting, option, number) in [
            ("all", "all", 0),
            ("days:7", "days-delete", 7),
            ("number:50", "number-delete", 50),
        ] {
            let world = World::new(&format!("[downloads]\nhistory_retention = \"{setting}\"\n"));
            let value = json_of(&answer_for(
                &world,
                "mode=get_config&section=misc",
                FULL_KEY,
            ));
            let misc = &value["config"]["misc"];
            assert_eq!(misc["history_retention_option"], option, "{setting}");
            assert_eq!(misc["history_retention_number"], number, "{setting}");
            assert_eq!(misc["history_retention"], "", "{setting}");
        }
        let world = World::new("");
        let value = json_of(&answer_for(
            &world,
            "mode=get_config&section=misc",
            FULL_KEY,
        ));
        assert_eq!(value["config"]["misc"]["history_retention_option"], "all");
    }

    #[test]
    fn the_free_space_and_the_line_speed_are_whole_bytes_as_text_and_the_default_level_a_number() {
        for (downloads, free, max, pp) in [
            ("", "", "", 3),
            (
                "download_free = \"10GB\"\nbandwidth_max = \"50MB/s\"\ndefault_pp = 1\n",
                "10000000000",
                "50000000",
                1,
            ),
            (
                "download_free = \"1GiB\"\nbandwidth_max = \"1MiB/s\"\ndefault_pp = 0\n",
                "1073741824",
                "1048576",
                0,
            ),
            ("download_free = \"0\"\n", "0", "", 3),
        ] {
            let world = World::new(&format!("[downloads]\n{downloads}"));
            let value = json_of(&answer_for(
                &world,
                "mode=get_config&section=misc",
                FULL_KEY,
            ));
            let misc = &value["config"]["misc"];
            assert_eq!(misc["download_free"], free, "{downloads}");
            assert_eq!(misc["bandwidth_max"], max, "{downloads}");
            assert_eq!(misc["default_pp"], pp, "{downloads}");
        }
    }
}

mod secrets {
    use super::*;

    /// Every credential below the full key, and no key.
    const READERS: [Option<KeyLevel>; 3] = [Some(KeyLevel::Nzb), Some(KeyLevel::Feed), None];

    #[test]
    fn the_full_key_reads_the_keys_and_a_masked_password() {
        let world = World::default();
        let answer = sab::config::get_config(&world.facts(), Some(KeyLevel::Full), None, None);
        let text = body(&answer);
        assert!(text.contains(FULL) && text.contains(NZB));
        assert!(text.contains(r#""password":"**********""#));
        assert!(!text.contains(PASSWORD));
    }

    #[test]
    fn no_other_credential_reads_a_key_or_a_password_of_any_kind() {
        let world = World::default();
        for reader in READERS {
            let answer = sab::config::get_config(&world.facts(), reader, None, None);
            let text = body(&answer);
            for secret in [
                FULL,
                NZB,
                PASSWORD,
                "**********",
                "\"api_key\":",
                "\"nzb_key\":",
                "\"password\":",
            ] {
                assert!(!text.contains(secret), "{reader:?} sees {secret}");
            }
            let value: Value = serde_json::from_str(text).unwrap();
            assert!(
                value["config"]["misc"]["complete_dir"].is_string(),
                "{reader:?}"
            );
            assert_eq!(value["config"]["servers"][0]["host"], "news.example.com");
        }
    }

    #[test]
    fn asking_for_a_key_by_name_without_the_full_key_finds_nothing() {
        let world = World::default();
        for reader in READERS {
            for keyword in ["api_key", "nzb_key"] {
                let answer =
                    sab::config::get_config(&world.facts(), reader, Some("misc"), Some(keyword));
                assert_eq!(
                    json_of(&answer),
                    json!({"config": {}}),
                    "{reader:?} {keyword}"
                );
            }
        }
    }

    #[test]
    fn fullstatus_gives_the_api_key_to_the_full_key_only() {
        let world = World::default();
        let full = sab::status::full_status(&world.facts(), Some(KeyLevel::Full), true);
        assert_eq!(json_of(&full)["status"]["apikey"], FULL);
        for reader in READERS {
            let answer = sab::status::full_status(&world.facts(), reader, true);
            let text = body(&answer);
            for secret in [FULL, NZB, PASSWORD, "apikey"] {
                assert!(!text.contains(secret), "{reader:?} sees {secret}");
            }
            assert_eq!(json_of(&answer)["status"]["version"], "4.5.0");
        }
    }

    #[test]
    fn a_server_with_no_password_shows_none_and_not_a_mask() {
        let value = get("mode=get_config&section=servers&keyword=backup");
        assert_eq!(value["config"]["servers"][0]["password"], "");
    }
}

mod status {
    use super::*;

    fn expected(dashboard: bool) -> Value {
        let mut status = json!({
            "uptime": "4m",
            "color_scheme": "Auto",
            "confighelpuri": "",
            "pid": 4242,
            "active_lang": "en",
            "rtl": false,
            "my_lcldata": "/data",
            "my_home": "/data",
            "webdir": "",
            "url_base": "/fusenet",
            "windows": cfg!(windows),
            "macos": cfg!(target_os = "macos"),
            "power_options": false,
            "pp_pause_event": false,
            "apikey": FULL,
            "new_release": null,
            "new_rel_url": null,
            "version": "4.5.0",
            "paused": false,
            "pause_int": "0",
            "paused_all": false,
            "diskspace1": "44.49",
            "diskspace2": "0.00",
            "diskspace1_norm": "44.5 G",
            "diskspace2_norm": "600 K",
            "diskspacetotal1": "45.67",
            "diskspacetotal2": "3.00",
            "speedlimit": "25",
            "speedlimit_abs": "25000000",
            "have_warnings": "2",
            "finishaction": null,
            "quota": "0 B",
            "have_quota": false,
            "left_quota": "0 B",
            "cache_art": "0",
            "cache_size": "0 B",
            "logfile": "",
            "weblogfile": null,
            "loglevel": "1",
            "folders": [],
            "configfn": "/data/config.toml",
            "warnings": [
                {"type": "WARNING", "text": "a login failed", "time": 1_796_424_384,
                 "origin": "auth"},
                {"type": "ERROR", "text": "a disk is full", "time": 1_796_424_400,
                 "origin": "disk"},
            ],
            "delayed_assembler": 0,
            "loadavg": "",
            "pystone": 0,
            "downloaddir": "/data/incomplete",
            "downloaddirspeed": 0,
            "completedir": "/data/complete",
            "completedirspeed": 0,
            "internetbandwidth": 0,
            "servers": [
                {"servername": "news", "serveractive": true, "serveractiveconn": 0,
                 "servertotalconn": 8, "serverconnections": [], "serverssl": 1,
                 "serversslinfo": "", "serveripaddress": null, "servercanonname": null,
                 "serverwarning": "", "servererror": "", "serverpriority": 1,
                 "serveroptional": 0, "serverbps": "0"},
                {"servername": "backup", "serveractive": false, "serveractiveconn": 0,
                 "servertotalconn": 2, "serverconnections": [], "serverssl": 0,
                 "serversslinfo": "", "serveripaddress": null, "servercanonname": null,
                 "serverwarning": "", "servererror": "", "serverpriority": 3,
                 "serveroptional": 0, "serverbps": "0"},
            ],
        });
        if dashboard {
            let map = status.as_object_mut().unwrap();
            map.insert("active_socks5_proxy".into(), Value::Null);
            map.insert("localipv4".into(), json!(""));
            map.insert("publicipv4".into(), Value::Null);
            map.insert("ipv6".into(), json!(""));
            map.insert("dnslookup".into(), Value::Null);
        }
        json!({ "status": status })
    }

    #[test]
    fn fullstatus_is_built_from_the_settings_and_the_status_it_is_given() {
        assert_eq!(get("mode=fullstatus&skip_dashboard=1"), expected(false));
    }

    #[test]
    fn without_skip_dashboard_the_five_probe_fields_are_there() {
        assert_eq!(get("mode=fullstatus"), expected(true));
        assert_eq!(get("mode=fullstatus&skip_dashboard=0"), expected(true));
        assert_eq!(get("mode=fullstatus&skip_dashboard=true"), expected(true));
    }

    #[test]
    fn status_with_no_name_is_fullstatus() {
        assert_eq!(get("mode=status&skip_dashboard=1"), expected(false));
    }

    #[test]
    fn a_paused_downloader_and_no_limit_show_in_the_header() {
        let mut world = World::new("[[server]]\nhost = \"h\"\n");
        world.status.paused = true;
        let value = json_of(&answer_for(
            &world,
            "mode=fullstatus&skip_dashboard=1",
            FULL_KEY,
        ));
        let status = &value["status"];
        assert_eq!(status["paused"], true);
        assert_eq!(status["speedlimit"], "100");
        assert_eq!(status["speedlimit_abs"], "0");
        assert_eq!(status["have_warnings"], "2");
        assert_eq!(status["servers"][0]["servername"], "h");
        assert_eq!(status["servers"][0]["serverssl"], 1);
    }

    #[test]
    fn an_absolute_limit_with_no_bandwidth_max_is_a_full_percent() {
        let world = World::new("rate_limit = \"5MB/s\"\n[[server]]\nhost = \"h\"\n");
        let value = json_of(&answer_for(
            &world,
            "mode=fullstatus&skip_dashboard=1",
            FULL_KEY,
        ));
        assert_eq!(value["status"]["speedlimit"], "100");
        assert_eq!(value["status"]["speedlimit_abs"], "5000000");
    }

    #[test]
    fn the_percent_of_bandwidth_max_is_at_least_1_and_at_most_100() {
        for (rate, percent) in [
            ("50MB/s", "50"),
            ("1B", "1"),
            ("500MB/s", "100"),
            ("33MB/s", "33"),
        ] {
            let world = World::new(&format!(
                "rate_limit = \"{rate}\"\n[downloads]\nbandwidth_max = \"100MB/s\"\n[[server]]\nhost = \"h\"\n"
            ));
            let value = json_of(&answer_for(
                &world,
                "mode=fullstatus&skip_dashboard=1",
                FULL_KEY,
            ));
            assert_eq!(value["status"]["speedlimit"], percent, "{rate}");
        }
    }

    #[test]
    fn uptime_is_in_days_hours_or_minutes() {
        for (secs, text) in [(30, "0m"), (7_300, "2h"), (200_000, "2d")] {
            let mut world = World::default();
            world.status.uptime = std::time::Duration::from_secs(secs);
            let value = json_of(&answer_for(
                &world,
                "mode=fullstatus&skip_dashboard=1",
                FULL_KEY,
            ));
            assert_eq!(value["status"]["uptime"], text);
        }
    }

    #[test]
    fn the_number_looking_fields_are_strings_and_the_counters_are_numbers() {
        let value = get("mode=fullstatus&skip_dashboard=1");
        let status = value["status"].as_object().unwrap();
        for key in [
            "pause_int",
            "diskspace1",
            "diskspace2",
            "diskspace1_norm",
            "diskspace2_norm",
            "diskspacetotal1",
            "diskspacetotal2",
            "speedlimit",
            "speedlimit_abs",
            "have_warnings",
            "quota",
            "left_quota",
            "cache_art",
            "cache_size",
            "loglevel",
            "loadavg",
        ] {
            assert!(status[key].is_string(), "{key}");
        }
        for key in [
            "pid",
            "delayed_assembler",
            "pystone",
            "downloaddirspeed",
            "completedirspeed",
            "internetbandwidth",
        ] {
            assert!(status[key].is_number(), "{key}");
        }
    }
}
