//! `set_config` and `del_config` as the mapping sees them: who may call them, which sections and
//! keywords the allowlist lets through (plan "SABnzbd API tiers", S-B12), and what a refusal says.
//! A request the allowlist takes is a `Need` the caller runs on the config writer; every other
//! one is answered here, with `{"status":false,"error":...}` and nothing of what it was given.
//! `set_config_default` is held to the same list: it resets only what `set_config` may write.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::StatusCode;
use fusenet_config::toml_edit::DocumentMut;
use fusenet_config::{HistoryRetention, Settings};
use fusenet_server::config_edit::apply;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Need, Plan, plan};
use sab_support::{Keys, World};

const NOT_ALLOWED: &str = r#"{"status":false,"error":"not allowed"}"#;
const INVALID: &str = r#"{"status":false,"error":"invalid value"}"#;
const NO_VALUE: &str = r#"{"status":false,"error":"expects one parameter"}"#;

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

/// The full key's plan for `query`.
fn full(query: &str) -> Plan {
    planned(query, Presented::Key(KeyLevel::Full))
}

/// What the mapping answers at once to `query`, for the full key.
fn answered(query: &str) -> String {
    match full(query) {
        Plan::Answer(answer) => {
            assert_eq!(answer.status(), StatusCode::OK, "{query}");
            String::from_utf8(answer.body().to_vec()).unwrap()
        }
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
    }
}

/// `query` is a change to run on the config writer, asked for with the full key.
fn allowed(query: &str) {
    match full(query) {
        Plan::Needs { level, .. } => assert_eq!(level, Some(KeyLevel::Full), "{query}"),
        Plan::Answer(answer) => panic!(
            "{query}: answered {}",
            String::from_utf8_lossy(answer.body())
        ),
    }
}

mod who_may_change_the_settings {
    use super::*;

    const REQUESTS: [&str; 4] = [
        "mode=set_config&section=categories&name=tv&pp=1",
        "mode=del_config&section=categories&keyword=tv",
        "mode=set_config_default&keyword=no_dupes",
        "mode=set_config_default",
    ];

    #[test]
    fn only_the_full_key_may() {
        for query in REQUESTS {
            allowed(query);
        }
    }

    #[test]
    fn no_key_a_wrong_key_the_nzb_key_and_the_feed_key_get_the_403_of_any_mode_of_the_full_key() {
        for query in REQUESTS {
            for (presented, body) in [
                (Presented::Nothing, "API Key Required"),
                (Presented::Wrong, "API Key Incorrect"),
                (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
                (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
            ] {
                let Plan::Answer(answer) = planned(query, presented) else {
                    panic!("{query}: needs something for {body}");
                };
                assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{query}");
                assert_eq!(answer.body(), body.as_bytes(), "{query}");
            }
        }
    }
}

mod categories {
    use super::*;

    #[test]
    fn a_category_is_named_by_name_or_by_keyword_and_takes_dir_pp_priority_and_newznab() {
        for query in [
            "mode=set_config&section=categories&name=movies&dir=movies&priority=-100&pp=3",
            "mode=set_config&section=categories&keyword=movies&dir=movies&priority=-100&pp=3",
            "mode=set_config&section=categories&name=movies",
            "mode=set_config&section=categories&name=movies&dir=a/b",
            "mode=set_config&section=categories&name=movies&dir=Show%20Name",
            "mode=set_config&section=categories&name=movies&dir=a.b/c..d/.hidden",
            "mode=set_config&section=categories&name=movies&newznab=2000,2040",
            "mode=set_config&section=categories&name=movies&newznab=",
            "mode=set_config&section=categories&name=*&pp=2&priority=1",
        ] {
            allowed(query);
        }
    }

    #[test]
    fn every_level_of_pp_and_every_priority_sabnzbd_gives_a_category_is_taken() {
        for pp in ["0", "1", "2", "3", "", " 2 ", "+1"] {
            allowed(&format!(
                "mode=set_config&section=categories&name=tv&pp={}",
                pp.replace(' ', "%20")
            ));
        }
        for priority in ["-100", "-1", "0", "1", "2"] {
            allowed(&format!(
                "mode=set_config&section=categories&name=tv&priority={priority}"
            ));
        }
    }

    #[test]
    fn a_category_is_deleted_by_its_keyword() {
        allowed("mode=del_config&section=categories&keyword=movies");
        allowed("mode=del_config&section=categories&keyword=Never%20Was");
    }

    #[test]
    fn the_first_of_a_repeated_parameter_counts() {
        allowed("mode=set_config&section=categories&name=tv&name=*&pp=1&pp=bad");
        assert_eq!(
            answered("mode=set_config&section=categories&name=tv&pp=bad&pp=1"),
            INVALID
        );
        allowed("mode=set_config&section=categories&keyword=tv&keyword=&name=");
        assert_eq!(
            answered("mode=set_config&section=categories&keyword=&keyword=tv&name="),
            NO_VALUE,
            "an empty keyword is as good as none, and the name behind it is empty too"
        );
        allowed("mode=set_config&section=categories&keyword=&name=tv");
    }

    #[test]
    fn a_section_that_is_not_categories_or_misc_is_not_allowed_in_either_mode() {
        for section in [
            "servers",
            "rss",
            "sorters",
            "logging",
            "ncenter",
            "special",
            "nothing",
            "Categories",
            "CATEGORIES",
            "category",
            "Misc",
            "MISC",
            " misc",
            "misc ",
            "",
        ] {
            for mode in ["set_config", "del_config"] {
                let query = format!("mode={mode}&section={section}&keyword=x&name=x&value=1");
                assert_eq!(answered(&query.replace(' ', "%20")), NOT_ALLOWED, "{query}");
            }
        }
        for query in [
            "mode=set_config&keyword=no_dupes&value=1",
            "mode=del_config",
        ] {
            assert_eq!(answered(query), NOT_ALLOWED, "{query}");
        }
    }

    #[test]
    fn the_only_section_del_config_takes_is_categories() {
        for query in [
            "mode=del_config&section=misc&keyword=no_dupes",
            "mode=del_config&section=servers&keyword=news",
            "mode=del_config&section=rss&keyword=feed",
            "mode=del_config&section=sorters&keyword=s",
        ] {
            assert_eq!(answered(query), NOT_ALLOWED, "{query}");
        }
    }

    #[test]
    fn the_default_category_is_never_deleted() {
        for keyword in ["*", "%2A"] {
            assert_eq!(
                answered(&format!(
                    "mode=del_config&section=categories&keyword={keyword}"
                )),
                NOT_ALLOWED
            );
        }
    }

    #[test]
    fn a_field_of_a_category_that_is_not_on_the_list_is_not_allowed_and_takes_the_rest_with_it() {
        for extra in [
            "script=post.sh",
            "script=Default",
            "script=None",
            "script=",
            "order=1",
            "order=",
            "newzbin=x",
            "newzbin=",
        ] {
            for base in [
                "mode=set_config&section=categories&name=tv",
                "mode=set_config&section=categories&name=tv&pp=1&dir=tv",
                "mode=set_config&section=categories&name=*&priority=1",
            ] {
                let query = format!("{base}&{extra}");
                assert_eq!(answered(&query), NOT_ALLOWED, "{query}");
            }
        }
    }

    #[test]
    fn the_allowlist_is_checked_before_the_name_and_the_values() {
        for query in [
            "mode=set_config&section=categories&script=x",
            "mode=set_config&section=categories&order=1&pp=x",
            "mode=set_config&section=categories&name=tv&script=x&pp=x&dir=..",
        ] {
            assert_eq!(answered(query), NOT_ALLOWED, "{query}");
        }
    }

    #[test]
    fn a_dir_that_is_not_a_plain_relative_path_is_an_invalid_value() {
        let long_segment = "x".repeat(256);
        let bad = [
            "..",
            "../x",
            "a/../b",
            "a/..",
            "x/..%2F..",
            ".",
            "./a",
            "a/./b",
            "a/.",
            "/",
            "/abs",
            "/abs/dir",
            "a//b",
            "a/",
            "//a",
            "",
            "a\\b",
            "C:\\x",
            "a%00b",
            "%00",
            "a%0Ab",
            "a%1Fb",
            "a%7Fb",
            &long_segment,
        ];
        for dir in bad {
            let query = format!("mode=set_config&section=categories&name=tv&dir={dir}");
            assert_eq!(answered(&query), INVALID, "dir={dir:?}");
        }
        let query = "mode=set_config&section=categories&name=*&dir=";
        assert_eq!(answered(query), INVALID, "{query}");
    }

    #[test]
    fn a_dir_of_plain_names_is_taken_whatever_the_names_hold() {
        let long_segment = "x".repeat(255);
        for dir in [
            "tv",
            "a/b/c",
            "Show%20Name",
            "a.b",
            "...",
            "..a",
            "a..",
            ".hidden",
            "%E3%83%86%E3%83%AC%E3%83%93",
            &long_segment,
        ] {
            allowed(&format!(
                "mode=set_config&section=categories&name=tv&dir={dir}"
            ));
        }
    }

    #[test]
    fn a_number_that_is_not_a_level_of_pp_or_a_priority_a_category_takes_is_an_invalid_value() {
        for query in [
            "mode=set_config&section=categories&name=tv&pp=4",
            "mode=set_config&section=categories&name=tv&pp=-1",
            "mode=set_config&section=categories&name=tv&pp=x",
            "mode=set_config&section=categories&name=tv&pp=1.5",
            "mode=set_config&section=categories&name=tv&pp=R",
            "mode=set_config&section=categories&name=tv&pp=99999999999999999999",
            "mode=set_config&section=categories&name=tv&priority=",
            "mode=set_config&section=categories&name=tv&priority=-2",
            "mode=set_config&section=categories&name=tv&priority=3",
            "mode=set_config&section=categories&name=tv&priority=-99",
            "mode=set_config&section=categories&name=tv&priority=high",
            "mode=set_config&section=categories&name=tv&priority=1.0",
            "mode=set_config&section=categories&name=tv&newznab=a",
            "mode=set_config&section=categories&name=tv&newznab=5000,,x",
            "mode=set_config&section=categories&name=tv&newznab=5000;5010",
            "mode=set_config&section=categories&name=tv&newznab=99999999999999999999",
        ] {
            assert_eq!(answered(query), INVALID, "{query}");
        }
    }

    #[test]
    fn a_request_with_no_category_to_change_or_delete_expects_one_parameter() {
        for query in [
            "mode=set_config&section=categories",
            "mode=set_config&section=categories&pp=1",
            "mode=set_config&section=categories&name=&keyword=&pp=1",
            "mode=del_config&section=categories",
            "mode=del_config&section=categories&keyword=",
            "mode=del_config&section=categories&name=tv",
        ] {
            assert_eq!(answered(query), NO_VALUE, "{query}");
        }
    }

    #[test]
    fn what_a_refusal_was_given_is_not_in_its_answer() {
        for query in [
            "mode=set_config&section=servers&keyword=news&host=hunter2.example.com&password=hunter2",
            "mode=set_config&section=misc&keyword=api_key&value=hunter2hunter2",
            "mode=set_config&section=categories&name=hunter2&script=hunter2",
            "mode=set_config&section=categories&name=tv&dir=../hunter2",
            "mode=set_config&section=categories&name=tv&pp=hunter2",
            "mode=del_config&section=hunter2&keyword=hunter2",
        ] {
            let body = answered(query);
            assert!(!body.contains("hunter2"), "{query}: {body}");
        }
    }
}

mod misc {
    use super::*;

    fn set(keyword: &str, value: &str) -> String {
        format!("mode=set_config&section=misc&keyword={keyword}&value={value}")
    }

    #[test]
    fn only_the_full_key_may_set_a_misc_keyword() {
        let query = set("no_dupes", "1");
        allowed(&query);
        for (presented, body) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            let Plan::Answer(answer) = planned(&query, presented) else {
                panic!("needs something for {body}");
            };
            assert_eq!(answer.status(), StatusCode::FORBIDDEN);
            assert_eq!(answer.body(), body.as_bytes());
        }
    }

    #[test]
    fn the_keywords_of_the_allowlist_take_the_values_sabnzbd_writes() {
        for (keyword, values) in [
            ("no_dupes", &["0", "1", "2", "3", "4", " 3 "][..]),
            (
                "history_retention_option",
                &["all", "days-delete", "number-delete"][..],
            ),
            (
                "history_retention_number",
                &["1", "30", "4294967295", " 7 "][..],
            ),
            ("history_retention", &["30d", "1d", "500", "1", " 9d "][..]),
            (
                "download_free",
                &[
                    "",
                    "0",
                    "10G",
                    "500M",
                    "1.5G",
                    "2048K",
                    "10g",
                    "10GB",
                    "10GiB",
                    "500MB",
                    "1073741824",
                    "  1G  ",
                ][..],
            ),
            (
                "bandwidth_max",
                &[
                    "",
                    "100M",
                    "1.5M",
                    "512K",
                    "10G",
                    "50MB/s",
                    "50MiB/s",
                    "100000000",
                ][..],
            ),
            ("default_pp", &["0", "1", "2", "3", " 2 "][..]),
        ] {
            for value in values {
                allowed(&set(keyword, &value.replace(' ', "%20")));
            }
        }
    }

    #[test]
    fn a_value_the_setting_does_not_take_is_an_invalid_value_that_does_not_repeat_it() {
        for (keyword, values) in [
            (
                "no_dupes",
                &[
                    "5",
                    "-1",
                    "9",
                    "x",
                    "",
                    "1.5",
                    "99999999999999999999",
                    "off",
                ][..],
            ),
            (
                "history_retention_option",
                &[
                    "",
                    "x",
                    "ALL",
                    "Days-Delete",
                    "all-archive",
                    "all-delete",
                    "days-archive",
                    "number-archive",
                    "days",
                    "number",
                    "days-delete ",
                ][..],
            ),
            (
                "history_retention_number",
                &["0", "-1", "x", "", "1.5", "4294967296", "1d"][..],
            ),
            (
                "history_retention",
                &[
                    "",
                    "0",
                    "-1",
                    "d",
                    "0d",
                    "x",
                    "1.5d",
                    "30D",
                    "30 days",
                    "4294967296d",
                    "4294967296",
                ][..],
            ),
            (
                "download_free",
                &["x", "-1", "10Gb", "10T", "1e3", "10 gigs", "1,5G", "G"][..],
            ),
            (
                "bandwidth_max",
                &["x", "0", "-1", "100Mbit", "10T", "50Mbps", "G"][..],
            ),
            (
                "default_pp",
                &["4", "-1", "x", "", "1.5", "R", "99999999999999999999"][..],
            ),
        ] {
            for value in values {
                let query = set(keyword, &value.replace(' ', "%20"));
                let body = answered(&query);
                assert_eq!(body, INVALID, "{query}");
            }
        }
    }

    #[test]
    fn an_allowed_keyword_with_no_value_expects_one_parameter() {
        for keyword in [
            "no_dupes",
            "history_retention_option",
            "history_retention_number",
            "history_retention",
            "download_free",
            "bandwidth_max",
            "default_pp",
        ] {
            let query = format!("mode=set_config&section=misc&keyword={keyword}");
            assert_eq!(answered(&query), NO_VALUE, "{query}");
        }
    }

    #[test]
    fn every_other_keyword_is_not_allowed_with_a_value_and_without() {
        for keyword in [
            "complete_dir",
            "download_dir",
            "work_dir",
            "scripts_dir",
            "script_dir",
            "local_roots",
            "watch_dir",
            "dirscan_dir",
            "admin_dir",
            "log_dir",
            "addurl_allowed_hosts",
            "api_key",
            "nzb_key",
            "feed_key",
            "prowlarr_api_key",
            "password",
            "username",
            "password_hash",
            "auth",
            "auth_header",
            "host",
            "port",
            "https_port",
            "html_login",
            "permissions",
            "url_base",
            "host_whitelist",
            "local_ranges",
            "trusted_proxies",
            "rate_limit",
            "speedlimit",
            "pre_check",
            "replace_spaces",
            "replace_dots",
            "no_such_key",
            "history_retention_foo",
            "history_retention_",
            "history",
            "download",
            "default",
            "pp",
            "tv_categories",
            "",
        ] {
            for query in [
                set(keyword, "1"),
                format!("mode=set_config&section=misc&keyword={keyword}"),
            ] {
                assert_eq!(answered(&query), NOT_ALLOWED, "{query}");
            }
        }
        assert_eq!(
            answered("mode=set_config&section=misc&value=1"),
            NOT_ALLOWED
        );
        assert_eq!(answered("mode=set_config&section=misc"), NOT_ALLOWED);
    }

    #[test]
    fn a_keyword_is_matched_exactly_so_another_case_or_a_space_is_not_allowed() {
        for keyword in [
            "No_Dupes",
            "NO_DUPES",
            "%20no_dupes",
            "no_dupes%20",
            "no_dupes%00",
            "History_Retention_Option",
            "DEFAULT_PP",
            "Download_Free",
            "bandwidth_MAX",
        ] {
            assert_eq!(answered(&set(keyword, "1")), NOT_ALLOWED, "{keyword}");
        }
    }

    #[test]
    fn the_first_of_a_repeated_keyword_or_value_counts() {
        allowed("mode=set_config&section=misc&keyword=no_dupes&keyword=api_key&value=1");
        assert_eq!(
            answered("mode=set_config&section=misc&keyword=api_key&keyword=no_dupes&value=1"),
            NOT_ALLOWED
        );
        allowed("mode=set_config&section=misc&keyword=no_dupes&value=1&value=9");
        assert_eq!(
            answered("mode=set_config&section=misc&keyword=no_dupes&value=9&value=1"),
            INVALID
        );
        allowed("mode=set_config&section=misc&section=servers&keyword=no_dupes&value=1");
        assert_eq!(
            answered("mode=set_config&section=servers&section=misc&keyword=no_dupes&value=1"),
            NOT_ALLOWED
        );
    }

    #[test]
    fn a_value_goes_with_the_keyword_so_a_field_that_means_another_setting_is_ignored() {
        allowed("mode=set_config&section=misc&keyword=no_dupes&value=1&script=x&dir=..&pp=x");
    }

    #[test]
    fn what_a_refusal_was_given_is_not_in_its_answer() {
        for query in [
            set("api_key", "hunter2hunter2"),
            set("download_dir", "/hunter2"),
            set("no_dupes", "hunter2"),
            set("history_retention", "hunter2"),
            set("download_free", "hunter2"),
            set("hunter2", "hunter2"),
        ] {
            let body = answered(&query);
            assert!(!body.contains("hunter2"), "{query}: {body}");
        }
    }
}

mod set_config_default {
    use super::*;

    /// A file with a comment of every kind and every setting that the API may write, and some
    /// that it may not.
    const FILE: &str = "\
# my notes
work_dir = \"/data/incomplete\"

[web]
url_base = \"/fusenet\"

# where finished jobs go
[downloads]
complete_dir = \"/data/complete\"   # the big disk
# how long
history_retention = \"days:30\"   # a month
no_dupes = \"pause\"   # the arrs
download_free = \"1073741824\"
bandwidth_max = \"100000000\"
default_pp = 1
watch_dir = \"/watch\"
scripts_dir = \"/scripts\"
local_roots = [\"/in\"]
";

    /// What the mapping makes of a request.
    #[derive(Debug, PartialEq, Eq)]
    enum Taken {
        /// A change for the config writer, and the file it makes of [`FILE`].
        Written(String),
        /// An answer at once, and nothing for the writer to do.
        Answered(String),
    }

    fn taken(query: &str) -> Taken {
        match full(query) {
            Plan::Needs {
                need: Need::EditConfig(change),
                level,
            } => {
                assert_eq!(level, Some(KeyLevel::Full), "{query}");
                let mut document: DocumentMut = FILE.parse().unwrap();
                apply(&mut document, HistoryRetention::Days(30), &change).unwrap();
                let after = document.to_string();
                Settings::parse(&after).unwrap_or_else(|error| panic!("{query}: {error}\n{after}"));
                Taken::Written(after)
            }
            Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
            Plan::Answer(answer) => {
                assert_eq!(answer.status(), StatusCode::OK, "{query}");
                Taken::Answered(String::from_utf8(answer.body().to_vec()).unwrap())
            }
        }
    }

    fn reset(keywords: &[&str]) -> String {
        let keywords: Vec<String> = keywords.iter().map(|k| format!("&keyword={k}")).collect();
        format!("mode=set_config_default{}", keywords.concat())
    }

    #[test]
    fn each_keyword_the_allowlist_has_takes_its_own_key_out_of_the_file_and_nothing_else() {
        let retention = "# how long\nhistory_retention = \"days:30\"   # a month\n";
        for (keyword, gone) in [
            ("no_dupes", "no_dupes = \"pause\"   # the arrs\n"),
            ("history_retention", retention),
            ("history_retention_option", retention),
            ("history_retention_number", retention),
            ("download_free", "download_free = \"1073741824\"\n"),
            ("bandwidth_max", "bandwidth_max = \"100000000\"\n"),
            ("default_pp", "default_pp = 1\n"),
        ] {
            assert!(FILE.contains(gone), "{keyword}");
            assert_eq!(
                taken(&reset(&[keyword])),
                Taken::Written(FILE.replacen(gone, "", 1)),
                "{keyword}"
            );
        }
    }

    #[test]
    fn a_repeated_keyword_is_a_list_and_each_of_them_is_reset_once() {
        let both = taken(&reset(&["no_dupes", "default_pp"]));
        let want = FILE
            .replacen("no_dupes = \"pause\"   # the arrs\n", "", 1)
            .replacen("default_pp = 1\n", "", 1);
        assert_eq!(both, Taken::Written(want));
        let kinds = taken(&reset(&[
            "history_retention",
            "history_retention_option",
            "history_retention_number",
            "history_retention",
        ]));
        let want = FILE.replacen(
            "# how long\nhistory_retention = \"days:30\"   # a month\n",
            "",
            1,
        );
        assert_eq!(kinds, Taken::Written(want));
    }

    #[test]
    fn a_comma_is_part_of_a_name_so_a_list_in_one_value_names_nothing() {
        for query in [
            "mode=set_config_default&keyword=no_dupes,default_pp",
            "mode=set_config_default&keyword=no_dupes%2Cdefault_pp",
            "mode=set_config_default&keyword=no_dupes%20default_pp",
        ] {
            assert_eq!(taken(query), Taken::Written(FILE.to_owned()), "{query}");
        }
    }

    #[test]
    fn a_keyword_that_is_no_setting_of_this_server_is_taken_and_changes_nothing() {
        for keyword in [
            "enable_tv_sorting",
            "no_such_key",
            "username",
            "tv_categories",
            "log_level",
            "max_art_tries",
            "email_server",
            "rss_rate",
            "quota_size",
            "schedlines",
            "ncenter_enable",
            "req_completion_rate",
            "watch_dir",
            "scripts_dir",
            "local_roots",
            "addurl_allowed_hosts",
            "feed_key",
            "work_dir",
            "",
            "No_Dupes",
            "NO_DUPES",
            "%20no_dupes",
            "no_dupes%20",
            "history_retention_foo",
        ] {
            assert_eq!(
                taken(&reset(&[keyword])),
                Taken::Written(FILE.to_owned()),
                "{keyword:?}"
            );
        }
    }

    #[test]
    fn no_keyword_and_an_empty_one_are_taken_and_change_nothing() {
        for query in [
            "mode=set_config_default",
            "mode=set_config_default&keyword=",
            "mode=set_config_default&value=3&name=no_dupes&section=misc",
        ] {
            assert_eq!(taken(query), Taken::Written(FILE.to_owned()), "{query}");
        }
    }

    #[test]
    fn a_setting_this_server_has_that_the_allowlist_does_not_is_not_allowed() {
        for keyword in [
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
            "host_whitelist",
            "bandwidth_perc",
        ] {
            assert_eq!(
                taken(&reset(&[keyword])),
                Taken::Answered(NOT_ALLOWED.to_owned()),
                "{keyword}"
            );
        }
    }

    #[test]
    fn one_refused_keyword_refuses_the_request_wherever_it_stands_and_resets_none_of_the_rest() {
        for keywords in [
            vec!["no_dupes", "password"],
            vec!["password", "no_dupes"],
            vec!["no_dupes", "enable_tv_sorting", "default_pp", "api_key"],
            vec!["api_key", "api_key"],
            vec!["download_free", "complete_dir", "bandwidth_max"],
        ] {
            assert_eq!(
                taken(&reset(&keywords)),
                Taken::Answered(NOT_ALLOWED.to_owned()),
                "{keywords:?}"
            );
        }
    }

    #[test]
    fn the_section_the_value_and_the_name_of_the_request_mean_nothing_to_it() {
        let want = Taken::Written(FILE.replacen("no_dupes = \"pause\"   # the arrs\n", "", 1));
        for query in [
            "mode=set_config_default&section=categories&keyword=no_dupes&value=3&name=tv",
            "mode=set_config_default&section=servers&keyword=no_dupes",
            "mode=set_config_default&section=misc&keyword=no_dupes&value=",
            "mode=set_config_default&keyword=no_dupes&output=xml",
        ] {
            assert_eq!(taken(query), want, "{query}");
        }
        assert_eq!(
            taken("mode=set_config_default&section=categories&keyword=tv"),
            Taken::Written(FILE.to_owned())
        );
        assert_eq!(
            taken("mode=set_config_default&section=misc&keyword=password&value=3"),
            Taken::Answered(NOT_ALLOWED.to_owned())
        );
    }

    #[test]
    fn an_answer_never_holds_what_the_request_gave() {
        for query in [
            "mode=set_config_default&keyword=password&value=hunter2&section=hunter2",
            "mode=set_config_default&keyword=hunter2&keyword=api_key&value=hunter2",
            "mode=set_config_default&keyword=api_key&name=hunter2&password=hunter2",
        ] {
            let Taken::Answered(body) = taken(query) else {
                panic!("{query}");
            };
            assert!(!body.contains("hunter2"), "{query}: {body}");
        }
    }
}
