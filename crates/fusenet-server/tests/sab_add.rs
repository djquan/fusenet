//! `addfile` and `addurl` as the mapping sees them: who may call them, what a request asks for,
//! and the answers SABnzbd 4.5.4 gives (the recorded `addfile_*` and `addurl_*` bodies).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod sab_support;

use fusenet_server::add::Wanted;
use fusenet_server::domain::NzoId;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Need, Plan, SabAnswer, add, plan};
use sab_support::{FULL, Keys, NZB, World};
use serde_json::{Value, json};

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

fn json_of(answer: &SabAnswer) -> Value {
    serde_json::from_slice(answer.body()).unwrap()
}

fn needs(query: &str, level: KeyLevel) -> Need {
    match planned(query, Presented::Key(level)) {
        Plan::Needs { need, level: got } => {
            assert_eq!(got, Some(level));
            need
        }
        Plan::Answer(answer) => panic!(
            "{query}: answered {}",
            String::from_utf8_lossy(answer.body())
        ),
    }
}

fn answered(query: &str, presented: Presented) -> SabAnswer {
    match planned(query, presented) {
        Plan::Answer(answer) => answer,
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
    }
}

mod who_may_add {
    use super::*;

    #[test]
    fn the_nzb_key_and_the_full_key_may_add_by_file_and_by_link() {
        for query in ["mode=addfile", "mode=addurl&name=http://h/x.nzb"] {
            for level in [KeyLevel::Nzb, KeyLevel::Full] {
                assert!(matches!(
                    needs(query, level),
                    Need::AddFile(_) | Need::AddUrl { .. }
                ));
            }
        }
    }

    #[test]
    fn no_key_a_wrong_key_and_the_feed_key_are_refused_with_the_403_clients_match_on() {
        for query in ["mode=addfile", "mode=addurl&name=http://h/x.nzb"] {
            for (presented, body) in [
                (Presented::Nothing, "API Key Required"),
                (Presented::Wrong, "API Key Incorrect"),
                (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
            ] {
                let answer = answered(query, presented);
                assert_eq!(
                    answer.status(),
                    axum::http::StatusCode::FORBIDDEN,
                    "{query}"
                );
                assert_eq!(answer.body(), body.as_bytes(), "{query}");
            }
        }
    }

    #[test]
    fn the_nzb_key_does_not_open_the_queue_or_the_history() {
        for query in ["mode=queue", "mode=history", "mode=queue&limit=1"] {
            let answer = answered(query, Presented::Key(KeyLevel::Nzb));
            assert_eq!(
                answer.status(),
                axum::http::StatusCode::FORBIDDEN,
                "{query}"
            );
            assert_eq!(answer.body(), b"API Key Incorrect");
        }
        assert!(matches!(
            needs("mode=queue", KeyLevel::Full),
            Need::Queue(_)
        ));
        assert!(matches!(
            needs("mode=history", KeyLevel::Full),
            Need::History(_)
        ));
    }

    #[test]
    fn xml_is_refused_after_the_key() {
        let xml = answered("mode=addfile&output=xml", Presented::Key(KeyLevel::Nzb));
        assert_eq!(
            json_of(&xml),
            json!({"status": false, "error": "Format not supported"})
        );
        let local = answered(
            "mode=addlocalfile&name=/x.nzb&output=xml",
            Presented::Key(KeyLevel::Full),
        );
        assert_eq!(
            json_of(&local),
            json!({"status": false, "error": "Format not supported"})
        );
    }

    #[test]
    fn the_keys_of_the_recording_are_the_ones_of_these_tests() {
        assert_eq!((FULL.len(), NZB.len()), (32, 32));
    }
}

mod what_is_asked {
    use super::*;

    fn wanted_of(query: &str) -> Wanted {
        match needs(query, KeyLevel::Nzb) {
            Need::AddFile(wanted) | Need::AddUrl { wanted, .. } => wanted,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn everything_sonarr_prowlarr_and_mylar_send_is_read() {
        assert_eq!(
            wanted_of("mode=addfile&cat=tv&priority=-100&nzbname=Given&pp=2&password=hunter2"),
            Wanted {
                script: None,
                nzbname: Some("Given".into()),
                cat: Some("tv".into()),
                priority: Some(-100),
                pp: Some(2),
                password: Some("hunter2".into()),
            }
        );
        assert_eq!(wanted_of("mode=addfile"), Wanted::default());
        assert_eq!(
            wanted_of("mode=addurl&name=http://h/x&priority=-2").priority,
            Some(-2)
        );
    }

    /// `create_work_name` takes a trailing `.nzb` off a name, as it does off a file's, and
    /// NZBHydra2 sends the title with the extension in `nzbname`.
    #[test]
    fn a_name_loses_a_trailing_nzb_as_a_file_name_does() {
        let named = |query: &str| wanted_of(query).nzbname;
        assert_eq!(
            named("mode=addfile&nzbname=Show.S01E01.720p.nzb").as_deref(),
            Some("Show.S01E01.720p")
        );
        assert_eq!(
            named("mode=addfile&nzbname=Show.NZB").as_deref(),
            Some("Show"),
            "in any case"
        );
        assert_eq!(
            named("mode=addfile&nzbname=Pw.Release%20%7B%7Bs3cret%7D%7D.nzb").as_deref(),
            Some("Pw.Release {{s3cret}}")
        );
        assert_eq!(
            named("mode=addfile&nzbname=Show.nzb.old").as_deref(),
            Some("Show.nzb.old"),
            "only at the end"
        );
        assert_eq!(named("mode=addfile&nzbname=Show").as_deref(), Some("Show"));
    }

    #[test]
    fn a_value_that_is_empty_or_not_a_number_is_not_given() {
        assert_eq!(
            wanted_of("mode=addfile&cat=&priority=&pp=&nzbname=&password="),
            Wanted::default()
        );
        assert_eq!(
            wanted_of("mode=addfile&priority=high&pp=all"),
            Wanted::default()
        );
        assert_eq!(wanted_of("mode=addfile&priority=%202").priority, Some(2));
        assert_eq!(wanted_of("mode=addfile&priority=1.5").priority, None);
    }

    #[test]
    fn the_first_value_of_a_repeated_parameter_is_the_one_read() {
        assert_eq!(
            wanted_of("mode=addfile&cat=tv&cat=movies").cat.as_deref(),
            Some("tv")
        );
    }

    #[test]
    fn a_link_is_the_name_parameter_trimmed_and_none_is_one_parameter_too_few() {
        let Need::AddUrl { url, .. } = needs(
            "mode=addurl&name=%20http%3A%2F%2Fh%2Fa.nzb%3Fapikey%3DK%20",
            KeyLevel::Nzb,
        ) else {
            panic!()
        };
        assert_eq!(url, "http://h/a.nzb?apikey=K");
        for query in [
            "mode=addurl",
            "mode=addurl&name=",
            "mode=addurl&name=%20%20",
        ] {
            let answer = answered(query, Presented::Key(KeyLevel::Nzb));
            assert_eq!(
                json_of(&answer),
                json!({"status": false, "error": "expects one parameter"}),
                "{query}"
            );
            assert_eq!(answer.status(), axum::http::StatusCode::OK);
        }
    }

    #[test]
    fn a_name_that_is_a_text_field_on_addfile_is_still_an_addfile_for_the_handler_to_judge() {
        assert!(matches!(
            needs("mode=addfile&name=text", KeyLevel::Nzb),
            Need::AddFile(_)
        ));
    }
}

mod answers {
    use super::*;

    #[test]
    fn an_add_answers_the_one_id_in_the_recorded_shape() {
        let id = NzoId::parse("SABnzbd_nzo_4xrtlhab").unwrap();
        let answer = add::added(&id);
        assert_eq!(answer.status(), axum::http::StatusCode::OK);
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        assert_eq!(
            answer.body(),
            br#"{"status":true,"nzo_ids":["SABnzbd_nzo_4xrtlhab"]}"#
        );
    }

    #[test]
    fn a_file_that_is_no_nzb_answers_false_with_no_ids() {
        let answer = add::not_added();
        assert_eq!(answer.status(), axum::http::StatusCode::OK);
        assert_eq!(answer.body(), br#"{"status":false,"nzo_ids":[]}"#);
    }
}
