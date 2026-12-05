//! The modes of 4.5.4 that act on the files of one job and on its post-processing: `queue`
//! `delete_nzf`, `move_nzf_bulk`, `cancel_pp`, `pause_pp` and `resume_pp`. What each reads of a
//! request is `_api_queue_delete_nzf`, `_api_move_nzf_bulk` and `_api_cancel_pp` of 4.5.4, which
//! this file holds the parse to; what each does is `dispatch_cancel_pp.rs` and the running
//! binary's `serve_nzf.rs` and `serve_post_modes.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::HeaderMap;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::Presented;
use fusenet_server::http::sab::surface;
use fusenet_server::http::sab::{
    self, Need, Plan, SabError, SabParams, SabRequest, Surface, required_access,
};
use sab_support::{FULL, Keys, NZB, World};

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn delete(job: &str, nzf_ids: &[&str]) -> SabRequest {
    SabRequest::Surface(Surface::DeleteNzf {
        job: job.to_owned(),
        nzf_ids: list(nzf_ids),
    })
}

fn moved(job: &str, nzf_ids: &[&str]) -> SabRequest {
    SabRequest::Surface(Surface::MoveNzf {
        job: job.to_owned(),
        nzf_ids: list(nzf_ids),
    })
}

#[test]
fn delete_nzf_reads_a_job_and_a_comma_list_of_files() {
    assert_eq!(
        request("mode=queue&name=delete_nzf&value=SABnzbd_nzo_a&value2=SABnzbd_nzf_b"),
        delete("SABnzbd_nzo_a", &["SABnzbd_nzf_b"])
    );
    assert_eq!(
        request("mode=queue&name=delete_nzf&value=a&value2=x,%20y,,z,"),
        delete("a", &["x", "y", "z"]),
        "a list with blanks dropped, as clean_comma_separated_list has it"
    );
    assert_eq!(
        request("mode=queue&name=delete_nzf&value=a&value2=x&value2=y"),
        delete("a", &["x"]),
        "the first value counts"
    );
}

#[test]
fn delete_nzf_with_either_empty_expects_two_parameters() {
    for query in [
        "mode=queue&name=delete_nzf",
        "mode=queue&name=delete_nzf&value=a",
        "mode=queue&name=delete_nzf&value=a&value2=",
        "mode=queue&name=delete_nzf&value=a&value2=,",
        "mode=queue&name=delete_nzf&value=a&value2=%20,%20",
        "mode=queue&name=delete_nzf&value2=x",
        "mode=queue&name=delete_nzf&value=&value2=x",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::ExpectsTwoParameters),
            "{query}"
        );
    }
}

#[test]
fn move_nzf_bulk_reads_a_job_a_list_and_one_of_four_ways_in_any_case() {
    for (name, size) in [
        ("top", ""),
        ("TOP", ""),
        ("bottom", "&size=0"),
        ("Bottom", ""),
        ("up", "&size=2"),
        ("UP", "&size=1"),
        ("down", "&size=3"),
        ("Down", "&size=-1"),
        ("up", "&size=%205%20"),
    ] {
        let query = format!("mode=move_nzf_bulk&name={name}&value=job&nzf_ids=x,y{size}");
        assert_eq!(request(&query), moved("job", &["x", "y"]), "{query}");
    }
}

#[test]
fn move_nzf_bulk_with_a_part_missing_or_a_way_it_does_not_have_expects_one_parameter() {
    for query in [
        "mode=move_nzf_bulk",
        "mode=move_nzf_bulk&name=top&nzf_ids=x",
        "mode=move_nzf_bulk&name=top&value=job",
        "mode=move_nzf_bulk&value=job&nzf_ids=x",
        "mode=move_nzf_bulk&name=top&value=&nzf_ids=x",
        "mode=move_nzf_bulk&name=top&value=job&nzf_ids=",
        "mode=move_nzf_bulk&name=top&value=job&nzf_ids=,%20,",
        "mode=move_nzf_bulk&name=up&value=job&nzf_ids=x",
        "mode=move_nzf_bulk&name=down&value=job&nzf_ids=x",
        "mode=move_nzf_bulk&name=up&value=job&nzf_ids=x&size=0",
        "mode=move_nzf_bulk&name=down&value=job&nzf_ids=x&size=",
        "mode=move_nzf_bulk&name=up&value=job&nzf_ids=x&size=two",
        "mode=move_nzf_bulk&name=sideways&value=job&nzf_ids=x&size=2",
        "mode=move_nzf_bulk&name=tops&value=job&nzf_ids=x",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::NoValue),
            "{query}"
        );
    }
}

#[test]
fn cancel_pp_reads_a_comma_list_of_jobs_and_with_none_the_item_does_not_exist() {
    assert_eq!(
        request("mode=cancel_pp&value=SABnzbd_nzo_a"),
        SabRequest::Surface(Surface::CancelPost(list(&["SABnzbd_nzo_a"])))
    );
    assert_eq!(
        request("mode=cancel_pp&value=a,%20b,,c"),
        SabRequest::Surface(Surface::CancelPost(list(&["a", "b", "c"])))
    );
    for query in [
        "mode=cancel_pp",
        "mode=cancel_pp&value=",
        "mode=cancel_pp&value=,%20,",
        "mode=cancel_pp&name=a",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::NoItem),
            "{query}"
        );
    }
}

#[test]
fn pause_pp_and_resume_pp_are_not_implemented_whatever_they_are_given() {
    for query in [
        "mode=pause_pp",
        "mode=resume_pp",
        "mode=pause_pp&value=1&name=x",
        "mode=resume_pp&value=1&name=x",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::NotImplemented),
            "{query}"
        );
    }
}

#[test]
fn the_modes_are_matched_exactly_and_only_in_their_slots() {
    for query in [
        "mode=Move_Nzf_Bulk&name=top&value=a&nzf_ids=x",
        "mode=CANCEL_PP&value=a",
        "mode=queue&name=Delete_Nzf&value=a&value2=x",
        "mode=queue&name=move_nzf_bulk&value=a&value2=x",
        "mode=history&name=delete_nzf&value=a&value2=x",
    ] {
        assert!(
            !matches!(request(query), SabRequest::Surface(_)),
            "{query}: {:?}",
            request(query)
        );
    }
}

#[test]
fn the_full_key_alone_may_ask_and_every_other_credential_is_refused() {
    for query in [
        "mode=queue&name=delete_nzf&value=a&value2=b",
        "mode=move_nzf_bulk&name=top&value=a&nzf_ids=b",
        "mode=cancel_pp&value=a",
    ] {
        let world = World::default();
        let full = Presented::of(&Keys, Some(FULL), &HeaderMap::new());
        let params = Params::from_query(Some(query));
        assert!(
            matches!(
                sab::plan(&params, full, &Keys, &world.facts()),
                Plan::Needs {
                    need: Need::Surface(_),
                    ..
                }
            ),
            "{query}"
        );
        for key in [Some(NZB), Some("wrong"), None] {
            let presented = Presented::of(&Keys, key, &HeaderMap::new());
            let Plan::Answer(answer) = sab::plan(&params, presented, &Keys, &world.facts()) else {
                panic!("{query} with {key:?} is not refused");
            };
            assert_eq!(answer.status(), 403, "{query} with {key:?}");
        }
    }
    for mode in ["move_nzf_bulk", "cancel_pp", "pause_pp", "resume_pp"] {
        assert_eq!(required_access(mode), sab::Access::Full, "{mode}");
    }
}

#[test]
fn the_answer_of_a_file_change_that_changed_nothing_is_false_with_no_files_in_json_and_xml() {
    let answer = surface::no_file_changed();
    assert_eq!(
        std::str::from_utf8(answer.body()).unwrap(),
        r#"{"status":false,"nzf_ids":[]}"#
    );
    let params = Params::from_query(Some("mode=move_nzf_bulk&output=xml"));
    let answer = surface::no_file_changed().formatted(&SabParams::new(&params));
    assert_eq!(
        std::str::from_utf8(answer.body()).unwrap(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>False</status>\n<nzf_ids></nzf_ids>\n</result>\n\n"
    );
}
