//! The reader of `tests/shapes/prowlarr-v1.toml` and the comparator over it: the file holds every
//! endpoint of Tier 2 of the plan, a right answer matches, and no single change that breaks a
//! field (missing, extra, of another type, a date that is not one) gets by. The comparator is
//! what holds the running server to Prowlarr's field lists, so it has to be shown to see them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use serde_json::{Value, json};
use support::prowlarr_shape::{Shapes, Ty};

/// The endpoints of the Tier 2 row of "Prowlarr API tiers" in the plan.
const TIER_2: [(&str, &str); 14] = [
    ("GET", "/api"),
    ("GET", "/ping"),
    ("GET", "/api/v1/system/status"),
    ("GET", "/api/v1/indexer"),
    ("GET", "/api/v1/indexer/categories"),
    ("GET", "/api/v1/indexerstatus"),
    ("GET", "/api/v1/indexerstats"),
    ("GET", "/api/v1/search"),
    ("POST", "/api/v1/search"),
    ("POST", "/api/v1/search/bulk"),
    ("POST", "/api/v1/indexer/testall"),
    ("GET", "/api/v1/health"),
    ("GET", "/api/v1/history"),
    ("GET", "/api/v1/tag"),
];

fn ty(text: &str) -> Ty {
    Ty::parse(text).unwrap()
}

/// Every place in `value` below its root, as a JSON pointer.
fn pointers(value: &Value, at: &str, into: &mut Vec<String>) {
    match value {
        Value::Object(members) => {
            for (key, member) in members {
                let here = format!("{at}/{key}");
                into.push(here.clone());
                pointers(member, &here, into);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let here = format!("{at}/{index}");
                into.push(here.clone());
                pointers(item, &here, into);
            }
        }
        _ => {}
    }
}

fn parent_of(pointer: &str) -> (&str, &str) {
    pointer.rsplit_once('/').unwrap()
}

#[test]
fn the_file_has_the_endpoints_of_tier_2_and_no_others() {
    let shapes = Shapes::load();
    let mut have: Vec<(&str, &str)> = shapes
        .endpoints
        .iter()
        .map(|endpoint| (endpoint.method.as_str(), endpoint.path.as_str()))
        .collect();
    have.sort_unstable();
    let mut wanted = TIER_2.to_vec();
    wanted.sort_unstable();
    assert_eq!(have, wanted);
}

#[test]
fn a_right_answer_matches_for_every_endpoint() {
    let shapes = Shapes::load();
    for endpoint in &shapes.endpoints {
        let answer = shapes.sample(&endpoint.returns);
        let found = shapes.check(&endpoint.method, &endpoint.path, &answer);
        assert!(
            found.is_empty(),
            "{} {}: {found:?}\n{answer}",
            endpoint.method,
            endpoint.path
        );
    }
}

#[test]
fn the_resources_hold_the_field_lists_of_prowlarrs_openapi() {
    let shapes = Shapes::load();
    assert_eq!(
        shapes.fields_of("ApiInfoResource"),
        ["current", "deprecated"]
    );
    assert_eq!(shapes.fields_of("PingResource"), ["status"]);
    assert_eq!(shapes.fields_of("TagResource"), ["id", "label"]);
    assert_eq!(
        shapes.fields_of("IndexerStatusResource"),
        [
            "disabledTill",
            "id",
            "indexerId",
            "initialFailure",
            "mostRecentFailure"
        ]
    );
    assert_eq!(
        shapes.fields_of("HistoryResource"),
        [
            "data",
            "date",
            "downloadId",
            "eventType",
            "id",
            "indexerId",
            "successful"
        ]
    );
    assert_eq!(shapes.fields_of("SystemResource").len(), 31);
    assert_eq!(shapes.fields_of("IndexerResource").len(), 31);
    assert_eq!(shapes.fields_of("ReleaseResource").len(), 32);
}

#[test]
fn removing_any_field_of_any_answer_is_caught() {
    let shapes = Shapes::load();
    let mut tried = 0;
    for endpoint in &shapes.endpoints {
        let answer = shapes.sample(&endpoint.returns);
        let mut places = Vec::new();
        pointers(&answer, "", &mut places);
        for place in places {
            let (parent, key) = parent_of(&place);
            let mut broken = answer.clone();
            let holder = if parent.is_empty() {
                &mut broken
            } else {
                broken.pointer_mut(parent).unwrap()
            };
            let Some(members) = holder.as_object_mut() else {
                continue;
            };
            if shapes.is_map_at(&endpoint.returns, parent) {
                continue;
            }
            members.remove(key);
            let found = shapes.check(&endpoint.method, &endpoint.path, &broken);
            assert!(
                found.iter().any(|m| m.what.contains("missing")),
                "{} {} without {place} was not caught: {found:?}",
                endpoint.method,
                endpoint.path
            );
            tried += 1;
        }
    }
    assert!(tried > 200, "only {tried} removals were tried");
}

#[test]
fn a_field_that_is_not_in_the_resource_is_caught() {
    let shapes = Shapes::load();
    let mut tried = 0;
    for endpoint in &shapes.endpoints {
        let answer = shapes.sample(&endpoint.returns);
        let mut places = vec![String::new()];
        pointers(&answer, "", &mut places);
        for place in places {
            let mut broken = answer.clone();
            let target = if place.is_empty() {
                &mut broken
            } else {
                broken.pointer_mut(&place).unwrap()
            };
            let Some(members) = target.as_object_mut() else {
                continue;
            };
            if shapes.is_map_at(&endpoint.returns, &place) {
                continue;
            }
            members.insert("zzExtra".to_owned(), json!(1));
            let found = shapes.check(&endpoint.method, &endpoint.path, &broken);
            assert!(
                found.iter().any(|m| m.what.contains("no such field")),
                "{} {} with an extra field in {place:?} was not caught: {found:?}",
                endpoint.method,
                endpoint.path
            );
            tried += 1;
        }
    }
    assert!(tried > 30, "only {tried} extra fields were tried");
}

#[test]
fn a_value_of_another_json_type_is_caught_everywhere_but_where_the_type_is_any() {
    let shapes = Shapes::load();
    let mut tried = 0;
    for endpoint in &shapes.endpoints {
        let answer = shapes.sample(&endpoint.returns);
        let mut places = Vec::new();
        pointers(&answer, "", &mut places);
        for place in places {
            if place.ends_with("/fields/0/value") {
                continue;
            }
            let was = answer.pointer(&place).unwrap();
            let other = match was {
                Value::String(_) | Value::Null => json!(7),
                Value::Number(_) | Value::Bool(_) => json!("seven"),
                Value::Array(_) => json!({}),
                Value::Object(_) => json!([]),
            };
            let mut broken = answer.clone();
            *broken.pointer_mut(&place).unwrap() = other;
            let found = shapes.check(&endpoint.method, &endpoint.path, &broken);
            assert!(
                !found.is_empty(),
                "{} {} with {place} turned into another type was not caught",
                endpoint.method,
                endpoint.path
            );
            tried += 1;
        }
    }
    assert!(tried > 200, "only {tried} retypings were tried");
}

#[test]
fn null_is_right_where_a_type_has_a_question_mark_and_nowhere_else() {
    let shapes = Shapes::load();
    let mut nulled = 0;
    let mut refused = 0;
    for endpoint in &shapes.endpoints {
        let answer = shapes.sample(&endpoint.returns);
        let mut places = Vec::new();
        pointers(&answer, "", &mut places);
        for place in places {
            let was = answer.pointer(&place).unwrap();
            if was.is_null() {
                continue;
            }
            let mut broken = answer.clone();
            *broken.pointer_mut(&place).unwrap() = Value::Null;
            let found = shapes.check(&endpoint.method, &endpoint.path, &broken);
            if found.is_empty() {
                nulled += 1;
            } else {
                assert!(
                    found.iter().all(|m| m.what.contains("not nullable")),
                    "{place}: {found:?}"
                );
                refused += 1;
            }
        }
    }
    assert!(
        nulled > 50 && refused > 100,
        "{nulled} nulls ok, {refused} refused"
    );
}

#[test]
fn an_enum_takes_its_values_and_no_others() {
    let shapes = Shapes::load();
    let path = ("GET", "/api/v1/system/status");
    let mut status = shapes.sample(shapes.returns(path.0, path.1));
    for mode in ["console", "service", "tray"] {
        status["mode"] = json!(mode);
        assert!(shapes.check(path.0, path.1, &status).is_empty(), "{mode}");
    }
    for mode in ["Console", "daemon", ""] {
        status["mode"] = json!(mode);
        assert_eq!(shapes.check(path.0, path.1, &status).len(), 1, "{mode:?}");
    }
}

#[test]
fn a_date_is_a_string_in_rfc_3339() {
    let shapes = Shapes::load();
    let path = ("GET", "/api/v1/system/status");
    let mut status = shapes.sample(shapes.returns(path.0, path.1));
    for date in [
        "2023-11-14T22:13:20Z",
        "2023-11-14T22:13:20.5Z",
        "2023-11-14T22:13:20.1234567Z",
        "2023-11-14T22:13:20+02:00",
        "0001-01-01T00:00:00Z",
    ] {
        status["startTime"] = json!(date);
        assert!(shapes.check(path.0, path.1, &status).is_empty(), "{date}");
    }
    for date in [
        "2023-11-14",
        "2023-11-14 22:13:20Z",
        "2023-11-14T22:13:20",
        "2023-11-14T22:13:20.Z",
        "2023-11-14T22:13:20+0200",
        "Tue, 14 Nov 2023 22:13:20 GMT",
        "",
    ] {
        status["startTime"] = json!(date);
        assert_eq!(shapes.check(path.0, path.1, &status).len(), 1, "{date:?}");
    }
    status["startTime"] = json!(1_700_000_000);
    assert_eq!(shapes.check(path.0, path.1, &status).len(), 1);
}

#[test]
fn an_int_is_a_whole_number_of_32_bits_and_a_long_one_of_64() {
    let shapes = Shapes::load();
    let path = ("GET", "/api/v1/system/status");
    let mut status = shapes.sample(shapes.returns(path.0, path.1));
    for number in [
        json!(0),
        json!(-5),
        json!(2_147_483_647),
        json!(-2_147_483_648i64),
    ] {
        status["migrationVersion"] = number.clone();
        assert!(shapes.check(path.0, path.1, &status).is_empty(), "{number}");
    }
    for number in [
        json!(2_147_483_648i64),
        json!(1.0),
        json!(0.5),
        json!(u64::MAX),
    ] {
        status["migrationVersion"] = number.clone();
        assert_eq!(shapes.check(path.0, path.1, &status).len(), 1, "{number}");
    }
    let mut release = shapes.sample(shapes.returns("POST", "/api/v1/search"));
    release["size"] = json!(5_000_000_000u64);
    assert!(shapes.check("POST", "/api/v1/search", &release).is_empty());
    release["size"] = json!(u64::MAX);
    assert_eq!(shapes.check("POST", "/api/v1/search", &release).len(), 1);
    release["size"] = json!(1.5);
    assert_eq!(shapes.check("POST", "/api/v1/search", &release).len(), 1);
}

#[test]
fn a_list_is_checked_by_every_element_and_an_empty_one_is_right() {
    let shapes = Shapes::load();
    let path = ("GET", "/api/v1/tag");
    assert!(shapes.check(path.0, path.1, &json!([])).is_empty());
    assert!(
        shapes
            .check(
                path.0,
                path.1,
                &json!([{"id": 1, "label": "a"}, {"id": 2, "label": null}])
            )
            .is_empty()
    );
    let found = shapes.check(
        path.0,
        path.1,
        &json!([{"id": 1, "label": "a"}, {"id": "2", "label": "b"}]),
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].at, "$[1].id");
    assert_eq!(shapes.check(path.0, path.1, &json!({})).len(), 1);
}

#[test]
fn a_type_that_is_not_one_is_refused() {
    for text in [
        "",
        "array<",
        "array<>",
        "map<string",
        "two words",
        "string??",
        "list<int>",
    ] {
        assert!(Ty::parse(text).is_err(), "{text:?}");
    }
    for text in [
        "string",
        "int?",
        "array<array<long>>?",
        "map<string?>",
        "SystemResource",
    ] {
        assert!(Ty::parse(text).is_ok(), "{text:?}");
    }
    assert_eq!(ty("array<int>?"), ty("array<int>?"));
}

#[test]
fn a_file_that_names_a_resource_it_lacks_is_refused() {
    let text = r#"
[[endpoint]]
method = "GET"
path = "/x"
returns = "Missing"

[enum]

[resource.Other]
a = "string"
"#;
    assert!(Shapes::parse(text).unwrap_err().contains("Missing"));
    assert!(Shapes::parse("[unknown]\n").is_err());
}
