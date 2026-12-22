//! The Prowlarr importer on the real backup of `fixtures/import/prowlarr/`, field by field, and on
//! copies of its database that have been changed into the shapes a real or hostile one has.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use fusenet_config::{AppKind, LimitsUnit, WebSecret};
use fusenet_import::{
    AppIntent, Found, ImportError, IndexerIntent, Intent, Kind, Said, What, read_prowlarr,
    read_prowlarr_in,
};
use rusqlite::Connection;
use support::{Scratch, fixtures};

fn backup_zip() -> PathBuf {
    fixtures().join("prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip")
}

/// The `baseUrl` that the backup's own database holds for an indexer, read here with SQL and not
/// through the importer, so the importer is held to the file and not to a copy of its answer.
fn base_url_in_backup(name: &str) -> String {
    let scratch = Scratch::new("source-url");
    let mut archive = zip::ZipArchive::new(fs::File::open(backup_zip()).unwrap()).unwrap();
    let mut bytes = Vec::new();
    archive
        .by_name("prowlarr.db")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let path = scratch.path("prowlarr.db");
    fs::write(&path, bytes).unwrap();
    let settings: String = Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT Settings FROM Indexers WHERE Name = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(&settings).unwrap();
    let url = json["baseUrl"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with("http://127.0.0.1:"),
        "{url}: a fake indexer on a free port"
    );
    url
}

fn indexer<'a>(found: &'a [Found], name: &str) -> &'a IndexerIntent {
    match &found
        .iter()
        .find(|item| item.kind == Kind::Indexer && item.name == name)
        .unwrap_or_else(|| panic!("no indexer {name}"))
        .what
    {
        What::Take(Intent::Indexer(indexer)) => indexer,
        other => panic!("{name}: {other:?}"),
    }
}

fn app<'a>(found: &'a [Found], name: &str) -> &'a AppIntent {
    match &found
        .iter()
        .find(|item| item.kind == Kind::App && item.name == name)
        .unwrap_or_else(|| panic!("no app {name}"))
        .what
    {
        What::Take(Intent::App(app)) => app,
        other => panic!("{name}: {other:?}"),
    }
}

fn reason<'a>(found: &'a [Found], kind: Kind, name: &str) -> &'a str {
    match &found
        .iter()
        .find(|item| item.kind == kind && item.name == name)
        .unwrap_or_else(|| panic!("no {kind:?} {name}"))
        .what
    {
        What::Skip(reason) => reason,
        What::Take(_) => panic!("{name} was taken"),
    }
}

fn notes<'a>(found: &'a [Found], kind: Kind, name: &str) -> &'a [Said] {
    &found
        .iter()
        .find(|item| item.kind == kind && item.name == name)
        .unwrap()
        .notes
}

fn key(found: &[Found]) -> Option<String> {
    found.iter().find_map(|item| match &item.what {
        What::Take(Intent::Key(WebSecret::ProwlarrApiKey, secret)) => {
            Some(secret.expose().to_owned())
        }
        _ => None,
    })
}

#[test]
fn the_real_backup_gives_the_key_the_newznab_indexers_and_the_apps_field_by_field() {
    let found = read_prowlarr(&backup_zip()).unwrap();
    assert_eq!(
        key(&found).as_deref(),
        Some("abcdef0123456789abcdef0123456789")
    );

    let geek = indexer(&found, "Fake Geek");
    assert_eq!(geek.wanted_id, Some(1));
    assert_eq!(geek.url, base_url_in_backup("Fake Geek"));
    assert_eq!(geek.api_path, "/api");
    assert_eq!(
        geek.api_key.as_ref().unwrap().expose(),
        "fakeindexerkeyA0000000000000000a"
    );
    assert!(geek.enabled && geek.allow_private);
    assert_eq!(geek.priority, 10);
    assert_eq!((geek.query_limit, geek.grab_limit), (Some(100), Some(20)));
    assert_eq!(geek.limits_unit, LimitsUnit::Day);
    assert_eq!(geek.timeout_secs, None);
    assert_eq!(geek.additional_parameters, "&extended=1");
    assert!(
        notes(&found, Kind::Indexer, "Fake Geek")
            .iter()
            .any(|n| n.cli == "allow_private is on, as its address is private")
    );

    let other = indexer(&found, "Fake Other");
    assert_eq!(
        other.wanted_id,
        Some(3),
        "Prowlarr's 2 was deleted, and the gap stays"
    );
    assert_eq!(other.url, base_url_in_backup("Fake Other"));
    assert_eq!(other.api_path, "/nzbapi");
    assert_eq!(
        other.api_key.as_ref().unwrap().expose(),
        "fakeindexerkeyB1111111111111111b"
    );
    assert!(!other.enabled);
    assert_eq!(other.priority, 40);
    assert_eq!((other.query_limit, other.grab_limit), (Some(50), None));
    assert_eq!(other.limits_unit, LimitsUnit::Hour);
    assert_eq!(other.timeout_secs, Some(30));
    assert_eq!(other.additional_parameters, "");

    let geek5 = indexer(&found, "NZBgeek");
    assert_eq!(geek5.wanted_id, Some(4));
    assert_eq!(geek5.url, base_url_in_backup("NZBgeek"));
    assert_eq!(geek5.priority, 25);
    assert_eq!(
        (geek5.query_limit, geek5.grab_limit, geek5.timeout_secs),
        (None, None, None)
    );

    assert!(
        reason(&found, Kind::Indexer, "NZBIndex")
            .contains("NzbIndex indexer, which is not Newznab")
    );
    assert!(reason(&found, Kind::Indexer, "Fake Torznab").contains("torrent indexer (Torznab)"));

    let sonarr = app(&found, "Sonarr");
    assert_eq!(sonarr.kind, AppKind::Sonarr);
    assert_eq!(sonarr.url, "http://127.0.0.1:18989");
    assert_eq!(
        sonarr.api_key.as_ref().unwrap().expose(),
        "sonarrkey0123456789abcdef0123456"
    );
    assert_eq!(sonarr.fusenet_url, "http://127.0.0.1:19696");
    assert_eq!((sonarr.category.as_str(), sonarr.sync_full), ("tv", true));
    let radarr = app(&found, "Radarr 4K");
    assert_eq!(radarr.kind, AppKind::Radarr);
    assert_eq!(
        (radarr.category.as_str(), radarr.sync_full),
        ("movies", false)
    );
    assert!(
        notes(&found, Kind::App, "Radarr 4K")
            .iter()
            .any(|n| n.contains("no add-only level"))
    );
    let lidarr = app(&found, "Lidarr");
    assert_eq!(lidarr.kind, AppKind::Lidarr);
    assert_eq!(lidarr.fusenet_url, "http://prowlarr:9696");
    assert_eq!(
        (lidarr.category.as_str(), lidarr.sync_full),
        ("music", false)
    );
    assert!(reason(&found, Kind::App, "Mylar").contains("not to Mylar"));

    assert!(reason(&found, Kind::Other, "Prowlarr's port 19696").contains("[web] listen"));
    assert_eq!(found.iter().filter(|i| i.kind == Kind::Indexer).count(), 5);
    assert_eq!(found.iter().filter(|i| i.kind == Kind::App).count(), 4);
}

#[test]
fn no_secret_is_in_a_name_or_a_note() {
    let found = read_prowlarr(&backup_zip()).unwrap();
    for item in &found {
        let text = format!("{} {}", item.name, item.notes.join(" "));
        let reason = match &item.what {
            What::Skip(reason) => &reason.cli,
            What::Take(_) => "",
        };
        for secret in [
            "abcdef0123456789",
            "fakeindexerkey",
            "sonarrkey",
            "radarrkey",
            "lidarrkey",
            "mylarkey",
            "torzkey",
        ] {
            assert!(
                !text.contains(secret) && !reason.contains(secret),
                "{text} {reason}"
            );
        }
    }
}

#[test]
fn an_address_with_a_key_in_it_is_refused_without_quoting_the_key() {
    let scratch = Scratch::new("key-in-url");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Settings = json_set(Settings, '$.baseUrl', 'https://indexer.example/api?apikey=leakme0123456789') WHERE Id = 1; \
         UPDATE Indexers SET Settings = json_set(Settings, '$.baseUrl', 'https://u:leakme@indexer.example') WHERE Id = 3; \
         UPDATE Applications SET Settings = json_set(Settings, '$.baseUrl', 'http://u:leakme@sonarr:8989') WHERE Id = 3; \
         UPDATE Applications SET Settings = json_set(Settings, '$.prowlarrUrl', 'http://prowlarr:9696/?apikey=leakme') WHERE Id = 4;",
    );
    let found = read_prowlarr(&dir).unwrap();
    let plan = support::make_plan(found, &support::target(""), false);
    let report = fusenet_import::render(&plan.lines, true);
    assert_eq!(
        plan.skipped()
            .filter(|line| line.detail.contains("not usable"))
            .count(),
        4,
        "{report}"
    );
    assert!(!report.contains("leakme"), "{report}");
}

/// The fixture's files in a folder of their own, to be changed.
fn unzipped(scratch: &Scratch) -> PathBuf {
    let dir = scratch.path("backup");
    fs::create_dir_all(&dir).unwrap();
    let mut archive = zip::ZipArchive::new(fs::File::open(backup_zip()).unwrap()).unwrap();
    for name in ["prowlarr.db", "config.xml"] {
        let mut bytes = Vec::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        fs::write(dir.join(name), bytes).unwrap();
    }
    dir
}

fn edit(dir: &Path, sql: &str) {
    Connection::open(dir.join("prowlarr.db"))
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

#[test]
fn the_unzipped_folder_gives_what_the_zip_gives() {
    let scratch = Scratch::new("folder");
    let dir = unzipped(&scratch);
    let from_zip = read_prowlarr(&backup_zip()).unwrap();
    let from_folder = read_prowlarr(&dir).unwrap();
    let show = |found: &[Found]| format!("{found:?}");
    assert_eq!(show(&from_zip), show(&from_folder));
}

#[test]
fn an_indexer_numbered_over_999_has_no_wanted_id_and_says_so() {
    let scratch = Scratch::new("big-id");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Id = 1234 WHERE Name = 'Fake Geek'; UPDATE Indexers SET Id = 0 WHERE Name = 'NZBgeek';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert_eq!(indexer(&found, "Fake Geek").wanted_id, None);
    assert_eq!(indexer(&found, "NZBgeek").wanted_id, None);
    assert!(
        notes(&found, Kind::Indexer, "Fake Geek")
            .iter()
            .any(|n| n.contains("Prowlarr's id 1234 is not one of fusenet's 1 to 999"))
    );
    assert_eq!(indexer(&found, "Fake Other").wanted_id, Some(3));
}

#[test]
fn a_cardigann_indexer_is_a_torrent_tracker_and_is_left_behind() {
    let scratch = Scratch::new("cardigann");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Implementation = 'Cardigann' WHERE Name = 'Fake Geek';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Indexer, "Fake Geek").contains("torrent indexer (Cardigann)"));
}

#[test]
fn settings_that_cannot_be_read_leave_that_indexer_behind_and_the_others_go_on() {
    let scratch = Scratch::new("bad-settings");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Settings = NULL WHERE Name = 'Fake Geek';\
         UPDATE Indexers SET Settings = '{not json' WHERE Name = 'Fake Other';\
         UPDATE Indexers SET Settings = '{\"apiKey\":\"k\"}' WHERE Name = 'NZBgeek';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Indexer, "Fake Geek").contains("settings cannot be read"));
    assert!(reason(&found, Kind::Indexer, "Fake Other").contains("settings cannot be read"));
    assert!(reason(&found, Kind::Indexer, "NZBgeek").contains("no address"));
    assert!(matches!(
        &found.iter().find(|i| i.name == "Sonarr").unwrap().what,
        What::Take(_)
    ));
}

#[test]
fn a_settings_text_over_a_megabyte_is_not_read() {
    let scratch = Scratch::new("huge-settings");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Settings = '{\"baseUrl\":\"http://h\",\"pad\":\"' || printf('%.*c', 1100000, 'x') || '\"}' WHERE Name = 'Fake Geek';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Indexer, "Fake Geek").contains("settings cannot be read"));
}

/// A backup of a megabyte can hold a thousand of these, and what is read of each is kept until the
/// import is planned.
#[test]
fn an_indexer_or_an_app_with_a_text_longer_than_any_setting_is_left_behind() {
    for (table, name, kind, text) in [
        (
            "Indexers",
            "Fake Geek",
            Kind::Indexer,
            "additionalParameters",
        ),
        ("Indexers", "Fake Geek", Kind::Indexer, "baseUrl"),
        ("Applications", "Sonarr", Kind::App, "prowlarrUrl"),
    ] {
        let scratch = Scratch::new("long-text");
        let dir = unzipped(&scratch);
        edit(
            &dir,
            &format!(
                "UPDATE {table} SET Settings = json_set(Settings, '$.{text}', 'http://h/' || printf('%.*c', 5000, 'x')) WHERE Name = '{name}';"
            ),
        );
        let found = read_prowlarr(&dir).unwrap();
        assert!(
            reason(&found, kind, name).contains("longer than 4096 bytes"),
            "{text}: {}",
            reason(&found, kind, name)
        );
    }
}

#[test]
fn a_name_of_megabytes_refuses_the_backup_and_settings_of_megabytes_leave_their_indexer_behind() {
    let scratch = Scratch::new("huge-values");
    // Values a zip carries in a thousandth of their size, and that were read whole to be cut.
    let huge = "printf('%.*c', 3 * 1024 * 1024, 'x')";
    let dir = unzipped(&scratch);
    edit(
        &dir,
        &format!("UPDATE Indexers SET Settings = {huge} WHERE Name = 'Fake Geek';"),
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Indexer, "Fake Geek").contains("settings cannot be read"));

    for (table, column) in [
        ("Indexers", "Name"),
        ("Indexers", "Implementation"),
        ("Applications", "Name"),
    ] {
        let dir = unzipped(&scratch).with_file_name(format!("backup-{table}-{column}"));
        fs::rename(scratch.path("backup"), &dir).unwrap();
        edit(
            &dir,
            &format!(
                "UPDATE {table} SET {column} = {huge} WHERE Id = (SELECT min(Id) FROM {table});"
            ),
        );
        let error = match read_prowlarr(&dir) {
            Ok(found) => panic!(
                "a backup with a {table}.{column} of 3 MiB was read, {} items",
                found.len()
            ),
            Err(error) => error.to_string(),
        };
        assert!(error.starts_with("not a Prowlarr database:"), "{error}");
    }
}

#[test]
fn a_priority_or_limit_that_fusenet_cannot_hold_falls_back_and_says_so() {
    let scratch = Scratch::new("odd-values");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Priority = 99 WHERE Name = 'Fake Geek';\
         UPDATE Indexers SET Priority = 0 WHERE Name = 'Fake Other';\
         UPDATE Indexers SET Settings = json_set(Settings, '$.baseSettings.queryTimeout', 9999, '$.baseSettings.queryLimit', 0, '$.baseSettings.grabLimit', -4) WHERE Name = 'Fake Other';\
         UPDATE Indexers SET Enable = NULL WHERE Name = 'NZBgeek';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert_eq!(indexer(&found, "Fake Geek").priority, 25);
    assert!(
        notes(&found, Kind::Indexer, "Fake Geek")
            .iter()
            .any(|n| n.contains("priority 99 is outside fusenet's 1 to 50"))
    );
    let other = indexer(&found, "Fake Other");
    assert_eq!(other.priority, 25);
    assert_eq!(
        (other.timeout_secs, other.query_limit, other.grab_limit),
        (None, None, None)
    );
    assert!(
        indexer(&found, "NZBgeek").enabled,
        "an indexer with no Enable is on"
    );
}

#[test]
fn an_indexer_without_an_api_key_is_taken_without_one() {
    let scratch = Scratch::new("no-key");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Indexers SET Settings = json_remove(Settings, '$.apiKey') WHERE Name = 'Fake Geek';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(indexer(&found, "Fake Geek").api_key.is_none());
}

#[test]
fn an_app_without_an_address_or_with_a_broken_one_is_left_behind() {
    let scratch = Scratch::new("app-addresses");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Applications SET Settings = json_remove(Settings, '$.prowlarrUrl') WHERE Name = 'Sonarr';\
         UPDATE Applications SET Settings = 'nope' WHERE Name = 'Lidarr';",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::App, "Sonarr").contains("no address, or no address for Prowlarr"));
    assert!(reason(&found, Kind::App, "Lidarr").contains("settings cannot be read"));
    assert_eq!(app(&found, "Radarr 4K").kind, AppKind::Radarr);
}

#[test]
fn a_prowlarr_address_with_a_slash_at_its_end_is_written_without_it() {
    let scratch = Scratch::new("slash");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "UPDATE Applications SET Settings = json_set(Settings, '$.prowlarrUrl', 'http://prowlarr:9696/') WHERE Name = 'Sonarr';",
    );
    assert_eq!(
        app(&read_prowlarr(&dir).unwrap(), "Sonarr").fusenet_url,
        "http://prowlarr:9696"
    );
}

#[test]
fn what_prowlarr_holds_that_fusenet_has_no_place_for_is_counted() {
    let scratch = Scratch::new("left-behind");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "INSERT INTO DownloadClients (Enable, Name, Implementation, Settings, ConfigContract) VALUES (1, 'SAB', 'Sabnzbd', '{}', 'x'), (1, 'NZBGet', 'Nzbget', '{}', 'x');\
         INSERT INTO Users (Identifier, Username, Password, Salt, Iterations) VALUES ('11111111-1111-1111-1111-111111111111', 'me', 'x', 'y', 1);",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert!(
        found
            .iter()
            .any(|i| i.name == "2 download clients" && matches!(i.what, What::Skip(_)))
    );
    assert!(found.iter().any(|i| i.name == "1 logins"));
    assert!(
        found
            .iter()
            .all(|i| !i.name.contains("notifications") && !i.name.contains("indexer proxies"))
    );
}

#[test]
fn a_backup_with_no_config_xml_or_no_key_in_it_has_no_key_to_import() {
    let scratch = Scratch::new("no-xml");
    let dir = unzipped(&scratch);
    fs::remove_file(dir.join("config.xml")).unwrap();
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Key, "prowlarr_api_key").contains("no config.xml"));
    fs::write(dir.join("config.xml"), "<Config><Port>9696</Port></Config>").unwrap();
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Key, "prowlarr_api_key").contains("no ApiKey"));
    assert!(found.iter().any(|i| i.name == "Prowlarr's port 9696"));
    fs::write(dir.join("config.xml"), "<Config><ApiKey>  spaced-key-1234  </ApiKey><UrlBase>/prowlarr</UrlBase><Port>9696</Port></Config>").unwrap();
    let found = read_prowlarr(&dir).unwrap();
    assert_eq!(key(&found).as_deref(), Some("spaced-key-1234"));
    assert!(
        found
            .iter()
            .any(|i| i.name == "Prowlarr's port 9696 under /prowlarr")
    );
    fs::write(
        dir.join("config.xml"),
        "<Config><ApiKey>a key & more</ApiKey></Config>",
    )
    .unwrap();
    let found = read_prowlarr(&dir).unwrap();
    assert!(reason(&found, Kind::Key, "prowlarr_api_key").contains("8 to 128 letters, digits"));
    fs::write(dir.join("config.xml"), "<Config><ApiKey>unclosed").unwrap();
    assert!(
        read_prowlarr(&dir).is_ok(),
        "a broken config.xml is no reason to refuse the indexers"
    );
}

#[test]
fn a_database_that_is_not_prowlarrs_is_refused_and_says_what_is_missing() {
    let scratch = Scratch::new("not-prowlarr");
    let dir = unzipped(&scratch);
    edit(&dir, "DROP TABLE Applications;");
    let error = read_prowlarr(&dir).unwrap_err();
    assert!(matches!(error, ImportError::Source(_)));
    assert!(
        error.to_string().starts_with("not a Prowlarr database:"),
        "{error}"
    );
    assert!(error.to_string().contains("Applications"), "{error}");

    let dir = scratch.path("random");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("prowlarr.db"), vec![0xabu8; 5000]).unwrap();
    let error = read_prowlarr(&dir).unwrap_err().to_string();
    assert!(
        error.contains("not a Prowlarr database") || error.contains("cannot be opened"),
        "{error}"
    );
}

#[test]
fn a_database_with_thousands_of_rows_is_read_up_to_a_limit_and_says_so() {
    let scratch = Scratch::new("many-rows");
    let dir = unzipped(&scratch);
    edit(
        &dir,
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5200) \
         INSERT INTO Indexers (Id, Name, Implementation, Settings, ConfigContract, Enable, Priority, Added, Redirect, AppProfileId, Tags, DownloadClientId) \
         SELECT 1000 + i, 'bulk ' || i, 'Newznab', '{\"baseUrl\":\"http://h' || i || '.example\"}', 'NewznabSettings', 1, 25, '2026-01-01', 0, 1, '[]', 0 FROM n;",
    );
    let found = read_prowlarr(&dir).unwrap();
    assert_eq!(
        found.iter().filter(|i| i.kind == Kind::Indexer).count(),
        1001,
        "1000, and the line that says the rest were left"
    );
    assert!(
        reason(&found, Kind::Indexer, "the indexers after the first 1000").contains("1 to 999")
    );
}

#[test]
fn a_database_with_a_hostile_view_in_its_schema_is_read_and_the_original_is_not_touched() {
    let scratch = Scratch::new("trigger");
    let dir = unzipped(&scratch);
    // A view that calls a function that loads code: schema a hostile file could carry. Nothing
    // here selects from it, and the schema is not trusted.
    edit(&dir, "CREATE VIEW Evil AS SELECT load_extension('x') AS a;");
    let before = fs::read(dir.join("prowlarr.db")).unwrap();
    let found = read_prowlarr(&dir).unwrap();
    assert_eq!(found.iter().filter(|i| i.kind == Kind::Indexer).count(), 5);
    assert_eq!(
        fs::read(dir.join("prowlarr.db")).unwrap(),
        before,
        "the original is never opened"
    );
}

/// How long a read may take before a test calls it stuck. A real backup reads in milliseconds.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
fn a_table_the_importer_reads_that_is_a_view_that_never_ends_is_refused() {
    let scratch = Scratch::new("endless-view");
    // A recursive view that counts for ever and gives no row, so no LIMIT stops it.
    let endless = |columns: &str| {
        format!(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT {columns} FROM c WHERE x < 0"
        )
    };
    for (table, columns) in [
        (
            "Indexers",
            "x AS Id, 'n' AS Name, 'Newznab' AS Implementation, NULL AS Settings, 1 AS Enable, 1 AS Priority",
        ),
        ("Users", "x AS Id"),
    ] {
        let dir = unzipped(&scratch).with_file_name(format!("backup-{table}"));
        fs::rename(scratch.path("backup"), &dir).unwrap();
        edit(
            &dir,
            &format!(
                "DROP TABLE {table}; CREATE VIEW {table} AS {};",
                endless(columns)
            ),
        );
        let (sender, answer) = std::sync::mpsc::channel();
        let reading = dir.clone();
        std::thread::spawn(move || {
            let _ = sender.send(read_prowlarr(&reading).map(|found| found.len()));
        });
        let error = answer
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| {
                panic!("reading a backup whose {table} is an endless view never ends")
            })
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("not a Prowlarr database:"), "{error}");
        assert!(error.contains(&format!("{table} is a view")), "{error}");
    }
}

#[test]
fn a_schema_of_thousands_of_entries_is_refused() {
    let scratch = Scratch::new("big-schema");
    // Prowlarr's schema has 50 entries. SQLite reads a schema in time that grows with the square
    // of its entries, and pragma_table_list once more for every view in it: 100,000 views, a zip
    // of 770 KB, kept an import busy for minutes.
    for (views, refused) in [(900, false), (20_000, true)] {
        let dir = unzipped(&scratch).with_file_name(format!("backup-{views}"));
        fs::rename(scratch.path("backup"), &dir).unwrap();
        edit(
            &dir,
            &format!(
                "PRAGMA writable_schema = ON; \
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {views}) \
                 INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql) \
                 SELECT 'view', 'v' || i, 'v' || i, 0, 'CREATE VIEW v' || i || ' AS SELECT 1' FROM n;"
            ),
        );
        match read_prowlarr(&dir) {
            Ok(found) => assert!(!refused, "{views} views were read, {} items", found.len()),
            Err(error) => {
                let error = error.to_string();
                assert!(refused, "{views} views: {error}");
                assert!(error.starts_with("not a Prowlarr database:"), "{error}");
                assert!(error.contains("1000 entries"), "{error}");
            }
        }
    }
}

#[test]
fn a_table_the_importer_reads_with_a_column_its_schema_computes_is_refused() {
    let scratch = Scratch::new("generated-column");
    // A column computed on every read: here a kilobyte per row, but the same few bytes of schema
    // can ask for a gigabyte per row, from a zip of a few kilobytes.
    for (table, column) in [("Indexers", "Name"), ("Applications", "Settings")] {
        let dir = unzipped(&scratch).with_file_name(format!("backup-{table}"));
        fs::rename(scratch.path("backup"), &dir).unwrap();
        edit(
            &dir,
            &format!(
                "ALTER TABLE {table} RENAME COLUMN {column} TO Stored; \
                 ALTER TABLE {table} ADD COLUMN {column} TEXT \
                 GENERATED ALWAYS AS (printf('%.*c', 1000 + Id, 'x')) VIRTUAL;"
            ),
        );
        let error = match read_prowlarr(&dir) {
            Ok(found) => panic!(
                "a backup whose {table}.{column} is computed was read, {} items",
                found.len()
            ),
            Err(error) => error.to_string(),
        };
        assert!(error.starts_with("not a Prowlarr database:"), "{error}");
        assert!(error.contains(&format!("{table}.{column}")), "{error}");
    }
}

#[test]
fn a_backup_read_with_the_callers_temporary_folder_reads_the_same_and_leaves_nothing_in_it() {
    let scratch = Scratch::new("own-temp");
    let temp = scratch.path("temp");
    fs::create_dir(&temp).unwrap();
    let found = read_prowlarr_in(&backup_zip(), &temp).unwrap();
    let plain = read_prowlarr(&backup_zip()).unwrap();
    let named = |found: &[Found]| -> Vec<(Kind, String)> {
        found
            .iter()
            .map(|item| (item.kind, item.name.clone()))
            .collect()
    };
    assert!(!found.is_empty());
    assert_eq!(named(&found), named(&plain));
    assert_eq!(
        fs::read_dir(&temp).unwrap().count(),
        0,
        "the private folder of the copy is gone"
    );
}

#[test]
fn a_temporary_folder_that_is_not_there_is_an_error_that_names_it() {
    let scratch = Scratch::new("no-temp");
    let temp = scratch.path("nothing-here");
    match read_prowlarr_in(&backup_zip(), &temp) {
        Err(ImportError::Io { path, .. }) => assert!(path.contains("nothing-here"), "{path}"),
        other => panic!("{other:?}"),
    }
}
