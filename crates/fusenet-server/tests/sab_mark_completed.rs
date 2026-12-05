//! What a request to `history` `mark_as_completed` reads, as `_api_history_mark_as_completed` of
//! SABnzbd 4.5.4 has it: a comma list of ids, and `expects one parameter` for none. The answer
//! is the recorded `{"status":true}` (`history_mark_completed`).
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

#[test]
fn the_value_is_a_comma_list_of_ids_with_the_blanks_dropped() {
    assert_eq!(
        request("mode=history&name=mark_as_completed&value=SABnzbd_nzo_g6i9e6rz"),
        SabRequest::Act(Action::MarkCompleted {
            ids: ids(&["SABnzbd_nzo_g6i9e6rz"])
        })
    );
    assert_eq!(
        request("mode=history&name=mark_as_completed&value=a,%20b,,c"),
        SabRequest::Act(Action::MarkCompleted {
            ids: ids(&["a", "b", "c"])
        })
    );
}

#[test]
fn no_id_is_expects_one_parameter() {
    for query in [
        "mode=history&name=mark_as_completed",
        "mode=history&name=mark_as_completed&value=",
        "mode=history&name=mark_as_completed&value=,",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Error(SabError::NoValue),
            "{query}"
        );
    }
}

#[test]
fn the_answer_is_the_recorded_status_whatever_the_ids_were() {
    assert_eq!(
        std::str::from_utf8(act::done().body()).unwrap(),
        r#"{"status":true}"#
    );
}

#[test]
fn another_name_is_the_list_and_delete_is_still_a_delete() {
    assert!(matches!(
        request("mode=history&name=mark_as_complete&value=a"),
        SabRequest::History(_)
    ));
    assert!(matches!(
        request("mode=history&name=delete&value=a"),
        SabRequest::Act(Action::DeleteHistory { .. })
    ));
}
