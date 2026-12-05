//! `browse` through the mapping: what each parameter is read as, who may ask, and the answer built
//! from a listing, in the shape of `_api_browse` of 4.5.4, in JSON and in XML (the documents of the
//! XML are those `tests/xml-oracle.py` makes with 4.5.4's own `XmlOutputFactory`). The folders are
//! `browse.rs`, and the binary is `fusenet-cli`: `serve_browse.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_support;
use crate::support;

use axum::http::StatusCode;
use fusenet_server::browse::{Entry, Listing, Options};
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::browse::Browse;
use fusenet_server::http::sab::{Need, Plan, SabAnswer, SabParams, plan};
use sab_support::{Keys, World};
use support::xml::PROLOG;

fn planned(query: &str, presented: Presented) -> Plan {
    plan(
        &Params::from_query(Some(query)),
        presented,
        &Keys,
        &World::default().facts(),
    )
}

fn browse_of(query: &str) -> Browse {
    match planned(query, Presented::Key(KeyLevel::Full)) {
        Plan::Needs {
            need: Need::Browse(browse),
            ..
        } => browse,
        other => panic!("{query}: {other:?}"),
    }
}

fn asked(name: &str, compact: bool, show_files: bool, show_hidden: bool) -> Browse {
    Browse {
        name: name.to_owned(),
        compact,
        options: Options {
            show_files,
            show_hidden,
        },
    }
}

#[test]
fn the_name_and_the_three_flags_are_read_as_4_5_4_reads_them() {
    assert_eq!(browse_of("mode=browse"), asked("", false, false, false));
    assert_eq!(
        browse_of("mode=browse&name=/tmp/sabrun/dl"),
        asked("/tmp/sabrun/dl", false, false, false)
    );
    assert_eq!(
        browse_of("mode=browse&name=%20~%2Fa%20b%20&compact=1&show_files=1&show_hidden_folders=1"),
        asked(" ~/a b ", true, true, true),
        "the name as it was sent: the white space is cut off by the folder rule"
    );
    for (value, set) in [
        ("1", true),
        ("2", true),
        ("-1", true),
        (" 3 ", true),
        ("0", false),
        ("00", false),
        ("true", false),
        ("yes", false),
        ("", false),
        ("1.5", false),
    ] {
        assert_eq!(
            browse_of(&format!(
                "mode=browse&compact={value}&show_files={value}&show_hidden_folders={value}"
            )),
            asked("", set, set, set),
            "a flag of {value:?}: the truth of int(value), and false for what is not one"
        );
    }
    assert_eq!(
        browse_of("mode=browse&show_hidden=1&hidden=1&files=1"),
        asked("", false, false, false),
        "only the names 4.5.4 reads"
    );
    assert_eq!(
        browse_of("mode=browse&name=/a&name=/b"),
        asked("/a", false, false, false),
        "the first of a name sent twice"
    );
    assert_eq!(
        browse_of("mode=browse&output=xml&name=/a"),
        asked("/a", false, false, false)
    );
}

#[test]
fn the_folder_a_request_lists_is_its_name_or_for_the_compact_form_the_folder_of_it() {
    for (name, listed) in [
        ("/tmp/sabrun/dl", "/tmp/sabrun"),
        ("/tmp/sabrun/dl/", "/tmp/sabrun/dl"),
        ("/tmp/sabrun/dl//", "/tmp/sabrun/dl"),
        ("/tmp", "/"),
        ("/", "/"),
        ("//", "//"),
        ("abc", ""),
        ("a/b", "a"),
        ("~/x", "~"),
        ("~/", "~"),
        ("", ""),
        ("a/b//c", "a/b"),
    ] {
        assert_eq!(
            asked(name, true, false, false).listed(),
            listed,
            "compact {name:?}"
        );
        assert_eq!(
            asked(name, false, false, false).listed(),
            name,
            "plain {name:?}"
        );
    }
}

#[test]
fn only_the_full_key_may_look_at_the_folders_of_the_machine() {
    for (presented, text) in [
        (Presented::Nothing, "API Key Required"),
        (Presented::Wrong, "API Key Incorrect"),
        (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
        (Presented::Key(KeyLevel::Feed), "API Key Incorrect"),
    ] {
        match planned("mode=browse&name=/", presented) {
            Plan::Answer(answer) => {
                assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{presented:?}");
                assert_eq!(answer.body(), text.as_bytes(), "{presented:?}");
            }
            other => panic!("{presented:?} was planned as {other:?}"),
        }
    }
}

#[test]
fn the_mode_is_matched_as_written() {
    for query in [
        "mode=Browse",
        "mode=browse_",
        "mode=config&name=browse",
        "mode=status&name=browse",
    ] {
        let planned = planned(query, Presented::Key(KeyLevel::Full));
        assert!(
            !matches!(
                planned,
                Plan::Needs {
                    need: Need::Browse(_),
                    ..
                }
            ),
            "{query} was planned as {planned:?}"
        );
    }
}

fn entry(name: &str, path: &str, dir: bool) -> Entry {
    Entry {
        name: name.to_owned(),
        path: path.to_owned(),
        dir,
    }
}

fn listing() -> Listing {
    Listing {
        current: "/a".to_owned(),
        parent: Some("/".to_owned()),
        entries: vec![entry("x <&>", "/a/x <&>", true), entry("f", "/a/f", false)],
    }
}

fn written(browse: &Browse, listing: &Listing, output: &str) -> SabAnswer {
    let params = Params::from_query(Some(&format!("mode=browse&output={output}")));
    browse.answer(listing).formatted(&SabParams::new(&params))
}

fn body(answer: &SabAnswer) -> &str {
    std::str::from_utf8(answer.body()).unwrap()
}

#[test]
fn the_answer_is_the_current_folder_then_the_parent_then_each_entry_as_4_5_4_writes_them() {
    let answer = asked("/a", false, true, false).answer(&listing());
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
    assert_eq!(
        body(&answer),
        r#"{"paths":[{"current_path":"/a"},{"name":"..","path":"/","dir":true},{"name":"x <&>","path":"/a/x <&>","dir":true},{"name":"f","path":"/a/f","dir":false}]}"#
    );
}

#[test]
fn the_root_has_no_parent_entry_and_a_folder_with_nothing_in_it_has_only_where_it_is() {
    let root = Listing {
        current: "/".to_owned(),
        parent: None,
        entries: vec![],
    };
    assert_eq!(
        body(&asked("", false, false, false).answer(&root)),
        r#"{"paths":[{"current_path":"/"}]}"#
    );
    assert_eq!(
        body(&asked("", true, false, false).answer(&root)),
        r#"{"paths":[]}"#
    );
}

#[test]
fn the_compact_answer_is_the_paths_of_the_folder_above_first_and_of_each_entry_and_no_more() {
    let answer = asked("/a/x", true, true, false).answer(&listing());
    assert_eq!(body(&answer), r#"{"paths":["/","/a/x <&>","/a/f"]}"#);
    let mut top = listing();
    top.parent = None;
    assert_eq!(
        body(&asked("/a/x", true, true, false).answer(&top)),
        r#"{"paths":["/a/x <&>","/a/f"]}"#
    );
}

#[test]
fn text_that_json_must_escape_is_escaped_and_nothing_else_is() {
    let tricky = Listing {
        current: "/q\"uote".to_owned(),
        parent: Some("/".to_owned()),
        entries: vec![
            entry("back\\slash", "/q\"uote/back\\slash", true),
            entry("tab\there", "/q\"uote/tab\there", false),
            entry("bad\u{fffd}", "/q\"uote/bad\u{fffd}", false),
            entry("日本", "/q\"uote/日本", true),
        ],
    };
    let text = body(&asked("/q", false, true, false).answer(&tricky)).to_owned();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    let paths = parsed["paths"].as_array().unwrap();
    assert_eq!(paths[0]["current_path"], "/q\"uote");
    assert_eq!(paths[2]["name"], "back\\slash");
    assert_eq!(paths[3]["name"], "tab\there");
    assert_eq!(paths[4]["path"], "/q\"uote/bad\u{fffd}");
    assert_eq!(paths[5]["name"], "日本");
    assert!(text.contains("日本"), "not escaped to \\u: {text}");
}

#[test]
fn in_xml_the_answer_is_the_document_4_5_4_writes_for_it() {
    let answer = written(&asked("/a", false, true, false), &listing(), "xml");
    assert_eq!(answer.content_type(), "text/xml;charset=utf-8");
    assert_eq!(
        body(&answer),
        format!(
            "{PROLOG}<paths><slot><current_path>/a</current_path>\n</slot>\n\
             <slot><name>..</name>\n<path>/</path>\n<dir>True</dir>\n</slot>\n\
             <slot><name>x &lt;&amp;&gt;</name>\n<path>/a/x &lt;&amp;&gt;</path>\n<dir>True</dir>\n</slot>\n\
             <slot><name>f</name>\n<path>/a/f</path>\n<dir>False</dir>\n</slot>\n</paths>\n\n"
        )
    );
    let compact = written(&asked("/a/x", true, true, false), &listing(), "xml");
    assert_eq!(
        body(&compact),
        format!(
            "{PROLOG}<paths><item>/</item>\n<item>/a/x &lt;&amp;&gt;</item>\n<item>/a/f</item>\n</paths>\n\n"
        )
    );
    let root = Listing {
        current: "/".to_owned(),
        parent: None,
        entries: vec![],
    };
    assert_eq!(
        body(&written(&asked("", false, false, false), &root, "xml")),
        format!("{PROLOG}<paths><slot><current_path>/</current_path>\n</slot>\n</paths>\n\n")
    );
    assert_eq!(
        body(&written(&asked("", true, false, false), &root, "xml")),
        format!("{PROLOG}<paths></paths>\n\n")
    );
}
