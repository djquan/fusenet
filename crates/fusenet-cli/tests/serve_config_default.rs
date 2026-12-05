//! `set_config_default` against the running binary: what each keyword of the allowlist takes out
//! of a settings file that has comments, what `get_config` says of it afterwards, that a keyword
//! the allowlist refuses leaves the file byte for byte, that no other credential may ask, that a
//! reset is live and survives a restart, and that nothing a request gave is in an answer or the
//! log. What `set_config` writes is in `serve_config_misc.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::config_edit::{
    DOWNLOADS_CONFIG, HEADER, added_with, answer, call_with, changed, file, is, start_with,
};
use support::serve::Serve;

const TRUE: &str = r#"{"status":true}"#;
const NOT_ALLOWED: &str = r#"{"status":false,"error":"not allowed"}"#;

/// `set_config_default` for each keyword, as one request.
async fn default(serve: &Serve, keywords: &[&str]) -> String {
    let keywords: String = keywords.iter().map(|k| format!("&keyword={k}")).collect();
    answer(serve, &format!("mode=set_config_default{keywords}")).await
}

async fn set(serve: &Serve, keyword: &str, value: &str) -> String {
    answer(
        serve,
        &format!("mode=set_config&section=misc&keyword={keyword}&value={value}"),
    )
    .await
}

/// What `get_config` says of one `misc` keyword, as the text of the answer.
async fn misc(serve: &Serve, keyword: &str) -> String {
    answer(
        serve,
        &format!("mode=get_config&section=misc&keyword={keyword}"),
    )
    .await
}

fn shown(keyword: &str, value: &str) -> String {
    format!(r#"{{"config":{{"misc":{{"{keyword}":{value}}}}}}}"#)
}

fn lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

/// The comments around the lines that a reset takes out are still there.
fn assert_notes_kept(text: &str) {
    assert!(
        text.starts_with(HEADER)
            && text.contains("# where finished jobs go\n[downloads]")
            && text.contains("complete_dir = \"~/complete\"   # on the big disk"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_goes_back_to_what_a_file_that_does_not_say_has_and_the_file_loses_only_its_line()
{
    let serve = start_with("config-default", DOWNLOADS_CONFIG, 0).await;
    // The keyword, a value to set it to, what `get_config` says of it then and after the reset, and
    // the lines of the original file that the reset took out.
    let cases: [(&str, &str, &str, &str, &[&str]); 4] = [
        (
            "no_dupes",
            "3",
            "3",
            "0",
            &["no_dupes = \"pause\"              # the arrs retry"],
        ),
        ("download_free", "10G", "\"10737418240\"", "\"\"", &[]),
        ("bandwidth_max", "100M", "\"104857600\"", "\"\"", &[]),
        ("default_pp", "1", "1", "3", &[]),
    ];
    for (keyword, value, then, default_shown, original_lines) in cases {
        let before = file(&serve);
        assert_eq!(
            set(&serve, keyword, value).await,
            shown(keyword, then),
            "{keyword}"
        );
        assert_eq!(default(&serve, &[keyword]).await, TRUE, "{keyword}");
        assert_eq!(
            misc(&serve, keyword).await,
            shown(keyword, default_shown),
            "{keyword} is not at its default"
        );
        let after = file(&serve);
        if original_lines.is_empty() {
            assert_eq!(after, before, "{keyword}: set and reset leave no trace");
        } else {
            assert_eq!(
                changed(&before, &after),
                (lines(original_lines), vec![]),
                "{keyword}"
            );
        }
        assert_notes_kept(&after);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_the_three_names_of_the_retention_puts_it_back_to_all_and_takes_its_line_and_note_with_it()
 {
    let serve = start_with("config-default-retention", DOWNLOADS_CONFIG, 0).await;
    let original = file(&serve);
    assert_eq!(
        misc(&serve, "history_retention_option").await,
        shown("history_retention_option", "\"days-delete\"")
    );
    let mut reset = None;
    for keyword in [
        "history_retention_option",
        "history_retention_number",
        "history_retention",
    ] {
        if reset.is_some() {
            assert_eq!(
                set(&serve, "history_retention", "12d").await,
                shown("history_retention", "\"\"")
            );
        }
        assert_eq!(default(&serve, &[keyword]).await, TRUE, "{keyword}");
        assert_eq!(
            misc(&serve, "history_retention_option").await,
            shown("history_retention_option", "\"all\""),
            "{keyword}"
        );
        assert_eq!(
            misc(&serve, "history_retention_number").await,
            shown("history_retention_number", "0"),
            "{keyword}"
        );
        let after = file(&serve);
        match &reset {
            None => assert_eq!(
                changed(&original, &after),
                (
                    lines(&[
                        "# how long history stays",
                        "history_retention = \"days:30\"   # a month"
                    ]),
                    vec![]
                )
            ),
            Some(first) => assert_eq!(&after, first, "{keyword}"),
        }
        assert_notes_kept(&after);
        reset.get_or_insert(after);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_the_file_never_had_leaves_it_as_it_was_and_so_does_a_second_reset() {
    let serve = start_with("config-default-nothing", DOWNLOADS_CONFIG, 0).await;
    let before = file(&serve);
    for keyword in ["download_free", "bandwidth_max", "default_pp"] {
        assert_eq!(default(&serve, &[keyword]).await, TRUE, "{keyword}");
        assert_eq!(file(&serve), before, "{keyword}");
    }
    assert_eq!(
        default(&serve, &["no_dupes", "history_retention"]).await,
        TRUE
    );
    let reset = file(&serve);
    assert_ne!(reset, before);
    assert_eq!(
        default(&serve, &["no_dupes", "history_retention"]).await,
        TRUE
    );
    assert_eq!(file(&serve), reset);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_of_keywords_resets_all_of_them_in_one_write() {
    let serve = start_with("config-default-list", DOWNLOADS_CONFIG, 0).await;
    set(&serve, "default_pp", "0").await;
    set(&serve, "download_free", "5G").await;
    let before = file(&serve);
    assert_eq!(
        default(
            &serve,
            &[
                "no_dupes",
                "default_pp",
                "history_retention",
                "download_free"
            ]
        )
        .await,
        TRUE
    );
    let (removed, added) = changed(&before, &file(&serve));
    assert!(added.is_empty(), "{added:?}");
    let all = removed.join("\n");
    for gone in [
        "no_dupes",
        "default_pp",
        "history_retention",
        "download_free",
    ] {
        assert!(
            all.contains(gone),
            "{gone} is still there:\n{}",
            file(&serve)
        );
    }
    assert!(!file(&serve).contains("no_dupes"), "{}", file(&serve));
    for (keyword, default) in [
        ("no_dupes", "0"),
        ("default_pp", "3"),
        ("history_retention_option", "\"all\""),
        ("download_free", "\"\""),
    ] {
        assert_eq!(
            misc(&serve, keyword).await,
            shown(keyword, default),
            "{keyword}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyword_the_allowlist_refuses_leaves_the_file_byte_for_byte_and_so_does_a_list_with_one_in_it()
 {
    let serve = start_with("config-default-refused", DOWNLOADS_CONFIG, 0).await;
    let before = file(&serve);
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
        assert_eq!(default(&serve, &[keyword]).await, NOT_ALLOWED, "{keyword}");
        assert_eq!(file(&serve), before, "{keyword}");
        assert_eq!(
            default(&serve, &["no_dupes", keyword, "default_pp"]).await,
            NOT_ALLOWED,
            "{keyword} in a list"
        );
        assert_eq!(file(&serve), before, "{keyword} in a list");
    }
    assert_eq!(misc(&serve, "no_dupes").await, shown("no_dupes", "2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyword_that_names_nothing_of_this_server_is_taken_and_the_file_is_left_alone() {
    let serve = start_with("config-default-other", DOWNLOADS_CONFIG, 0).await;
    let before = file(&serve);
    for keyword in [
        "enable_tv_sorting",
        "no_such_key",
        "username",
        "log_level",
        "email_server",
        "quota_size",
        "watch_dir",
        "local_roots",
        "scripts_dir",
        "addurl_allowed_hosts",
        "feed_key",
        "No_Dupes",
        "NO_DUPES",
    ] {
        assert_eq!(default(&serve, &[keyword]).await, TRUE, "{keyword}");
        assert_eq!(file(&serve), before, "{keyword}");
    }
    assert_eq!(
        answer(&serve, "mode=set_config_default").await,
        TRUE,
        "no keyword"
    );
    assert_eq!(
        answer(
            &serve,
            "mode=set_config_default&keyword=no_dupes,default_pp"
        )
        .await,
        TRUE,
        "a comma is part of a name"
    );
    assert_eq!(file(&serve), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_full_key_may_ask() {
    let serve = start_with("config-default-keys", DOWNLOADS_CONFIG, 0).await;
    let before = file(&serve);
    for (name, body) in [
        (serve.key("nzb_key"), "API Key Incorrect"),
        (serve.key("feed_key"), "API Key Incorrect"),
        ("wrong".to_owned(), "API Key Incorrect"),
    ] {
        let response = call_with(&serve, "mode=set_config_default&keyword=no_dupes", &name).await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (403, body),
            "{name}"
        );
    }
    let response = serve
        .get("/api?mode=set_config_default&keyword=no_dupes&output=json")
        .await;
    assert_eq!(
        (response.status, response.text().as_str()),
        (403, "API Key Required")
    );
    assert_eq!(file(&serve), before);
    assert_eq!(misc(&serve, "no_dupes").await, shown("no_dupes", "2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_is_live_for_the_next_add() {
    let serve = start_with("config-default-live", DOWNLOADS_CONFIG, 0).await;
    set(&serve, "default_pp", "1").await;
    is(
        &added_with(&serve, "pp-one", "").await,
        ["*", "1", "Normal"],
    );
    default(&serve, &["default_pp"]).await;
    is(
        &added_with(&serve, "pp-reset", "").await,
        ["*", "3", "Normal"],
    );

    assert_eq!(set(&serve, "no_dupes", "1").await, shown("no_dupes", "1"));
    let (status, labels) = duplicate(&serve, "first").await;
    assert_eq!((status.as_str(), labels.len()), ("Queued", 0));
    let (status, labels) = duplicate(&serve, "second").await;
    assert_eq!(
        (status.as_str(), labels.as_slice()),
        ("Paused", ["ALTERNATIVE".to_owned()].as_slice())
    );
    default(&serve, &["no_dupes"]).await;
    let (status, labels) = duplicate(&serve, "third").await;
    assert_eq!((status.as_str(), labels.len()), ("Queued", 0));
}

/// Adds the same NZB under a new name, and says the slot's status and its labels without the
/// hold a server with no news server puts on every job.
async fn duplicate(serve: &Serve, name: &str) -> (String, Vec<String>) {
    use support::sab::{added, api, nzb, slot, upload};
    let bytes = nzb("duplicate-of-a-queued-job", None);
    let id = added(
        &upload(
            serve,
            &format!("mode=addfile&nzbname={name}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{name}.nzb"), &bytes)],
        )
        .await,
    );
    let queue = api(serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    let labels = slot
        .get("labels")
        .arr()
        .iter()
        .map(|label| label.str().to_owned())
        .filter(|label| !label.starts_with("HELD:"))
        .collect();
    (slot.get("status").str().to_owned(), labels)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_is_still_there_after_a_restart() {
    let mut serve = start_with("config-default-restart", DOWNLOADS_CONFIG, 0).await;
    set(&serve, "default_pp", "0").await;
    set(&serve, "download_free", "5G").await;
    default(&serve, &["no_dupes", "default_pp", "history_retention"]).await;
    let config = answer(&serve, "mode=get_config&section=misc").await;
    let text = file(&serve);
    serve.stop().await;
    serve.restart().await;
    assert_eq!(answer(&serve, "mode=get_config&section=misc").await, config);
    assert_eq!(file(&serve), text);
    for (keyword, value) in [
        ("no_dupes", "0"),
        ("default_pp", "3"),
        ("history_retention_option", "\"all\""),
        ("download_free", "\"5368709120\""),
    ] {
        assert_eq!(
            misc(&serve, keyword).await,
            shown(keyword, value),
            "{keyword}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_a_request_gave_is_in_an_answer_or_the_log() {
    let mut serve = start_with("config-default-log", DOWNLOADS_CONFIG, 1).await;
    let api_key = serve.key("api_key");
    let nzb_key = serve.key("nzb_key");
    let queries = [
        "mode=set_config_default&keyword=password&value=CANARY-ONE".to_owned(),
        "mode=set_config_default&keyword=no_dupes&value=CANARY-TWO".to_owned(),
        format!("mode=set_config_default&keyword={nzb_key}&value={api_key}"),
        "mode=set_config_default&keyword=CANARY-THREE&section=CANARY-FOUR".to_owned(),
        "mode=set_config_default&keyword=api_key&name=CANARY-FIVE&password=CANARY-SIX".to_owned(),
    ];
    for query in &queries {
        let text = answer(&serve, query).await;
        for secret in [&api_key, &nzb_key] {
            assert!(!text.contains(secret.as_str()), "{query}: {text}");
        }
        assert!(!text.contains("CANARY"), "{query}: {text}");
    }
    assert!(serve.stop().await.success());
    let log = serve.log();
    assert!(
        log.matches("request").count() >= queries.len(),
        "the debug log has the requests:\n{log}"
    );
    for secret in [&api_key, &nzb_key] {
        assert!(!log.contains(secret.as_str()), "a key is in the log");
    }
    assert!(
        !log.contains("CANARY-ONE") && !log.contains("CANARY-TWO"),
        "{log}"
    );
    assert!(!log.contains("CANARY-SIX"), "{log}");
}
