//! What a request to edit the queue or a job says, and the answers of those modes. The parse is
//! `SabRequest::parse`, whose rules are `_api_queue_*` and `_api_change_*` of SABnzbd 4.5.4
//! (`api.py`); the answers are the shapes recorded in `fixtures/sabnzbd-api/` (`queue_rename`,
//! `queue_sort_name`, `queue_purge`, `queue_change_complete_action`, `switch_*`, `change_*`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::domain::order::{Direction, SortKey};
use fusenet_server::domain::{Pp, Priority};
use fusenet_server::http::body::Params;
use fusenet_server::http::sab::edit::{self, Second};
use fusenet_server::http::sab::{JobEdit, SabAnswer, SabError, SabParams, SabRequest};

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

fn edited(query: &str) -> JobEdit {
    match request(query) {
        SabRequest::Edit(edit) => edit,
        other => panic!("{query}: {other:?}"),
    }
}

fn refused(query: &str) -> SabError {
    match request(query) {
        SabRequest::Error(error) => error,
        other => panic!("{query}: {other:?}"),
    }
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn body(answer: &SabAnswer) -> String {
    String::from_utf8(answer.body().to_vec()).unwrap()
}

#[test]
fn the_answer_of_an_edit_that_found_a_job_or_not_is_the_status_alone() {
    assert_eq!(body(&edit::status(true)), r#"{"status":true}"#);
    assert_eq!(body(&edit::status(false)), r#"{"status":false}"#);
}

#[test]
fn a_complete_action_that_sets_nothing_is_done_and_one_that_shuts_something_down_is_not_built() {
    for query in [
        "mode=queue&name=change_complete_action&value=none",
        "mode=queue&name=change_complete_action&value=",
        "mode=queue&name=change_complete_action",
        "mode=queue&name=change_complete_action&value=nonsense",
    ] {
        assert_eq!(edited(query), JobEdit::ClearCompleteAction, "{query}");
    }
    for action in [
        "shutdown_pc",
        "hibernate_pc",
        "standby_pc",
        "shutdown_program",
        "SHUTDOWN_PC",
    ] {
        assert_eq!(
            refused(&format!(
                "mode=queue&name=change_complete_action&value={action}"
            )),
            SabError::NotImplemented,
            "{action}: a client must never believe a shutdown is set"
        );
    }
}

#[test]
fn change_opts_reads_a_comma_list_of_ids_and_a_pp_of_digits() {
    assert_eq!(
        edited("mode=change_opts&value=a,%20b,,c&value2=2"),
        JobEdit::ChangePp {
            ids: ids(&["a", "b", "c"]),
            pp: Pp::Unpack
        }
    );
    for (text, pp) in [
        ("0", Pp::Download),
        ("1", Pp::Repair),
        ("2", Pp::Unpack),
        ("3", Pp::UnpackDelete),
        ("007", Pp::UnpackDelete),
    ] {
        assert_eq!(
            edited(&format!("mode=change_opts&value=a&value2={text}")),
            JobEdit::ChangePp {
                ids: ids(&["a"]),
                pp
            },
            "{text}"
        );
    }
}

#[test]
fn a_pp_past_3_is_all_of_post_processing_as_it_is_in_sabnzbd() {
    for text in ["4", "7", "99999999999999999999999"] {
        assert_eq!(
            edited(&format!("mode=change_opts&value=a&value2={text}")),
            JobEdit::ChangePp {
                ids: ids(&["a"]),
                pp: Pp::UnpackDelete
            },
            "{text}"
        );
    }
}

#[test]
fn change_opts_with_no_ids_or_a_pp_that_is_not_digits_is_item_does_not_exist() {
    for query in [
        "mode=change_opts",
        "mode=change_opts&value=a",
        "mode=change_opts&value=a&value2=",
        "mode=change_opts&value=a&value2=-1",
        "mode=change_opts&value=a&value2=1.5",
        "mode=change_opts&value=a&value2=two",
        "mode=change_opts&value2=1",
        "mode=change_opts&value=,%20,&value2=1",
    ] {
        assert_eq!(refused(query), SabError::NoItem, "{query}");
        assert_eq!(SabError::NoItem.text(), "item does not exist");
    }
}

#[test]
fn change_script_takes_none_in_any_case_as_no_script_and_any_other_name_as_it_came() {
    for script in ["None", "none", "NONE"] {
        assert_eq!(
            edited(&format!("mode=change_script&value=a,b&value2={script}")),
            JobEdit::ChangeScript {
                ids: ids(&["a", "b"]),
                script: None
            },
            "{script}"
        );
    }
    for script in ["notify.sh", "Notify", "../etc/passwd", "None.sh", "Default"] {
        assert_eq!(
            edited(&format!("mode=change_script&value=a&value2={script}")),
            JobEdit::ChangeScript {
                ids: ids(&["a"]),
                script: Some(script.into())
            },
            "{script}"
        );
    }
}

#[test]
fn change_script_with_no_ids_or_no_script_expects_one_parameter() {
    for query in [
        "mode=change_script",
        "mode=change_script&value=a",
        "mode=change_script&value=a&value2=",
        "mode=change_script&value2=None",
        "mode=change_script&value=,&value2=None",
    ] {
        assert_eq!(refused(query), SabError::NoValue, "{query}");
    }
}

#[test]
fn rename_reads_an_id_a_name_and_a_password_that_is_there_even_when_it_is_empty() {
    assert_eq!(
        edited("mode=queue&name=rename&value=SABnzbd_nzo_g6i9e6rz&value2=Renamed.Job&value3=pw123"),
        JobEdit::Rename {
            id: "SABnzbd_nzo_g6i9e6rz".into(),
            name: "Renamed.Job".into(),
            password: Some("pw123".into())
        }
    );
    assert_eq!(
        edited("mode=queue&name=rename&value=a&value2=New"),
        JobEdit::Rename {
            id: "a".into(),
            name: "New".into(),
            password: None
        },
        "no value3 leaves the passwords alone"
    );
    assert_eq!(
        edited("mode=queue&name=rename&value=a&value2=New&value3="),
        JobEdit::Rename {
            id: "a".into(),
            name: "New".into(),
            password: Some(String::new())
        },
        "an empty value3 is a password that is there: it clears the job's"
    );
    assert_eq!(
        edited("mode=queue&name=rename&value=a&value2=%20New%20name%20&value3=p%2Fw"),
        JobEdit::Rename {
            id: "a".into(),
            name: " New name ".into(),
            password: Some("p/w".into())
        },
        "the request's text is read as it is, and named when the job is"
    );
}

#[test]
fn rename_with_no_id_or_no_name_expects_two_parameters() {
    for query in [
        "mode=queue&name=rename",
        "mode=queue&name=rename&value=a",
        "mode=queue&name=rename&value2=New",
        "mode=queue&name=rename&value=&value2=New",
        "mode=queue&name=rename&value=a&value2=",
        "mode=queue&name=rename&value3=pw",
    ] {
        assert_eq!(refused(query), SabError::ExpectsTwoParameters, "{query}");
    }
}

#[test]
fn change_cat_reads_a_comma_list_of_ids_and_a_category_that_may_be_anything() {
    for (category, written) in [
        ("tv", "tv"),
        ("%2A", "*"),
        ("None", "None"),
        ("no%20such", "no such"),
    ] {
        assert_eq!(
            edited(&format!(
                "mode=change_cat&value=a,%20b,,c&value2={category}"
            )),
            JobEdit::ChangeCategory {
                ids: ids(&["a", "b", "c"]),
                category: written.into()
            },
            "{category}"
        );
    }
}

#[test]
fn change_cat_with_no_ids_or_no_category_expects_one_parameter() {
    for query in [
        "mode=change_cat",
        "mode=change_cat&value=a",
        "mode=change_cat&value=a&value2=",
        "mode=change_cat&value2=tv",
        "mode=change_cat&value=,&value2=tv",
    ] {
        assert_eq!(refused(query), SabError::NoValue, "{query}");
    }
}

#[test]
fn the_answer_of_a_switch_is_the_place_and_the_priority_or_minus_one_and_zero() {
    assert_eq!(
        body(&edit::switched(Some((1, Priority::Normal)))),
        r#"{"result":{"position":1,"priority":0}}"#,
        "fixtures/sabnzbd-api/switch_jobs"
    );
    assert_eq!(
        body(&edit::switched(Some((0, Priority::Force)))),
        r#"{"result":{"position":0,"priority":2}}"#,
        "fixtures/sabnzbd-api/switch_to_index"
    );
    assert_eq!(
        body(&edit::switched(Some((4, Priority::Low)))),
        r#"{"result":{"position":4,"priority":-1}}"#
    );
    assert_eq!(
        body(&edit::switched(None)),
        r#"{"result":{"position":-1,"priority":0}}"#
    );
}

#[test]
fn sort_reads_a_key_and_a_direction_and_a_key_it_does_not_know_sorts_nothing() {
    for (query, key, direction) in [
        (
            "sort=name&dir=asc",
            Some(SortKey::Name),
            Direction::Ascending,
        ),
        (
            "sort=NAME&dir=DESC",
            Some(SortKey::Name),
            Direction::Descending,
        ),
        ("sort=size", Some(SortKey::Size), Direction::Ascending),
        (
            "sort=bytes&dir=desc",
            Some(SortKey::Size),
            Direction::Descending,
        ),
        (
            "sort=avg_age&dir=desc",
            Some(SortKey::AvgAge),
            Direction::Descending,
        ),
        (
            "sort=remaining&dir=",
            Some(SortKey::Remaining),
            Direction::Ascending,
        ),
        (
            "sort=name&dir=sideways",
            Some(SortKey::Name),
            Direction::Ascending,
        ),
        ("sort=bogus&dir=desc", None, Direction::Descending),
    ] {
        assert_eq!(
            edited(&format!("mode=queue&name=sort&{query}")),
            JobEdit::Sort { key, direction },
            "{query}"
        );
    }
}

#[test]
fn sort_with_no_key_expects_two_parameters() {
    for query in [
        "mode=queue&name=sort",
        "mode=queue&name=sort&sort=",
        "mode=queue&name=sort&dir=desc",
    ] {
        assert_eq!(refused(query), SabError::ExpectsTwoParameters, "{query}");
    }
}

#[test]
fn switch_reads_the_job_and_a_place_that_is_an_index_when_it_is_a_number() {
    for (value2, second) in [
        (
            "SABnzbd_nzo_63jseyib",
            Second::Job("SABnzbd_nzo_63jseyib".into()),
        ),
        ("0", Second::Index(0)),
        ("12", Second::Index(12)),
        ("-1", Second::Index(-1)),
        ("%202%20", Second::Index(2)),
        ("%2B3", Second::Index(3)),
        ("1.5", Second::Job("1.5".into())),
        (
            "99999999999999999999",
            Second::Job("99999999999999999999".into()),
        ),
    ] {
        assert_eq!(
            edited(&format!(
                "mode=switch&value=SABnzbd_nzo_yayctsxv&value2={value2}"
            )),
            JobEdit::Switch {
                first: "SABnzbd_nzo_yayctsxv".into(),
                second
            },
            "{value2}"
        );
    }
}

#[test]
fn switch_with_no_job_or_no_place_expects_two_parameters() {
    for query in [
        "mode=switch",
        "mode=switch&value=a",
        "mode=switch&value2=b",
        "mode=switch&value=&value2=b",
        "mode=switch&value=a&value2=",
    ] {
        assert_eq!(refused(query), SabError::ExpectsTwoParameters, "{query}");
    }
}

#[test]
fn purge_reads_a_search_in_lower_case_and_whether_to_take_the_files_and_nothing_else() {
    assert_eq!(
        edited("mode=queue&name=purge"),
        JobEdit::Purge {
            search: None,
            del_files: false
        },
        "fixtures/sabnzbd-api/queue_purge"
    );
    for (query, search, del_files) in [
        ("search=ShOw", Some("show"), false),
        ("search=%20Show%20", Some(" show "), false),
        ("search=", None, false),
        ("del_files=1", None, true),
        ("del_files=2&search=x", Some("x"), true),
        ("del_files=0", None, false),
        ("del_files=", None, false),
        ("value=all&search=a", Some("a"), false),
        ("value=SABnzbd_nzo_x&del_files=1", None, true),
    ] {
        assert_eq!(
            edited(&format!("mode=queue&name=purge&{query}")),
            JobEdit::Purge {
                search: search.map(str::to_owned),
                del_files
            },
            "{query}: purge reads no ids, whatever value says"
        );
    }
}
