//! What fusenet wants an app to hold, what the app holds, and the steps that make the second the
//! first (the plan's "Connect Sonarr, Radarr or Lidarr in one step", and HP15: the sync converges).
//!
//! ```text
//!   settings + keys + caps ──► Wanted ┐
//!   app_remote rows ───────────► Owned ├─► plan_client / plan_indexers ──► one Change for each entry
//!   what the app lists ───────► Remote ┘
//! ```
//!
//! Nothing here reads a file, a clock or a socket, and no secret passes through it: an app hands
//! its keys back masked, so a key that changed cannot be seen in what the app lists, and what the
//! rows remember of a key is its [`KeyDigest`]. The caller turns a [`Change`] into a request.
//!
//! Which entries are fusenet's is settled in this order, so a sync touches nothing it did not make:
//!
//! 1. A row of `app_remote` names the entry, the app still lists it, and it still looks like what
//!    fusenet wrote: a SABnzbd client, or a Newznab indexer, at fusenet's address or with fusenet's
//!    name. A number the app gave again to an entry of the user's (its database was made again, or
//!    restored, or `url` names another instance) is not fusenet's, and the row is forgotten.
//! 2. Otherwise an entry that is unmistakably fusenet's own address: an indexer whose `baseUrl` is
//!    the one fusenet would give it, or a SABnzbd client at the host, port and base of
//!    `fusenet_url`. It is adopted: a database that was lost does not leave a second copy.
//!
//! Everything else the app lists, a user's own indexers and download clients, is not read as
//! anything but a name that is taken.

use std::collections::{BTreeMap, BTreeSet};

use fusenet_config::{App, AppKind};
use sha2::{Digest, Sha256};

/// What a key looked like when it was pushed. The app masks keys, so this is how the next sync
/// knows the key it holds is the key fusenet has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDigest([u8; 32]);

impl KeyDigest {
    /// The digest of `key`.
    pub fn of(key: &str) -> Self {
        Self(Sha256::digest(key.as_bytes()).into())
    }

    /// The digest as stored.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// A stored digest, or none if the bytes are not one.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        <[u8; 32]>::try_from(bytes).ok().map(Self)
    }
}

/// What differs between kinds of app: the shape of its API and what it searches for.
#[derive(Debug, PartialEq, Eq)]
pub struct Facts {
    /// The app's own name for itself, which `system/status` says.
    pub app_name: &'static str,
    /// Where its API is.
    pub api_root: &'static str,
    /// The field of its SABnzbd client that holds the category.
    pub category_field: &'static str,
    /// The category the Connect form starts with.
    pub default_category: &'static str,
    /// The Newznab category a new fusenet category covers.
    pub default_newznab: u32,
    /// The categories the app searches, which an indexer is given those of its caps among.
    pub categories: &'static [u32],
    /// The categories an app searches as anime. Only Sonarr has them.
    pub anime: &'static [u32],
}

/// What is true of each kind of app, as read from its source and its schema.
pub const fn facts(kind: AppKind) -> &'static Facts {
    match kind {
        AppKind::Sonarr => &Facts {
            app_name: "Sonarr",
            api_root: "/api/v3",
            category_field: "tvCategory",
            default_category: "tv",
            default_newznab: 5000,
            categories: &[5000, 5010, 5020, 5030, 5040, 5045, 5050, 5090],
            anime: &[5070],
        },
        AppKind::Radarr => &Facts {
            app_name: "Radarr",
            api_root: "/api/v3",
            category_field: "movieCategory",
            default_category: "movies",
            default_newznab: 2000,
            categories: &[
                2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060, 2070, 2080, 2090,
            ],
            anime: &[],
        },
        AppKind::Lidarr => &Facts {
            app_name: "Lidarr",
            api_root: "/api/v1",
            category_field: "musicCategory",
            default_category: "music",
            default_newznab: 3000,
            categories: &[3000, 3010, 3030, 3040, 3050, 3060],
            anime: &[],
        },
    }
}

/// The name fusenet's download client has in an app.
pub const CLIENT_NAME: &str = "fusenet";

/// The suffix of the name of each indexer fusenet adds, as Prowlarr's is `(Prowlarr)`.
pub const INDEXER_SUFFIX: &str = " (fusenet)";

/// The part of an app's entry that a sync keeps right. The rest of what the app holds for it (its
/// enable flags, its priority, its tags) is the user's once the entry exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    /// The name.
    Name,
    /// An indexer's address.
    Address,
    /// An indexer's API path.
    ApiPath,
    /// The key, which the app does not show.
    Key,
    /// The categories an indexer searches.
    Categories,
    /// The categories it searches as anime.
    AnimeCategories,
    /// The download client an indexer's grabs go to.
    DownloadClient,
    /// A download client's host.
    Host,
    /// Its port.
    Port,
    /// Whether it uses TLS.
    Tls,
    /// Its base path.
    UrlBase,
    /// Its category.
    Category,
}

impl Field {
    /// How the report names it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Address => "address",
            Self::ApiPath => "API path",
            Self::Key => "key",
            Self::Categories => "categories",
            Self::AnimeCategories => "anime categories",
            Self::DownloadClient => "download client",
            Self::Host => "host",
            Self::Port => "port",
            Self::Tls => "TLS",
            Self::UrlBase => "URL base",
            Self::Category => "category",
        }
    }
}

/// Where an app reaches fusenet, taken apart as a SABnzbd client has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The host or address.
    pub host: String,
    /// The port: the URL's, or the scheme's.
    pub port: u16,
    /// Whether the scheme is `https`.
    pub tls: bool,
    /// The path, with no `/` at its end: `url_base`.
    pub base: String,
}

impl Address {
    /// `fusenet_url` taken apart.
    pub fn of(url: &fusenet_config::HttpUrl) -> Self {
        Self {
            host: url.host().to_owned(),
            port: url.port().unwrap_or(if url.is_https() { 443 } else { 80 }),
            tls: url.is_https(),
            base: url.path().trim_end_matches('/').to_owned(),
        }
    }
}

/// The SABnzbd client fusenet wants in an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSpec {
    /// Its name.
    pub name: String,
    /// Where it goes to.
    pub at: Address,
    /// The category of the app's downloads.
    pub category: String,
}

/// The Newznab indexer fusenet wants in an app for one of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexerSpec {
    /// Its name.
    pub name: String,
    /// Its address, `{fusenet_url}/{id}/`.
    pub address: String,
    /// The path of its API.
    pub api_path: String,
    /// What it is searched for.
    pub categories: Vec<u32>,
    /// What it is searched for as anime.
    pub anime: Vec<u32>,
}

/// What fusenet wants of one of its indexers in an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// An entry like this one, holding this feed key.
    Entry {
        /// The entry.
        spec: IndexerSpec,
        /// The feed key it is given.
        key: KeyDigest,
    },
    /// No entry: an entry fusenet made goes.
    Absent(Absent),
    /// It cannot be told now: what is in the app stays as it is.
    Unknown(String),
}

/// Why fusenet wants no entry for an indexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absent {
    /// The indexer is turned off or no longer in the settings, or the app is being disconnected.
    Off,
    /// Its caps have no category the app searches.
    NoSharedCategory,
}

/// What an indexer of fusenet's settings gives a sync to go on.
#[derive(Debug, Clone)]
pub struct IndexerInfo {
    /// Its number.
    pub id: u16,
    /// Its name.
    pub name: String,
    /// Whether it is searched.
    pub enabled: bool,
    /// Every category its caps list, a sub-category's too. `None` when its caps cannot be had.
    pub caps: Option<BTreeSet<u32>>,
    /// Why they cannot, when they cannot.
    pub caps_error: String,
}

/// The categories an app searches that an indexer's caps list, in the app's order, and the ones
/// it searches as anime.
pub fn shared_categories(facts: &Facts, caps: &BTreeSet<u32>) -> (Vec<u32>, Vec<u32>) {
    let among = |wanted: &[u32]| {
        wanted
            .iter()
            .copied()
            .filter(|category| caps.contains(category))
            .collect()
    };
    (among(facts.categories), among(facts.anime))
}

/// The client of `app`, which holds the full key.
pub fn wanted_client(app: &App, full_key: &str) -> (ClientSpec, KeyDigest) {
    (
        ClientSpec {
            name: CLIENT_NAME.to_owned(),
            at: Address::of(&app.fusenet_url),
            category: app.category.clone(),
        },
        KeyDigest::of(full_key),
    )
}

/// What `app` is to hold for `indexer`.
pub fn wanted_indexer(app: &App, indexer: &IndexerInfo, feed_key: &str) -> Wanted {
    if !indexer.enabled {
        return Wanted::Absent(Absent::Off);
    }
    let Some(caps) = &indexer.caps else {
        return Wanted::Unknown(indexer.caps_error.clone());
    };
    let (categories, anime) = shared_categories(facts(app.kind), caps);
    if categories.is_empty() && anime.is_empty() {
        return Wanted::Absent(Absent::NoSharedCategory);
    }
    Wanted::Entry {
        spec: IndexerSpec {
            name: format!("{}{INDEXER_SUFFIX}", indexer.name),
            address: indexer_address(app.fusenet_url.as_str(), indexer.id),
            api_path: "/api".to_owned(),
            categories,
            anime,
        },
        key: KeyDigest::of(feed_key),
    }
}

/// Where an app finds one indexer of fusenet's, in the shape Prowlarr's sync uses so that the
/// number can be read back from it.
pub fn indexer_address(fusenet_url: &str, id: u16) -> String {
    format!("{}/{id}/", fusenet_url.trim_end_matches('/'))
}

/// A digest of everything a sync of `app` is made from, which changes when and only when what the
/// app should hold can have changed: the app's own settings and key, the full and feed keys, and
/// each indexer's number, name, state and priority. Caps are not in it: they change on their own.
pub fn inputs(
    app: &App,
    app_key: Option<&str>,
    indexers: &[fusenet_config::Indexer],
    full_key: &str,
    feed_key: &str,
) -> [u8; 32] {
    let mut digest = Sha256::new();
    let mut put = |text: &str| {
        digest.update(text.len().to_le_bytes());
        digest.update(text.as_bytes());
    };
    put(&app.name);
    put(app.kind.name());
    put(app.url.as_str());
    put(app.fusenet_url.as_str());
    put(&app.category);
    put(app.sync.name());
    put(app_key.unwrap_or_default());
    put(full_key);
    put(feed_key);
    for indexer in indexers {
        put(&format!(
            "{} {} {} {}",
            indexer.id.get(),
            indexer.name,
            indexer.enabled,
            indexer.priority
        ));
    }
    digest.finalize().into()
}

/// What a row of `app_remote` says fusenet made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owned {
    /// The entry's number in the app.
    pub remote_id: i64,
    /// The key it was given. None for an entry that was adopted, whose key is not known.
    pub key: Option<KeyDigest>,
}

/// A SABnzbd client an app lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteClient {
    /// Its number.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// What kind of client it is (`Sabnzbd`).
    pub implementation: String,
    /// Where it goes to, if the app said.
    pub at: Option<Address>,
    /// Its category, if the app said.
    pub category: Option<String>,
}

/// A Newznab indexer an app lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteIndexer {
    /// Its number.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// What kind of indexer it is (`Newznab`).
    pub implementation: String,
    /// Its address, if the app said.
    pub address: Option<String>,
    /// The path of its API.
    pub api_path: Option<String>,
    /// What it searches for.
    pub categories: Vec<u32>,
    /// What it searches for as anime.
    pub anime: Vec<u32>,
    /// The download client its grabs go to: 0 for any.
    pub download_client: i64,
}

/// What a sync does about one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Make the entry.
    Create,
    /// Replace what differs. `adopted` says the app's entry was not a row of fusenet's yet, so the
    /// row is to be written.
    Update {
        /// The entry in the app.
        remote_id: i64,
        /// What differs, in a fixed order.
        fields: Vec<Field>,
        /// Whether it is taken over by this sync.
        adopted: bool,
    },
    /// It is as wanted.
    Keep {
        /// The entry in the app.
        remote_id: i64,
        /// Whether it is taken over by this sync.
        adopted: bool,
    },
    /// The entry is fusenet's and is not wanted: remove it.
    Delete {
        /// The entry in the app.
        remote_id: i64,
        /// Why it is not wanted.
        why: Absent,
    },
    /// The row names an entry the app does not have and none is wanted: drop the row.
    Forget,
    /// Nothing is made and nothing is touched, because fusenet cannot tell yet what is wanted.
    Wait(String),
    /// Nothing is made, because none is wanted and fusenet has none.
    Absent(Absent),
}

/// An entry of the app that a wanted entry is matched with.
#[derive(Debug, Clone, Copy)]
struct Found {
    id: i64,
    adopted: bool,
}

/// The change for one entry. `want` is the key the entry is to hold, when one is wanted at all;
/// `differs` names what of a wanted entry is not as the app lists it, and is asked only when both
/// a wanted entry and a found one exist.
fn settle(
    want: Option<KeyDigest>,
    owned: Option<Owned>,
    found: Option<Found>,
    differs: impl FnOnce(i64) -> Vec<Field>,
    unwanted: Absent,
) -> Change {
    let Some(want) = want else {
        return match (found, owned) {
            (Some(found), _) => Change::Delete {
                remote_id: found.id,
                why: unwanted,
            },
            (None, Some(_)) => Change::Forget,
            (None, None) => Change::Absent(unwanted),
        };
    };
    let Some(found) = found else {
        return Change::Create;
    };
    let mut fields = differs(found.id);
    let held = owned
        .filter(|row| row.remote_id == found.id)
        .and_then(|row| row.key);
    if held != Some(want) {
        fields.push(Field::Key);
    }
    fields.sort();
    if fields.is_empty() {
        Change::Keep {
            remote_id: found.id,
            adopted: found.adopted,
        }
    } else {
        Change::Update {
            remote_id: found.id,
            fields,
            adopted: found.adopted,
        }
    }
}

/// Whether a client the app lists looks like the one fusenet makes: a SABnzbd client at `fusenet`,
/// the address `fusenet_url` gives, or with fusenet's name.
fn looks_like_ours(entry: &RemoteClient, fusenet: &Address) -> bool {
    entry.implementation == "Sabnzbd"
        && (entry.at.as_ref() == Some(fusenet) || entry.name == CLIENT_NAME)
}

/// The download client: what to do about it. `fusenet` is the address `fusenet_url` gives.
///
/// The row's entry is the one if the app still lists it and it looks like fusenet's. Else a
/// SABnzbd client at `fusenet` is, and is adopted. With nothing wanted (an app being
/// disconnected) only the row's entry is the one.
pub fn plan_client(
    fusenet: &Address,
    wanted: Option<&(ClientSpec, KeyDigest)>,
    owned: Option<Owned>,
    remote: &[RemoteClient],
) -> Change {
    let by_row = owned.and_then(|row| {
        remote
            .iter()
            .find(|entry| entry.id == row.remote_id && looks_like_ours(entry, fusenet))
    });
    let entry = by_row.map(|entry| (entry, false)).or_else(|| {
        let spec = &wanted?.0;
        remote
            .iter()
            .filter(|entry| {
                entry.implementation == "Sabnzbd" && entry.at.as_ref() == Some(&spec.at)
            })
            .min_by_key(|entry| entry.id)
            .map(|entry| (entry, true))
    });
    settle(
        wanted.map(|(_, key)| *key),
        owned,
        entry.map(|(entry, adopted)| Found {
            id: entry.id,
            adopted,
        }),
        |_| match (wanted, entry) {
            (Some((spec, _)), Some((entry, _))) => client_differs(spec, entry),
            _ => Vec::new(),
        },
        Absent::Off,
    )
}

fn client_differs(spec: &ClientSpec, entry: &RemoteClient) -> Vec<Field> {
    let mut fields = Vec::new();
    if entry.name != spec.name {
        fields.push(Field::Name);
    }
    match &entry.at {
        Some(at) => {
            if !at.host.eq_ignore_ascii_case(&spec.at.host) {
                fields.push(Field::Host);
            }
            if at.port != spec.at.port {
                fields.push(Field::Port);
            }
            if at.tls != spec.at.tls {
                fields.push(Field::Tls);
            }
            if at.base != spec.at.base {
                fields.push(Field::UrlBase);
            }
        }
        None => fields.extend([Field::Host, Field::Port, Field::Tls, Field::UrlBase]),
    }
    if entry.category.as_deref() != Some(spec.category.as_str()) {
        fields.push(Field::Category);
    }
    fields
}

/// What to do about each of fusenet's indexers, by number: those wanted or owned, in order of
/// number. A row's entry is the one while it looks like fusenet's: a Newznab indexer at the
/// address `fusenet_url` gives that number, or with fusenet's suffix on its name. `client` is the
/// number of fusenet's client in the app, which each indexer's grabs go to, or none when that is
/// not known (the client could not be made): the grabs of an entry are then left as they are.
pub fn plan_indexers(
    fusenet_url: &str,
    wanted: &BTreeMap<u16, Wanted>,
    owned: &BTreeMap<u16, Owned>,
    remote: &[RemoteIndexer],
    client: Option<i64>,
) -> BTreeMap<u16, Change> {
    let looks_like_ours = |entry: &RemoteIndexer, local: u16| {
        entry.implementation == "Newznab"
            && (entry
                .address
                .as_deref()
                .map(|address| address.trim_end_matches('/'))
                == Some(indexer_address(fusenet_url, local).trim_end_matches('/'))
                || entry.name.ends_with(INDEXER_SUFFIX))
    };
    let mut taken: BTreeSet<i64> = BTreeSet::new();
    let mut found: BTreeMap<u16, Found> = BTreeMap::new();
    for (&local, row) in owned {
        if remote
            .iter()
            .any(|entry| entry.id == row.remote_id && looks_like_ours(entry, local))
            && taken.insert(row.remote_id)
        {
            found.insert(
                local,
                Found {
                    id: row.remote_id,
                    adopted: false,
                },
            );
        }
    }
    for (&local, want) in wanted {
        let Wanted::Entry { spec, .. } = want else {
            continue;
        };
        if found.contains_key(&local) {
            continue;
        }
        let here = remote.iter().find(|entry| {
            entry.implementation == "Newznab"
                && !taken.contains(&entry.id)
                && entry
                    .address
                    .as_deref()
                    .map(|address| address.trim_end_matches('/'))
                    == Some(spec.address.trim_end_matches('/'))
        });
        if let Some(entry) = here {
            taken.insert(entry.id);
            found.insert(
                local,
                Found {
                    id: entry.id,
                    adopted: true,
                },
            );
        }
    }
    let locals: BTreeSet<u16> = wanted.keys().chain(owned.keys()).copied().collect();
    locals
        .into_iter()
        .map(|local| {
            let row = owned.get(&local).copied();
            let here = found.get(&local).copied();
            let change = match wanted.get(&local) {
                Some(Wanted::Unknown(why)) => Change::Wait(why.clone()),
                Some(Wanted::Entry { spec, key }) => settle(
                    Some(*key),
                    row,
                    here,
                    |remote_id| {
                        remote
                            .iter()
                            .find(|entry| entry.id == remote_id)
                            .map(|entry| indexer_differs(spec, entry, client))
                            .unwrap_or_default()
                    },
                    Absent::Off,
                ),
                Some(Wanted::Absent(why)) => settle(None, row, here, |_| Vec::new(), *why),
                None => settle(None, row, here, |_| Vec::new(), Absent::Off),
            };
            (local, change)
        })
        .collect()
}

fn indexer_differs(spec: &IndexerSpec, entry: &RemoteIndexer, client: Option<i64>) -> Vec<Field> {
    let mut fields = Vec::new();
    if entry.name != spec.name {
        fields.push(Field::Name);
    }
    let trimmed = |text: &str| text.trim_end_matches('/').to_owned();
    if entry.address.as_deref().map(trimmed) != Some(trimmed(&spec.address)) {
        fields.push(Field::Address);
    }
    if entry.api_path.as_deref() != Some(spec.api_path.as_str()) {
        fields.push(Field::ApiPath);
    }
    let sorted = |list: &[u32]| {
        let mut list = list.to_vec();
        list.sort_unstable();
        list
    };
    if sorted(&entry.categories) != sorted(&spec.categories) {
        fields.push(Field::Categories);
    }
    if sorted(&entry.anime) != sorted(&spec.anime) {
        fields.push(Field::AnimeCategories);
    }
    if client.is_some_and(|client| entry.download_client != client) {
        fields.push(Field::DownloadClient);
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> KeyDigest {
        KeyDigest::of(text)
    }

    const FUSENET_URL: &str = "http://fusenet:7272";

    fn at() -> Address {
        Address {
            host: "fusenet".into(),
            port: 7272,
            tls: false,
            base: String::new(),
        }
    }

    fn client_spec() -> (ClientSpec, KeyDigest) {
        (
            ClientSpec {
                name: CLIENT_NAME.into(),
                at: at(),
                category: "tv".into(),
            },
            key("full"),
        )
    }

    fn remote_client(id: i64) -> RemoteClient {
        RemoteClient {
            id,
            name: CLIENT_NAME.into(),
            implementation: "Sabnzbd".into(),
            at: Some(at()),
            category: Some("tv".into()),
        }
    }

    fn spec(id: u16) -> IndexerSpec {
        IndexerSpec {
            name: format!("Fake{id} (fusenet)"),
            address: format!("http://fusenet:7272/{id}/"),
            api_path: "/api".into(),
            categories: vec![5000, 5030],
            anime: vec![],
        }
    }

    fn entry(id: u16) -> Wanted {
        Wanted::Entry {
            spec: spec(id),
            key: key("feed"),
        }
    }

    fn remote_indexer(remote: i64, id: u16) -> RemoteIndexer {
        let spec = spec(id);
        RemoteIndexer {
            id: remote,
            name: spec.name,
            implementation: "Newznab".into(),
            address: Some(spec.address),
            api_path: Some(spec.api_path),
            categories: spec.categories,
            anime: vec![],
            download_client: 9,
        }
    }

    fn row(remote_id: i64) -> Owned {
        Owned {
            remote_id,
            key: Some(key("feed")),
        }
    }

    #[test]
    fn a_missing_client_is_created_and_one_that_is_right_is_kept() {
        let wanted = client_spec();
        assert_eq!(plan_client(&at(), Some(&wanted), None, &[]), Change::Create);
        let owned = Owned {
            remote_id: 4,
            key: Some(key("full")),
        };
        assert_eq!(
            plan_client(&at(), Some(&wanted), Some(owned), &[remote_client(4)]),
            Change::Keep {
                remote_id: 4,
                adopted: false
            }
        );
    }

    #[test]
    fn a_client_that_differs_is_updated_for_exactly_the_fields_that_differ() {
        let wanted = client_spec();
        let mut other = remote_client(4);
        other.at = Some(Address {
            host: "other".into(),
            port: 80,
            tls: true,
            base: "/x".into(),
        });
        other.category = Some("movies".into());
        let owned = Owned {
            remote_id: 4,
            key: Some(key("full")),
        };
        assert_eq!(
            plan_client(&at(), Some(&wanted), Some(owned), &[other]),
            Change::Update {
                remote_id: 4,
                fields: vec![
                    Field::Host,
                    Field::Port,
                    Field::Tls,
                    Field::UrlBase,
                    Field::Category
                ],
                adopted: false
            }
        );
    }

    #[test]
    fn a_rotated_full_key_is_an_update_of_the_key_alone() {
        let wanted = client_spec();
        let owned = Owned {
            remote_id: 4,
            key: Some(key("the full key before")),
        };
        assert_eq!(
            plan_client(&at(), Some(&wanted), Some(owned), &[remote_client(4)]),
            Change::Update {
                remote_id: 4,
                fields: vec![Field::Key],
                adopted: false
            }
        );
    }

    #[test]
    fn a_client_the_user_deleted_is_made_again_and_the_user_s_own_client_is_never_taken() {
        let wanted = client_spec();
        let owned = Owned {
            remote_id: 4,
            key: Some(key("full")),
        };
        let mut users = remote_client(7);
        users.name = "My SABnzbd".into();
        users.at = Some(Address {
            host: "sab".into(),
            port: 8080,
            tls: false,
            base: String::new(),
        });
        assert_eq!(
            plan_client(&at(), Some(&wanted), Some(owned), &[users.clone()]),
            Change::Create
        );
        assert_eq!(
            plan_client(&at(), Some(&wanted), None, &[users]),
            Change::Create
        );
    }

    #[test]
    fn a_client_at_fusenet_s_address_with_no_row_is_adopted_and_gets_its_key() {
        let wanted = client_spec();
        let mut found = remote_client(7);
        found.name = "fusenet by hand".into();
        assert_eq!(
            plan_client(&at(), Some(&wanted), None, &[found]),
            Change::Update {
                remote_id: 7,
                fields: vec![Field::Name, Field::Key],
                adopted: true
            }
        );
    }

    #[test]
    fn no_wanted_client_deletes_only_the_one_that_is_fusenet_s() {
        let owned = Owned {
            remote_id: 4,
            key: None,
        };
        let users = {
            let mut users = remote_client(7);
            users.at = None;
            users
        };
        assert_eq!(
            plan_client(&at(), None, Some(owned), &[remote_client(4), users.clone()]),
            Change::Delete {
                remote_id: 4,
                why: Absent::Off
            }
        );
        assert_eq!(
            plan_client(&at(), None, None, &[users]),
            Change::Absent(Absent::Off)
        );
        assert_eq!(plan_client(&at(), None, Some(owned), &[]), Change::Forget);
    }

    #[test]
    fn a_row_whose_number_the_app_gave_to_an_entry_of_the_user_s_owns_nothing() {
        let wanted = client_spec();
        let owned = Owned {
            remote_id: 1,
            key: Some(key("full")),
        };
        let qbittorrent = RemoteClient {
            id: 1,
            name: "qBittorrent".into(),
            implementation: "QBittorrent".into(),
            at: Some(Address {
                host: "10.0.0.9".into(),
                port: 8080,
                tls: false,
                base: String::new(),
            }),
            category: Some("tv-sonarr".into()),
        };
        assert_eq!(
            plan_client(
                &at(),
                Some(&wanted),
                Some(owned),
                std::slice::from_ref(&qbittorrent)
            ),
            Change::Create
        );
        assert_eq!(
            plan_client(&at(), None, Some(owned), &[qbittorrent]),
            Change::Forget
        );

        let nzbgeek = RemoteIndexer {
            id: 2,
            name: "NZBgeek".into(),
            implementation: "Newznab".into(),
            address: Some("https://api.nzbgeek.info".into()),
            api_path: Some("/api".into()),
            categories: vec![5030],
            anime: vec![],
            download_client: 0,
        };
        let owned = BTreeMap::from([(3, row(2))]);
        for wanted in [
            wanted_of(&[(3, Wanted::Absent(Absent::Off))]),
            BTreeMap::new(),
        ] {
            assert_eq!(
                plan_indexers(
                    FUSENET_URL,
                    &wanted,
                    &owned,
                    std::slice::from_ref(&nzbgeek),
                    None
                ),
                BTreeMap::from([(3, Change::Forget)])
            );
        }
        assert_eq!(
            plan_indexers(
                FUSENET_URL,
                &wanted_of(&[(3, entry(3))]),
                &owned,
                &[nzbgeek],
                None
            ),
            BTreeMap::from([(3, Change::Create)])
        );
    }

    #[test]
    fn fusenet_s_entries_are_still_its_own_after_fusenet_url_changes() {
        let moved = Address {
            host: "fusenet.lan".into(),
            ..at()
        };
        let mut wanted = client_spec();
        wanted.0.at = moved.clone();
        let owned = Owned {
            remote_id: 4,
            key: Some(key("full")),
        };
        assert_eq!(
            plan_client(&moved, Some(&wanted), Some(owned), &[remote_client(4)]),
            Change::Update {
                remote_id: 4,
                fields: vec![Field::Host],
                adopted: false
            }
        );
        assert_eq!(
            plan_indexers(
                "http://fusenet.lan:7272",
                &BTreeMap::new(),
                &BTreeMap::from([(3, row(31))]),
                &[remote_indexer(31, 3)],
                None
            ),
            BTreeMap::from([(
                3,
                Change::Delete {
                    remote_id: 31,
                    why: Absent::Off
                }
            )])
        );
    }

    fn wanted_of(items: &[(u16, Wanted)]) -> BTreeMap<u16, Wanted> {
        items.iter().cloned().collect()
    }

    fn owned_of(items: &[(u16, Owned)]) -> BTreeMap<u16, Owned> {
        items.iter().copied().collect()
    }

    #[test]
    fn indexers_are_created_kept_and_updated_each_by_its_own_number() {
        let mut moved = remote_indexer(12, 2);
        moved.categories = vec![5030];
        moved.download_client = 0;
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted_of(&[(1, entry(1)), (2, entry(2)), (3, entry(3))]),
            &owned_of(&[(1, row(11)), (2, row(12))]),
            &[remote_indexer(11, 1), moved],
            Some(9),
        );
        assert_eq!(
            plan,
            BTreeMap::from([
                (
                    1,
                    Change::Keep {
                        remote_id: 11,
                        adopted: false
                    }
                ),
                (
                    2,
                    Change::Update {
                        remote_id: 12,
                        fields: vec![Field::Categories, Field::DownloadClient],
                        adopted: false
                    }
                ),
                (3, Change::Create),
            ])
        );
    }

    #[test]
    fn a_renamed_fusenet_indexer_renames_its_entry_and_keeps_the_number() {
        let mut renamed = spec(1);
        renamed.name = "Better name (fusenet)".into();
        let wanted = wanted_of(&[(
            1,
            Wanted::Entry {
                spec: renamed,
                key: key("feed"),
            },
        )]);
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted,
            &owned_of(&[(1, row(11))]),
            &[remote_indexer(11, 1)],
            Some(9),
        );
        assert_eq!(
            plan[&1],
            Change::Update {
                remote_id: 11,
                fields: vec![Field::Name],
                adopted: false
            }
        );
    }

    #[test]
    fn a_rotated_feed_key_updates_each_indexer_with_nothing_else_changed() {
        let wanted = wanted_of(&[(1, entry(1)), (2, entry(2))]);
        let before = Owned {
            remote_id: 11,
            key: Some(key("the feed key before")),
        };
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted,
            &owned_of(&[
                (1, before),
                (
                    2,
                    Owned {
                        remote_id: 12,
                        ..before
                    },
                ),
            ]),
            &[remote_indexer(11, 1), remote_indexer(12, 2)],
            Some(9),
        );
        for change in plan.values() {
            assert!(
                matches!(change, Change::Update { fields, .. } if *fields == [Field::Key]),
                "{change:?}"
            );
        }
    }

    #[test]
    fn only_entries_fusenet_made_are_deleted_and_the_user_s_own_are_left_alone() {
        let users = RemoteIndexer {
            id: 50,
            name: "NZBgeek".into(),
            implementation: "Newznab".into(),
            address: Some("https://api.nzbgeek.info".into()),
            api_path: Some("/api".into()),
            categories: vec![5030],
            anime: vec![],
            download_client: 0,
        };
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted_of(&[(1, Wanted::Absent(Absent::Off))]),
            &owned_of(&[(1, row(11)), (2, row(12))]),
            &[remote_indexer(11, 1), users],
            Some(9),
        );
        assert_eq!(
            plan,
            BTreeMap::from([
                (
                    1,
                    Change::Delete {
                        remote_id: 11,
                        why: Absent::Off
                    }
                ),
                (2, Change::Forget),
            ]),
            "the entry of a turned off indexer, and the row of one the app lost; nothing for NZBgeek"
        );
    }

    #[test]
    fn an_indexer_that_shares_no_category_is_removed_and_one_whose_caps_are_unknown_is_left_as_it_is()
     {
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted_of(&[
                (1, Wanted::Absent(Absent::NoSharedCategory)),
                (2, Wanted::Unknown("no caps".into())),
                (3, Wanted::Unknown("no caps".into())),
            ]),
            &owned_of(&[(1, row(11)), (2, row(12))]),
            &[remote_indexer(11, 1), remote_indexer(12, 2)],
            Some(9),
        );
        assert_eq!(
            plan[&1],
            Change::Delete {
                remote_id: 11,
                why: Absent::NoSharedCategory
            }
        );
        assert_eq!(
            plan[&2],
            Change::Wait("no caps".into()),
            "an entry that fusenet made is not deleted for a caps fetch that failed"
        );
        assert_eq!(plan[&3], Change::Wait("no caps".into()));
    }

    #[test]
    fn an_entry_at_fusenet_s_own_address_with_no_row_is_adopted_once() {
        let wanted = wanted_of(&[(1, entry(1)), (2, entry(2))]);
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted,
            &BTreeMap::new(),
            &[remote_indexer(21, 1), remote_indexer(22, 2)],
            Some(9),
        );
        for (local, remote_id) in [(1, 21), (2, 22)] {
            assert_eq!(
                plan[&local],
                Change::Update {
                    remote_id,
                    fields: vec![Field::Key],
                    adopted: true
                }
            );
        }
        let twice = plan_indexers(
            FUSENET_URL,
            &wanted_of(&[(1, entry(1)), (2, entry(1))]),
            &BTreeMap::new(),
            &[remote_indexer(21, 1)],
            Some(9),
        );
        let adopted = twice
            .values()
            .filter(|change| matches!(change, Change::Update { adopted: true, .. }))
            .count();
        assert_eq!(adopted, 1, "one remote entry is never two of fusenet's");
    }

    #[test]
    fn a_row_whose_entry_the_app_lost_makes_it_again() {
        let plan = plan_indexers(
            FUSENET_URL,
            &wanted_of(&[(1, entry(1))]),
            &owned_of(&[(1, row(11))]),
            &[],
            Some(9),
        );
        assert_eq!(plan[&1], Change::Create);
    }

    #[test]
    fn the_categories_are_the_app_s_among_the_caps_in_the_app_s_order() {
        let caps: BTreeSet<u32> = [5070, 5040, 5000, 2000, 7000].into();
        assert_eq!(
            shared_categories(facts(AppKind::Sonarr), &caps),
            (vec![5000, 5040], vec![5070])
        );
        assert_eq!(
            shared_categories(facts(AppKind::Radarr), &caps),
            (vec![2000], vec![])
        );
        assert_eq!(
            shared_categories(facts(AppKind::Lidarr), &caps),
            (vec![], vec![])
        );
    }

    const SETTINGS: &str = "[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\napi_key = \"appkey\"\nfusenet_url = \"https://fusenet.lan:8443/base/\"\ncategory = \"tv\"\n\n\
        [[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"http://indexer\"\nenabled = true\npriority = 25\n";

    fn settings() -> fusenet_config::Settings {
        fusenet_config::Settings::parse(SETTINGS).unwrap()
    }

    fn info(caps: Option<&[u32]>) -> IndexerInfo {
        IndexerInfo {
            id: 3,
            name: "Fake".into(),
            enabled: true,
            caps: caps.map(|caps| caps.iter().copied().collect()),
            caps_error: "its caps could not be fetched".into(),
        }
    }

    #[test]
    fn where_the_app_reaches_fusenet_is_taken_apart_as_a_sabnzbd_client_has_it() {
        let settings = settings();
        let app = &settings.apps[0];
        assert_eq!(
            Address::of(&app.fusenet_url),
            Address {
                host: "fusenet.lan".into(),
                port: 8443,
                tls: true,
                base: "/base".into()
            }
        );
        let plain = fusenet_config::Settings::parse(
            "[[app]]\nname = \"a\"\nkind = \"sonarr\"\nurl = \"http://s:1\"\napi_key = \"k\"\nfusenet_url = \"http://fusenet\"\ncategory = \"tv\"\n",
        )
        .unwrap();
        assert_eq!(
            Address::of(&plain.apps[0].fusenet_url),
            Address {
                host: "fusenet".into(),
                port: 80,
                tls: false,
                base: String::new()
            },
            "no port is the scheme's, and no path is no base"
        );
        assert_eq!(
            indexer_address(app.fusenet_url.as_str(), 3),
            "https://fusenet.lan:8443/base/3/"
        );
    }

    #[test]
    fn what_fusenet_wants_of_an_indexer_follows_its_state_and_its_caps() {
        let settings = settings();
        let app = &settings.apps[0];
        let Wanted::Entry { spec, key } =
            wanted_indexer(app, &info(Some(&[5000, 5030, 5070, 2000])), "feed")
        else {
            panic!("an entry is wanted");
        };
        assert_eq!(spec.name, "Fake (fusenet)");
        assert_eq!(spec.address, "https://fusenet.lan:8443/base/3/");
        assert_eq!(spec.api_path, "/api");
        assert_eq!(
            (spec.categories, spec.anime),
            (vec![5000, 5030], vec![5070])
        );
        assert_eq!(key, KeyDigest::of("feed"));
        assert_eq!(
            wanted_indexer(app, &info(Some(&[2000, 3000])), "feed"),
            Wanted::Absent(Absent::NoSharedCategory)
        );
        assert_eq!(
            wanted_indexer(app, &info(None), "feed"),
            Wanted::Unknown("its caps could not be fetched".into())
        );
        let off = IndexerInfo {
            enabled: false,
            ..info(Some(&[5000]))
        };
        assert_eq!(
            wanted_indexer(app, &off, "feed"),
            Wanted::Absent(Absent::Off)
        );
        let (client, digest) = wanted_client(app, "full");
        assert_eq!(client.name, "fusenet");
        assert_eq!(client.category, "tv");
        assert_eq!(client.at.port, 8443);
        assert_eq!(digest, KeyDigest::of("full"));
    }

    #[test]
    fn what_a_sync_is_made_from_changes_with_what_an_app_should_hold_and_with_nothing_else() {
        let base = settings();
        let digest =
            |settings: &fusenet_config::Settings, app_key: &str, full: &str, feed: &str| {
                inputs(
                    &settings.apps[0],
                    Some(app_key),
                    &settings.indexers,
                    full,
                    feed,
                )
            };
        let before = digest(&base, "appkey", "full", "feed");
        assert_eq!(before, digest(&base, "appkey", "full", "feed"));
        for (what, other) in [
            ("the app's key", digest(&base, "other", "full", "feed")),
            ("the full key", digest(&base, "appkey", "other", "feed")),
            ("the feed key", digest(&base, "appkey", "full", "other")),
            (
                "an indexer's name",
                digest(
                    &settings_with("name = \"Fake\"", "name = \"Renamed\""),
                    "appkey",
                    "full",
                    "feed",
                ),
            ),
            (
                "an indexer's state",
                digest(
                    &settings_with("enabled = true", "enabled = false"),
                    "appkey",
                    "full",
                    "feed",
                ),
            ),
            (
                "an indexer's priority",
                digest(
                    &settings_with("priority = 25", "priority = 30"),
                    "appkey",
                    "full",
                    "feed",
                ),
            ),
            (
                "the app's address of fusenet",
                digest(
                    &settings_with("https://fusenet.lan:8443/base/", "https://elsewhere"),
                    "appkey",
                    "full",
                    "feed",
                ),
            ),
            (
                "the app's category",
                digest(
                    &settings_with("category = \"tv\"", "category = \"shows\""),
                    "appkey",
                    "full",
                    "feed",
                ),
            ),
        ] {
            assert_ne!(before, other, "{what}");
        }
        assert_eq!(
            before,
            digest(
                &settings_with("url = \"http://indexer\"", "url = \"http://moved\""),
                "appkey",
                "full",
                "feed"
            ),
            "where an indexer is upstream is not something an app is told"
        );
    }

    fn settings_with(from: &str, to: &str) -> fusenet_config::Settings {
        assert!(SETTINGS.contains(from), "{from}");
        fusenet_config::Settings::parse(&SETTINGS.replace(from, to)).unwrap()
    }

    #[test]
    fn a_key_digest_survives_its_bytes_and_tells_keys_apart() {
        let one = KeyDigest::of("a");
        assert_eq!(KeyDigest::from_bytes(one.as_bytes()), Some(one));
        assert_ne!(one, KeyDigest::of("b"));
        assert_eq!(KeyDigest::from_bytes(&[0; 5]), None);
    }
}
