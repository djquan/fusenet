//! The five actions of `mode=status` that act on the folders a job left (`unblock_server` is
//! `sab_probe.rs`'s), and the `folders` of `fullstatus` that lists them. The parse is
//! `SabRequest::parse`, whose rules are `_api_status` and the `_api_*orphan` functions of 4.5.4;
//! what each does is `dispatch_orphans.rs`, `add_stored.rs` and the running binary's
//! `serve_orphans.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::HeaderMap;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::Presented;
use fusenet_server::http::sab::{
    self, Need, Plan, SabError, SabParams, SabRequest, Surface, required_access,
};
use sab_support::{FULL, Keys, NZB, World};
use serde_json::{Value, json};

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn a_named_orphan_is_read_as_the_text_the_client_wrote() {
    for value in [
        HEX,
        "../escape",
        "/etc",
        "a/b",
        "Dup.Test.3",
        "%20",
        "a%20b",
        "x",
    ] {
        let text = Params::from_query(Some(&format!("value={value}")))
            .get("value")
            .unwrap()
            .to_owned();
        assert_eq!(
            request(&format!("mode=status&name=delete_orphan&value={value}")),
            SabRequest::Surface(Surface::DeleteOrphan(text.clone())),
            "{value}"
        );
        assert_eq!(
            request(&format!("mode=status&name=add_orphan&value={value}")),
            SabRequest::Surface(Surface::AddOrphan(text)),
            "{value}"
        );
    }
}

#[test]
fn no_value_is_an_item_that_does_not_exist() {
    for name in ["delete_orphan", "add_orphan"] {
        for query in [
            format!("mode=status&name={name}"),
            format!("mode=status&name={name}&value="),
            format!("mode=status&name={name}&value=&skip_dashboard=1"),
        ] {
            assert_eq!(
                request(&query),
                SabRequest::Error(SabError::NoItem),
                "{query}"
            );
        }
    }
}

#[test]
fn the_actions_for_all_orphans_take_no_value_and_ignore_one() {
    for query in [
        "mode=status&name=delete_all_orphan",
        "mode=status&name=delete_all_orphan&value=",
        "mode=status&name=delete_all_orphan&value=whatever",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Surface(Surface::DeleteAllOrphans),
            "{query}"
        );
    }
    for query in [
        "mode=status&name=add_all_orphan",
        "mode=status&name=add_all_orphan&value=x",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Surface(Surface::AddAllOrphans),
            "{query}"
        );
    }
}

#[test]
fn a_name_is_matched_exactly_and_only_in_the_mode_status() {
    for query in [
        "mode=status&name=Delete_Orphan&value=x&skip_dashboard=1",
        "mode=status&name=delete_orphans&value=x&skip_dashboard=1",
        "mode=fullstatus&name=delete_orphan&value=x&skip_dashboard=1",
        "mode=queue&name=delete_orphan&value=x",
        "mode=delete_orphan&value=x",
    ] {
        assert!(
            !matches!(request(query), SabRequest::Surface(_)),
            "{query}: {:?}",
            request(query)
        );
    }
}

fn plan_of(query: &str, presented: Presented) -> Plan {
    let params = Params::from_query(Some(query));
    sab::plan(&params, presented, &Keys, &World::default().facts())
}

#[test]
fn the_full_key_alone_may_ask_and_every_other_credential_is_refused_before_a_value_is_read() {
    for name in [
        "delete_orphan",
        "delete_all_orphan",
        "add_orphan",
        "add_all_orphan",
    ] {
        let query = format!("mode=status&name={name}&value={HEX}");
        assert!(
            matches!(
                plan_of(&query, Presented::of(&Keys, Some(FULL), &HeaderMap::new())),
                Plan::Needs {
                    need: Need::Surface(_),
                    ..
                }
            ),
            "{name}"
        );
        for key in [Some(NZB), Some("wrong"), None] {
            let presented = Presented::of(&Keys, key, &HeaderMap::new());
            let Plan::Answer(answer) = plan_of(&query, presented) else {
                panic!("{name} with {key:?} is not refused");
            };
            assert_eq!(answer.status(), 403, "{name} with {key:?}");
        }
    }
    assert_eq!(required_access("status"), sab::Access::Full);
}

fn status_of(folders: &[&str]) -> Value {
    let mut world = World::default();
    world.status.folders = folders.iter().map(|name| (*name).to_owned()).collect();
    let params = Params::from_query(Some("mode=fullstatus&skip_dashboard=1"));
    let presented = Presented::of(&Keys, Some(FULL), &HeaderMap::new());
    let answer = sab_support::answer(&params, presented, &Keys, &world.facts());
    serde_json::from_slice(answer.body()).unwrap()
}

#[test]
fn fullstatus_lists_the_folders_it_is_given_in_order_and_none_is_an_empty_list() {
    assert_eq!(status_of(&[])["status"]["folders"], json!([]));
    assert_eq!(
        status_of(&[HEX, "b"])["status"]["folders"],
        json!([HEX, "b"])
    );
}

#[test]
fn fullstatus_in_xml_lists_the_folders_as_items() {
    let mut world = World::default();
    world.status.folders = vec!["one".to_owned(), "two".to_owned()];
    let params = Params::from_query(Some("mode=fullstatus&skip_dashboard=1&output=xml"));
    let presented = Presented::of(&Keys, Some(FULL), &HeaderMap::new());
    let answer = sab_support::answer(&params, presented, &Keys, &world.facts());
    let text = std::str::from_utf8(answer.body()).unwrap();
    assert!(
        text.contains("<folders><item>one</item>\n<item>two</item>\n</folders>\n"),
        "{text}"
    );
}
