//! Reads a Prowlarr backup into what fusenet can hold: the Newznab indexers with their numbers,
//! the apps Prowlarr syncs to, and Prowlarr's own API key. Torrent indexers and the rest are listed
//! with the reason they are left behind.

use std::net::IpAddr;
use std::path::Path;

use fusenet_config::{AppKind, LimitsUnit, Secret, WebSecret};
use quick_xml::Reader;
use quick_xml::events::Event;
use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde_json::Value as Json;

use crate::backup::{self, Backup, Limits};
use crate::error::ImportError;
use crate::model::{
    AppIntent, Found, IndexerIntent, Intent, Kind, Said, is_usable_key, unusable_key,
};

/// The most indexers that are read: fusenet numbers them 1 to 999.
const MAX_INDEXERS: usize = 1000;
/// The most applications that are read.
const MAX_APPS: usize = 200;
/// The longest `Settings` text of one row that is read.
const MAX_SETTINGS: usize = 1024 * 1024;
/// The longest text of a row's `Settings` that is kept: an address, a key or parameters.
const MAX_TEXT: usize = 4096;
/// The longest text or blob SQLite loads for the importer; reading a longer one is an error. A
/// `Settings` over [`MAX_SETTINGS`] is measured without being loaded, so it is never one.
const MAX_VALUE: i32 = 2 * 1024 * 1024;
/// The most entries the schema may have. Prowlarr's has 50.
const MAX_SCHEMA_ENTRIES: i64 = 1000;
/// The virtual machine steps that reading the schema may take, about seven an entry, so that a
/// schema far over [`MAX_SCHEMA_ENTRIES`] is stopped while it is read. SQLite reads a schema in time
/// that grows with the square of its entries, and `pragma_table_list` scans it again for every
/// view, so 100,000 views took minutes.
const SCHEMA_STEPS: i32 = 20_000;
/// How many steps run between two checks of [`SCHEMA_STEPS`].
const STEPS_PER_CHECK: i32 = 100;

/// Reads the backup at `path`, a zip or a folder.
pub fn read(path: &Path) -> Result<Vec<Found>, ImportError> {
    let backup = backup::open(path)?;
    read_backup(&backup)
}

/// Reads the backup at `path`, with the private copy of its database made in `temp`.
pub fn read_in(path: &Path, temp: &Path) -> Result<Vec<Found>, ImportError> {
    let limits = Limits {
        temp: temp.to_path_buf(),
        ..Limits::default()
    };
    let backup = backup::open_with(path, &limits)?;
    read_backup(&backup)
}

fn read_backup(backup: &Backup) -> Result<Vec<Found>, ImportError> {
    let mut found = Vec::new();
    match &backup.config_xml {
        Some(xml) => config_xml(xml, &mut found),
        None => found.push(Found::skip(
            Kind::Key,
            "prowlarr_api_key",
            "the backup has no config.xml, where Prowlarr's API key is",
        )),
    }
    let connection = open_database(&backup.db)?;
    let not_prowlarr =
        |error: rusqlite::Error| ImportError::Source(format!("not a Prowlarr database: {error}"));
    for table in TABLES_READ {
        if let Some(kind) = not_a_table(&connection, table).map_err(not_prowlarr)? {
            return Err(ImportError::Source(format!(
                "not a Prowlarr database: {table} is a {kind}, not a table"
            )));
        }
        if let Some(column) = computed_column(&connection, table).map_err(not_prowlarr)? {
            return Err(ImportError::Source(format!(
                "not a Prowlarr database: {table}.{column} is computed when it is read, not stored"
            )));
        }
    }
    indexers(&connection, &mut found).map_err(not_prowlarr)?;
    applications(&connection, &mut found).map_err(not_prowlarr)?;
    left_behind(&connection, &mut found);
    Ok(found)
}

fn open_database(path: &Path) -> Result<Connection, ImportError> {
    let wrong = |error: rusqlite::Error| {
        ImportError::Source(format!(
            "the backup's prowlarr.db cannot be opened: {error}"
        ))
    };
    // The copy is this program's own, so it may be opened for writing: a database that was copied
    // while Prowlarr ran has a log beside it that SQLite folds in on the first read.
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(wrong)?;
    let mut checks_left = SCHEMA_STEPS / STEPS_PER_CHECK;
    connection
        .progress_handler(
            STEPS_PER_CHECK,
            Some(move || {
                checks_left -= 1;
                checks_left < 0
            }),
        )
        .map_err(wrong)?;
    // The file is hostile: its schema calls only the functions SQLite deems innocuous, a page
    // that lies about its cells is an error, and so is a value that would take megabytes.
    connection
        .set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .and_then(|_| connection.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false))
        .and_then(|_| connection.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE))
        .and_then(|_| {
            connection.execute_batch("PRAGMA cell_size_check = ON; PRAGMA query_only = ON;")
        })
        .map_err(wrong)?;
    let entries = connection.query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
        row.get::<_, i64>(0)
    });
    connection
        .progress_handler(0, None::<fn() -> bool>)
        .map_err(wrong)?;
    let too_many = format!("its schema has more than {MAX_SCHEMA_ENTRIES} entries");
    let why = match entries {
        Ok(entries) if entries <= MAX_SCHEMA_ENTRIES => return Ok(connection),
        Ok(_) => too_many,
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) => {
            too_many
        }
        Err(error) => error.to_string(),
    };
    Err(ImportError::Source(format!(
        "not a Prowlarr database: {why}"
    )))
}

/// Every table a query of the importer names.
const TABLES_READ: [&str; 6] = [
    "Indexers",
    "Applications",
    "DownloadClients",
    "IndexerProxies",
    "Notifications",
    "Users",
];

/// What `name` is, if the database has it and it is not a plain table. A view or a virtual table
/// runs whatever its schema says when it is read, a recursive query that never ends among it, and
/// no `LIMIT` stops one that gives no row.
fn not_a_table(connection: &Connection, name: &str) -> rusqlite::Result<Option<String>> {
    let mut statement = connection.prepare(
        "SELECT type FROM pragma_table_list WHERE schema = 'main' AND name = ?1 COLLATE NOCASE",
    )?;
    let kinds = statement
        .query_map([name], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(kinds.into_iter().find(|kind| kind != "table"))
}

/// A virtual generated column of the table `name`, if it has one. Its expression runs on every
/// read of a row, and with `trusted_schema` off it may still call `printf`: a few bytes of schema
/// can make each row a gigabyte.
fn computed_column(connection: &Connection, name: &str) -> rusqlite::Result<Option<String>> {
    connection.query_row(
        "SELECT (SELECT name FROM pragma_table_xinfo(?1) WHERE hidden = 2 LIMIT 1)",
        [name],
        |row| row.get(0),
    )
}

/// Prowlarr's `ApiKey`, and the address it listened on, from `config.xml`.
fn config_xml(xml: &str, found: &mut Vec<Found>) {
    let mut reader = Reader::from_str(xml);
    let mut current = String::new();
    let mut api_key = None;
    let mut port = None;
    let mut url_base = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => {
                current = tag.name().as_ref().to_owned();
            }
            Ok(Event::Text(text)) => {
                let text = text.trim().to_owned();
                match current.as_str() {
                    "ApiKey" if !text.is_empty() => api_key = Some(text),
                    "Port" if !text.is_empty() => port = Some(text),
                    "UrlBase" if !text.is_empty() => url_base = Some(text),
                    _ => {}
                }
            }
            Ok(Event::End(_)) => current.clear(),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    match api_key {
        Some(key) if !is_usable_key(&key) => {
            found.push(Found::skip(Kind::Key, "prowlarr_api_key", unusable_key()));
        }
        Some(key) => found.push(
            Found::take(
                Kind::Key,
                "prowlarr_api_key",
                Intent::Key(WebSecret::ProwlarrApiKey, Secret::new(key)),
            )
            .note("a second full key, so what uses Prowlarr's key keeps working"),
        ),
        None => found.push(Found::skip(
            Kind::Key,
            "prowlarr_api_key",
            "config.xml has no ApiKey",
        )),
    }
    if let Some(port) = port {
        let base = url_base.map_or(String::new(), |base| format!(" under {base}"));
        found.push(Found::skip(
            Kind::Other,
            format!("Prowlarr's port {port}{base}"),
            Said::new(
                "fusenet keeps the address in [web] listen and url_base; to keep the addresses the apps hold, make them the same",
                "fusenet keeps its own address; to keep the addresses the apps hold, give fusenet the same one.",
            ),
        ));
    }
}

/// What the part of a Prowlarr row's `Settings` JSON that this import reads says.
fn settings(text: &str) -> Option<Json> {
    if text.len() > MAX_SETTINGS {
        return None;
    }
    serde_json::from_str(text).ok()
}

fn string<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or("").trim()
}

/// Why a row is left behind of which a text that is read is longer than any that is meant.
fn too_long(json: &Json, keys: &[&str]) -> Option<String> {
    let key = keys.iter().find(|key| string(json, key).len() > MAX_TEXT)?;
    Some(format!("its {key} is longer than {MAX_TEXT} bytes"))
}

fn count(json: &Json, path: &[&str]) -> Option<i64> {
    let mut at = json;
    for key in path {
        at = at.get(*key)?;
    }
    at.as_i64()
}

fn indexers(connection: &Connection, found: &mut Vec<Found>) -> rusqlite::Result<()> {
    let mut statement = connection.prepare(
        "SELECT Id, substr(Name, 1, 256), substr(Implementation, 1, 64), \
         CASE WHEN octet_length(Settings) > 1048576 THEN NULL ELSE Settings END, Enable, Priority \
         FROM Indexers ORDER BY Id LIMIT ?1",
    )?;
    let rows = statement.query_map([MAX_INDEXERS as i64 + 1], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    for (read, row) in rows.enumerate() {
        let (id, name, implementation, settings_text, enable, priority) = row?;
        if read == MAX_INDEXERS {
            found.push(Found::skip(
                Kind::Indexer,
                format!("the indexers after the first {MAX_INDEXERS}"),
                "not read; fusenet numbers its indexers 1 to 999",
            ));
            break;
        }
        found.push(indexer(
            id,
            name,
            &implementation,
            settings_text.as_deref().unwrap_or(""),
            enable.unwrap_or(1) != 0,
            priority,
        ));
    }
    Ok(())
}

fn indexer(
    id: i64,
    name: String,
    implementation: &str,
    settings_text: &str,
    enabled: bool,
    priority: i64,
) -> Found {
    match implementation {
        "Newznab" => {}
        "Torznab" | "Cardigann" | "TorrentRssIndexer" | "TorrentPotato" => {
            return Found::skip(
                Kind::Indexer,
                name,
                format!("a torrent indexer ({implementation}); fusenet downloads from Usenet"),
            );
        }
        other => {
            return Found::skip(
                Kind::Indexer,
                name,
                format!("a {other} indexer, which is not Newznab; fusenet reads Newznab indexers"),
            );
        }
    }
    let Some(json) = settings(settings_text) else {
        return Found::skip(Kind::Indexer, name, "its settings cannot be read");
    };
    if let Some(why) = too_long(
        &json,
        &["baseUrl", "apiPath", "apiKey", "additionalParameters"],
    ) {
        return Found::skip(Kind::Indexer, name, why);
    }
    let url = string(&json, "baseUrl").to_owned();
    if url.is_empty() {
        return Found::skip(Kind::Indexer, name, "it has no address");
    }
    let api_path = match string(&json, "apiPath") {
        "" => "/api".to_owned(),
        path => path.to_owned(),
    };
    let mut notes: Vec<Said> = Vec::new();
    let priority = if (1..=50).contains(&priority) {
        priority as u8
    } else {
        notes.push(format!("priority {priority} is outside fusenet's 1 to 50; it is 25").into());
        25
    };
    let limit = |key: &str| {
        count(&json, &["baseSettings", key])
            .filter(|n| (1..=i64::from(u32::MAX)).contains(n))
            .map(|n| n as u32)
    };
    let limits_unit = match count(&json, &["baseSettings", "limitsUnit"]) {
        Some(1) => LimitsUnit::Hour,
        _ => LimitsUnit::Day,
    };
    let timeout_secs = count(&json, &["baseSettings", "queryTimeout"])
        .filter(|n| (1..=600).contains(n))
        .map(|n| n as u32);
    let key = string(&json, "apiKey");
    let allow_private = is_private_host(&url);
    if allow_private {
        notes.push(Said::new(
            "allow_private is on, as its address is private",
            "Private addresses are allowed, as its address is private.",
        ));
    }
    let wanted_id = u16::try_from(id).ok().filter(|id| (1..=999).contains(id));
    let mut item = Found::take(
        Kind::Indexer,
        name.clone(),
        Intent::Indexer(IndexerIntent {
            wanted_id,
            name,
            url,
            api_path,
            api_key: (!key.is_empty()).then(|| Secret::new(key)),
            enabled,
            allow_private,
            priority,
            query_limit: limit("queryLimit"),
            grab_limit: limit("grabLimit"),
            limits_unit,
            timeout_secs,
            additional_parameters: string(&json, "additionalParameters").to_owned(),
        }),
    );
    if wanted_id.is_none() {
        notes.push(format!("Prowlarr's id {id} is not one of fusenet's 1 to 999").into());
    }
    item.notes = notes;
    item
}

/// Whether an address names a machine that is not on the internet: a private or loopback address,
/// `localhost`, or a name with no dot, like a container's. fusenet refuses to reach such an
/// indexer unless it is told it may.
fn is_private_host(url: &str) -> bool {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    let host = if let Some(inner) = authority.strip_prefix('[') {
        inner.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if let Ok(address) = host.parse::<IpAddr>() {
        return match address {
            IpAddr::V4(v4) => {
                v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()
            }
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
    }
    let lower = host.to_ascii_lowercase();
    lower == "localhost"
        || !lower.contains('.')
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
}

fn applications(connection: &Connection, found: &mut Vec<Found>) -> rusqlite::Result<()> {
    let mut statement = connection.prepare(
        "SELECT substr(Name, 1, 256), substr(Implementation, 1, 64), \
         CASE WHEN octet_length(Settings) > 1048576 THEN NULL ELSE Settings END, SyncLevel \
         FROM Applications ORDER BY Id LIMIT ?1",
    )?;
    let rows = statement.query_map([MAX_APPS as i64 + 1], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    for (read, row) in rows.enumerate() {
        let (name, implementation, settings_text, level) = row?;
        if read == MAX_APPS {
            found.push(Found::skip(
                Kind::App,
                format!("the applications after the first {MAX_APPS}"),
                "not read",
            ));
            break;
        }
        found.push(application(
            name,
            &implementation,
            settings_text.as_deref().unwrap_or(""),
            level,
        ));
    }
    Ok(())
}

fn application(name: String, implementation: &str, settings_text: &str, level: i64) -> Found {
    let (kind, category) = match implementation {
        "Sonarr" => (AppKind::Sonarr, "tv"),
        "Radarr" => (AppKind::Radarr, "movies"),
        "Lidarr" => (AppKind::Lidarr, "music"),
        other => {
            return Found::skip(
                Kind::App,
                name,
                format!("fusenet connects to Sonarr, Radarr and Lidarr, not to {other}"),
            );
        }
    };
    let Some(json) = settings(settings_text) else {
        return Found::skip(Kind::App, name, "its settings cannot be read");
    };
    if let Some(why) = too_long(&json, &["baseUrl", "prowlarrUrl", "apiKey"]) {
        return Found::skip(Kind::App, name, why);
    }
    let url = string(&json, "baseUrl").to_owned();
    let fusenet_url = string(&json, "prowlarrUrl")
        .trim_end_matches('/')
        .to_owned();
    if url.is_empty() || fusenet_url.is_empty() {
        return Found::skip(
            Kind::App,
            name,
            "it has no address, or no address for Prowlarr that the app uses",
        );
    }
    let key = string(&json, "apiKey");
    let sync_full = level == 2;
    let mut notes: Vec<Said> =
        vec![format!("the app reaches fusenet at {fusenet_url}, Prowlarr's address").into()];
    match level {
        2 => {}
        1 => notes.push("sync is off, as fusenet has no add-only level".into()),
        _ => notes.push("sync is off, as Prowlarr's was".into()),
    }
    Found::take(
        Kind::App,
        name.clone(),
        Intent::App(AppIntent {
            name,
            kind,
            url,
            api_key: (!key.is_empty()).then(|| Secret::new(key)),
            fusenet_url,
            category: category.to_owned(),
            sync_full,
        }),
    )
    .notes(notes)
}

/// What else Prowlarr holds that fusenet has no place for, for the tables that are not empty.
fn left_behind(connection: &Connection, found: &mut Vec<Found>) {
    for (table, what, why) in [
        (
            "DownloadClients",
            "download clients",
            Said::from(
                "fusenet's apps use fusenet's own SABnzbd API, and grabs from its search go to its own queue",
            ),
        ),
        (
            "IndexerProxies",
            "indexer proxies",
            Said::from("fusenet reaches indexers directly"),
        ),
        (
            "Notifications",
            "notifications",
            Said::from("fusenet has no notifications"),
        ),
        (
            "Users",
            "logins",
            Said::new(
                "fusenet has one login; set it with `fusenet auth set-password`",
                "fusenet has one login. Set its password in Settings, Security.",
            ),
        ),
    ] {
        let rows: rusqlite::Result<i64> =
            connection.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            });
        if let Ok(rows @ 1..) = rows {
            found.push(Found::skip(Kind::Other, format!("{rows} {what}"), why));
        }
    }
}

#[cfg(test)]
mod tests;
