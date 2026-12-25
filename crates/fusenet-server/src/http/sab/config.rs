//! `get_config` and `get_cats`, built from the settings and the table.
//!
//! `get_config` answers every section of SABnzbd 4.5.4's configuration with the keys and the JSON
//! types of the recording `get_config_full.body`, in its order. The table of
//! [`super::config_table`], which `scripts/sab-config-table.py` writes from the recording, says
//! for each key whether it is a constant (4.5.4's value, for a key this server has no setting for:
//! the notification sections, the e-mail, RSS and schedule keys, the tuning of the downloader) or a
//! [`Setting`] this module reads from the settings and the facts of the request. `misc` ends with
//! `default_pp`, which 4.5.4 does not have: the level a job gets when its category says none, which
//! it keeps in the `pp` of the category `*`, and which `set_config` may write. `categories` always
//! starts with `*`, as SABnzbd's does. `servers` lists the news servers, and is left out when there
//! are none, as SABnzbd leaves it out. `rss` and `sorters` are 4.5.4's only when something is in
//! them, so they are never here.
//!
//! Only the full key reads a key or a password: `api_key`, `nzb_key` and the mask of a UI password
//! are absent for every other credential, as the news servers' passwords are.

use std::net::SocketAddr;
use std::path::Path;

use fusenet_config::{Category, HistoryRetention, MASK, NoDupes, Priority, Server, Settings};
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};

use super::Facts;
use super::access::reveals_secrets;
use super::config_table::{SECTIONS, Setting};
use super::reply::SabAnswer;
use super::status::speed_percent;
use crate::http::key::KeyLevel;
use crate::settings::DEFAULT_LISTEN;

/// The category a job gets when none is asked for.
const DEFAULT_CATEGORY: &str = "*";

/// The value of a key that no setting is behind, as 4.5.4 has it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Const {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(&'static str),
    List(&'static [&'static str]),
}

/// A key of a section of the table.
#[derive(Debug, Clone, Copy)]
pub(super) enum Slot {
    /// A key with no setting: 4.5.4's value.
    Const(&'static str, Const),
    /// A key that is a setting of this server.
    Setting(Setting),
}

#[derive(Serialize)]
#[serde(untagged)]
enum Scalar {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<String>),
}

impl From<Const> for Scalar {
    fn from(value: Const) -> Self {
        match value {
            Const::Int(number) => Self::Int(number),
            Const::Float(number) => Self::Float(number),
            Const::Bool(flag) => Self::Bool(flag),
            Const::Text(text) => Self::Text(text.to_owned()),
            Const::List(items) => Self::List(items.iter().map(|item| (*item).to_owned()).collect()),
        }
    }
}

fn text(value: impl Into<String>) -> Scalar {
    Scalar::Text(value.into())
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The keys of a section, in order, so that a keyword can pick one.
struct Keys(Vec<(&'static str, Scalar)>);

impl Serialize for Keys {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

/// The address the server listens on, as the file says, or its default.
fn listen(settings: &Settings) -> SocketAddr {
    settings.web.listen.unwrap_or(DEFAULT_LISTEN)
}

/// A folder as the file writes it, or the empty text for none.
fn optional_path(path: Option<&Path>) -> String {
    path.map_or_else(String::new, path_text)
}

impl Setting {
    /// What only the full key reads.
    fn is_secret(self) -> bool {
        matches!(self, Self::ApiKey | Self::NzbKey | Self::Password)
    }

    /// The value of the key, as 4.5.4 types it, from the settings and what the request was
    /// judged by.
    fn value(self, facts: &Facts<'_>) -> Scalar {
        let settings = facts.settings;
        let downloads = &settings.downloads;
        match self {
            Self::AdminDir => text(path_text(facts.data_dir)),
            Self::ApiKey => text(facts.api_key),
            Self::BandwidthMax => text(
                downloads
                    .bandwidth_max
                    .map_or_else(String::new, |rate| rate.bytes_per_second().to_string()),
            ),
            Self::BandwidthPerc => Scalar::Int(i64::from(speed_percent(settings))),
            Self::CompleteDir => text(path_text(facts.complete_dir)),
            Self::DefaultPp => Scalar::Int(i64::from(downloads.default_pp.number())),
            Self::DirscanDir => text(optional_path(downloads.watch_dir.as_deref())),
            Self::DownloadDir => text(path_text(facts.work_dir)),
            Self::DownloadFree => text(
                downloads
                    .download_free
                    .map_or_else(String::new, |size| size.bytes().to_string()),
            ),
            Self::HistoryRetentionNumber => {
                Scalar::Int(i64::from(retention(downloads.history_retention).1))
            }
            Self::HistoryRetentionOption => text(retention(downloads.history_retention).0),
            Self::Host => text(listen(settings).ip().to_string()),
            Self::HostWhitelist => Scalar::List(
                settings
                    .web
                    .allowed_hosts
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            ),
            Self::LogDir => text(path_text(&facts.data_dir.join("logs"))),
            Self::CleanupList => Scalar::List(downloads.output_policy.cleanup_list.clone()),
            Self::UnwantedExtensions => {
                Scalar::List(downloads.output_policy.unwanted_extensions.clone())
            }
            Self::IgnoreSamples => Scalar::Int(i64::from(downloads.output_policy.ignore_samples)),
            Self::NoDupes => Scalar::Int(match downloads.no_dupes {
                NoDupes::Off => 0,
                NoDupes::Discard => 1,
                NoDupes::Pause => 2,
                NoDupes::Fail => 3,
                NoDupes::Tag => 4,
            }),
            Self::NzbKey => text(facts.nzb_key),
            Self::Password => text(if facts.password_set { MASK } else { "" }),
            Self::Permissions => text(
                downloads
                    .permissions
                    .map_or_else(String::new, |mode| format!("{:o}", mode.bits())),
            ),
            Self::Port => text(listen(settings).port().to_string()),
            Self::ScriptDir => text(optional_path(downloads.scripts_dir.as_deref())),
            Self::UrlBase => text(settings.web.url_base.as_str()),
        }
    }
}

/// `history_retention_option` and `history_retention_number`: 4.5.4 keeps the kind and the count
/// apart.
fn retention(retention: HistoryRetention) -> (&'static str, u32) {
    match retention {
        HistoryRetention::All => ("all", 0),
        HistoryRetention::Days(days) => ("days-delete", days),
        HistoryRetention::Number(jobs) => ("number-delete", jobs),
    }
}

/// The keys of a section of the table, with the ones only the full key reads left out for any
/// other credential.
fn keys(slots: &[Slot], facts: &Facts<'_>, reveal: bool) -> Keys {
    Keys(
        slots
            .iter()
            .filter_map(|slot| match *slot {
                Slot::Const(key, value) => Some((key, Scalar::from(value))),
                Slot::Setting(setting) => {
                    (reveal || !setting.is_secret()).then(|| (setting.key(), setting.value(facts)))
                }
            })
            .collect(),
    )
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

/// A section of the answer.
#[derive(Serialize)]
#[serde(untagged)]
enum Body {
    Keys(Keys),
    Categories(Vec<CategoryEntry>),
    Servers(Vec<ServerEntry>),
}

impl Body {
    /// Only the items a keyword names, or all of them with none; nothing when none is left.
    fn pick(self, keyword: Option<&str>) -> Option<Self> {
        match self {
            Self::Keys(Keys(keys)) => {
                pick(keys, keyword, |entry| entry.0).map(|keys| Self::Keys(Keys(keys)))
            }
            Self::Categories(list) => {
                pick(list, keyword, |category| &category.name).map(Self::Categories)
            }
            Self::Servers(list) => pick(list, keyword, |server| &server.name).map(Self::Servers),
        }
    }
}

/// The sections that are left, in 4.5.4's order.
struct ConfigBody(Vec<(&'static str, Body)>);

impl Serialize for ConfigBody {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, body) in &self.0 {
            map.serialize_entry(name, body)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct ConfigReply {
    config: ConfigBody,
}

/// Every section this build has, in 4.5.4's order: the table's, then `categories` and `servers`.
fn sections(facts: &Facts<'_>, reveal: bool) -> Vec<(&'static str, Body)> {
    let settings = facts.settings;
    let mut sections: Vec<(&'static str, Body)> = SECTIONS
        .iter()
        .map(|(name, slots)| (*name, Body::Keys(keys(slots, facts, reveal))))
        .collect();
    sections.push(("categories", Body::Categories(categories(settings))));
    let servers = settings
        .servers
        .iter()
        .map(|server| server_entry(server, reveal))
        .collect();
    sections.push(("servers", Body::Servers(servers)));
    sections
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
    let keyword = section.and(keyword);
    let config = sections(facts, reveals_secrets(level))
        .into_iter()
        .filter(|(name, _)| section.is_none_or(|wanted| wanted == *name))
        .filter_map(|(name, body)| body.pick(keyword).map(|body| (name, body)))
        .collect();
    SabAnswer::json(&ConfigReply {
        config: ConfigBody(config),
    })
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
