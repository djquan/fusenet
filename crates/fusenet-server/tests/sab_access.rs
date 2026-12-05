//! Who may call which SABnzbd mode, what each refusal says, and how a request's parameters
//! become a typed request. Plan HP8 (mode levels, the 403 bodies, Q13) and HP3, against the
//! levels and texts of SABnzbd 4.5.4's `api.py` and `interface.py`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::StatusCode;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{
    Access, Action, Denial, Output, SabAnswer, SabError, SabParams, SabRequest, authorize,
    required_access,
};

use sab_support::{Keys, World};

/// `_api_table` of 4.5.4 (`api.py:1011`): each mode and the level it declares. Level 1 is the
/// NZB key's, 2 and 3 are the full key's. `addlocalfile` is level 1 there and needs the full key
/// here: it reads a path the caller chose, so the key that may only add is not enough (plan S-B15).
const API_TABLE: &[(&str, u8)] = &[
    ("server_stats", 2),
    ("get_config", 3),
    ("set_config", 3),
    ("set_config_default", 3),
    ("del_config", 3),
    ("queue", 2),
    ("translate", 2),
    ("addfile", 1),
    ("retry", 2),
    ("cancel_pp", 2),
    ("addlocalfile", 1),
    ("switch", 2),
    ("change_cat", 2),
    ("change_script", 2),
    ("change_opts", 2),
    ("fullstatus", 2),
    ("status", 2),
    ("history", 2),
    ("get_files", 2),
    ("move_nzf_bulk", 2),
    ("addurl", 1),
    ("pause", 2),
    ("resume", 2),
    ("shutdown", 3),
    ("warnings", 2),
    ("showlog", 3),
    ("config", 2),
    ("get_cats", 2),
    ("get_scripts", 2),
    ("version", 1),
    ("auth", 1),
    ("restart", 3),
    ("restart_repair", 3),
    ("disconnect", 2),
    ("gc_stats", 3),
    ("eval_sort", 3),
    ("watched_now", 2),
    ("resume_pp", 2),
    ("pause_pp", 2),
    ("rss_now", 2),
    ("browse", 3),
    ("retry_all", 2),
    ("reset_quota", 3),
    ("test_email", 3),
    ("test_windows", 3),
    ("test_notif", 3),
    ("test_osd", 3),
    ("test_pushover", 3),
    ("test_pushbullet", 3),
    ("test_apprise", 3),
    ("test_prowl", 3),
    ("test_nscript", 3),
];

mod levels {
    use super::*;

    #[test]
    fn every_mode_of_4_5_4_needs_the_level_its_table_gives() {
        for &(mode, level) in API_TABLE {
            let expected = match (mode, level) {
                ("version" | "auth", _) => Access::Open,
                ("addlocalfile", _) => Access::Full,
                (_, 1) => Access::Nzb,
                _ => Access::Full,
            };
            assert_eq!(required_access(mode), expected, "mode={mode}");
        }
    }

    #[test]
    fn a_mode_4_5_4_does_not_have_needs_the_full_key() {
        for mode in [
            "",
            "bogus",
            "qstatus",
            "Version",
            "VERSION",
            "queue ",
            "get_config\n",
        ] {
            assert_eq!(required_access(mode), Access::Full, "mode={mode:?}");
        }
    }

    use KeyLevel::{Feed, Full, Nzb};
    use Presented::{Key, Nothing, Wrong};

    const CREDENTIALS: [Presented; 5] = [Nothing, Wrong, Key(Feed), Key(Nzb), Key(Full)];

    /// One row per access, one column per credential, in the order of `CREDENTIALS`.
    #[test]
    fn the_mode_and_credential_grid() {
        use Denial::{Incorrect, Required};
        let grid: [(Access, [Result<(), Denial>; 5]); 3] = [
            (Access::Open, [Ok(()); 5]),
            (
                Access::Nzb,
                [
                    Err(Required),
                    Err(Incorrect),
                    Err(Incorrect),
                    Ok(()),
                    Ok(()),
                ],
            ),
            (
                Access::Full,
                [
                    Err(Required),
                    Err(Incorrect),
                    Err(Incorrect),
                    Err(Incorrect),
                    Ok(()),
                ],
            ),
        ];
        for (access, row) in grid {
            for (presented, expected) in CREDENTIALS.into_iter().zip(row) {
                assert_eq!(
                    authorize(access, presented),
                    expected,
                    "{access:?} with {presented:?}"
                );
            }
        }
    }

    #[test]
    fn the_feed_key_buys_nothing_on_this_api() {
        for access in [Access::Nzb, Access::Full] {
            assert_eq!(
                authorize(access, Key(Feed)),
                Err(Denial::Incorrect),
                "{access:?}"
            );
        }
    }

    #[test]
    fn only_the_full_key_reads_a_secret() {
        use fusenet_server::http::sab::reveals_secrets;
        assert!(reveals_secrets(Some(Full)));
        assert!(!reveals_secrets(Some(Nzb)));
        assert!(!reveals_secrets(Some(Feed)));
        assert!(!reveals_secrets(None));
    }
}

mod answers {
    use super::*;

    fn text(answer: &SabAnswer) -> &str {
        std::str::from_utf8(answer.body()).unwrap()
    }

    #[test]
    fn a_missing_key_is_403_plain_text_with_the_words_sabnzbd_uses() {
        let answer = SabAnswer::denied(Denial::Required);
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        assert_eq!(answer.content_type(), "text/html;charset=utf-8");
        assert_eq!(text(&answer), "API Key Required");
        assert_eq!(Denial::Required.text(), "API Key Required");
    }

    #[test]
    fn a_wrong_key_and_an_nzb_key_on_a_full_mode_are_the_same_403() {
        let answer = SabAnswer::denied(Denial::Incorrect);
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        assert_eq!(answer.content_type(), "text/html;charset=utf-8");
        assert_eq!(text(&answer), "API Key Incorrect");
    }

    #[test]
    fn an_error_is_200_json_with_the_texts_of_api_py() {
        for (error, body) in [
            (
                SabError::NotImplemented,
                r#"{"status":false,"error":"not implemented"}"#,
            ),
            (
                SabError::ExpectsInteger,
                r#"{"status":false,"error":"expects integer value"}"#,
            ),
            (
                SabError::ExpectsTwoParameters,
                r#"{"status":false,"error":"expects two parameters"}"#,
            ),
            (
                SabError::FormatNotSupported,
                r#"{"status":false,"error":"Format not supported"}"#,
            ),
        ] {
            let answer = SabAnswer::error(error);
            assert_eq!(answer.status(), StatusCode::OK, "{error:?}");
            assert_eq!(
                answer.content_type(),
                "application/json;charset=UTF-8",
                "{error:?}"
            );
            assert_eq!(text(&answer), body, "{error:?}");
        }
    }

    #[test]
    fn json_is_written_compact_with_the_json_content_type() {
        let answer = SabAnswer::json(&serde_json::json!({"a": [1, "b", null], "c": false}));
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        assert_eq!(text(&answer), r#"{"a":[1,"b",null],"c":false}"#);
    }

    #[test]
    fn a_value_that_cannot_be_written_is_a_500_with_an_error_body_that_can() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("no"))
            }
        }
        let answer = SabAnswer::json(&Broken);
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        assert_eq!(
            text(&answer),
            r#"{"status":false,"error":"internal error"}"#
        );
    }

    #[test]
    fn the_headers_are_the_ones_sabnzbd_sends() {
        let json = SabAnswer::error(SabError::NotImplemented).into_response();
        assert_eq!(json.status(), StatusCode::OK);
        let h = json.headers();
        assert_eq!(h["content-type"], "application/json;charset=UTF-8");
        assert_eq!(h["access-control-allow-origin"], "*");
        assert_eq!(h["x-frame-options"], "SameOrigin");
        assert_eq!(h["pragma"], "no-cache");

        let denied = SabAnswer::denied(Denial::Required).into_response();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let h = denied.headers();
        assert_eq!(h["content-type"], "text/html;charset=utf-8");
        assert_eq!(h["access-control-allow-origin"], "*");
        assert_eq!(h["x-frame-options"], "SameOrigin");
        assert!(h.get("pragma").is_none());
    }
}

mod parameters {
    use super::*;

    fn params(query: &str) -> Params {
        Params::from_query(Some(query))
    }

    fn request(query: &str) -> SabRequest {
        SabRequest::parse(&SabParams::new(&params(query)))
    }

    fn string(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn mode_and_name_are_empty_when_absent_and_the_first_value_wins() {
        let p = params("mode=queue&name=delete&mode=version&name=");
        let sab = SabParams::new(&p);
        assert_eq!((sab.mode(), sab.name()), ("queue", "delete"));
        let p = params("apikey=x");
        let sab = SabParams::new(&p);
        assert_eq!((sab.mode(), sab.name()), ("", ""));
    }

    #[test]
    fn anything_but_xml_is_json() {
        for (query, output) in [
            ("mode=version", Output::Json),
            ("mode=version&output=json", Output::Json),
            ("mode=version&output=text", Output::Json),
            ("mode=version&output=", Output::Json),
            ("mode=version&output=XML", Output::Json),
            ("mode=version&output=xml", Output::Xml),
            ("mode=version&output=xml&output=json", Output::Xml),
            ("mode=version&output=json&output=xml", Output::Json),
        ] {
            let p = params(query);
            assert_eq!(SabParams::new(&p).output(), output, "{query}");
        }
    }

    #[test]
    fn the_m2_modes_become_typed_requests() {
        assert_eq!(request("mode=version"), SabRequest::Version);
        assert_eq!(request("mode=get_cats"), SabRequest::GetCats);
        assert_eq!(
            request("mode=fullstatus"),
            SabRequest::FullStatus {
                skip_dashboard: false
            }
        );
        assert_eq!(
            request("mode=auth&key=abc"),
            SabRequest::Auth { key: string("abc") }
        );
        assert_eq!(
            request("mode=get_config&section=misc&keyword=api_key"),
            SabRequest::GetConfig {
                section: string("misc"),
                keyword: string("api_key")
            }
        );
    }

    #[test]
    fn an_empty_value_is_no_value() {
        assert_eq!(request("mode=auth"), SabRequest::Auth { key: None });
        assert_eq!(request("mode=auth&key="), SabRequest::Auth { key: None });
        assert_eq!(
            request("mode=get_config&section=&keyword="),
            SabRequest::GetConfig {
                section: None,
                keyword: None
            }
        );
    }

    #[test]
    fn skip_dashboard_is_pythons_bool_of_int() {
        for (value, expected) in [
            ("1", true),
            ("0", false),
            ("00", false),
            ("", false),
            ("2", true),
            ("-1", true),
            ("%2B1", true),
            ("01", true),
            ("%201", true),
            ("true", false),
            ("yes", false),
            ("1.0", false),
            ("1e1", false),
            ("99999999999999999999999999", true),
            ("-", false),
        ] {
            assert_eq!(
                request(&format!("mode=fullstatus&skip_dashboard={value}")),
                SabRequest::FullStatus {
                    skip_dashboard: expected
                },
                "skip_dashboard={value}"
            );
        }
        assert_eq!(
            request("mode=fullstatus"),
            SabRequest::FullStatus {
                skip_dashboard: false
            }
        );
    }

    #[test]
    fn status_with_no_name_or_an_unknown_one_is_fullstatus() {
        let full = SabRequest::FullStatus {
            skip_dashboard: true,
        };
        assert_eq!(request("mode=status&skip_dashboard=1"), full);
        assert_eq!(request("mode=status&name=bogus&skip_dashboard=1"), full);
        assert_eq!(request("mode=status&name=&skip_dashboard=1"), full);
    }

    #[test]
    fn the_actions_of_status_that_are_not_built_are_not_implemented() {
        for name in [
            "unblock_server",
            "delete_orphan",
            "delete_all_orphan",
            "add_orphan",
            "add_all_orphan",
        ] {
            assert_eq!(
                request(&format!("mode=status&name={name}")),
                SabRequest::Error(SabError::NotImplemented),
                "name={name}"
            );
        }
    }

    #[test]
    fn a_missing_a_blank_an_unknown_and_a_not_yet_built_mode_is_not_implemented() {
        for query in [
            "apikey=x",
            "mode=",
            "mode=bogus",
            "mode=Version",
            "mode=qstatus",
            "mode=queue&name=delete&value=all",
            "mode=history&name=delete&value=all",
            "mode=config&name=set_apikey",
            "mode=config&name=regenerate_certs",
            "mode=config",
        ] {
            assert_eq!(
                request(query),
                SabRequest::Error(SabError::NotImplemented),
                "{query}"
            );
        }
    }

    #[test]
    fn the_speed_limit_and_the_timed_pause_of_config_are_actions() {
        use fusenet::ByteRate;
        use fusenet_server::http::sab::speed::SpeedLimit;
        let act = |query: &str| match request(query) {
            SabRequest::Act(action) => action,
            other => panic!("{query}: {other:?}"),
        };
        assert_eq!(
            act("mode=config&name=speedlimit&value=50"),
            Action::SetSpeedLimit(SpeedLimit::Percent(5_000))
        );
        assert_eq!(
            act("mode=config&name=speedlimit&value=2M"),
            Action::SetSpeedLimit(SpeedLimit::Absolute(ByteRate::new(2_097_152).unwrap()))
        );
        for query in [
            "mode=config&name=speedlimit",
            "mode=config&name=speedlimit&value=",
            "mode=config&name=speedlimit&value=0",
        ] {
            assert_eq!(
                act(query),
                Action::SetSpeedLimit(SpeedLimit::Off),
                "{query}"
            );
        }
        assert_eq!(
            act("mode=config&name=set_pause&value=30"),
            Action::PauseFor { minutes: 30 }
        );
        for (query, minutes) in [
            ("mode=config&name=set_pause", 0),
            ("mode=config&name=set_pause&value=abc", 0),
            ("mode=config&name=set_pause&value=-5", -5),
        ] {
            assert_eq!(act(query), Action::PauseFor { minutes }, "{query}");
        }
    }

    /// `_api_queue_priority` (`api.py:241`): with ids and a priority, a priority that is not an
    /// integer is refused before any job is looked at; with either missing it wants two
    /// parameters. A good one is a priority to set.
    #[test]
    fn a_queue_priority_that_is_not_an_integer_is_refused_before_the_queue_is_read() {
        let integer = SabRequest::Error(SabError::ExpectsInteger);
        let two = SabRequest::Error(SabError::ExpectsTwoParameters);
        let set = |priority| {
            SabRequest::Act(Action::SetPriority {
                ids: vec!["a".to_owned()],
                priority,
            })
        };
        for (query, expected) in [
            (
                "mode=queue&name=priority&value=SABnzbd_nzo_tkyrysbl&value2=high",
                &integer,
            ),
            ("mode=queue&name=priority&value=a,b&value2=1.5", &integer),
            ("mode=queue&name=priority&value=a&value2=%201", &set(1)),
            ("mode=queue&name=priority&value=a&value2=-100", &set(-100)),
            ("mode=queue&name=priority&value=a&value2=%2B2", &set(2)),
            ("mode=queue&name=priority&value=a", &two),
            ("mode=queue&name=priority&value=a&value2=", &two),
            ("mode=queue&name=priority&value2=1", &two),
            ("mode=queue&name=priority&value=,%20,&value2=1", &two),
            ("mode=queue&name=priority", &two),
        ] {
            assert_eq!(&request(query), expected, "{query}");
        }
    }
}

mod needs_the_measured_numbers {
    use fusenet_server::http::sab::{Need, Plan, plan};

    use super::*;

    fn measured(query: &str, presented: Presented) -> bool {
        let world = World::default();
        matches!(
            plan(
                &Params::from_query(Some(query)),
                presented,
                &Keys,
                &world.facts()
            ),
            Plan::Needs {
                need: Need::FullStatus { .. } | Need::Queue(_),
                ..
            }
        )
    }

    #[test]
    fn only_fullstatus_a_status_with_no_action_and_the_queue_read_the_measured_numbers() {
        let full = Presented::Key(KeyLevel::Full);
        for query in [
            "mode=fullstatus",
            "mode=fullstatus&skip_dashboard=1",
            "mode=status",
            "mode=status&name=other",
            "mode=queue",
            "mode=queue&limit=1&search=x",
        ] {
            assert!(measured(query, full), "{query}");
        }
        for query in [
            "mode=version",
            "mode=get_config",
            "mode=get_cats",
            "mode=history",
            "mode=status&name=delete_orphan",
            "mode=queue&name=delete&value=all",
            "",
            "output=json",
            "mode=fullstatus&output=xml",
        ] {
            assert!(!measured(query, full), "{query}");
        }
    }

    #[test]
    fn a_caller_the_key_check_refuses_costs_no_measuring() {
        for presented in [
            Presented::Nothing,
            Presented::Wrong,
            Presented::Key(KeyLevel::Nzb),
            Presented::Key(KeyLevel::Feed),
        ] {
            assert!(!measured("mode=fullstatus", presented), "{presented:?}");
            assert!(!measured("mode=queue", presented), "{presented:?}");
        }
    }
}
