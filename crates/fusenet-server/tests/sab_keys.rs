//! `config&name=set_apikey` and `set_nzbkey` as the mapping sees them, and `create_backup`, which
//! shares their level: who may ask (the full key alone, as in 4.5.4 where the three are level 3),
//! what the request comes to, and the bytes of the answer. The key is made, stored and checked by
//! the config writer (`tests/key_rotation.rs`), and the running binary is `serve_keys.rs` of
//! `fusenet-cli`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use axum::http::{StatusCode, header};
use fusenet_config::Secret;
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::keys::{self, Rotated};
use fusenet_server::http::sab::{Need, Plan, SabAnswer, SabError, SabParams, plan};
use sab_support::{Keys, World};
use support::xml::PROLOG;

const KEY: &str = "f9eae1f8e65743b9902492e3000457e8";

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

fn full(query: &str) -> Plan {
    planned(query, Presented::Key(KeyLevel::Full))
}

#[test]
fn the_full_key_alone_may_rotate_a_key_or_make_a_backup() {
    for (query, need) in [
        ("mode=config&name=set_apikey", Need::RotateKey(Rotated::Api)),
        ("mode=config&name=set_nzbkey", Need::RotateKey(Rotated::Nzb)),
        ("mode=config&name=create_backup", Need::CreateBackup),
    ] {
        assert_eq!(
            full(query),
            Plan::Needs {
                need,
                level: Some(KeyLevel::Full)
            },
            "{query}"
        );
        for (presented, body) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
            (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
        ] {
            let Plan::Answer(answer) = planned(query, presented) else {
                panic!("{query}: needs something for {body}");
            };
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{query}");
            assert_eq!(answer.content_type(), "text/html;charset=utf-8", "{query}");
            assert_eq!(answer.body(), body.as_bytes(), "{query}");
        }
    }
}

#[test]
fn the_nzb_key_is_told_what_the_recording_says_it_is_told() {
    // `config_set_apikey_refused`: the NZB key asks for a rotation of the full key.
    let Plan::Answer(answer) = planned(
        "mode=config&name=set_apikey&output=json",
        Presented::Key(KeyLevel::Nzb),
    ) else {
        panic!("the NZB key was let through");
    };
    assert_eq!(
        (answer.status(), answer.body()),
        (StatusCode::FORBIDDEN, &b"API Key Incorrect"[..])
    );
}

#[test]
fn only_the_two_keys_of_sabnzbd_are_rotated_and_by_their_exact_names() {
    for query in [
        "mode=config&name=set_feedkey",
        "mode=config&name=set_api_key",
        "mode=config&name=SET_APIKEY",
        "mode=config&name=set_apikey%20",
        "mode=config&name=set_prowlarr_api_key",
        "mode=config&name=set_password",
        "mode=set_apikey",
        "mode=set_nzbkey",
        "mode=create_backup",
        "mode=queue&name=set_apikey",
    ] {
        match full(query) {
            Plan::Answer(answer) => assert_eq!(
                answer.body(),
                br#"{"status":false,"error":"not implemented"}"#,
                "{query}"
            ),
            Plan::Needs {
                need: Need::Queue(_),
                ..
            } => assert!(query.starts_with("mode=queue"), "{query}"),
            Plan::Needs { need, .. } => panic!("{query}: needs {need:?}"),
        }
    }
}

#[test]
fn what_else_a_request_carries_changes_nothing_about_what_it_asks() {
    for query in [
        "mode=config&name=set_apikey&value=abc&keyword=api_key&apikey=0123456789abcdef0123456789abcdef",
        "mode=config&name=set_apikey&name=set_nzbkey",
    ] {
        assert_eq!(
            full(query),
            Plan::Needs {
                need: Need::RotateKey(Rotated::Api),
                level: Some(KeyLevel::Full)
            },
            "{query}: a value cannot choose the new key"
        );
    }
    assert_eq!(
        full("mode=config&name=create_backup&value=/etc&dir=/tmp"),
        Plan::Needs {
            need: Need::CreateBackup,
            level: Some(KeyLevel::Full)
        },
        "a request cannot choose where a backup goes"
    );
}

#[test]
fn the_answer_is_the_key_under_its_own_name_as_the_recording_has_it() {
    let secret = Secret::new(KEY);
    let api = keys::rotated(Rotated::Api, &secret);
    assert_eq!(api.status(), StatusCode::OK);
    assert_eq!(api.content_type(), "application/json;charset=UTF-8");
    assert_eq!(
        api.body(),
        format!(r#"{{"apikey":"{KEY}"}}"#).as_bytes(),
        "the recording `config_set_apikey_rotates`"
    );
    assert_eq!(
        keys::rotated(Rotated::Nzb, &secret).body(),
        format!(r#"{{"nzbkey":"{KEY}"}}"#).as_bytes()
    );
}

#[test]
fn in_xml_the_key_is_the_root() {
    let secret = Secret::new(KEY);
    for (which, name) in [(Rotated::Api, "apikey"), (Rotated::Nzb, "nzbkey")] {
        let params = Params::from_query(Some("mode=config&output=xml"));
        let answer = keys::rotated(which, &secret).formatted(&SabParams::new(&params));
        assert_eq!(
            std::str::from_utf8(answer.body()).unwrap(),
            format!("{PROLOG}<{name}>{KEY}</{name}>\n\n")
        );
        assert_eq!(answer.content_type(), "text/xml;charset=utf-8");
    }
}

#[test]
fn a_rotation_that_could_not_be_done_says_so_in_words_of_fusenets_own() {
    let pinned = SabAnswer::error(SabError::KeyPinned);
    assert_eq!(pinned.status(), StatusCode::OK);
    assert_eq!(
        std::str::from_utf8(pinned.body()).unwrap(),
        r#"{"status":false,"error":"the key is set by an environment variable or a file, so it was not changed"}"#
    );
    for answer in [pinned, keys::rotated(Rotated::Api, &Secret::new(KEY))] {
        assert_eq!(
            answer
                .into_response()
                .headers()
                .get(header::PRAGMA)
                .map(|value| value.as_bytes().to_vec()),
            Some(b"no-cache".to_vec()),
            "a key is never cached"
        );
    }
}
