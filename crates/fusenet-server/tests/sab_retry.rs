//! What a request to `retry` reads, and the answers of `retry` and `retry_all`, as `_api_retry`
//! and `_api_retry_all` of SABnzbd 4.5.4 have them. The recordings give `retry_failed`
//! (`{"status":true,"nzo_id":<the new id>}`) and `retry_bad_id`; `retry_all` has none, so the
//! source decides: its answer lists the new ids under `status`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::domain::NzoId;
use fusenet_server::http::body::Params;
use fusenet_server::http::sab::retry;
use fusenet_server::http::sab::{Action, SabError, SabParams, SabRequest};

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

fn retry_of(id: &str, password: Option<&str>) -> SabRequest {
    SabRequest::Act(Action::Retry {
        id: id.to_owned(),
        password: password.map(str::to_owned),
    })
}

fn body(answer: &fusenet_server::http::sab::SabAnswer) -> &str {
    std::str::from_utf8(answer.body()).unwrap()
}

mod retry_request {
    use super::*;

    #[test]
    fn names_the_job_by_value_and_has_a_password_only_when_it_is_not_empty() {
        assert_eq!(
            request("mode=retry&value=SABnzbd_nzo_g6i9e6rz"),
            retry_of("SABnzbd_nzo_g6i9e6rz", None)
        );
        assert_eq!(
            request("mode=retry&value=SABnzbd_nzo_g6i9e6rz&password=hunter2"),
            retry_of("SABnzbd_nzo_g6i9e6rz", Some("hunter2"))
        );
        assert_eq!(
            request("mode=retry&value=SABnzbd_nzo_g6i9e6rz&password="),
            retry_of("SABnzbd_nzo_g6i9e6rz", None)
        );
        assert_eq!(
            request("mode=retry&value=a&password=one&password=two"),
            retry_of("a", Some("one")),
            "the first password counts"
        );
    }

    #[test]
    fn a_password_keeps_its_text_as_it_came() {
        assert_eq!(
            request("mode=retry&value=a&password=%20spaced%20%26%20odd%C3%A9"),
            retry_of("a", Some(" spaced & odd\u{e9}"))
        );
    }

    #[test]
    fn no_value_is_a_job_that_does_not_exist() {
        for query in ["mode=retry", "mode=retry&value=", "mode=retry&password=x"] {
            assert_eq!(
                request(query),
                SabRequest::Error(SabError::NoItem),
                "{query}"
            );
        }
    }

    #[test]
    fn a_value_that_is_no_id_is_asked_about_as_it_is_and_the_store_finds_no_job() {
        for value in ["nope", "a,b", "..%2F..%2Fetc"] {
            assert_eq!(
                request(&format!("mode=retry&value={value}")),
                retry_of(&value.replace("%2F", "/"), None),
                "{value}"
            );
        }
    }

    #[test]
    fn the_item_does_not_exist_error_is_4_5_4s_words() {
        assert_eq!(SabError::NoItem.text(), "item does not exist");
    }

    #[test]
    fn retry_all_takes_no_parameter() {
        for query in ["mode=retry_all", "mode=retry_all&value=a&name=b&password=c"] {
            assert_eq!(request(query), SabRequest::Act(Action::RetryAll), "{query}");
        }
    }
}

mod answers {
    use super::*;

    fn id(text: &str) -> NzoId {
        NzoId::parse(text).unwrap()
    }

    #[test]
    fn a_retry_answers_true_and_the_new_id() {
        assert_eq!(
            body(&retry::retried(&id("SABnzbd_nzo_rn21g022"))),
            r#"{"status":true,"nzo_id":"SABnzbd_nzo_rn21g022"}"#
        );
    }

    #[test]
    fn the_job_that_does_not_exist_is_the_recorded_error() {
        assert_eq!(
            body(&fusenet_server::http::sab::SabAnswer::error(
                SabError::NoItem
            )),
            r#"{"status":false,"error":"item does not exist"}"#
        );
    }

    #[test]
    fn retry_all_lists_the_new_ids_under_status_and_none_is_an_empty_list() {
        assert_eq!(
            body(&retry::retried_all(&[
                id("SABnzbd_nzo_aaaaaaaa"),
                id("SABnzbd_nzo_bbbbbbbb")
            ])),
            r#"{"status":["SABnzbd_nzo_aaaaaaaa","SABnzbd_nzo_bbbbbbbb"]}"#
        );
        assert_eq!(body(&retry::retried_all(&[])), r#"{"status":[]}"#);
    }
}
