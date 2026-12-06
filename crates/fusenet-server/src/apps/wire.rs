//! An app's JSON, taken apart into what the sync diff reads and put together from what it writes.
//!
//! Every provider of Sonarr, Radarr and Lidarr is a resource with a few fields of its own (`name`,
//! `enableRss`, `priority`) and a list `fields` of `{name, value}`. The schema each app serves
//! (`/indexer/schema`, `/downloadclient/schema`) lists the fields it has, so a new entry starts as
//! the schema's entry with only the fields fusenet sets filled, and an entry that exists is
//! written back as the app gave it with only those fields changed. A field the app does not have
//! is not added: Radarr has no anime categories.

use serde_json::{Value, json};

use crate::domain::appsync::{
    Address, ClientSpec, Facts, IndexerSpec, RemoteClient, RemoteIndexer,
};

/// What an app says in place of a key it will not show.
pub const MASK: &str = "********";

/// The text of `value`, or none if it is not a string.
fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// The value of the field `name` of a resource.
fn field<'a>(resource: &'a Value, name: &str) -> Option<&'a Value> {
    resource
        .get("fields")?
        .as_array()?
        .iter()
        .find(|field| field.get("name").and_then(Value::as_str) == Some(name))?
        .get("value")
}

/// Whether the resource lists a field called `name`, whether or not it has a value.
fn has_field(resource: &Value, name: &str) -> bool {
    resource
        .get("fields")
        .and_then(Value::as_array)
        .is_some_and(|fields| {
            fields
                .iter()
                .any(|field| field.get("name").and_then(Value::as_str) == Some(name))
        })
}

/// Gives the field `name` the value, adding the field when the resource has none by that name.
fn put(resource: &mut Value, name: &str, value: Value) {
    let Some(fields) = resource
        .get_mut("fields")
        .and_then(|fields| fields.as_array_mut())
    else {
        return;
    };
    match fields
        .iter_mut()
        .find(|field| field.get("name").and_then(Value::as_str) == Some(name))
    {
        Some(field) => field["value"] = value,
        None => fields.push(json!({ "name": name, "value": value })),
    }
}

fn numbers(value: Option<&Value>) -> Vec<u32> {
    value
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|entry| entry.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default()
}

/// A path with one `/` in front and none behind, or empty.
fn path_of(text: &str) -> String {
    let trimmed = text.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

/// A SABnzbd client as an app lists it. `None` if it has no number or name.
pub fn parse_client(facts: &Facts, resource: &Value) -> Option<RemoteClient> {
    let host = field(resource, "host").and_then(text);
    let port = field(resource, "port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok());
    let at = match (host, port) {
        (Some(host), Some(port)) => Some(Address {
            host: host.to_owned(),
            port,
            tls: field(resource, "useSsl")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            base: path_of(field(resource, "urlBase").and_then(text).unwrap_or("")),
        }),
        _ => None,
    };
    Some(RemoteClient {
        id: resource.get("id")?.as_i64()?,
        name: text(resource.get("name")?)?.to_owned(),
        implementation: text(resource.get("implementation")?)?.to_owned(),
        at,
        category: field(resource, facts.category_field)
            .and_then(text)
            .map(str::to_owned),
    })
}

/// A Newznab indexer as an app lists it. `None` if it has no number or name.
pub fn parse_indexer(resource: &Value) -> Option<RemoteIndexer> {
    Some(RemoteIndexer {
        id: resource.get("id")?.as_i64()?,
        name: text(resource.get("name")?)?.to_owned(),
        implementation: text(resource.get("implementation")?)?.to_owned(),
        address: field(resource, "baseUrl").and_then(text).map(str::to_owned),
        api_path: field(resource, "apiPath").and_then(text).map(str::to_owned),
        categories: numbers(field(resource, "categories")),
        anime: numbers(field(resource, "animeCategories")),
        download_client: resource
            .get("downloadClientId")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    })
}

/// `base` with fusenet's client written into it: its place, its category and, when `key` is given,
/// its key. An entry that exists keeps its key unless one is given, since the app shows `MASK` and
/// takes `MASK` to mean the key it has.
pub fn client_resource(
    facts: &Facts,
    mut base: Value,
    spec: &ClientSpec,
    key: Option<&str>,
) -> Value {
    base["name"] = json!(spec.name);
    put(&mut base, "host", json!(spec.at.host));
    put(&mut base, "port", json!(spec.at.port));
    put(&mut base, "useSsl", json!(spec.at.tls));
    put(&mut base, "urlBase", json!(spec.at.base));
    put(&mut base, facts.category_field, json!(spec.category));
    if let Some(key) = key {
        put(&mut base, "apiKey", json!(key));
    }
    base
}

/// A new client: the schema's own, turned on, with fusenet's values.
pub fn new_client(facts: &Facts, schema: &Value, spec: &ClientSpec, key: &str) -> Value {
    let mut base = schema.clone();
    if let Some(object) = base.as_object_mut() {
        object.remove("presets");
    }
    base["enable"] = json!(true);
    client_resource(facts, base, spec, Some(key))
}

/// `base` with fusenet's indexer written into it. `client` is the download client its grabs go to,
/// when that is known.
pub fn indexer_resource(
    mut base: Value,
    spec: &IndexerSpec,
    client: Option<i64>,
    key: Option<&str>,
) -> Value {
    base["name"] = json!(spec.name);
    put(&mut base, "baseUrl", json!(spec.address));
    put(&mut base, "apiPath", json!(spec.api_path));
    put(&mut base, "categories", json!(spec.categories));
    if has_field(&base, "animeCategories") {
        put(&mut base, "animeCategories", json!(spec.anime));
    }
    if let Some(client) = client {
        base["downloadClientId"] = json!(client);
    }
    if let Some(key) = key {
        put(&mut base, "apiKey", json!(key));
    }
    base
}

/// A new indexer: the schema's own, searched in every way, with fusenet's values. `priority` is
/// fusenet's own for the indexer, which the app takes as a starting point.
pub fn new_indexer(
    schema: &Value,
    spec: &IndexerSpec,
    client: Option<i64>,
    key: &str,
    priority: u8,
) -> Value {
    let mut base = schema.clone();
    if let Some(object) = base.as_object_mut() {
        object.remove("presets");
    }
    for flag in [
        "enableRss",
        "enableAutomaticSearch",
        "enableInteractiveSearch",
    ] {
        base[flag] = json!(true);
    }
    base["priority"] = json!(priority);
    indexer_resource(base, spec, client, Some(key))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use fusenet_config::AppKind;

    use super::*;
    use crate::domain::appsync::facts;

    fn fixture(kind: &str, name: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/apps")
            .join(kind)
            .join(name);
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn schema(kind: &str, name: &str) -> Value {
        fixture(kind, name)[0].clone()
    }

    fn client() -> ClientSpec {
        ClientSpec {
            name: "fusenet".into(),
            at: Address {
                host: "fusenet".into(),
                port: 7272,
                tls: true,
                base: "/base".into(),
            },
            category: "mine".into(),
        }
    }

    fn indexer() -> IndexerSpec {
        IndexerSpec {
            name: "Fake (fusenet)".into(),
            address: "https://fusenet:7272/base/3/".into(),
            api_path: "/api".into(),
            categories: vec![5000, 5030],
            anime: vec![5070],
        }
    }

    #[test]
    fn each_kind_s_recorded_schema_gives_a_client_with_fusenet_s_values_in_the_fields_it_names() {
        for (kind, app, category) in [
            ("sonarr", AppKind::Sonarr, "tvCategory"),
            ("radarr", AppKind::Radarr, "movieCategory"),
            ("lidarr", AppKind::Lidarr, "musicCategory"),
        ] {
            let facts = facts(app);
            let schema = schema(kind, "downloadclient-schema.json");
            assert_eq!(schema["implementation"], "Sabnzbd", "{kind}");
            let made = new_client(facts, &schema, &client(), "the-full-key");
            assert_eq!(made["enable"], true, "{kind}");
            assert_eq!(made["name"], "fusenet", "{kind}");
            assert!(made.get("presets").is_none(), "{kind}");
            assert_eq!(field(&made, "host").unwrap(), "fusenet", "{kind}");
            assert_eq!(field(&made, "port").unwrap(), 7272, "{kind}");
            assert_eq!(field(&made, "useSsl").unwrap(), true, "{kind}");
            assert_eq!(field(&made, "urlBase").unwrap(), "/base", "{kind}");
            assert_eq!(field(&made, "apiKey").unwrap(), "the-full-key", "{kind}");
            assert_eq!(field(&made, category).unwrap(), "mine", "{kind}");
            assert_eq!(
                made["fields"].as_array().unwrap().len(),
                schema["fields"].as_array().unwrap().len(),
                "{kind}: no field is added or lost"
            );
            assert_eq!(
                field(&made, "username").unwrap_or(&Value::Null),
                &Value::Null,
                "{kind}: fields fusenet does not set stay as the schema has them"
            );
        }
    }

    #[test]
    fn each_kind_s_recorded_schema_gives_an_indexer_with_the_fields_it_has() {
        for (kind, anime) in [("sonarr", true), ("radarr", false), ("lidarr", false)] {
            let schema = schema(kind, "indexer-schema.json");
            assert_eq!(schema["implementation"], "Newznab", "{kind}");
            let made = new_indexer(&schema, &indexer(), Some(5), "the-feed-key", 12);
            for flag in [
                "enableRss",
                "enableAutomaticSearch",
                "enableInteractiveSearch",
            ] {
                assert_eq!(made[flag], true, "{kind} {flag}");
            }
            assert_eq!(made["priority"], 12, "{kind}");
            assert_eq!(made["downloadClientId"], 5, "{kind}");
            assert_eq!(made["name"], "Fake (fusenet)", "{kind}");
            assert_eq!(
                field(&made, "baseUrl").unwrap(),
                "https://fusenet:7272/base/3/"
            );
            assert_eq!(field(&made, "apiPath").unwrap(), "/api");
            assert_eq!(field(&made, "apiKey").unwrap(), "the-feed-key");
            assert_eq!(field(&made, "categories").unwrap(), &json!([5000, 5030]));
            assert_eq!(
                has_field(&made, "animeCategories"),
                anime,
                "{kind}: only the app that has anime categories gets them"
            );
            assert_eq!(
                made["fields"].as_array().unwrap().len(),
                schema["fields"].as_array().unwrap().len(),
                "{kind}: no field is added"
            );
        }
    }

    #[test]
    fn a_new_indexer_does_not_know_a_download_client_it_was_not_told_of() {
        let schema = schema("sonarr", "indexer-schema.json");
        let made = new_indexer(&schema, &indexer(), None, "k", 25);
        assert_eq!(made["downloadClientId"], 0);
    }

    #[test]
    fn an_entry_written_back_keeps_everything_but_what_fusenet_sets_and_its_masked_key() {
        let mut listed = new_indexer(
            &schema("sonarr", "indexer-schema.json"),
            &indexer(),
            Some(5),
            "k",
            25,
        );
        listed["id"] = json!(9);
        listed["tags"] = json!([2]);
        listed["enableRss"] = json!(false);
        listed["priority"] = json!(40);
        put(&mut listed, "apiKey", json!(MASK));
        put(&mut listed, "additionalParameters", json!("&extended=1"));
        let mut spec = indexer();
        spec.name = "Renamed (fusenet)".into();
        spec.categories = vec![5030];
        let written = indexer_resource(listed.clone(), &spec, Some(6), None);
        assert_eq!(written["id"], 9);
        assert_eq!(written["tags"], json!([2]));
        assert_eq!(
            written["enableRss"], false,
            "the user's choice is the user's"
        );
        assert_eq!(written["priority"], 40);
        assert_eq!(written["name"], "Renamed (fusenet)");
        assert_eq!(written["downloadClientId"], 6);
        assert_eq!(field(&written, "categories").unwrap(), &json!([5030]));
        assert_eq!(
            field(&written, "apiKey").unwrap(),
            MASK,
            "a key that is not being changed goes back as the app showed it"
        );
        assert_eq!(
            field(&written, "additionalParameters").unwrap(),
            "&extended=1"
        );
        let rekeyed = indexer_resource(listed, &spec, None, Some("new"));
        assert_eq!(field(&rekeyed, "apiKey").unwrap(), "new");
        assert_eq!(
            rekeyed["downloadClientId"], 5,
            "unknown leaves it as it was"
        );
    }

    #[test]
    fn what_an_app_lists_is_read_as_the_diff_wants_it() {
        let facts = facts(AppKind::Sonarr);
        let mut listed = new_client(
            facts,
            &schema("sonarr", "downloadclient-schema.json"),
            &client(),
            "k",
        );
        listed["id"] = json!(4);
        put(&mut listed, "urlBase", json!("base/"));
        let parsed = parse_client(facts, &listed).unwrap();
        assert_eq!(parsed.id, 4);
        assert_eq!(parsed.implementation, "Sabnzbd");
        assert_eq!(
            parsed.at.unwrap().base,
            "/base",
            "a base is read as one path"
        );
        assert_eq!(parsed.category.as_deref(), Some("mine"));

        let mut index = new_indexer(
            &schema("sonarr", "indexer-schema.json"),
            &indexer(),
            Some(4),
            "k",
            25,
        );
        index["id"] = json!(8);
        let parsed = parse_indexer(&index).unwrap();
        assert_eq!(parsed.id, 8);
        assert_eq!(
            parsed.address.as_deref(),
            Some("https://fusenet:7272/base/3/")
        );
        assert_eq!(parsed.categories, [5000, 5030]);
        assert_eq!(parsed.anime, [5070]);
        assert_eq!(parsed.download_client, 4);
    }

    #[test]
    fn a_resource_with_no_number_or_name_is_not_read_and_a_missing_field_is_unknown_not_empty() {
        let facts = facts(AppKind::Sonarr);
        assert!(parse_indexer(&json!({"name": "x", "implementation": "Newznab"})).is_none());
        assert!(parse_client(facts, &json!({"id": 1, "implementation": "Sabnzbd"})).is_none());
        let bare = parse_client(
            facts,
            &json!({"id": 1, "name": "x", "implementation": "Sabnzbd", "fields": []}),
        )
        .unwrap();
        assert_eq!((bare.at, bare.category), (None, None));
        let bare =
            parse_indexer(&json!({"id": 1, "name": "x", "implementation": "Newznab"})).unwrap();
        assert_eq!((bare.address, bare.api_path), (None, None));
        assert!(bare.categories.is_empty());
    }
}
