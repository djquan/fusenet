//! `output=xml`: the writer on documents, and what the SABnzbd mapping answers in it. Plan, "SABnzbd
//! API tiers" (Tier 3) and M11.
//!
//! The writer turns the JSON an answer was built as into the XML that SABnzbd 4.5.4 writes
//! (`api.py`, `report` and `XmlOutputFactory`), with one generic pass and no knowledge of any mode.
//! `ORACLE` holds documents with the bytes 4.5.4's own code gives them (`tests/xml-oracle.py` makes
//! them again), the other tests hold the rest of the contract: which characters and names a
//! document may hold, which element is the root, and that an answer in XML says what its JSON says.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod sab_support;
mod support;

use axum::http::{StatusCode, header};
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::sab::{Denial, SabAnswer, SabError, SabParams, xml};
use sab_support::{FEED, FULL, Keys, NZB, PASSWORD, World};
use serde_json::{Value, json};
use support::xml::{self as reader, PROLOG};

const XML: &str = "text/xml;charset=utf-8";

/// A document, the same document written by 4.5.4 from the prolog to the line feed after the
/// root, with that prolog and line feed taken off.
const ORACLE: &[(&str, &str, &str)] = &[
    (
        "types",
        r#"{"a":"x","b":1,"c":true,"d":false,"e":null,"f":-7,"g":18446744073709551615,"h":1.5}"#,
        "<result><a>x</a>\n<b>1</b>\n<c>True</c>\n<d>False</d>\n<e></e>\n<f>-7</f>\n<g>18446744073709551615</g>\n<h>1.5</h>\n</result>\n",
    ),
    (
        "containers",
        r#"{"empty_obj":{},"empty_list":[],"nested":{"x":{"y":[1,2]}}}"#,
        "<result><empty_obj></empty_obj>\n<empty_list></empty_list>\n<nested><x><y><item>1</item>\n<item>2</item>\n</y>\n</x>\n</nested>\n</result>\n",
    ),
    (
        "singular",
        r#"{"categories":["*","tv"],"servers":[{"name":"a"}],"scripts":["None"],"warnings":[{"type":"W"}],"files":[{"id":"a"}],"jobs":["j"],"rss":["f"],"other":["o"]}"#,
        "<result><categories><category>*</category>\n<category>tv</category>\n</categories>\n<servers><server><name>a</name>\n</server>\n</servers>\n<scripts><script>None</script>\n</scripts>\n<warnings><warning><type>W</type>\n</warning>\n</warnings>\n<files><file><id>a</id>\n</file>\n</files>\n<jobs><job>j</job>\n</jobs>\n<rss><feed>f</feed>\n</rss>\n<other><item>o</item>\n</other>\n</result>\n",
    ),
    (
        "mixed",
        r#"{"things":[{"a":1},[1,2],"x",null,true,3,1.5]}"#,
        "<things><slot><a>1</a>\n</slot>\n<list><item>1</item>\n<item>2</item>\n</list>\n<item>x</item>\n<item>None</item>\n<item>True</item>\n<item>3</item>\n<item>1.5</item>\n</things>\n",
    ),
    (
        "lists_of_lists",
        r#"{"files":[[1,2],[3]],"rows":[[["deep"]]]}"#,
        "<result><files><file><item>1</item>\n<item>2</item>\n</file>\n<file><item>3</item>\n</file>\n</files>\n<rows><list><list><item>deep</item>\n</list>\n</list>\n</rows>\n</result>\n",
    ),
    (
        "deep",
        r#"{"a":{"b":{"c":{"d":[[{"e":["x"]}]]}}}}"#,
        "<a><b><c><d><list><slot><e><item>x</item>\n</e>\n</slot>\n</list>\n</d>\n</c>\n</b>\n</a>\n",
    ),
    (
        "order",
        r#"{"z":1,"a":2,"m":3}"#,
        "<result><z>1</z>\n<a>2</a>\n<m>3</m>\n</result>\n",
    ),
    (
        "one_key",
        r#"{"queue":{"a":1}}"#,
        "<queue><a>1</a>\n</queue>\n",
    ),
    (
        "two_keys",
        r#"{"status":true,"nzo_ids":["SABnzbd_nzo_abc"]}"#,
        "<result><status>True</status>\n<nzo_ids><item>SABnzbd_nzo_abc</item>\n</nzo_ids>\n</result>\n",
    ),
    ("empty_object", r#"{}"#, "<result></result>\n"),
    (
        "top_array",
        r#"["a",["b"],{"c":1}]"#,
        "<result><item>a</item>\n<list><item>b</item>\n</list>\n<slot><c>1</c>\n</slot>\n</result>\n",
    ),
    ("top_empty_array", r#"[]"#, "<result></result>\n"),
    ("top_string", r#""scalar""#, "<result>scalar</result>\n"),
    ("top_number", r#"42"#, "<result>42</result>\n"),
    ("top_true", r#"true"#, "<result>True</result>\n"),
    (
        "status_true",
        r#"{"status":true}"#,
        "<result><status>True</status>\n</result>\n",
    ),
    (
        "status_false",
        r#"{"status":false}"#,
        "<result><status>False</status>\n</result>\n",
    ),
    (
        "status_list",
        r#"{"status":["a","b"]}"#,
        "<status><item>a</item>\n<item>b</item>\n</status>\n",
    ),
    ("status_string", r#"{"status":"x"}"#, "<status>x</status>\n"),
    (
        "status_object",
        r#"{"status":{"a":1}}"#,
        "<status><a>1</a>\n</status>\n",
    ),
    (
        "escapes",
        r#"{"s":"a & b < c > d \" e '"}"#,
        "<s>a &amp; b &lt; c &gt; d \" e '</s>\n",
    ),
    (
        "floats",
        r#"{"a":1.0,"b":0.1,"c":1e16,"d":1.5e-7,"e":-0.0,"f":100.0,"g":1e15,"h":0.0001,"i":0.00001,"j":123456789012345680.0}"#,
        "<result><a>1.0</a>\n<b>0.1</b>\n<c>1e+16</c>\n<d>1.5e-07</d>\n<e>-0.0</e>\n<f>100.0</f>\n<g>1000000000000000.0</g>\n<h>0.0001</h>\n<i>1e-05</i>\n<j>1.2345678901234568e+17</j>\n</result>\n",
    ),
    (
        "version",
        r#"{"version":"4.5.4"}"#,
        "<version>4.5.4</version>\n",
    ),
    (
        "error",
        r#"{"status":false,"error":"not implemented"}"#,
        "<result><status>False</status>\n<error>not implemented</error>\n</result>\n",
    ),
];

fn written(json: &str) -> String {
    String::from_utf8(xml::from_json(json.as_bytes(), false).unwrap()).unwrap()
}

fn document(body: &str) -> String {
    format!("{PROLOG}{body}\n")
}

fn parse(text: &str) -> reader::Element {
    reader::parse(text.as_bytes()).unwrap_or_else(|error| panic!("{error}\n{text}"))
}

mod documents {
    use super::*;

    #[test]
    fn every_document_is_written_as_4_5_4_writes_it() {
        for (name, json, body) in ORACLE {
            assert_eq!(written(json), document(body), "{name}");
        }
    }

    #[test]
    fn what_the_reader_takes_for_the_xml_of_a_document_is_what_the_oracle_wrote() {
        for (name, json, _) in ORACLE.iter().filter(|(name, _, _)| *name != "floats") {
            let root = parse(&written(json));
            let value: Value = serde_json::from_str(json).unwrap();
            reader::is_document_of(&value, &root, false)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
        }
    }

    #[test]
    fn the_reader_refuses_what_is_not_the_xml_of_the_document() {
        let value = json!({"a": ["x", "y"], "b": {"c": null}});
        let good = written(r#"{"a":["x","y"],"b":{"c":null}}"#);
        let root = parse(&good);
        assert_eq!(reader::is_document_of(&value, &root, false), Ok(()));
        for (what, wrong) in [
            ("an item renamed", good.replace("item", "slot")),
            (
                "a value changed",
                written(r#"{"a":["x","z"],"b":{"c":null}}"#),
            ),
            ("a member lost", written(r#"{"a":["x","y"],"b":{}}"#)),
            (
                "a null as text",
                written(r#"{"a":["x","y"],"b":{"c":"None"}}"#),
            ),
            (
                "a list as an object",
                written(r#"{"a":{"item":"x"},"b":{"c":null}}"#),
            ),
            ("a wrong root", good.replace("result", "queue")),
        ] {
            let found = reader::parse(wrong.as_bytes())
                .and_then(|root| reader::is_document_of(&value, &root, false));
            assert!(found.is_err(), "{what}: {found:?}");
        }
    }

    #[test]
    fn the_members_of_an_object_come_in_the_order_of_the_document() {
        let body = written(r#"{"z":1,"a":2,"m":3,"b":{"y":1,"x":2}}"#);
        let names: Vec<String> = parse(&body)
            .children
            .iter()
            .map(|child| child.name.clone())
            .collect();
        assert_eq!(names, ["z", "a", "m", "b"]);
        assert!(body.contains("<b><y>1</y>\n<x>2</x>\n</b>"), "{body}");
    }

    #[test]
    fn white_space_in_the_json_is_not_in_the_xml() {
        let compact = written(r#"{"queue":{"slots":[{"a":1},{"a":2}],"x":"y z"}}"#);
        let spread = written(
            "\n {\r\n \"queue\" : {\t\"slots\": [ {\"a\" : 1} , {\"a\":2}\n] ,\n\"x\" : \"y z\" }\n}\n ",
        );
        assert_eq!(spread, compact);
    }

    #[test]
    fn a_list_of_ten_thousand_items_is_ten_thousand_elements() {
        let items: Vec<Value> = (0..10_000).map(|n| json!({"n": n, "t": "x"})).collect();
        let json = serde_json::to_string(&json!({"slots": items})).unwrap();
        let root = parse(&written(&json));
        assert_eq!(root.name, "slots");
        assert_eq!(root.children.len(), 10_000);
        assert!(root.children.iter().all(|child| child.name == "slot"));
        assert_eq!(root.children[9_999].child("n").unwrap().text, "9999");
    }
}

mod roots {
    use super::*;

    fn root_of(json: &str, status_is_element: bool) -> String {
        let bytes = xml::from_json(json.as_bytes(), status_is_element).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        text.strip_prefix(PROLOG).unwrap().to_owned()
    }

    #[test]
    fn an_object_with_one_member_is_that_element() {
        assert_eq!(
            root_of(r#"{"queue":{"a":1}}"#, false),
            "<queue><a>1</a>\n</queue>\n\n"
        );
        assert_eq!(
            root_of(r#"{"version":"4.5.4"}"#, false),
            "<version>4.5.4</version>\n\n"
        );
        assert_eq!(
            root_of(r#"{"result":{"position":1,"priority":0}}"#, false),
            "<result><position>1</position>\n<priority>0</priority>\n</result>\n\n"
        );
    }

    #[test]
    fn any_other_object_is_result_and_so_is_everything_that_is_not_an_object() {
        for (json, body) in [
            (
                r#"{"a":1,"b":2}"#,
                "<result><a>1</a>\n<b>2</b>\n</result>\n\n",
            ),
            (r#"{}"#, "<result></result>\n\n"),
            (r#"[]"#, "<result></result>\n\n"),
            (r#"["a"]"#, "<result><item>a</item>\n</result>\n\n"),
            (r#""text""#, "<result>text</result>\n\n"),
            (r#"7"#, "<result>7</result>\n\n"),
            (r#"false"#, "<result>False</result>\n\n"),
        ] {
            assert_eq!(root_of(json, false), body, "{json}");
        }
    }

    #[test]
    fn a_bare_status_is_result_as_report_with_no_data_writes_it() {
        for (json, status) in [("true", "True"), ("false", "False")] {
            let json = format!(r#"{{"status":{json}}}"#);
            assert_eq!(
                root_of(&json, false),
                format!("<result><status>{status}</status>\n</result>\n\n"),
                "{json}"
            );
        }
    }

    #[test]
    fn a_bare_status_is_the_element_when_the_answer_says_it_is_report_with_the_keyword_status() {
        assert_eq!(
            root_of(r#"{"status":true}"#, true),
            "<status>True</status>\n\n"
        );
        assert_eq!(
            root_of(r#"{"status":false}"#, true),
            "<status>False</status>\n\n"
        );
    }

    #[test]
    fn a_status_that_is_not_a_bool_is_the_element_and_the_flag_changes_nothing_else() {
        for status_is_element in [false, true] {
            assert_eq!(
                root_of(r#"{"status":["a"]}"#, status_is_element),
                "<status><item>a</item>\n</status>\n\n"
            );
            assert_eq!(
                root_of(r#"{"status":{"a":1}}"#, status_is_element),
                "<status><a>1</a>\n</status>\n\n"
            );
            assert_eq!(
                root_of(r#"{"status":true,"nzo_ids":[]}"#, status_is_element),
                "<result><status>True</status>\n<nzo_ids></nzo_ids>\n</result>\n\n"
            );
        }
    }
}

mod text {
    use super::*;

    fn text_in(raw: &str) -> String {
        let json = serde_json::to_string(&json!({ "s": raw })).unwrap();
        let body = written(&json);
        parse(&body).text
    }

    fn body_of(raw: &str) -> String {
        let json = serde_json::to_string(&json!({ "s": raw })).unwrap();
        written(&json)
            .strip_prefix(PROLOG)
            .unwrap()
            .strip_prefix("<s>")
            .unwrap()
            .strip_suffix("</s>\n\n")
            .unwrap()
            .to_owned()
    }

    #[test]
    fn the_ampersand_and_the_angle_brackets_are_escaped_and_the_quotes_are_not() {
        assert_eq!(
            body_of(r#"a&b<c>d"e'f"#),
            r#"a&amp;b&lt;c&gt;d"e'f"#,
            "xml.sax.saxutils.escape, which is what xml_name calls"
        );
        assert_eq!(body_of("]]>"), "]]&gt;");
        assert_eq!(body_of("&amp;"), "&amp;amp;");
    }

    #[test]
    fn a_carriage_return_is_a_character_reference_so_a_parser_keeps_it() {
        assert_eq!(body_of("a\r\nb\rc"), "a&#13;\nb&#13;c");
        assert_eq!(text_in("a\r\nb\rc"), "a\r\nb\rc");
    }

    #[test]
    fn tab_and_line_feed_and_the_characters_after_the_controls_stay() {
        let kept = "tab\there\nline \u{7f}\u{85}\u{a0}\u{e9}\u{3042}\u{10000}\u{1f600}\u{fffd}";
        assert_eq!(body_of(kept), kept);
        assert_eq!(text_in(kept), kept);
    }

    #[test]
    fn the_characters_xml_forbids_become_the_replacement_character() {
        let forbidden = "\u{0}\u{1}\u{8}\u{b}\u{c}\u{e}\u{1f}\u{fffe}\u{ffff}";
        assert_eq!(body_of(forbidden), "\u{fffd}".repeat(9));
        assert_eq!(body_of("a\u{1}b"), "a\u{fffd}b");
        assert_eq!(text_in(forbidden), "\u{fffd}".repeat(9));
    }

    #[test]
    fn every_character_below_the_space_is_either_kept_or_replaced_and_the_document_parses() {
        let mut all = String::new();
        for code in 0..0x80u32 {
            all.push(char::from_u32(code).unwrap());
        }
        let expected: String = all
            .chars()
            .map(|c| match c {
                '\t' | '\n' | '\r' => c,
                c if u32::from(c) < 0x20 => '\u{fffd}',
                c => c,
            })
            .collect();
        assert_eq!(text_in(&all), expected);
    }

    #[test]
    fn an_empty_string_and_a_null_are_both_empty_elements() {
        assert_eq!(
            written(r#"{"a":"","b":null}"#),
            document("<result><a></a>\n<b></b>\n</result>\n")
        );
    }

    #[test]
    fn a_null_in_a_list_is_none_as_python_writes_it() {
        assert_eq!(
            written(r#"{"l":[null,"",true]}"#),
            document("<l><item>None</item>\n<item></item>\n<item>True</item>\n</l>\n")
        );
    }
}

mod names {
    use super::*;

    fn name_of(key: &str) -> String {
        let json = serde_json::to_string(&json!({ key: 1 })).unwrap();
        parse(&written(&json)).name
    }

    #[test]
    fn a_key_that_is_a_name_is_the_name() {
        for key in [
            "a",
            "A_b-c.d",
            "_x",
            "\u{e9}t\u{e9}",
            "\u{65e5}\u{672c}",
            "\u{1f600}",
            "a1",
        ] {
            assert_eq!(name_of(key), key);
        }
    }

    #[test]
    fn a_character_that_cannot_be_in_a_name_is_an_underscore() {
        for (key, name) in [
            ("my key", "my_key"),
            ("a:b", "a_b"),
            ("a<b>&c", "a_b__c"),
            ("a\"b'c", "a_b_c"),
            ("a\u{1}b", "a_b"),
            ("a/b\\c", "a_b_c"),
            ("a\u{e000}b", "a_b"),
            ("\u{d7}x", "_x"),
            ("news server (EU)", "news_server__EU_"),
        ] {
            assert_eq!(name_of(key), name, "{key:?}");
        }
    }

    #[test]
    fn a_name_that_cannot_start_with_its_first_character_gets_an_underscore_before_it() {
        for (key, name) in [
            ("2026-12-04", "_2026-12-04"),
            ("1", "_1"),
            ("-x", "_-x"),
            (".x", "_.x"),
            ("\u{b7}x", "_\u{b7}x"),
            ("\u{301}x", "_\u{301}x"),
        ] {
            assert_eq!(name_of(key), name, "{key:?}");
        }
    }

    #[test]
    fn no_key_at_all_is_an_underscore() {
        assert_eq!(name_of(""), "_");
        assert_eq!(name_of(":"), "_");
        assert_eq!(name_of("\u{e000}"), "_");
    }

    #[test]
    fn two_keys_can_make_the_same_name_and_both_stay() {
        assert_eq!(
            written(r#"{"a b":1,"a_b":2}"#),
            document("<result><a_b>1</a_b>\n<a_b>2</a_b>\n</result>\n")
        );
    }

    #[test]
    fn the_item_name_of_a_list_comes_from_the_element_it_is_in() {
        assert_eq!(
            written(r#"{"categories":[],"my servers":[{"a":1}],"servers":[{"a":1}]}"#),
            document(
                "<result><categories></categories>\n\
                 <my_servers><slot><a>1</a>\n</slot>\n</my_servers>\n\
                 <servers><server><a>1</a>\n</server>\n</servers>\n</result>\n"
            )
        );
    }

    #[test]
    fn a_name_in_every_place_a_key_can_be_is_made_a_name() {
        let hostile = "x <y> & \"z\" 1\u{1}";
        let json = serde_json::to_string(&json!({
            hostile: [{ hostile: { hostile: [hostile] } }],
            "plain": { hostile: null, "2026-01-01": 3 },
        }))
        .unwrap();
        let root = parse(&written(&json));
        let value: Value = serde_json::from_str(&json).unwrap();
        reader::is_document_of(&value, &root, false).unwrap();
        fn names(element: &reader::Element, found: &mut Vec<String>) {
            found.push(element.name.clone());
            for child in &element.children {
                names(child, found);
            }
        }
        let mut all = Vec::new();
        names(&root, &mut all);
        assert!(all.iter().all(|name| reader::is_name(name)), "{all:?}");
        assert!(all.contains(&"x__y_____z__1_".to_owned()), "{all:?}");
        assert!(all.contains(&"_2026-01-01".to_owned()), "{all:?}");
    }
}

mod numbers {
    use super::*;

    #[test]
    fn a_float_is_written_as_python_writes_str_of_it() {
        let floats = ORACLE
            .iter()
            .find(|(name, _, _)| *name == "floats")
            .unwrap();
        assert_eq!(written(floats.1), document(floats.2));
    }

    #[test]
    fn the_largest_and_the_smallest_integers_keep_every_digit() {
        assert_eq!(
            written(r#"{"a":18446744073709551615,"b":-9223372036854775808,"c":0}"#),
            document(
                "<result><a>18446744073709551615</a>\n<b>-9223372036854775808</b>\n\
                 <c>0</c>\n</result>\n"
            )
        );
    }
}

mod not_json {
    use super::*;

    #[test]
    fn what_is_not_exactly_one_json_document_is_an_error() {
        for bad in [
            "",
            " ",
            "{",
            "}",
            r#"{"a":}"#,
            r#"{"a":1,}"#,
            "[1,]",
            r#"{"a":1} {"b":2}"#,
            r#"{"a":1} x"#,
            r#"{"a" 1}"#,
            r#"{a:1}"#,
            "nul",
            "\u{feff}{}",
            r#"{"a":"\ud800"}"#,
        ] {
            assert!(xml::from_json(bad.as_bytes(), false).is_err(), "{bad:?}");
        }
        assert!(xml::from_json(b"{\"a\":\"\xff\"}", false).is_err());
    }

    #[test]
    fn nesting_deeper_than_the_json_reader_allows_is_an_error_and_not_a_stack_overflow() {
        let depth = 100_000;
        let deep = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(xml::from_json(deep.as_bytes(), false).is_err());
        let objects = format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
        assert!(xml::from_json(objects.as_bytes(), false).is_err());
        let fine = format!("{}1{}", "{\"a\":".repeat(60), "}".repeat(60));
        assert!(xml::from_json(fine.as_bytes(), false).is_ok());
    }
}

fn params(query: &str) -> Params {
    Params::from_query(Some(query))
}

fn answered<T: serde::Serialize>(value: &T, query: &str) -> SabAnswer {
    SabAnswer::json(value).formatted(&SabParams::new(&params(query)))
}

mod answers {
    use super::*;

    #[test]
    fn an_answer_in_xml_is_a_200_of_type_text_xml_with_the_headers_of_a_json_answer() {
        let answer = answered(&json!({"version": "4.5.4"}), "mode=version&output=xml");
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.content_type(), XML);
        assert_eq!(
            answer.body(),
            document("<version>4.5.4</version>\n").as_bytes()
        );
        let response = answer.into_response();
        let header = |name| response.headers().get(name).unwrap().to_str().unwrap();
        assert_eq!(header(header::CONTENT_TYPE), XML);
        assert_eq!(header(header::PRAGMA), "no-cache");
        assert_eq!(header(header::ACCESS_CONTROL_ALLOW_ORIGIN), "*");
        assert_eq!(header(header::X_FRAME_OPTIONS), "SameOrigin");
    }

    #[test]
    fn an_answer_nobody_asked_for_in_xml_is_left_as_it_is() {
        let json = json!({"a": [1, "b"], "c": null});
        let plain = SabAnswer::json(&json);
        for query in [
            "mode=x",
            "mode=x&output=json",
            "mode=x&output=text",
            "mode=x&output=",
            "mode=x&output=XML",
            "mode=x&output=xml%20",
            "mode=x&output=json&output=xml",
        ] {
            assert_eq!(answered(&json, query), plain, "{query}");
        }
        assert_eq!(plain.content_type(), "application/json;charset=UTF-8");
    }

    #[test]
    fn the_first_output_of_a_request_is_the_one_that_counts() {
        let xml = answered(&json!({"a": 1}), "mode=x&output=xml&output=json");
        assert_eq!(xml.content_type(), XML);
    }

    #[test]
    fn a_refusal_stays_the_plain_text_it_is_whatever_the_output() {
        for denial in [Denial::Required, Denial::Incorrect] {
            let plain = SabAnswer::denied(denial);
            let asked = plain
                .clone()
                .formatted(&SabParams::new(&params("output=xml")));
            assert_eq!(asked, plain);
            assert_eq!(asked.status(), StatusCode::FORBIDDEN);
            assert_eq!(asked.content_type(), "text/html;charset=utf-8");
            assert_eq!(asked.body(), denial.text().as_bytes());
        }
    }

    #[test]
    fn a_failure_keeps_its_status_and_is_the_result_of_report_with_an_error() {
        let asked = SabAnswer::internal_error().formatted(&SabParams::new(&params("output=xml")));
        assert_eq!(asked.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(asked.content_type(), XML);
        assert_eq!(
            asked.body(),
            document("<result><status>False</status>\n<error>internal error</error>\n</result>\n")
                .as_bytes()
        );
    }

    #[test]
    fn an_error_answer_is_the_recorded_error_xml() {
        let recorded =
            std::fs::read(support::fixtures::fixtures_dir().join("error_xml.body")).unwrap();
        let ours = SabAnswer::error(SabError::NotImplemented)
            .formatted(&SabParams::new(&params("mode=bogus&output=xml")));
        assert_eq!(ours.body(), recorded.as_slice());
    }

    #[test]
    fn the_modes_that_report_status_as_a_keyword_say_so_and_every_other_says_result() {
        let status = json!({"status": true});
        for mode in ["change_cat", "change_opts", "change_script"] {
            let answer = answered(&status, &format!("mode={mode}&output=xml"));
            assert_eq!(
                answer.body(),
                document("<status>True</status>\n").as_bytes(),
                "{mode}"
            );
        }
        for query in [
            "mode=pause&output=xml",
            "mode=resume&output=xml",
            "mode=queue&name=rename&output=xml",
            "mode=queue&name=change_cat&output=xml",
            "mode=history&name=delete&output=xml",
            "mode=Change_Cat&output=xml",
            "output=xml",
        ] {
            let answer = answered(&status, query);
            assert_eq!(
                answer.body(),
                document("<result><status>True</status>\n</result>\n").as_bytes(),
                "{query}"
            );
        }
    }
}

mod through_the_mapping {
    use super::*;

    const FULL_KEY: Presented = Presented::Key(KeyLevel::Full);

    fn answer(world: &World, query: &str, presented: Presented) -> SabAnswer {
        let params = params(query);
        let plain = sab_support::answer(&params, presented, &Keys, &world.facts());
        plain.formatted(&SabParams::new(&params))
    }

    fn json_of(answer: &SabAnswer) -> Value {
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        serde_json::from_slice(answer.body()).unwrap()
    }

    /// The mapping's answer to `query` in JSON, and in XML, which must be the XML of that JSON.
    fn both(world: &World, query: &str) -> (Value, reader::Element) {
        let json = json_of(&answer(world, &format!("{query}&output=json"), FULL_KEY));
        let xml = answer(world, &format!("{query}&output=xml"), FULL_KEY);
        assert_eq!(xml.status(), StatusCode::OK, "{query}");
        assert_eq!(xml.content_type(), XML, "{query}");
        (json, parse(std::str::from_utf8(xml.body()).unwrap()))
    }

    const QUERIES: &[&str] = &[
        "mode=version",
        "mode=auth",
        "mode=auth&key=0123456789abcdef0123456789abcdef",
        "mode=auth&key=wrong",
        "mode=get_config",
        "mode=get_config&section=misc",
        "mode=get_config&section=servers",
        "mode=get_config&section=categories",
        "mode=get_config&section=misc&keyword=complete_dir",
        "mode=get_config&section=nonesuch",
        "mode=get_cats",
        "mode=get_scripts",
        "mode=translate&value=hello",
        "mode=translate",
        "mode=fullstatus",
        "mode=fullstatus&skip_dashboard=1",
        "mode=status",
        "mode=queue",
        "mode=bogus",
        "mode=",
        "mode=rss_now",
        "mode=queue&name=delete",
        "mode=queue&name=priority&value=SABnzbd_nzo_tkyrysbl&value2=high",
        "mode=get_files",
    ];

    #[test]
    fn every_answer_the_mapping_gives_is_the_xml_of_its_json() {
        let world = World::default();
        for query in QUERIES {
            let (mut json, root) = both(&world, query);
            if *query == "mode=version" {
                let kept = json.as_object_mut().unwrap().remove("fusenet_version");
                assert!(kept.is_some());
            }
            reader::is_document_of(&json, &root, false)
                .unwrap_or_else(|error| panic!("{query}: {error}\n{root:?}\n{json}"));
        }
    }

    #[test]
    fn version_is_the_version_alone_in_xml_as_the_recording_has_it() {
        let world = World::default();
        let xml = answer(&world, "mode=version&output=xml", Presented::Nothing);
        assert_eq!(
            xml.body(),
            document("<version>4.5.0</version>\n").as_bytes(),
            "the root is what a client that reads the text of the root takes for the version"
        );
        let json = answer(&world, "mode=version", Presented::Nothing);
        assert!(
            String::from_utf8_lossy(json.body()).contains("fusenet_version"),
            "the JSON still has fusenet's own version beside it (plan Q8)"
        );
    }

    #[test]
    fn the_xml_of_an_error_is_result_with_status_false_and_the_text() {
        let world = World::default();
        let xml = answer(&world, "mode=bogus&output=xml", FULL_KEY);
        assert_eq!(
            xml.body(),
            document("<result><status>False</status>\n<error>not implemented</error>\n</result>\n")
                .as_bytes()
        );
    }

    #[test]
    fn a_refused_key_is_the_same_plain_403_in_every_output() {
        let world = World::default();
        for presented in [
            Presented::Nothing,
            Presented::Wrong,
            Presented::Key(KeyLevel::Nzb),
            Presented::Key(KeyLevel::Feed),
        ] {
            let json = answer(&world, "mode=queue&output=json", presented);
            let xml = answer(&world, "mode=queue&output=xml", presented);
            assert_eq!(xml, json, "{presented:?}");
            assert_eq!(xml.status(), StatusCode::FORBIDDEN);
            assert_eq!(xml.content_type(), "text/html;charset=utf-8");
        }
    }

    #[test]
    fn xml_shows_a_secret_exactly_when_json_does() {
        let world = World::default();
        for presented in [
            Presented::Nothing,
            Presented::Wrong,
            Presented::Key(KeyLevel::Nzb),
            Presented::Key(KeyLevel::Feed),
            FULL_KEY,
        ] {
            for query in [
                "mode=get_config",
                "mode=get_config&section=servers",
                "mode=get_config&section=misc&keyword=api_key",
                "mode=fullstatus",
                "mode=queue",
                "mode=version",
                "mode=auth&key=0123456789abcdef0123456789abcdef",
            ] {
                let json = answer(&world, &format!("{query}&output=json"), presented);
                let xml = answer(&world, &format!("{query}&output=xml"), presented);
                let (json, xml) = (
                    String::from_utf8_lossy(json.body()).into_owned(),
                    String::from_utf8_lossy(xml.body()).into_owned(),
                );
                for secret in [PASSWORD, FULL, NZB, FEED] {
                    assert_eq!(
                        json.contains(secret),
                        xml.contains(secret),
                        "{query} {presented:?} {secret}"
                    );
                }
            }
        }
        let full = answer(&world, "mode=get_config&output=xml", FULL_KEY);
        assert!(
            String::from_utf8_lossy(full.body()).contains(FULL),
            "the full key sees its own key in XML, as in JSON, so the check above looks at something"
        );
    }

    #[test]
    fn names_and_values_a_settings_file_holds_cannot_break_the_document() {
        let world = World::new(
            r#"
work_dir = "/data/incomplete"

[[server]]
name = "usenet <&> \"one\""
host = "news.example.com"
username = "me <&>"
password = "p]]>w"

[[category]]
name = "tv <b>"
dir = "tv & more"
"#,
        );
        for query in [
            "mode=get_config",
            "mode=get_config&section=servers",
            "mode=get_config&section=categories",
            "mode=get_cats",
            "mode=fullstatus",
        ] {
            let (json, root) = both(&world, query);
            reader::is_document_of(&json, &root, false)
                .unwrap_or_else(|error| panic!("{query}: {error}\n{root:?}"));
        }
        let (_, cats) = both(&world, "mode=get_cats");
        let names: Vec<&str> = cats.children.iter().map(|c| c.text.as_str()).collect();
        assert!(names.contains(&"tv <b>"), "{names:?}");
        let raw = answer(&world, "mode=get_cats&output=xml", FULL_KEY);
        assert!(String::from_utf8_lossy(raw.body()).contains("tv &lt;b&gt;"));
    }
}
