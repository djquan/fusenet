//! What a request to pause, resume, delete or prioritise says, and the answers of those modes.
//! The parse is `SabRequest::parse`, whose rules are `_api_queue_*` and `_api_history` of 4.5.4;
//! the answers are the shapes recorded in `fixtures/sabnzbd-api/` (`queue_pause_one`,
//! `queue_delete_*`, `queue_priority_*`, `history_delete_*`, `pause_global`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::dispatch::{Files, HistoryBulk, Which};
use fusenet_server::http::body::Params;
use fusenet_server::http::sab::act;
use fusenet_server::http::sab::{Action, JobEdit, SabError, SabParams, SabRequest, Surface};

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
fn all_is_the_whole_value_of_a_queue_delete_and_is_a_purge() {
    for (query, search, del_files) in [
        ("mode=queue&name=delete&value=all", None, false),
        ("mode=queue&name=delete&value=ALL", None, false),
        ("mode=queue&name=delete&value=aLl&del_files=1", None, true),
        (
            "mode=queue&name=delete&value=all&search=Some.Show&del_files=0",
            Some("some.show"),
            false,
        ),
        ("mode=queue&name=delete&value=all&search=", None, false),
    ] {
        assert_eq!(
            request(query),
            SabRequest::Edit(JobEdit::Purge {
                search: search.map(str::to_owned),
                del_files
            }),
            "{query}"
        );
    }
}

#[test]
fn a_word_in_a_list_of_a_queue_delete_is_an_id_that_names_nothing() {
    for (query, wanted) in [
        ("mode=queue&name=delete&value=a,all", ids(&["a", "all"])),
        ("mode=queue&name=delete&value=all,a", ids(&["all", "a"])),
        ("mode=queue&name=delete&value=%20all", ids(&["all"])),
        ("mode=queue&name=delete&value=failed", ids(&["failed"])),
        (
            "mode=queue&name=delete&value=completed",
            ids(&["completed"]),
        ),
        ("mode=queue&name=delete&value=allx", ids(&["allx"])),
    ] {
        assert_eq!(
            request(query),
            SabRequest::Act(Action::DeleteQueued {
                ids: wanted,
                del_files: false
            }),
            "{query}"
        );
    }
}

fn bulk(which: Which, search: Option<&str>, archive: bool, del_files: bool) -> SabRequest {
    SabRequest::Surface(Surface::HistoryBulk(HistoryBulk {
        which,
        search: search.map(str::to_owned),
        archive,
        failed_files: if del_files {
            Files::Delete
        } else {
            Files::Keep
        },
        archived_too: true,
    }))
}

#[test]
fn all_failed_and_completed_are_the_whole_value_of_a_history_delete_in_any_case() {
    for (query, which) in [
        ("value=all", Which::All),
        ("value=ALL", Which::All),
        ("value=failed", Which::Failed),
        ("value=Failed", Which::Failed),
        ("value=COMPLETED", Which::Completed),
        ("value=completed", Which::Completed),
    ] {
        assert_eq!(
            request(&format!("mode=history&name=delete&{query}")),
            bulk(which, None, true, false),
            "{query}"
        );
    }
}

#[test]
fn a_bulk_history_delete_reads_search_archive_and_del_files() {
    let base = "mode=history&name=delete&value=failed";
    assert_eq!(
        request(&format!("{base}&search=Some.Show")),
        bulk(Which::Failed, Some("Some.Show"), true, false),
        "the search keeps its case: the list's search ignores it"
    );
    assert_eq!(
        request(&format!("{base}&search=")),
        bulk(Which::Failed, None, true, false)
    );
    assert_eq!(
        request(&format!("{base}&archive=0")),
        bulk(Which::Failed, None, false, false)
    );
    assert_eq!(
        request(&format!("{base}&archive=1&del_files=1")),
        bulk(Which::Failed, None, true, true)
    );
    assert_eq!(
        request(&format!("{base}&del_files=0&archive=")),
        bulk(Which::Failed, None, true, false)
    );
    assert_eq!(
        request("mode=history&name=delete&value=all&archive=0&del_files=1&search=x"),
        bulk(Which::All, Some("x"), false, true)
    );
}

#[test]
fn a_word_in_a_list_of_a_history_delete_is_an_id_that_names_nothing() {
    for (value, wanted) in [
        ("all,failed", ids(&["all", "failed"])),
        ("a,completed", ids(&["a", "completed"])),
        ("%20all", ids(&["all"])),
        ("allx", ids(&["allx"])),
    ] {
        assert_eq!(
            request(&format!("mode=history&name=delete&value={value}")),
            SabRequest::Act(Action::DeleteHistory {
                ids: wanted,
                del_files: false,
                archive: true
            }),
            "{value}"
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
    for other in ["false", "no", "00", "0.0", "%200", "x"] {
        assert_eq!(
            request(&format!("mode=history&name=delete&value=a&archive={other}")),
            delete(true, false),
            "only the text 0 turns the archive off, as in 4.5.4 (`archive={other}`)"
        );
    }
    assert_eq!(
        request("mode=history&name=delete"),
        SabRequest::Error(SabError::NoValue)
    );
    assert!(
        matches!(
            request("mode=history&name=mark_as_completed&value=a"),
            SabRequest::Act(_)
        ),
        "mark_as_completed is built"
    );
}

#[test]
fn a_stranger_lists_the_queue() {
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
