//! The shape comparator over the 150 SABnzbd fixtures: a recorded answer matches itself, and no
//! single mutation of one that changes its type tree gets by.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;

use serde_json::Value;
use support::fixtures::{self, Fixture};
use support::mutate::{self, Mutation};
use support::shape::{self, Mode, Response};

fn json_fixtures(all: &[Fixture]) -> Vec<(&Fixture, Value)> {
    all.iter()
        .filter_map(|f| {
            let is_json = f
                .response
                .content_type
                .as_deref()
                .is_some_and(|c| c.starts_with("application/json"));
            if !is_json || f.response.body_not_recorded {
                return None;
            }
            let v = serde_json::from_slice(&f.response.body)
                .unwrap_or_else(|e| panic!("{}: {e}", f.name));
            Some((f, v))
        })
        .collect()
}

fn with_body(f: &Fixture, doc: &Value) -> Response {
    Response {
        body: serde_json::to_vec(doc).unwrap(),
        ..f.response.clone()
    }
}

#[test]
fn there_are_150_fixtures() {
    assert_eq!(fixtures::load_all().unwrap().len(), 150);
}

#[test]
fn every_fixture_matches_itself() {
    let all = fixtures::load_all().unwrap();
    let mut passed = 0;
    for f in &all {
        let m = shape::compare(&f.response, &f.response, Mode::Exact);
        assert!(m.is_empty(), "{}: {m:?}", f.name);
        passed += 1;
    }
    println!("shape: self-compare: {passed} of {}", all.len());
    assert_eq!(passed, 150);
}

#[test]
fn every_single_type_flip_is_caught() {
    let all = fixtures::load_all().unwrap();
    let docs = json_fixtures(&all);
    let (mut total, mut caught) = (0usize, 0usize);
    let mut by_mutation: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut missed = Vec::new();
    let mut equivalent = Vec::new();
    let mut equivalent_by_class: BTreeMap<String, usize> = BTreeMap::new();
    let mut disagreements = Vec::new();
    let mut mutants_total = 0usize;
    for (f, doc) in &docs {
        let original_facts = mutate::facts(doc);
        for m in mutate::mutants(doc) {
            let flip = matches!(m.mutation, Mutation::Flip(_));
            let label = match &m.mutation {
                Mutation::Flip(_) => "type flip".to_owned(),
                other => format!("{other:?}"),
            };
            let observable = mutate::facts(&m.value) != original_facts;
            let found =
                !shape::compare(&f.response, &with_body(f, &m.value), Mode::Exact).is_empty();
            mutants_total += 1;
            if found != observable {
                disagreements.push(format!(
                    "{} {} {:?}",
                    f.name,
                    mutate::render_path(&m.path),
                    m.mutation
                ));
            }
            // A mutant the facts cannot tell apart from the original is not a shape change.
            if !observable {
                *equivalent_by_class.entry(label).or_insert(0usize) += 1;
                equivalent.push(format!(
                    "{} {} {:?}",
                    f.name,
                    mutate::render_path(&m.path),
                    m.mutation
                ));
                continue;
            }
            let slot = by_mutation.entry(label).or_default();
            slot.0 += 1;
            if found {
                slot.1 += 1;
            }
            if flip {
                total += 1;
                if found {
                    caught += 1;
                }
            }
            if !found {
                missed.push(format!(
                    "{} {} {:?}",
                    f.name,
                    mutate::render_path(&m.path),
                    m.mutation
                ));
            }
        }
    }
    let flips_not_observable = equivalent_by_class.get("type flip").copied().unwrap_or(0);
    println!(
        "shape: json fixtures mutated: {}, nodes {}, type flips generated {}",
        docs.len(),
        (total + flips_not_observable) / 5,
        total + flips_not_observable
    );
    println!(
        "shape: mutants in all: {mutants_total}, comparator and facts disagree on {}",
        disagreements.len()
    );
    println!("shape: single type flips: caught {caught} of {total}");
    for (k, (t, c)) in &by_mutation {
        println!("shape:   {k}: caught {c} of {t}");
    }
    println!(
        "shape: equivalent mutants (shape unchanged): {} {equivalent_by_class:?}",
        equivalent.len()
    );
    for e in equivalent.iter().filter(|e| e.contains("Flip")) {
        println!("shape:   equivalent: {e}");
    }
    assert!(disagreements.is_empty(), "{disagreements:#?}");
    assert!(missed.is_empty(), "{missed:#?}");
    assert_eq!(caught, total);
}

#[test]
fn an_empty_list_where_the_fixture_list_has_elements_fails() {
    // A list is compared as the union of its elements, so emptying one list while a sibling list
    // at the same path still has elements does not change the shape: that is not observable.
    let all = fixtures::load_all().unwrap();
    let (mut total, mut caught, mut siblings_keep_it) = (0, 0, 0);
    for (f, doc) in json_fixtures(&all) {
        let original = mutate::facts(&doc);
        for m in mutate::mutants(&doc) {
            if m.mutation != Mutation::Empty {
                continue;
            }
            if mutate::facts(&m.value) == original {
                siblings_keep_it += 1;
                continue;
            }
            total += 1;
            if shape::compare(&f.response, &with_body(f, &m.value), Mode::Exact).is_empty() {
                println!("not caught: {} {}", f.name, mutate::render_path(&m.path));
            } else {
                caught += 1;
            }
        }
    }
    println!(
        "shape: emptied non-empty lists: caught {caught} of {total} (another {siblings_keep_it} left a sibling list with the same elements)"
    );
    assert!(total > 0);
    assert_eq!(caught, total);
}

#[test]
fn the_empty_queue_cannot_pass_for_the_queue_with_jobs() {
    let all = fixtures::load_all().unwrap();
    let by_name = |n: &str| all.iter().find(|f| f.name == n).unwrap();
    let with_jobs = by_name("queue_with_jobs");
    let empty = by_name("queue_empty");
    let problems = shape::compare(&with_jobs.response, &empty.response, Mode::Exact);
    assert!(
        problems
            .iter()
            .any(|m| m.problem == shape::Problem::EmptyList && m.path == "$.queue.slots[]"),
        "{problems:?}"
    );
}

mod comparator {
    use super::support::shape::*;

    fn json(status: u16, body: &str) -> Response {
        Response {
            status,
            content_type: Some("application/json;charset=UTF-8".into()),
            body: body.as_bytes().to_vec(),
            body_not_recorded: false,
        }
    }

    fn xml(body: &str) -> Response {
        Response {
            status: 200,
            content_type: Some("text/xml;charset=utf-8".into()),
            body: body.as_bytes().to_vec(),
            body_not_recorded: false,
        }
    }

    fn differs(e: &Response, a: &Response, mode: Mode) -> Vec<Problem> {
        compare(e, a, mode).into_iter().map(|m| m.problem).collect()
    }

    #[test]
    fn values_are_ignored_and_types_are_not() {
        let e = json(200, r#"{"a":1,"b":"x","c":[1,2],"d":null,"e":true}"#);
        assert!(
            compare(
                &e,
                &json(200, r#"{"a":99,"b":"y","c":[7],"d":null,"e":false}"#),
                Mode::Exact
            )
            .is_empty()
        );
        let flipped = json(200, r#"{"a":"1","b":"x","c":[1,2],"d":null,"e":true}"#);
        assert_eq!(
            differs(&e, &flipped, Mode::Exact),
            vec![Problem::Type {
                expected: "number".into(),
                actual: "string".into()
            }]
        );
    }

    #[test]
    fn a_list_is_the_union_of_its_elements() {
        let e = json(200, r#"{"l":[{"a":1},{"b":"x"}]}"#);
        assert!(compare(&e, &json(200, r#"{"l":[{"a":5,"b":"y"}]}"#), Mode::Exact).is_empty());
        assert_eq!(
            differs(&e, &json(200, r#"{"l":[{"a":5}]}"#), Mode::Exact),
            vec![Problem::MissingKey]
        );
    }

    #[test]
    fn an_empty_list_fails_where_the_fixture_has_elements_but_not_the_other_way() {
        let full = json(200, r#"{"l":[1]}"#);
        let empty = json(200, r#"{"l":[]}"#);
        assert_eq!(
            differs(&full, &empty, Mode::Exact),
            vec![Problem::EmptyList]
        );
        assert!(compare(&empty, &full, Mode::Exact).is_empty());
        assert!(compare(&empty, &empty, Mode::Exact).is_empty());
    }

    #[test]
    fn a_list_of_the_wrong_element_type_fails() {
        let e = json(200, r#"{"l":["a"]}"#);
        assert_eq!(
            differs(&e, &json(200, r#"{"l":["a",1]}"#), Mode::Exact),
            vec![Problem::Type {
                expected: "string".into(),
                actual: "number|string".into()
            }]
        );
    }

    #[test]
    fn null_is_its_own_type() {
        let e = json(200, r#"{"a":"x"}"#);
        assert_eq!(
            differs(&e, &json(200, r#"{"a":null}"#), Mode::Exact).len(),
            1
        );
    }

    #[test]
    fn exact_mode_wants_every_key_on_both_sides() {
        let e = json(200, r#"{"a":1,"b":2}"#);
        assert_eq!(
            differs(&e, &json(200, r#"{"a":1}"#), Mode::Exact),
            vec![Problem::MissingKey]
        );
        assert_eq!(
            differs(&e, &json(200, r#"{"a":1,"b":2,"c":3}"#), Mode::Exact),
            vec![Problem::ExtraKey]
        );
    }

    #[test]
    fn subset_mode_lets_the_actual_response_say_less_but_not_more() {
        let e = json(200, r#"{"a":1,"b":{"x":1,"y":2}}"#);
        assert!(compare(&e, &json(200, r#"{"b":{"x":7}}"#), Mode::Subset).is_empty());
        assert_eq!(
            differs(&e, &json(200, r#"{"b":{"z":7}}"#), Mode::Subset),
            vec![Problem::ExtraKey]
        );
        assert_eq!(
            differs(&e, &json(200, r#"{"b":{"x":"s"}}"#), Mode::Subset).len(),
            1
        );
    }

    #[test]
    fn status_and_content_type_are_compared() {
        let e = json(200, "{}");
        assert_eq!(
            differs(&e, &json(403, "{}"), Mode::Exact),
            vec![Problem::Status {
                expected: 200,
                actual: 403
            }]
        );
        let mut other = json(200, "{}");
        other.content_type = Some("text/html".into());
        assert!(matches!(
            differs(&e, &other, Mode::Exact)[0],
            Problem::ContentType { .. }
        ));
        let mut spaced = json(200, "{}");
        spaced.content_type = Some("application/json; charset=utf-8".into());
        assert!(compare(&e, &spaced, Mode::Exact).is_empty());
    }

    #[test]
    fn xml_compares_element_names_with_repeats_merged() {
        let e =
            xml("<?xml version=\"1.0\"?><r><s>True</s><ids><item>a</item><item>b</item></ids></r>");
        assert!(
            compare(
                &e,
                &xml("<r><s>False</s><ids><item>z</item></ids></r>"),
                Mode::Exact
            )
            .is_empty()
        );
        assert_eq!(
            differs(&e, &xml("<r><s>x</s><ids></ids></r>"), Mode::Exact),
            vec![Problem::MissingKey]
        );
        assert_eq!(
            differs(&e, &xml("<q><s/><ids><item/></ids></q>"), Mode::Exact),
            vec![Problem::XmlName]
        );
        assert_eq!(
            differs(&e, &xml("<r><s/><ids><item/></ids><t/></r>"), Mode::Exact),
            vec![Problem::XmlName]
        );
    }

    #[test]
    fn an_element_that_is_empty_in_the_recording_says_nothing_of_its_children() {
        let e = xml("<r><slots></slots><ids><item>a</item></ids></r>");
        assert!(
            compare(
                &e,
                &xml("<r><slots><slot><n>1</n></slot></slots><ids><item/></ids></r>"),
                Mode::Exact
            )
            .is_empty(),
            "a queue that was empty when it was recorded may have jobs"
        );
        assert_eq!(
            differs(
                &e,
                &xml("<r><slots></slots><ids><item/><other/></ids></r>"),
                Mode::Exact
            ),
            vec![Problem::XmlName],
            "what the recording has in it is held to it"
        );
        assert_eq!(
            differs(&e, &xml("<r><slots/><ids/></r>"), Mode::Exact),
            vec![Problem::MissingKey],
            "and an element that has children in the recording has them"
        );
    }

    #[test]
    fn text_bodies_compare_exactly_but_not_their_edges() {
        let t = |b: &str| Response {
            status: 403,
            content_type: Some("text/html;charset=utf-8".into()),
            body: b.as_bytes().to_vec(),
            body_not_recorded: false,
        };
        assert!(
            compare(
                &t("API Key Required"),
                &t("API Key Required\n"),
                Mode::Exact
            )
            .is_empty()
        );
        assert_eq!(
            differs(&t("API Key Required"), &t("API Key Incorrect"), Mode::Exact),
            vec![Problem::Text]
        );
    }

    #[test]
    fn an_unparseable_body_is_a_mismatch_not_a_pass() {
        let e = json(200, "{}");
        assert!(matches!(
            differs(&e, &json(200, "{"), Mode::Exact)[0],
            Problem::BodyParse { .. }
        ));
    }

    #[test]
    fn a_response_head_parses() {
        let head =
            "HTTP/1.1 403 Forbidden\nContent-Type: text/html;charset=utf-8\nContent-Length: 16\n";
        let r = Response::from_head_and_body(head, b"API Key Required".to_vec()).unwrap();
        assert_eq!(r.status, 403);
        assert_eq!(r.content_type.as_deref(), Some("text/html;charset=utf-8"));
        assert!(Response::from_head_and_body("garbage", vec![]).is_err());
    }
}

mod mutation {
    use super::support::mutate::*;
    use serde_json::Value;

    #[test]
    fn every_node_gets_five_flips() {
        let doc: Value = serde_json::from_str(r#"{"a":1,"b":[true,"x"]}"#).unwrap();
        let flips = mutants(&doc)
            .into_iter()
            .filter(|m| matches!(m.mutation, Mutation::Flip(_)))
            .count();
        // root, a, b, b[0], b[1]
        assert_eq!(flips, 5 * 5);
    }

    #[test]
    fn a_mutant_changes_exactly_one_site() {
        let doc: Value = serde_json::from_str(r#"{"a":1,"b":[true,"x"]}"#).unwrap();
        for m in mutants(&doc) {
            assert_ne!(m.value, doc, "{} {:?}", render_path(&m.path), m.mutation);
        }
    }

    #[test]
    fn facts_collapse_array_elements() {
        let a: Value = serde_json::from_str(r#"{"l":[{"a":1},{"a":2}]}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"l":[{"a":3}]}"#).unwrap();
        assert_eq!(facts(&a), facts(&b));
    }
}
