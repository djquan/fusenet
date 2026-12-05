//! What a request to pause, resume, delete or prioritise says, and the answers of those modes.
//! The parse is `SabRequest::parse`, whose rules are `_api_queue_*` and `_api_history` of 4.5.4;
//! the answers are the shapes recorded in `fixtures/sabnzbd-api/` (`queue_pause_one`,
//! `queue_delete_*`, `queue_priority_*`, `history_delete_*`, `pause_global`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::http::body::Params;
use fusenet_server::http::sab::act;
use fusenet_server::http::sab::{Action, SabError, SabParams, SabRequest};

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn body(answer: &fusenet_server::http::sab::SabAnswer) -> String {
    String::from_utf8(answer.body().to_vec()).unwrap()
}

#[test]
fn the_queue_and_the_history_as_a_whole_pause_and_resume_with_no_parameter() {
    assert_eq!(request("mode=pause"), SabRequest::Act(Action::PauseAll));
    assert_eq!(request("mode=resume"), SabRequest::Act(Action::ResumeAll));
    assert_eq!(
        request("mode=pause&value=5&name=x"),
        SabRequest::Act(Action::PauseAll),
        "a minutes value is config&name=set_pause's, not this mode's"
    );
}

#[test]
fn a_pause_or_resume_of_jobs_reads_a_comma_list_with_blanks_dropped() {
    assert_eq!(
        request("mode=queue&name=pause&value=a,%20b,,c"),
        SabRequest::Act(Action::PauseJobs {
            ids: ids(&["a", "b", "c"])
        })
    );
    assert_eq!(
        request("mode=queue&name=resume&value=SABnzbd_nzo_nope"),
        SabRequest::Act(Action::ResumeJobs {
            ids: ids(&["SABnzbd_nzo_nope"])
        })
    );
    assert_eq!(
        request("mode=queue&name=pause"),
        SabRequest::Act(Action::PauseJobs { ids: Vec::new() }),
        "no ids is a pause of nothing, answered false"
    );
}

#[test]
fn a_queue_delete_names_its_jobs_and_whether_to_take_the_files() {
    assert_eq!(
        request("mode=queue&name=delete&value=a,b"),
        SabRequest::Act(Action::DeleteQueued {
            ids: ids(&["a", "b"]),
            del_files: false
        })
    );
    for (query, del_files) in [
        ("del_files=1", true),
        ("del_files=2", true),
        ("del_files=0", false),
        ("del_files=", false),
    ] {
        assert_eq!(
            request(&format!("mode=queue&name=delete&value=a&{query}")),
            SabRequest::Act(Action::DeleteQueued {
                ids: ids(&["a"]),
                del_files
            }),
            "{query}"
        );
    }
    for query in [
        "mode=queue&name=delete",
        "mode=queue&name=delete&value=",
        "mode=queue&name=delete&value=,",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::NoValue),
            "{query}"
        );
    }
}

#[test]
fn the_words_that_mean_many_jobs_are_not_implemented_and_never_an_id_that_matches_nothing() {
    for query in [
        "mode=queue&name=delete&value=all",
        "mode=queue&name=delete&value=ALL",
        "mode=queue&name=delete&value=a,all",
        "mode=history&name=delete&value=all",
        "mode=history&name=delete&value=failed",
        "mode=history&name=delete&value=completed&del_files=1",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::NotImplemented),
            "{query}"
        );
    }
}

#[test]
fn a_history_delete_archives_unless_the_client_says_archive_zero() {
    let delete = |archive, del_files| {
        SabRequest::Act(Action::DeleteHistory {
            ids: ids(&["a"]),
            del_files,
            archive,
        })
    };
    assert_eq!(
        request("mode=history&name=delete&value=a"),
        delete(true, false)
    );
    assert_eq!(
        request("mode=history&name=delete&value=a&archive=1&del_files=1"),
        delete(true, true)
    );
    assert_eq!(
        request("mode=history&name=delete&value=a&archive=0"),
        delete(false, false)
    );
    assert_eq!(
        request("mode=history&name=delete&value=a&archive=&del_files=0"),
        delete(true, false),
        "an empty value is no value"
    );
    assert_eq!(
        request("mode=history&name=delete"),
        SabRequest::Error(SabError::NoValue)
    );
    assert_eq!(
        request("mode=history&name=mark_as_completed&value=a"),
        SabRequest::Error(SabError::NotImplemented)
    );
}

#[test]
fn the_other_actions_of_the_queue_are_still_not_implemented_and_a_stranger_lists_the_queue() {
    for name in [
        "delete_nzf",
        "rename",
        "change_complete_action",
        "purge",
        "sort",
    ] {
        assert_eq!(
            request(&format!("mode=queue&name={name}&value=a")),
            SabRequest::Error(SabError::NotImplemented),
            "{name}"
        );
    }
    assert!(matches!(
        request("mode=queue&name=bogus"),
        SabRequest::Queue(_)
    ));
}

#[test]
fn the_answers_are_the_recorded_shapes() {
    assert_eq!(body(&act::done()), r#"{"status":true}"#);
    assert_eq!(
        body(&act::handled(&ids(&["SABnzbd_nzo_iyb3p50y"]))),
        r#"{"status":true,"nzo_ids":["SABnzbd_nzo_iyb3p50y"]}"#
    );
    assert_eq!(
        body(&act::handled(&ids(&["a", "b"]))),
        r#"{"status":true,"nzo_ids":["a","b"]}"#
    );
    assert_eq!(body(&act::handled(&[])), r#"{"status":false,"nzo_ids":[]}"#);
    assert_eq!(body(&act::position(0)), r#"{"position":0}"#);
    assert_eq!(body(&act::position(-1)), r#"{"position":-1}"#);
}
