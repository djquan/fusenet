//! `get_config` and `get_cats`, built from the settings.
//!
//! `misc` holds the keys clients read (plan HP3), with the types of the recorded
//! `get_config.body`, and the three more that `set_config` may write: `download_free` and
//! `bandwidth_max` as whole bytes in text, and `default_pp` as a number, which 4.5.4 keeps in the
//! `pp` of the category `*`. `categories` always starts with `*`, as SABnzbd's does. `servers`
//! lists the news servers, and is left out when there are none, as SABnzbd leaves it out.

use std::path::Path;

use fusenet_config::{Category, HistoryRetention, MASK, NoDupes, Priority, Server, Settings};
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};

use super::Facts;
use super::access::reveals_secrets;
use super::reply::SabAnswer;
use crate::http::key::KeyLevel;

/// The category a job gets when none is asked for.
const DEFAULT_CATEGORY: &str = "*";

/// The keys of `misc` that only the full key reads.
const SECRET_KEYS: [&str; 2] = ["api_key", "nzb_key"];

#[derive(Serialize)]
#[serde(untagged)]
enum Scalar {
    Text(String),
    Int(i64),
}

fn text(value: impl Into<String>) -> Scalar {
    Scalar::Text(value.into())
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `misc` as an ordered list of keys, so that a keyword can pick one.
struct Misc(Vec<(&'static str, Scalar)>);

impl Serialize for Misc {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

fn misc(facts: &Facts<'_>, reveal: bool) -> Vec<(&'static str, Scalar)> {
    let downloads = &facts.settings.downloads;
    let (retention, number) = match downloads.history_retention {
        HistoryRetention::All => ("all", 0),
        HistoryRetention::Days(days) => ("days-delete", days),
        HistoryRetention::Number(jobs) => ("number-delete", jobs),
    };
    let no_dupes = match downloads.no_dupes {
        NoDupes::Off => 0,
        NoDupes::Discard => 1,
        NoDupes::Pause => 2,
        NoDupes::Fail => 3,
        NoDupes::Tag => 4,
    };
    let mut misc = vec![
        ("complete_dir", text(path_text(facts.complete_dir))),
        ("download_dir", text(path_text(facts.work_dir))),
        ("history_retention", text("")),
        ("history_retention_option", text(retention)),
        ("history_retention_number", Scalar::Int(i64::from(number))),
        ("pre_check", Scalar::Int(0)),
        ("api_key", text(facts.api_key)),
        ("nzb_key", text(facts.nzb_key)),
        ("url_base", text(facts.settings.web.url_base.as_str())),
        ("no_dupes", Scalar::Int(no_dupes)),
        ("replace_spaces", Scalar::Int(0)),
        ("replace_dots", Scalar::Int(0)),
        (
            "download_free",
            text(
                downloads
                    .download_free
                    .map_or_else(String::new, |size| size.bytes().to_string()),
            ),
        ),
        (
            "bandwidth_max",
            text(
                downloads
                    .bandwidth_max
                    .map_or_else(String::new, |rate| rate.bytes_per_second().to_string()),
            ),
        ),
        (
            "default_pp",
            Scalar::Int(i64::from(downloads.default_pp.number())),
        ),
    ];
    if !reveal {
        misc.retain(|(key, _)| !SECRET_KEYS.contains(key));
    }
    misc
}

#[derive(Serialize)]
struct CategoryEntry {
    name: String,
    order: u32,
    pp: String,
    script: String,
    dir: String,
    newzbin: String,
    priority: i32,
}

/// SABnzbd's numbers: -100 is "whatever the default says", which the default category cannot
/// say, so for it that is normal.
fn priority_number(priority: Priority, is_default_category: bool) -> i32 {
    match priority {
        Priority::Default if is_default_category => 0,
        Priority::Default => -100,
        Priority::Low => -1,
        Priority::Normal => 0,
        Priority::High => 1,
        Priority::Force => 2,
    }
}

fn category_entry(
    category: Option<&Category>,
    name: &str,
    order: u32,
    default_pp: &str,
) -> CategoryEntry {
    let is_default = name == DEFAULT_CATEGORY;
    let pp = match category.and_then(|c| c.pp) {
        Some(pp) => pp.number().to_string(),
        None if is_default => default_pp.to_owned(),
        None => String::new(),
    };
    CategoryEntry {
        name: name.to_owned(),
        order,
        pp,
        script: category
            .and_then(|c| c.script.clone())
            .unwrap_or_else(|| "Default".to_owned()),
        dir: category.map(|c| path_text(&c.dir)).unwrap_or_default(),
        newzbin: String::new(),
        priority: category.map_or(0, |c| priority_number(c.priority, is_default)),
    }
}

/// The default category first, from the file when it has one, then the rest in the file's order.
fn categories(settings: &Settings) -> Vec<CategoryEntry> {
    let default_pp = settings.downloads.default_pp.number().to_string();
    let default = settings
        .categories
        .iter()
        .find(|c| c.name == DEFAULT_CATEGORY);
    let others = settings
        .categories
        .iter()
        .filter(|c| c.name != DEFAULT_CATEGORY);
    let mut list = vec![category_entry(default, DEFAULT_CATEGORY, 0, &default_pp)];
    for (index, category) in others.enumerate() {
        let order = u32::try_from(index + 1).unwrap_or(u32::MAX);
        list.push(category_entry(
            Some(category),
            &category.name,
            order,
            &default_pp,
        ));
    }
    list
}

#[derive(Serialize)]
struct ServerEntry {
    name: String,
    displayname: String,
    host: String,
    port: u16,
    username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<&'static str>,
    connections: u16,
    ssl: u8,
    enable: u8,
    priority: u8,
}

fn server_entry(server: &Server, reveal: bool) -> ServerEntry {
    ServerEntry {
        name: server.name.clone(),
        displayname: server.name.clone(),
        host: server.host.clone(),
        port: server.port,
        username: server.username.clone().unwrap_or_default(),
        password: reveal.then_some(if server.password.is_some() { MASK } else { "" }),
        connections: server.connections,
        ssl: u8::from(server.tls),
        enable: u8::from(server.enabled),
        priority: server.priority,
    }
}

/// Only the items a keyword names, or all of them with none; nothing when none is left.
fn pick<T>(mut items: Vec<T>, keyword: Option<&str>, name: impl Fn(&T) -> &str) -> Option<Vec<T>> {
    if let Some(keyword) = keyword {
        items.retain(|item| name(item) == keyword);
    }
    (!items.is_empty()).then_some(items)
}

#[derive(Serialize, Default)]
struct ConfigBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    misc: Option<Misc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    categories: Option<Vec<CategoryEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    servers: Option<Vec<ServerEntry>>,
}

#[derive(Serialize)]
struct ConfigReply {
    config: ConfigBody,
}

/// `mode=get_config`. With no `section` it is every section this build has, and the `keyword`
/// is ignored. With one, it is that section, or the one item the `keyword` names, matched
/// exactly. A section or a keyword it does not have is `{"config":{}}`, as in SABnzbd. `level`
/// is the credential of the request: only the full key reads a key or sees that a server has a
/// password.
pub fn get_config(
    facts: &Facts<'_>,
    level: Option<KeyLevel>,
    section: Option<&str>,
    keyword: Option<&str>,
) -> SabAnswer {
    let reveal = reveals_secrets(level);
    let settings = facts.settings;
    let servers = || {
        settings
            .servers
            .iter()
            .map(|server| server_entry(server, reveal))
            .collect()
    };
    let mut body = ConfigBody::default();
    match section {
        None => {
            body.misc = Some(Misc(misc(facts, reveal)));
            body.categories = Some(categories(settings));
            body.servers = pick(servers(), None, |s: &ServerEntry| &s.name);
        }
        Some("misc") => {
            body.misc = pick(misc(facts, reveal), keyword, |entry| entry.0).map(Misc);
        }
        Some("categories") => {
            body.categories = pick(categories(settings), keyword, |c| &c.name);
        }
        Some("servers") => {
            body.servers = pick(servers(), keyword, |s: &ServerEntry| &s.name);
        }
        Some(_) => {}
    }
    SabAnswer::json(&ConfigReply { config: body })
}

#[derive(Serialize)]
struct CategoriesReply {
    categories: Vec<String>,
}

/// `mode=get_cats`: the names, the default first.
pub fn get_cats(facts: &Facts<'_>) -> SabAnswer {
    SabAnswer::json(&CategoriesReply {
        categories: categories(facts.settings)
            .into_iter()
            .map(|category| category.name)
            .collect(),
    })
}
