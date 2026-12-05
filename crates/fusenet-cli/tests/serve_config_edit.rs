//! `set_config` and `del_config` against the running binary: what each allowed keyword writes to
//! the settings file and nothing else of it, what every refusal leaves behind (the file, byte for
//! byte), that two edits at once both land, that a file changed behind the server's back is
//! refused until a reload, and that the change is live at once and still there after a restart.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;

use support::arr::{Arr, Client};
use support::sab::{added, api, nzb, slot, upload};
use support::serve::{Opts, Req, Resp, Serve, send};

const HEADER: &str = "# my notes, kept\n";

/// A file with comments of every kind: above the file, above a table, above a key, and after a
/// value. `tv` has every key a category can have; `docs` has two.
const CONFIG: &str = "\
# my notes, kept
work_dir = \"~/incomplete\"

[web]
listen = \"{listen}\"

# where finished jobs go
[downloads]
complete_dir = \"~/complete\"   # on the big disk
addurl_allowed_hosts = [\"127.0.0.1\"]

# the category the arrs use
[[category]]
name = \"tv\"        # sonarr's
dir = \"tv\"
# unpack and repair
pp = 2               # keep this note
priority = \"high\"
newznab = [5000]

[[category]]
name = \"docs\"
dir = \"docs\"
";

/// A file whose `[downloads]` has every setting that `set_config` may write, with a comment
/// above one and after two.
const DOWNLOADS_CONFIG: &str = "\
# my notes, kept
work_dir = \"~/incomplete\"

[web]
listen = \"{listen}\"

# where finished jobs go
[downloads]
complete_dir = \"~/complete\"   # on the big disk
addurl_allowed_hosts = [\"127.0.0.1\"]
# how long history stays
history_retention = \"days:30\"   # a month
no_dupes = \"pause\"              # the arrs retry
";

async fn start(name: &str, verbose: u8) -> Serve {
    start_with(name, CONFIG, verbose).await
}

async fn start_with(name: &str, config: &str, verbose: u8) -> Serve {
    Serve::start(
        name,
        Opts {
            config: Some(config.to_owned()),
            verbose,
            ..Opts::default()
        },
    )
    .await
}

/// A call of the SABnzbd API with the full key.
async fn call(serve: &Serve, query: &str) -> Resp {
    call_with(serve, query, &serve.key("api_key")).await
}

async fn call_with(serve: &Serve, query: &str, key: &str) -> Resp {
    serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await
}

/// The answer to a call, which must be a 200.
async fn answer(serve: &Serve, query: &str) -> String {
    let response = call(serve, query).await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.text()
}

fn file(serve: &Serve) -> String {
    std::fs::read_to_string(&serve.config).unwrap()
}

/// The category names `get_cats` lists, the default first.
async fn cats(serve: &Serve) -> Vec<String> {
    let answer = api(serve, "mode=get_cats", &serve.key("api_key")).await;
    answer
        .get("categories")
        .arr()
        .iter()
        .map(|name| name.str().to_owned())
        .collect()
}

/// What `get_config` says of one category.
async fn category(serve: &Serve, name: &str) -> serde_json::Value {
    let text = answer(
        serve,
        &format!("mode=get_config&section=categories&keyword={name}"),
    )
    .await;
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["config"]["categories"][0].take()
}

/// The lines each side has that the other has not, once the lines the two files share at the
/// start and at the end are set aside, and blank lines are ignored. An edit in place is a line in
/// each; an added table is lines in `added` only.
fn changed(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
    let head = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let middle = |lines: &[&str]| -> Vec<String> {
        lines[head..lines.len() - tail]
            .iter()
            .filter(|line| !line.trim().is_empty())
            .map(|line| (*line).to_owned())
            .collect()
    };
    (middle(&before), middle(&after))
}

/// Adds an NZB with `query`, and says the slot it got as `(category, pp, priority)`.
async fn added_with(serve: &Serve, tag: &str, query: &str) -> (String, String, String) {
    let id = added(
        &upload(
            serve,
            &format!("mode=addfile&{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{tag}.nzb"), &nzb(tag, None))],
        )
        .await,
    );
    let queue = api(serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    (
        slot.get("cat").str().to_owned(),
        slot.get("unpackopts").str().to_owned(),
        slot.get("priority").str().to_owned(),
    )
}

fn is(found: &(String, String, String), want: [&str; 3]) {
    assert_eq!(
        [&found.0, &found.1, &found.2].map(String::as_str),
        want,
        "category, pp, priority"
    );
}

mod categories {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_category_is_appended_answered_as_get_config_shows_it_and_used_by_the_next_add() {
        let serve = start("config-edit-new", 0).await;
        let before = file(&serve);
        let order = cats(&serve).await.len();
        let text = answer(
            &serve,
            "mode=set_config&section=categories&name=anime&dir=shows/anime&priority=1&pp=1&newznab=5070,5080",
        )
        .await;
        assert_eq!(
            text,
            format!(
                r#"{{"config":{{"categories":[{{"name":"anime","order":{order},"pp":"1","script":"Default","dir":"shows/anime","newzbin":"","priority":1}}]}}}}"#
            )
        );
        let after = file(&serve);
        assert!(after.starts_with(HEADER));
        assert_eq!(
            changed(&before, &after),
            (
                vec![],
                vec![
                    "[[category]]".to_owned(),
                    "name = \"anime\"".to_owned(),
                    "dir = \"shows/anime\"".to_owned(),
                    "pp = 1".to_owned(),
                    "priority = \"high\"".to_owned(),
                    "newznab = [5070, 5080]".to_owned(),
                ]
            )
        );
        assert!(cats(&serve).await.contains(&"anime".to_owned()));
        is(
            &added_with(&serve, "anime", "cat=anime").await,
            ["anime", "1", "High"],
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_recorded_new_category_makes_one_that_shows_as_4_5_4_showed_it() {
        let serve = start("config-edit-recorded", 0).await;
        let text = answer(
            &serve,
            "mode=set_config&section=categories&name=books&dir=books&priority=-100&pp=3",
        )
        .await;
        let found: serde_json::Value = serde_json::from_str(&text).unwrap();
        let entry = &found["config"]["categories"][0];
        assert_eq!(entry["name"], "books");
        assert_eq!(entry["pp"], "3");
        assert_eq!(entry["script"], "Default");
        assert_eq!(entry["dir"], "books");
        assert_eq!(entry["newzbin"], "");
        assert_eq!(entry["priority"], -100);
        assert_eq!(category(&serve, "books").await, *entry);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_field_of_an_existing_category_changes_one_line_and_keeps_its_comments() {
        let serve = start("config-edit-field", 0).await;
        let cases: [(&str, &[&str], &[&str]); 6] = [
            (
                "pp=3",
                &["pp = 2               # keep this note"],
                &["pp = 3               # keep this note"],
            ),
            (
                "priority=-1",
                &["priority = \"high\""],
                &["priority = \"low\""],
            ),
            (
                "priority=-100",
                &["priority = \"low\""],
                &["priority = \"default\""],
            ),
            ("dir=shows/tv", &["dir = \"tv\""], &["dir = \"shows/tv\""]),
            (
                "newznab=5030,5040",
                &["newznab = [5000]"],
                &["newznab = [5030, 5040]"],
            ),
            (
                "pp=",
                &[
                    "# unpack and repair",
                    "pp = 3               # keep this note",
                ],
                &[],
            ),
        ];
        for (query, removed, added) in cases {
            let before = file(&serve);
            let text = answer(
                &serve,
                &format!("mode=set_config&section=categories&name=tv&{query}"),
            )
            .await;
            assert!(text.contains(r#""name":"tv""#), "{query}: {text}");
            let after = file(&serve);
            assert_eq!(
                changed(&before, &after),
                (
                    removed.iter().map(|line| (*line).to_owned()).collect(),
                    added.iter().map(|line| (*line).to_owned()).collect()
                ),
                "{query}"
            );
            assert!(after.starts_with(HEADER) && after.contains("# on the big disk"));
        }
        let tv = category(&serve, "tv").await;
        assert_eq!(tv["pp"], "", "no pp of its own: it takes `*`'s");
        assert_eq!(tv["priority"], -100);
        assert_eq!(tv["dir"], "shows/tv");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_in_another_case_is_the_category_that_is_there_and_never_a_second_one() {
        let serve = start("config-edit-case", 0).await;
        let before = file(&serve);
        let text = answer(&serve, "mode=set_config&section=categories&name=TV&pp=0").await;
        assert!(text.contains(r#""name":"tv""#), "{text}");
        let (removed, added) = changed(&before, &file(&serve));
        assert_eq!(
            (removed.len(), added.len()),
            (1, 1),
            "{removed:?} {added:?}"
        );
        assert_eq!(file(&serve).matches("name = \"tv\"").count(), 1);
        let names = cats(&serve).await;
        assert_eq!(names.iter().filter(|name| *name == "tv").count(), 1);

        let text = answer(&serve, "mode=set_config&section=categories&name=Podcasts").await;
        assert!(
            text.contains(r#""name":"podcasts""#),
            "SABnzbd lowercases: {text}"
        );
        assert!(file(&serve).contains("name = \"podcasts\""));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_default_category_gets_an_entry_of_its_own_for_pp_and_priority_and_jobs_follow_it()
    {
        let serve = start("config-edit-star", 0).await;
        assert!(!file(&serve).contains("name = \"*\""));
        let text = answer(
            &serve,
            "mode=set_config&section=categories&name=*&pp=1&priority=-1",
        )
        .await;
        assert_eq!(
            text,
            r#"{"config":{"categories":[{"name":"*","order":0,"pp":"1","script":"Default","dir":"","newzbin":"","priority":-1}]}}"#
        );
        assert!(file(&serve).contains("[[category]]\nname = \"*\"\npp = 1\npriority = \"low\"\n"));
        is(&added_with(&serve, "plain", "").await, ["*", "1", "Low"]);
        is(
            &added_with(&serve, "unknown", "cat=nosuchcategory").await,
            ["*", "1", "Low"],
        );
        answer(&serve, "mode=set_config&section=categories&name=*&pp=2").await;
        assert_eq!(file(&serve).matches("name = \"*\"").count(), 1);
        is(&added_with(&serve, "again", "").await, ["*", "2", "Low"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_category_is_deleted_with_its_table_and_deleting_what_is_not_there_is_true() {
        let serve = start("config-edit-delete", 0).await;
        let before = file(&serve);
        assert_eq!(
            answer(&serve, "mode=del_config&section=categories&keyword=docs").await,
            r#"{"status":true}"#
        );
        let after = file(&serve);
        let (mut removed, added) = changed(&before, &after);
        // Which of the identical `[[category]]` lines the diff calls removed is its own choice.
        removed.sort();
        assert_eq!(
            removed,
            ["[[category]]", "dir = \"docs\"", "name = \"docs\""]
        );
        assert!(added.is_empty(), "{added:?}");
        assert!(!after.contains("docs"));
        assert!(after.starts_with(HEADER) && after.contains("# the category the arrs use"));
        assert!(!cats(&serve).await.contains(&"docs".to_owned()));

        for keyword in ["docs", "never-was", "DOCS"] {
            assert_eq!(
                answer(
                    &serve,
                    &format!("mode=del_config&section=categories&keyword={keyword}")
                )
                .await,
                r#"{"status":true}"#
            );
            assert_eq!(file(&serve), after, "{keyword}");
        }
        assert_eq!(
            answer(&serve, "mode=del_config&section=categories&keyword=TV").await,
            r#"{"status":true}"#,
            "a name in another case is the same category"
        );
        assert!(!file(&serve).contains("name = \"tv\""));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_default_category_is_never_deleted() {
        let serve = start("config-edit-star-delete", 0).await;
        answer(&serve, "mode=set_config&section=categories&name=*&pp=1").await;
        let before = file(&serve);
        let text = answer(&serve, "mode=del_config&section=categories&keyword=*").await;
        assert_eq!(text, r#"{"status":false,"error":"not allowed"}"#);
        assert_eq!(file(&serve), before);
        assert_eq!(cats(&serve).await[0], "*");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_deleted_category_is_gone_for_the_next_add_and_a_new_one_is_there_for_it() {
        let serve = start("config-edit-live", 0).await;
        is(
            &added_with(&serve, "before", "cat=tv").await,
            ["tv", "2", "High"],
        );
        answer(&serve, "mode=del_config&section=categories&keyword=tv").await;
        is(
            &added_with(&serve, "after", "cat=tv").await,
            ["*", "3", "Normal"],
        );
        answer(
            &serve,
            "mode=set_config&section=categories&name=tv&pp=0&priority=2",
        )
        .await;
        is(
            &added_with(&serve, "back", "cat=tv").await,
            ["tv", "0", "Force"],
        );
        let config = answer(&serve, "mode=get_config&section=categories&keyword=tv").await;
        assert!(config.contains(r#""pp":"0""#) && config.contains(r#""priority":2"#));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_allowlist_leaves_out_is_not_allowed_and_the_file_is_the_same_byte_for_byte() {
        let serve = start("config-edit-refused", 0).await;
        let before = file(&serve);
        for query in [
            "mode=set_config&section=servers&keyword=news&host=news.example.com&port=563&password=hunter2",
            "mode=set_config&section=servers&keyword=unreachable.invalid&port=33597&host=127.0.0.1",
            "mode=set_config&section=rss&keyword=feed&uri=http://x",
            "mode=set_config&section=sorters&keyword=s",
            "mode=set_config&section=logging&keyword=max_log_size&value=1",
            "mode=set_config&section=categories&name=tv&script=post.sh",
            "mode=set_config&section=categories&name=tv&script=Default&pp=1",
            "mode=set_config&section=categories&name=new&order=1",
            "mode=set_config&section=categories&name=new&newzbin=x",
            "mode=set_config&section=Categories&name=tv&pp=1",
            "mode=set_config&section=categories&pp=1&script=x",
            "mode=del_config&section=servers&keyword=news",
            "mode=del_config&section=rss&keyword=feed",
            "mode=del_config&section=misc&keyword=no_dupes",
            "mode=del_config&section=categories&keyword=*",
            "mode=set_config",
            "mode=del_config",
        ] {
            let text = answer(&serve, query).await;
            assert_eq!(text, r#"{"status":false,"error":"not allowed"}"#, "{query}");
            assert_eq!(file(&serve), before, "{query}");
        }
        assert_eq!(
            answer(&serve, "mode=set_config&section=categories").await,
            r#"{"status":false,"error":"expects one parameter"}"#
        );
        assert_eq!(file(&serve), before);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_value_the_file_would_refuse_is_an_invalid_value_and_the_file_is_the_same_byte_for_byte()
     {
        let serve = start("config-edit-invalid", 0).await;
        let before = file(&serve);
        let long_name = "n".repeat(300);
        let sixty_five = "m".repeat(65);
        let long_dir_segment = "d".repeat(256);
        let mut queries: Vec<String> = [
            "dir=../x",
            "dir=/abs",
            "dir=a//b",
            "dir=.",
            "dir=..",
            "dir=./a",
            "dir=a/./b",
            "dir=a/../b",
            "dir=a/",
            "dir=",
            "dir=a%00b",
            "dir=a%5Cb",
            "pp=4",
            "pp=-1",
            "pp=x",
            "priority=3",
            "priority=-2",
            "priority=",
            "priority=high",
            "newznab=5",
            "newznab=1000000",
            "newznab=x",
            "newznab=5000,,6000x",
        ]
        .iter()
        .map(|field| format!("mode=set_config&section=categories&name=tv&{field}"))
        .collect();
        queries.push(format!(
            "mode=set_config&section=categories&name=tv&dir={long_dir_segment}"
        ));
        for name in [
            long_name.as_str(),
            sixty_five.as_str(),
            "a%00b",
            "a%2Fb",
            "a%5Cb",
            "%20lead",
            "trail%20",
            "..",
            ".",
            "a%0Ab",
        ] {
            queries.push(format!(
                "mode=set_config&section=categories&name={name}&pp=1"
            ));
            queries.push(format!("mode=set_config&section=categories&name={name}"));
        }
        for query in queries {
            let response = call(&serve, &query).await;
            assert_eq!(response.status, 200, "{query}");
            let text = response.text();
            assert_eq!(
                text, r#"{"status":false,"error":"invalid value"}"#,
                "{query}"
            );
            assert_eq!(file(&serve), before, "{query}");
        }
        let names: BTreeSet<String> = cats(&serve).await.into_iter().collect();
        assert_eq!(
            names,
            ["*", "tv", "docs", "movies", "music"]
                .iter()
                .map(|name| (*name).to_owned())
                .collect()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_64_character_name_and_a_255_byte_dir_segment_are_taken() {
        let serve = start("config-edit-limits", 0).await;
        let name = "n".repeat(64);
        let segment = "d".repeat(255);
        answer(
            &serve,
            &format!("mode=set_config&section=categories&name={name}&dir={segment}/{segment}"),
        )
        .await;
        assert!(cats(&serve).await.contains(&name));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_nzb_key_the_feed_key_no_key_and_a_wrong_key_change_nothing() {
        let serve = start("config-edit-keys", 0).await;
        let before = file(&serve);
        let nzb_key = serve.key("nzb_key");
        let feed_key = serve.key("feed_key");
        for query in [
            "mode=set_config&section=categories&name=tv&pp=0",
            "mode=del_config&section=categories&keyword=tv",
        ] {
            for (key, body) in [
                (nzb_key.as_str(), "API Key Incorrect"),
                (feed_key.as_str(), "API Key Incorrect"),
                ("wrong", "API Key Incorrect"),
            ] {
                let response = call_with(&serve, query, key).await;
                assert_eq!(response.status, 403, "{query}");
                assert_eq!(response.text(), body, "{query}");
            }
            let response = serve.get(&format!("/api?{query}&output=json")).await;
            assert_eq!(
                (response.status, response.text()),
                (403, "API Key Required".to_owned())
            );
            assert_eq!(file(&serve), before, "{query}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thirty_two_edits_at_once_all_land_and_the_comments_survive() {
        let serve = start("config-edit-concurrent", 0).await;
        let key = serve.key("api_key");
        let addr = serve.addr;
        let mut tasks = Vec::new();
        for n in 0..32 {
            let path = format!(
                "/api?mode=set_config&section=categories&name=cat{n:02}&dir=d{n:02}&pp={}&apikey={key}&output=json",
                n % 4
            );
            tasks.push(tokio::spawn(async move {
                send(addr, None, &Req::get(&path)).await
            }));
        }
        for task in tasks {
            let response = task.await.unwrap();
            assert_eq!(response.status, 200);
            assert!(
                response.text().starts_with(r#"{"config":"#),
                "{}",
                response.text()
            );
        }
        let names = cats(&serve).await;
        for n in 0..32 {
            assert!(names.contains(&format!("cat{n:02}")), "cat{n:02}");
        }
        let text = file(&serve);
        assert_eq!(text.matches("name = \"cat").count(), 32);
        assert!(text.starts_with(HEADER) && text.contains("# on the big disk"));
        assert!(text.contains("pp = 2               # keep this note"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_changed_behind_the_servers_back_is_refused_until_it_is_read_again() {
        let serve = start("config-edit-behind", 0).await;
        let mine = file(&serve);
        let theirs = format!("{mine}\n# added by hand\n");
        std::fs::write(&serve.config, &theirs).unwrap();
        for query in [
            "mode=set_config&section=categories&name=tv&pp=0",
            "mode=del_config&section=categories&keyword=docs",
            "mode=set_config&section=categories&name=fresh",
        ] {
            assert_eq!(
                answer(&serve, query).await,
                r#"{"status":false,"error":"the settings file could not be written"}"#,
                "{query}"
            );
            assert_eq!(file(&serve), theirs, "{query}");
        }
        assert_eq!(serve.reload().await.status, 200);
        let text = answer(&serve, "mode=set_config&section=categories&name=tv&pp=0").await;
        assert!(text.contains(r#""pp":"0""#), "{text}");
        let after = file(&serve);
        assert!(after.contains("# added by hand"), "their edit is kept");
        assert!(after.contains("pp = 0               # keep this note"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_is_still_there_after_a_restart() {
        let mut serve = start("config-edit-restart", 0).await;
        answer(
            &serve,
            "mode=set_config&section=categories&name=kept&dir=kept&pp=1&priority=2",
        )
        .await;
        answer(&serve, "mode=del_config&section=categories&keyword=docs").await;
        let before = category(&serve, "kept").await;
        serve.stop().await;
        serve.restart().await;
        let names = cats(&serve).await;
        assert!(names.contains(&"kept".to_owned()));
        assert!(!names.contains(&"docs".to_owned()));
        assert_eq!(category(&serve, "kept").await, before);
        is(
            &added_with(&serve, "kept", "cat=kept").await,
            ["kept", "1", "Force"],
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_arrs_category_check_still_passes_after_the_category_is_set_and_a_new_one_is_found()
    {
        let serve = start("config-edit-arr", 0).await;
        for arr in [Arr::Sonarr, Arr::Radarr, Arr::Lidarr] {
            Client::new(&serve, arr).test().await.unwrap();
        }
        answer(
            &serve,
            "mode=set_config&section=categories&name=tv&dir=series/tv&pp=3&priority=-100",
        )
        .await;
        answer(
            &serve,
            "mode=set_config&section=categories&name=movies&dir=films&pp=2",
        )
        .await;
        answer(&serve, "mode=set_config&section=categories&name=music&pp=1").await;
        for arr in [Arr::Sonarr, Arr::Radarr, Arr::Lidarr] {
            Client::new(&serve, arr).test().await.unwrap();
        }
        let config = answer(&serve, "mode=get_config").await;
        assert!(config.contains(r#""dir":"series/tv""#), "{config}");
        answer(&serve, "mode=del_config&section=categories&keyword=movies").await;
        let refused = Client::new(&serve, Arr::Radarr).test().await.unwrap_err();
        assert!(refused.contains("movies"), "{refused}");
        answer(&serve, "mode=set_config&section=categories&name=movies").await;
        Client::new(&serve, Arr::Radarr).test().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_refusal_was_given_is_not_in_its_answer_or_the_log() {
        let mut serve = start("config-edit-log", 1).await;
        let api_key = serve.key("api_key");
        let nzb_key = serve.key("nzb_key");
        let queries = [
            format!("mode=set_config&section=servers&keyword=news&password={nzb_key}"),
            format!("mode=set_config&section=misc&keyword=api_key&value={nzb_key}"),
            format!("mode=set_config&section=misc&keyword=nzb_key&value={api_key}"),
            format!("mode=set_config&section=categories&name={api_key}&script=x"),
            "mode=set_config&section=categories&name=tv&newznab=777".to_owned(),
            "mode=set_config&section=categories&name=tv&dir=../etc".to_owned(),
        ];
        for query in &queries {
            let text = answer(&serve, query).await;
            for secret in [&api_key, &nzb_key] {
                assert!(!text.contains(secret.as_str()), "{query}: {text}");
            }
            assert!(!text.contains("777") && !text.contains("etc"), "{text}");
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
            !log.contains("it must be"),
            "the settings' own refusal is not copied into the log:\n{log}"
        );
    }
}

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
