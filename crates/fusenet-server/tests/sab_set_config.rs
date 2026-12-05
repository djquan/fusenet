//! `set_config` and `del_config` as the mapping sees them: who may call them, which sections and
//! keywords the allowlist lets through (plan "SABnzbd API tiers", S-B12), and what a refusal says.
//! A request the allowlist takes is a `Need` the caller runs on the config writer; every other
//! one is answered here, with `{"status":false,"error":...}` and nothing of what it was given.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::StatusCode;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Plan, plan};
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

    const REQUESTS: [&str; 2] = [
        "mode=set_config&section=categories&name=tv&pp=1",
        "mode=del_config&section=categories&keyword=tv",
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
