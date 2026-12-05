//! `unblock_server`, `disconnect` and `watched_now`: what each reads of a request, which is
//! nothing but the mode and the action, and who may ask. What each does is `dispatch_probe.rs`,
//! `watch.rs` and the running binary's `serve_unblock.rs` and `serve_watched_now.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;

use axum::http::HeaderMap;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::Presented;
use fusenet_server::http::sab::{
    self, Need, Plan, SabError, SabParams, SabRequest, Surface, required_access,
};
use sab_support::{FULL, Keys, NZB, World};

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

#[test]
fn unblock_server_is_an_action_of_status_and_takes_any_value_or_none() {
    for query in [
        "mode=status&name=unblock_server",
        "mode=status&name=unblock_server&value=",
        "mode=status&name=unblock_server&value=news.example.com",
        "mode=status&name=unblock_server&value=a&value=b",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Surface(Surface::UnblockServer),
            "{query}"
        );
    }
    for query in [
        "mode=unblock_server",
        "mode=status&name=Unblock_Server&skip_dashboard=1",
        "mode=fullstatus&name=unblock_server&skip_dashboard=1",
    ] {
        assert!(
            !matches!(request(query), SabRequest::Surface(_)),
            "{query}: {:?}",
            request(query)
        );
    }
}

#[test]
fn disconnect_and_watched_now_are_modes_that_read_nothing_else() {
    for query in [
        "mode=disconnect",
        "mode=disconnect&name=x&value=y&output=xml",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Surface(Surface::Disconnect),
            "{query}"
        );
    }
    for query in [
        "mode=watched_now",
        "mode=watched_now&name=x&value=y&output=xml",
    ] {
        assert_eq!(
            request(query),
            SabRequest::Surface(Surface::WatchedNow),
            "{query}"
        );
    }
}

#[test]
fn a_mode_is_matched_exactly_and_only_in_the_mode_slot() {
    for query in [
        "mode=Disconnect",
        "mode=DISCONNECT",
        "mode=watched_now%20",
        "mode=Watched_Now",
        "mode=queue&name=disconnect",
        "mode=config&name=watched_now",
        "mode=history&name=watched_now",
    ] {
        assert!(
            !matches!(request(query), SabRequest::Surface(_)),
            "{query}: {:?}",
            request(query)
        );
    }
    assert_eq!(
        request("mode=Disconnect"),
        SabRequest::Error(SabError::NotImplemented)
    );
}

#[test]
fn the_full_key_alone_may_ask_and_every_other_credential_is_refused() {
    for query in [
        "mode=status&name=unblock_server",
        "mode=disconnect",
        "mode=watched_now",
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
    assert_eq!(required_access("disconnect"), sab::Access::Full);
    assert_eq!(required_access("watched_now"), sab::Access::Full);
}
