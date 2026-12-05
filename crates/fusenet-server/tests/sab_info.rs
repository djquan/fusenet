//! `get_scripts`, `translate` and `warnings`, as `_api_get_scripts`, `_api_translate` and
//! `_api_warnings` of SABnzbd 4.5.4 answer them. The shapes are `get_scripts`, `translate_ping`
//! and `warnings` of `fixtures/sabnzbd-api/`; the values are the source's, where a recording has
//! none to give: an empty `value` is translated to the empty text, and `name=clear` answers with
//! a bare status because `GUIHandler.clear()` hands `report()` no data.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::sab_support;

use common::TempDir;
use fusenet_server::domain::Timestamp;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::read;
use fusenet_server::http::sab::{
    self, Need, Plan, SabAnswer, SabError, SabParams, SabRequest, Warning, WarningKind, info,
};
use fusenet_server::store::{DataDirLock, Store};
use sab_support::{Keys, World};
use serde_json::{Value, json};

const FULL_KEY: Presented = Presented::Key(KeyLevel::Full);

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

fn plan(query: &str) -> Plan {
    let world = World::default();
    sab::plan(
        &Params::from_query(Some(query)),
        FULL_KEY,
        &Keys,
        &world.facts(),
    )
}

fn json_of(answer: &SabAnswer) -> Value {
    assert_eq!(answer.status(), axum::http::StatusCode::OK);
    assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
    serde_json::from_slice(answer.body()).unwrap()
}

fn answered(query: &str) -> Value {
    match plan(query) {
        Plan::Answer(answer) => json_of(&answer),
        Plan::Needs { need, .. } => panic!("{query} needs the store: {need:?}"),
    }
}

fn open(dir: &TempDir) -> Store {
    Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap()
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(secs)
}

mod translate {
    use super::*;

    #[test]
    fn the_text_comes_back_because_the_only_language_is_english() {
        assert_eq!(
            answered("mode=translate&value=ping"),
            json!({"value": "ping"})
        );
        assert_eq!(
            answered("mode=translate&value=Verifying%20%E2%9C%93%20na%C3%AFve%20%26%20more"),
            json!({"value": "Verifying ✓ naïve & more"})
        );
        assert_eq!(
            answered("mode=translate&value=%3Cb%3E%22quoted%22%3C%2Fb%3E"),
            json!({"value": "<b>\"quoted\"</b>"}),
            "nothing is escaped or interpreted"
        );
    }

    #[test]
    fn a_missing_or_empty_value_is_the_empty_text_and_no_error() {
        for query in [
            "mode=translate",
            "mode=translate&value=",
            "mode=translate&name=x",
        ] {
            assert_eq!(answered(query), json!({"value": ""}), "{query}");
        }
    }

    #[test]
    fn the_first_of_a_repeated_value_counts() {
        assert_eq!(
            answered("mode=translate&value=one&value=two"),
            json!({"value": "one"})
        );
    }

    #[test]
    fn only_the_full_key_translates() {
        let world = World::default();
        for (presented, text) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
        ] {
            let params = Params::from_query(Some("mode=translate&value=ping"));
            let Plan::Answer(answer) = sab::plan(&params, presented, &Keys, &world.facts()) else {
                panic!("a refusal needs nothing");
            };
            assert_eq!(answer.status(), axum::http::StatusCode::FORBIDDEN);
            assert_eq!(std::str::from_utf8(answer.body()).unwrap(), text);
        }
    }
}

mod scripts {
    use fusenet_server::domain::ScriptName;

    use super::*;

    fn names(list: &[&str]) -> Vec<ScriptName> {
        list.iter()
            .map(|name| ScriptName::new(name).unwrap())
            .collect()
    }

    #[test]
    fn get_scripts_needs_a_listing_of_the_folder_whatever_else_it_says() {
        for query in ["mode=get_scripts", "mode=get_scripts&name=x&value=y"] {
            assert!(
                matches!(
                    plan(query),
                    Plan::Needs {
                        need: Need::Scripts,
                        ..
                    }
                ),
                "{query}"
            );
        }
    }

    #[test]
    fn with_no_folder_to_read_the_list_is_empty_as_the_recording_has_it() {
        assert_eq!(json_of(&info::scripts(None)), json!({"scripts": []}));
    }

    #[test]
    fn a_folder_that_was_read_lists_none_first_then_the_scripts_in_order() {
        assert_eq!(
            json_of(&info::scripts(Some(&[]))),
            json!({"scripts": ["None"]})
        );
        assert_eq!(
            json_of(&info::scripts(Some(&names(&["a.sh", "B.py", "c"])))),
            json!({"scripts": ["None", "a.sh", "B.py", "c"]})
        );
    }
}

mod warnings {
    use super::*;

    fn warning(text: &str, time: i64, origin: &str) -> Warning {
        Warning {
            kind: WarningKind::Warning,
            text: text.to_owned(),
            time,
            origin: origin.to_owned(),
        }
    }

    #[test]
    fn no_name_and_show_list_and_clear_clears() {
        for query in [
            "mode=warnings",
            "mode=warnings&name=",
            "mode=warnings&name=show",
        ] {
            assert_eq!(
                request(query),
                SabRequest::Warnings { clear: false },
                "{query}"
            );
            assert!(
                matches!(
                    plan(query),
                    Plan::Needs {
                        need: Need::Warnings { clear: false },
                        ..
                    }
                ),
                "{query}"
            );
        }
        assert_eq!(
            request("mode=warnings&name=clear"),
            SabRequest::Warnings { clear: true }
        );
        assert!(matches!(
            plan("mode=warnings&name=clear"),
            Plan::Needs {
                need: Need::Warnings { clear: true },
                ..
            }
        ));
    }

    #[test]
    fn any_other_name_is_not_implemented_as_in_4_5_4() {
        for name in ["Clear", "CLEAR", "delete", "all"] {
            assert_eq!(
                request(&format!("mode=warnings&name={name}")),
                SabRequest::Error(SabError::NotImplemented),
                "{name}"
            );
        }
    }

    #[test]
    fn an_entry_is_type_text_time_and_origin_and_the_order_is_kept() {
        let answer = info::warnings(&[
            warning("first", 1_796_424_384, "auth"),
            Warning {
                kind: WarningKind::Error,
                text: "second".to_owned(),
                time: 1_796_424_400,
                origin: "disk".to_owned(),
            },
        ]);
        assert_eq!(
            json_of(&answer),
            json!({"warnings": [
                {"type": "WARNING", "text": "first", "time": 1_796_424_384_i64, "origin": "auth"},
                {"type": "ERROR", "text": "second", "time": 1_796_424_400_i64, "origin": "disk"},
            ]})
        );
        assert_eq!(
            std::str::from_utf8(answer.body()).unwrap(),
            r#"{"warnings":[{"type":"WARNING","text":"first","time":1796424384,"origin":"auth"},{"type":"ERROR","text":"second","time":1796424400,"origin":"disk"}]}"#,
            "the keys are in the recorded order"
        );
    }

    #[test]
    fn none_is_an_empty_list() {
        assert_eq!(
            std::str::from_utf8(info::warnings(&[]).body()).unwrap(),
            r#"{"warnings":[]}"#
        );
    }

    #[test]
    fn the_cleared_answer_is_a_bare_status() {
        assert_eq!(
            std::str::from_utf8(info::cleared().body()).unwrap(),
            r#"{"status":true}"#
        );
    }

    #[tokio::test]
    async fn the_read_lists_every_row_of_the_store_oldest_first_with_the_kind_as_origin() {
        let dir = TempDir::new("warnings-read");
        let store = open(&dir);
        let empty = read::warnings(&store).await.unwrap();
        assert_eq!(json_of(&empty), json!({"warnings": []}));

        store
            .add_warning(at(1_000), "auth", "a key was refused")
            .await
            .unwrap();
        store
            .add_warning(at(1_005), "settings", "a speed limit was not changed")
            .await
            .unwrap();
        let answer = read::warnings(&store).await.unwrap();
        assert_eq!(
            json_of(&answer),
            json!({"warnings": [
                {"type": "WARNING", "text": "a key was refused", "time": 1_000, "origin": "auth"},
                {"type": "WARNING", "text": "a speed limit was not changed", "time": 1_005, "origin": "settings"},
            ]})
        );
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn the_read_is_not_cut_at_the_twenty_that_fullstatus_shows() {
        let dir = TempDir::new("warnings-twenty-five");
        let store = open(&dir);
        for n in 0..25 {
            store
                .add_warning(at(2_000 + n), "disk", &format!("warning {n}"))
                .await
                .unwrap();
        }
        let listed = json_of(&read::warnings(&store).await.unwrap());
        let texts: Vec<&str> = listed["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["text"].as_str().unwrap())
            .collect();
        let expected: Vec<String> = (0..25).map(|n| format!("warning {n}")).collect();
        assert_eq!(texts, expected);
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn the_read_holds_at_the_thousand_the_store_keeps_and_they_are_the_newest() {
        let dir = TempDir::new("warnings-cap");
        let store = open(&dir);
        let adds = (0..1_010).map(|n| {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .add_warning(at(3_000 + n), "disk", &format!("row {n}"))
                    .await
                    .unwrap();
            })
        });
        for add in adds.collect::<Vec<_>>() {
            add.await.unwrap();
        }
        let listed = json_of(&read::warnings(&store).await.unwrap());
        let entries = listed["warnings"].as_array().unwrap();
        assert_eq!(entries.len(), 1_000);
        let times: Vec<i64> = entries
            .iter()
            .map(|entry| entry["time"].as_i64().unwrap())
            .collect();
        assert!(
            times.windows(2).all(|pair| pair[0] < pair[1]),
            "oldest first, each row once"
        );
        assert_eq!(times.last(), Some(&(3_000 + 1_009)));
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn clearing_removes_every_row_says_how_many_and_keeps_what_comes_after() {
        let dir = TempDir::new("warnings-clear");
        let store = open(&dir);
        assert_eq!(store.clear_warnings().await.unwrap(), 0, "nothing to clear");
        for n in 0..3 {
            store
                .add_warning(at(4_000 + n), "disk", &format!("row {n}"))
                .await
                .unwrap();
        }
        assert_eq!(store.clear_warnings().await.unwrap(), 3);
        assert!(store.recent_warnings(100).await.unwrap().is_empty());
        assert_eq!(
            json_of(&read::warnings(&store).await.unwrap()),
            json!({"warnings": []})
        );
        store
            .add_warning(at(4_100), "auth", "after the clear")
            .await
            .unwrap();
        let rows = store.recent_warnings(100).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "after the clear");
        store.shutdown().await.unwrap();

        let again = open(&dir);
        assert_eq!(
            again.recent_warnings(100).await.unwrap().len(),
            1,
            "the clear and the later row are both in the database"
        );
        again.shutdown().await.unwrap();
    }
}
