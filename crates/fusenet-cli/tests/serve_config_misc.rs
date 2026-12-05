//! `set_config` of the misc keywords against the running binary: what each of `no_dupes`,
//! `history_retention*`, `download_free`, `bandwidth_max` and `default_pp` writes to the settings
//! file and nothing else of it, what a refusal leaves behind, that each is live for the next add,
//! and that an edit survives a restart, a file changed behind the server's back and a category
//! edit at the same time. The categories are in `serve_config_edit.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::arr::{Arr, Client};
use support::config_edit::{
    DOWNLOADS_CONFIG, HEADER, added_with, answer, changed, file, is, start, start_with,
};
use support::sab::{added, api, nzb, slot, upload};
use support::serve::{Req, Serve, send};

mod misc {
    use super::*;

    /// What `get_config` says of one `misc` keyword, as the text of the answer.
    async fn misc(serve: &Serve, keyword: &str) -> String {
        answer(
            serve,
            &format!("mode=get_config&section=misc&keyword={keyword}"),
        )
        .await
    }

    async fn set(serve: &Serve, keyword: &str, value: &str) -> String {
        answer(
            serve,
            &format!("mode=set_config&section=misc&keyword={keyword}&value={value}"),
        )
        .await
    }

    /// The keyword, the value sent, the value in the answer, the lines removed and the lines
    /// added.
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        &'static [&'static str],
        &'static [&'static str],
    );

    fn lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_keyword_changes_its_own_line_answers_as_get_config_shows_it_and_nothing_else_moves()
     {
        let serve = start_with("config-edit-misc", DOWNLOADS_CONFIG, 0).await;
        let cases: [Case; 20] = [
            (
                "no_dupes",
                "3",
                "3",
                &["no_dupes = \"pause\"              # the arrs retry"],
                &["no_dupes = \"fail\"              # the arrs retry"],
            ),
            (
                "no_dupes",
                "0",
                "0",
                &["no_dupes = \"fail\"              # the arrs retry"],
                &["no_dupes = \"off\"              # the arrs retry"],
            ),
            (
                "no_dupes",
                "4",
                "4",
                &["no_dupes = \"off\"              # the arrs retry"],
                &["no_dupes = \"tag\"              # the arrs retry"],
            ),
            (
                "no_dupes",
                "1",
                "1",
                &["no_dupes = \"tag\"              # the arrs retry"],
                &["no_dupes = \"discard\"              # the arrs retry"],
            ),
            ("no_dupes", "1", "1", &[], &[]),
            (
                "history_retention_option",
                "all",
                "\"all\"",
                &["history_retention = \"days:30\"   # a month"],
                &["history_retention = \"all\"   # a month"],
            ),
            (
                "history_retention",
                "30d",
                "\"\"",
                &["history_retention = \"all\"   # a month"],
                &["history_retention = \"days:30\"   # a month"],
            ),
            (
                "history_retention_number",
                "7",
                "7",
                &["history_retention = \"days:30\"   # a month"],
                &["history_retention = \"days:7\"   # a month"],
            ),
            (
                "history_retention_option",
                "number-delete",
                "\"number-delete\"",
                &["history_retention = \"days:7\"   # a month"],
                &["history_retention = \"number:7\"   # a month"],
            ),
            (
                "history_retention",
                "500",
                "\"\"",
                &["history_retention = \"number:7\"   # a month"],
                &["history_retention = \"number:500\"   # a month"],
            ),
            (
                "history_retention_option",
                "days-delete",
                "\"days-delete\"",
                &["history_retention = \"number:500\"   # a month"],
                &["history_retention = \"days:500\"   # a month"],
            ),
            (
                "download_free",
                "10G",
                "\"10737418240\"",
                &[],
                &["download_free = \"10737418240\""],
            ),
            (
                "download_free",
                "10GB",
                "\"10000000000\"",
                &["download_free = \"10737418240\""],
                &["download_free = \"10000000000\""],
            ),
            (
                "download_free",
                "",
                "\"\"",
                &["download_free = \"10000000000\""],
                &[],
            ),
            (
                "bandwidth_max",
                "100M",
                "\"104857600\"",
                &[],
                &["bandwidth_max = \"104857600\""],
            ),
            (
                "bandwidth_max",
                "50MB/s",
                "\"50000000\"",
                &["bandwidth_max = \"104857600\""],
                &["bandwidth_max = \"50000000\""],
            ),
            (
                "bandwidth_max",
                "",
                "\"\"",
                &["bandwidth_max = \"50000000\""],
                &[],
            ),
            ("default_pp", "1", "1", &[], &["default_pp = 1"]),
            (
                "default_pp",
                "0",
                "0",
                &["default_pp = 1"],
                &["default_pp = 0"],
            ),
            (
                "default_pp",
                "3",
                "3",
                &["default_pp = 0"],
                &["default_pp = 3"],
            ),
        ];
        for (keyword, value, shown, removed, added) in cases {
            let before = file(&serve);
            let text = set(&serve, keyword, value).await;
            assert_eq!(
                text,
                format!(r#"{{"config":{{"misc":{{"{keyword}":{shown}}}}}}}"#),
                "{keyword}={value}"
            );
            assert_eq!(misc(&serve, keyword).await, text, "{keyword}: get_config");
            let after = file(&serve);
            assert_eq!(
                changed(&before, &after),
                (lines(removed), lines(added)),
                "{keyword}={value}"
            );
            assert!(after.starts_with(HEADER) && after.contains("# how long history stays"));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_keyword_that_is_not_on_the_list_or_a_value_it_does_not_take_leaves_the_file_as_it_was()
     {
        let serve = start_with("config-edit-misc-refused", DOWNLOADS_CONFIG, 0).await;
        let before = file(&serve);
        let not_allowed = r#"{"status":false,"error":"not allowed"}"#;
        for keyword in [
            "no_such_key",
            "complete_dir",
            "download_dir",
            "scripts_dir",
            "local_roots",
            "watch_dir",
            "addurl_allowed_hosts",
            "api_key",
            "nzb_key",
            "feed_key",
            "password",
            "permissions",
            "url_base",
            "pre_check",
            "No_Dupes",
            "history_retention_foo",
        ] {
            for value in ["1", "/etc", "hunter2", ""] {
                assert_eq!(set(&serve, keyword, value).await, not_allowed, "{keyword}");
                assert_eq!(file(&serve), before, "{keyword}={value}");
            }
        }
        let invalid = r#"{"status":false,"error":"invalid value"}"#;
        for (keyword, value) in [
            ("no_dupes", "5"),
            ("no_dupes", "x"),
            ("no_dupes", "discard"),
            ("history_retention_option", "all-delete"),
            ("history_retention_option", "days-archive"),
            ("history_retention_number", "0"),
            ("history_retention_number", "x"),
            ("history_retention", "0"),
            ("history_retention", "x"),
            ("history_retention", "-1"),
            ("download_free", "x"),
            ("download_free", "10Gb"),
            ("bandwidth_max", "0"),
            ("bandwidth_max", "x"),
            ("default_pp", "4"),
            ("default_pp", ""),
        ] {
            assert_eq!(
                set(&serve, keyword, value).await,
                invalid,
                "{keyword}={value}"
            );
            assert_eq!(file(&serve), before, "{keyword}={value}");
        }
        assert_eq!(
            answer(&serve, "mode=set_config&section=misc&keyword=no_dupes").await,
            r#"{"status":false,"error":"expects one parameter"}"#
        );
        assert_eq!(file(&serve), before);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_count_has_nothing_to_hang_on_while_history_is_kept_for_ever_until_one_request_gives_both()
     {
        let serve = start("config-edit-retention", 0).await;
        let before = file(&serve);
        let invalid = r#"{"status":false,"error":"invalid value"}"#;
        for (keyword, value) in [
            ("history_retention_option", "days-delete"),
            ("history_retention_option", "number-delete"),
            ("history_retention_number", "5"),
        ] {
            assert_eq!(set(&serve, keyword, value).await, invalid, "{keyword}");
            assert_eq!(file(&serve), before, "{keyword}");
        }
        assert_eq!(
            set(&serve, "history_retention", "30d").await,
            r#"{"config":{"misc":{"history_retention":""}}}"#
        );
        assert_eq!(
            misc(&serve, "history_retention_option").await,
            r#"{"config":{"misc":{"history_retention_option":"days-delete"}}}"#
        );
        assert_eq!(
            misc(&serve, "history_retention_number").await,
            r#"{"config":{"misc":{"history_retention_number":30}}}"#
        );
        set(&serve, "history_retention_option", "all").await;
        assert_eq!(
            misc(&serve, "history_retention_number").await,
            r#"{"config":{"misc":{"history_retention_number":0}}}"#
        );
        assert_eq!(set(&serve, "history_retention_number", "9").await, invalid);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_dupes_default_pp_and_bandwidth_max_are_live_for_the_next_add_and_the_next_limit() {
        let serve = start("config-edit-misc-live", 0).await;
        let key = serve.key("nzb_key");
        let add = |name: &'static str| {
            let serve = &serve;
            let key = key.clone();
            async move {
                let bytes = nzb("duplicate-of-a-queued-job", None);
                let id = added(
                    &upload(
                        serve,
                        &format!("mode=addfile&nzbname={name}"),
                        &key,
                        &[("name", &format!("{name}.nzb"), &bytes)],
                    )
                    .await,
                );
                let queue = api(serve, "mode=queue", &serve.key("api_key")).await;
                let slot = slot(&queue, &id);
                // With no news server every job says it is held, whatever else it says.
                let labels: Vec<String> = slot
                    .get("labels")
                    .arr()
                    .iter()
                    .map(|label| label.str().to_owned())
                    .filter(|label| !label.starts_with("HELD:"))
                    .collect();
                (slot.get("status").str().to_owned(), labels)
            }
        };
        assert_eq!(add("first").await, ("Queued".to_owned(), vec![]));
        assert_eq!(add("second").await, ("Queued".to_owned(), vec![]));
        set(&serve, "no_dupes", "1").await;
        assert_eq!(
            add("third").await,
            ("Paused".to_owned(), vec!["ALTERNATIVE".to_owned()])
        );
        set(&serve, "no_dupes", "0").await;
        assert_eq!(add("fourth").await, ("Queued".to_owned(), vec![]));

        is(
            &added_with(&serve, "default-pp", "").await,
            ["*", "3", "Normal"],
        );
        set(&serve, "default_pp", "1").await;
        is(
            &added_with(&serve, "default-pp-one", "").await,
            ["*", "1", "Normal"],
        );
        is(
            &added_with(&serve, "default-pp-cat", "cat=tv").await,
            ["tv", "2", "High"],
        );

        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(queue.get("queue").get("speedlimit_abs").str(), "0");
        set(&serve, "bandwidth_max", "100M").await;
        answer(&serve, "mode=config&name=speedlimit&value=50").await;
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(queue.get("queue").get("speedlimit").str(), "50");
        assert_eq!(queue.get("queue").get("speedlimit_abs").str(), "52428800");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_arrs_check_of_the_retention_passes_after_the_option_is_set_to_all() {
        let serve = start_with("config-edit-misc-arr", DOWNLOADS_CONFIG, 0).await;
        let refused = Client::new(&serve, Arr::Sonarr).test().await.unwrap_err();
        assert!(refused.contains("history_retention_option"), "{refused}");
        set(&serve, "history_retention_option", "all").await;
        for arr in [Arr::Sonarr, Arr::Radarr, Arr::Lidarr] {
            Client::new(&serve, arr).test().await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_edits_are_still_there_after_a_restart() {
        let mut serve = start_with("config-edit-misc-restart", DOWNLOADS_CONFIG, 0).await;
        set(&serve, "no_dupes", "2").await;
        set(&serve, "history_retention", "12d").await;
        set(&serve, "download_free", "5G").await;
        set(&serve, "bandwidth_max", "20M").await;
        set(&serve, "default_pp", "0").await;
        let config = answer(&serve, "mode=get_config&section=misc").await;
        serve.stop().await;
        serve.restart().await;
        assert_eq!(answer(&serve, "mode=get_config&section=misc").await, config);
        for (keyword, shown) in [
            ("no_dupes", "2"),
            ("history_retention_number", "12"),
            ("download_free", "\"5368709120\""),
            ("bandwidth_max", "\"20971520\""),
            ("default_pp", "0"),
        ] {
            assert_eq!(
                misc(&serve, keyword).await,
                format!(r#"{{"config":{{"misc":{{"{keyword}":{shown}}}}}}}"#)
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_changed_behind_the_servers_back_refuses_a_misc_edit_until_it_is_read_again() {
        let serve = start_with("config-edit-misc-behind", DOWNLOADS_CONFIG, 0).await;
        let theirs = format!("{}\n# added by hand\n", file(&serve));
        std::fs::write(&serve.config, &theirs).unwrap();
        assert_eq!(
            set(&serve, "no_dupes", "1").await,
            r#"{"status":false,"error":"the settings file could not be written"}"#
        );
        assert_eq!(file(&serve), theirs);
        assert_eq!(serve.reload().await.status, 200);
        assert_eq!(
            set(&serve, "no_dupes", "1").await,
            r#"{"config":{"misc":{"no_dupes":1}}}"#
        );
        assert!(file(&serve).contains("# added by hand"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn misc_and_category_edits_at_once_all_land() {
        let serve = start_with("config-edit-mixed", DOWNLOADS_CONFIG, 0).await;
        let key = serve.key("api_key");
        let addr = serve.addr;
        let mut tasks = Vec::new();
        for n in 0..32 {
            let query = match n % 4 {
                0 => format!("mode=set_config&section=categories&name=mix{n:02}&pp=1"),
                1 => format!(
                    "mode=set_config&section=misc&keyword=default_pp&value={}",
                    n % 3
                ),
                2 => format!("mode=set_config&section=misc&keyword=download_free&value={n}M"),
                _ => format!(
                    "mode=set_config&section=misc&keyword=no_dupes&value={}",
                    n % 5
                ),
            };
            let path = format!("/api?{query}&apikey={key}&output=json");
            tasks.push(tokio::spawn(async move {
                send(addr, None, &Req::get(&path)).await
            }));
        }
        for task in tasks {
            let response = task.await.unwrap();
            assert!(
                response.text().starts_with(r#"{"config":"#),
                "{}",
                response.text()
            );
        }
        let text = file(&serve);
        assert_eq!(text.matches("name = \"mix").count(), 8);
        for key in ["default_pp = ", "download_free = ", "no_dupes = "] {
            assert_eq!(text.matches(key).count(), 1, "{key}\n{text}");
        }
        assert!(text.starts_with(HEADER) && text.contains("# how long history stays"));
    }
}
