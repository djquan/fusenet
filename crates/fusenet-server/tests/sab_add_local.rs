//! `addlocalfile` as the mapping sees it (M9): the full key only, what a request asks for, and
//! the answers. SABnzbd 4.5.4 gives the NZB key this mode; the plan does not (S-B15), because it
//! reads a path the caller chose.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::StatusCode;
use fusenet_server::add::{AddError, IntakeError, LocalError, Wanted};
use fusenet_server::domain::NzoId;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Access, Need, Plan, SabAnswer, add, plan, required_access};
use sab_support::{Keys, World};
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

fn answered(query: &str, presented: Presented) -> SabAnswer {
    match planned(query, presented) {
        Plan::Answer(answer) => answer,
        Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
    }
}

fn local(query: &str) -> (String, Wanted) {
    match planned(query, Presented::Key(KeyLevel::Full)) {
        Plan::Needs {
            need: Need::AddLocal { path, wanted },
            level,
        } => {
            assert_eq!(level, Some(KeyLevel::Full));
            (path, wanted)
        }
        other => panic!("{query}: {other:?}"),
    }
}

mod who_may_add_a_local_file {
    use super::*;

    #[test]
    fn the_mode_needs_the_full_key() {
        assert_eq!(required_access("addlocalfile"), Access::Full);
        assert_eq!(required_access("addfile"), Access::Nzb);
        assert_eq!(required_access("addurl"), Access::Nzb);
    }

    #[test]
    fn the_full_key_gets_the_path_and_nobody_else_does() {
        let query = "mode=addlocalfile&name=/data/nzb/a.nzb";
        assert_eq!(local(query).0, "/data/nzb/a.nzb");
        for (presented, body) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            let answer = answered(query, presented);
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{presented:?}");
            assert_eq!(answer.body(), body.as_bytes(), "{presented:?}");
        }
    }

    #[test]
    fn the_nzb_key_is_refused_before_the_path_is_looked_at() {
        for query in [
            "mode=addlocalfile",
            "mode=addlocalfile&name=",
            "mode=addlocalfile&name=/nonexistent",
        ] {
            let answer = answered(query, Presented::Key(KeyLevel::Nzb));
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{query}");
            assert_eq!(answer.body(), b"API Key Incorrect", "{query}");
        }
    }
}

mod what_is_asked {
    use super::*;

    #[test]
    fn the_path_is_the_name_parameter_as_it_was_given() {
        assert_eq!(
            local("mode=addlocalfile&name=%2Fdata%2Fnzb%2Fa%20b.nzb").0,
            "/data/nzb/a b.nzb"
        );
        assert_eq!(
            local("mode=addlocalfile&name=%2Fdata%2F..%2Fx").0,
            "/data/../x",
            "the mapping reads a path; it does not judge it"
        );
        assert_eq!(
            local("mode=addlocalfile&name=relative.nzb").0,
            "relative.nzb"
        );
    }

    #[test]
    fn the_rest_is_what_an_upload_asks_for() {
        let (_, wanted) = local(
            "mode=addlocalfile&name=/a.nzb&cat=tv&priority=-100&nzbname=Given.nzb&pp=2&password=hunter2&script=post.sh",
        );
        assert_eq!(
            wanted,
            Wanted {
                nzbname: Some("Given".into()),
                cat: Some("tv".into()),
                priority: Some(-100),
                pp: Some(2),
                password: Some("hunter2".into()),
                script: Some("post.sh".into()),
            }
        );
        assert_eq!(local("mode=addlocalfile&name=/a.nzb").1, Wanted::default());
    }

    #[test]
    fn no_path_is_one_parameter_too_few() {
        for query in [
            "mode=addlocalfile",
            "mode=addlocalfile&name=",
            "mode=addlocalfile&cat=tv",
        ] {
            let answer = answered(query, Presented::Key(KeyLevel::Full));
            assert_eq!(answer.status(), StatusCode::OK, "{query}");
            assert_eq!(
                json_of(&answer),
                json!({"status": false, "error": "expects one parameter"}),
                "{query}"
            );
        }
    }
}

mod answers {
    use super::*;

    #[test]
    fn a_file_that_was_added_answers_its_one_id() {
        let id = NzoId::parse("SABnzbd_nzo_4xrtlhab").unwrap();
        let answer = add::answer_local(Ok(id));
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(
            answer.body(),
            br#"{"status":true,"nzo_ids":["SABnzbd_nzo_4xrtlhab"]}"#
        );
    }

    /// 4.5.4 says this for a path it cannot find. It is every refusal here, so it says none of
    /// them.
    #[test]
    fn a_refused_path_answers_the_text_4_5_4_gives_a_path_that_is_not_there() {
        let answer = add::answer_local(Err(LocalError::Refused));
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        assert_eq!(
            json_of(&answer),
            json!({"status": false, "error": "file does not exist"})
        );
    }

    #[test]
    fn a_file_that_was_read_and_is_no_nzb_or_a_duplicate_answers_false_with_no_ids() {
        for error in [
            AddError::Invalid(IntakeError::TooLarge),
            AddError::Duplicate,
        ] {
            let answer = add::answer_local(Err(LocalError::Add(error)));
            assert_eq!(answer.status(), StatusCode::OK);
            assert_eq!(answer.body(), br#"{"status":false,"nzo_ids":[]}"#);
        }
    }
}
