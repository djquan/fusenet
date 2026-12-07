//! `fusenet import sabnzbd` and `fusenet import prowlarr` against the real binary and the real
//! files of `fixtures/import/`: a SABnzbd 4.5.4 `sabnzbd.ini` and the backup zip of a Prowlarr
//! 3.1.0.5799. What lands in the config file is compared field by field with what the files hold;
//! a dry run writes nothing; a second import changes nothing; what the config holds is not
//! changed unless `--replace` says so; no key or password is printed; and a hostile backup is
//! refused.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

use fusenet_config::{
    AppKind, ConfigFile, Env, LimitsUnit, NoDupes, Pp, Priority, SecretSource, Settings, SyncMode,
    WebSecret,
};

use crate::support::Scratch;
use crate::support::serve::{Opts, Req, Serve, fusenet};

#[path = "support/stored_zip.rs"]
mod stored_zip;

use stored_zip::{Entry, stored_zip};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/import")
}

fn ini() -> PathBuf {
    fixtures().join("sabnzbd/sabnzbd.ini")
}

fn backup() -> PathBuf {
    fixtures().join("prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip")
}

/// The address the backup's own database holds for an indexer: the fake indexers listened on free
/// ports when the backup was made.
fn url_in_backup(name: &str) -> String {
    let mut archive = zip::ZipArchive::new(fs::File::open(backup()).unwrap()).unwrap();
    let mut bytes = Vec::new();
    archive
        .by_name("prowlarr.db")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let scratch = Scratch::new("import-source-url");
    let path = scratch.root.join("prowlarr.db");
    fs::write(&path, bytes).unwrap();
    let settings: String = rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT Settings FROM Indexers WHERE Name = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(&settings).unwrap();
    json["baseUrl"].as_str().unwrap().to_owned()
}

fn path_str(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// `fusenet import <what> <source> --config <config> <extra>`, with the scratch folder as home.
fn import(scratch: &Scratch, what: &str, source: &Path, config: &Path, extra: &[&str]) -> Output {
    let mut args = vec![
        "import",
        what,
        path_str(source),
        "--config",
        path_str(config),
    ];
    args.extend_from_slice(extra);
    fusenet(&args, None, &scratch.root)
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn both(output: &Output) -> String {
    format!("{}{}", out(output), err(output))
}

fn ok(output: &Output) {
    assert!(output.status.success(), "{}", both(output));
}

fn config_in(scratch: &Scratch) -> PathBuf {
    scratch.root.join("conf/config.toml")
}

fn open(scratch: &Scratch, config: &Path) -> ConfigFile {
    ConfigFile::open(config, Env::fixed(Some(scratch.root.clone()), None, None)).unwrap()
}

fn inline(source: &Option<SecretSource>) -> &str {
    match source {
        Some(SecretSource::Inline(secret)) => secret.expose(),
        other => panic!("not written in the file: {other:?}"),
    }
}

/// Every secret of the two fixtures, in the clear. None may reach the output of a command.
const SECRETS: &[&str] = &[
    "0123456789abcdef0123456789abcdef",
    "fedcba9876543210fedcba9876543210",
    "hunter2",
    "ui pass#1",
    "p@ss\"w;ord,#x\\!'q",
    "caf\u{e9} pw#1",
    "756920706173732331",
    "7040737322773b6f72642c23785c212771",
    "636166e92070772331",
    "abcdef0123456789abcdef0123456789",
    "fakeindexerkeyA0000000000000000a",
    "fakeindexerkeyB1111111111111111b",
    "sonarrkey0123456789abcdef0123456",
    "radarrkey0123456789abcdef0123456",
    "lidarrkey0123456789abcdef0123456",
    "mylarkey0123456789abcdef01234567",
    "torzkey0123456789abcdef01234567",
];

fn no_secret_in(text: &str) {
    for secret in SECRETS {
        assert!(!text.contains(secret), "a secret is in the output:\n{text}");
    }
}

#[test]
fn sabnzbd_imports_into_a_config_that_is_not_there_and_every_field_is_what_the_ini_holds() {
    let scratch = Scratch::new("import-sab");
    let config = config_in(&scratch);
    let output = import(&scratch, "sabnzbd", &ini(), &config, &[]);
    ok(&output);
    no_secret_in(&both(&output));
    assert!(
        err(&output).contains("made the config file"),
        "{}",
        err(&output)
    );
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let file = open(&scratch, &config);
    let settings = file.settings();
    assert_eq!(
        settings.work_dir.as_deref().unwrap().to_str(),
        Some("/tmp/fusenet-sab-fixture/incomplete")
    );
    let downloads = &settings.downloads;
    assert_eq!(
        downloads.complete_dir.as_deref().unwrap().to_str(),
        Some("/tmp/fusenet-sab-fixture/complete")
    );
    assert_eq!(
        downloads.watch_dir.as_deref().unwrap().to_str(),
        Some("/tmp/fusenet-sab-fixture/watch")
    );
    assert_eq!(
        downloads.scripts_dir.as_deref().unwrap().to_str(),
        Some("/tmp/fusenet-sab-fixture/scripts")
    );
    assert_eq!(
        downloads.bandwidth_max.unwrap().bytes_per_second(),
        50 << 20
    );
    assert_eq!(downloads.download_free.unwrap().bytes(), 10 << 30);
    assert_eq!(
        downloads.permissions.map(|mode| mode.to_string()),
        Some("0775".to_owned())
    );
    assert_eq!(downloads.no_dupes, NoDupes::Pause);
    assert_eq!(
        downloads.history_retention,
        fusenet_config::HistoryRetention::Number(500)
    );
    assert!(
        settings.rate_limit.is_none(),
        "SABnzbd's limit was 100 percent"
    );

    assert_eq!(settings.servers.len(), 3);
    let primary = &settings.servers[0];
    assert_eq!(
        (
            primary.name.as_str(),
            primary.host.as_str(),
            primary.port,
            primary.tls,
            primary.connections,
            primary.priority,
            primary.enabled
        ),
        (
            "Primary",
            "news.primary.example.com",
            563,
            true,
            30,
            0,
            true
        )
    );
    assert_eq!(primary.username.as_deref(), Some("sabuser"));
    assert_eq!(inline(&primary.password), "hunter2");
    let backup = &settings.servers[1];
    assert_eq!(
        (
            backup.name.as_str(),
            backup.host.as_str(),
            backup.port,
            backup.tls,
            backup.connections,
            backup.priority,
            backup.enabled
        ),
        (
            "Backup, Block",
            "backup.example.net",
            119,
            false,
            8,
            1,
            true
        )
    );
    assert_eq!(backup.username.as_deref(), Some("bk"));
    assert_eq!(
        inline(&backup.password),
        "p@ss\"w;ord,#x\\!'q",
        "decoded from !!!encoded!!!"
    );
    let old = &settings.servers[2];
    assert_eq!(
        (
            old.name.as_str(),
            old.host.as_str(),
            old.port,
            old.tls,
            old.connections,
            old.priority,
            old.enabled
        ),
        ("Old (disabled)", "old.example.org", 443, true, 5, 2, false)
    );
    assert_eq!(old.username.as_deref(), Some("olduser"));
    assert_eq!(inline(&old.password), "caf\u{e9} pw#1");

    let category = |name: &str| settings.categories.iter().find(|c| c.name == name).unwrap();
    assert_eq!(settings.categories.len(), 6);
    let star = category("*");
    assert_eq!(
        (
            star.dir.to_str(),
            star.pp.map(Pp::number),
            star.priority,
            star.script.as_deref()
        ),
        (Some(""), Some(3), Priority::Normal, None)
    );
    let tv = category("tv");
    assert_eq!(
        (
            tv.dir.to_str(),
            tv.pp.map(Pp::number),
            tv.priority,
            tv.script.as_deref()
        ),
        (Some("TV"), Some(3), Priority::Default, None)
    );
    assert_eq!(tv.newznab, [5030, 5040]);
    let movies = category("movies");
    assert_eq!(
        (
            movies.dir.to_str(),
            movies.pp.map(Pp::number),
            movies.priority,
            movies.script.as_deref()
        ),
        (Some("Movies/Films"), Some(2), Priority::High, Some("None"))
    );
    assert_eq!(movies.newznab, [2000]);
    let audio = category("audio");
    assert_eq!(
        (
            audio.dir.to_str(),
            audio.pp.map(Pp::number),
            audio.priority,
            audio.script.as_deref()
        ),
        (Some("audio"), Some(1), Priority::Low, Some("notify.sh"))
    );
    assert_eq!(audio.newznab, [3000, 3010]);
    let software = category("software");
    assert_eq!(
        (software.dir.to_str(), software.priority),
        (Some("/tmp/fusenet-sab-fixture/other"), Priority::Default)
    );
    let anime = category("anime hd");
    assert_eq!(
        (anime.dir.to_str(), anime.pp.map(Pp::number), anime.priority),
        (Some("anime hd"), Some(0), Priority::Force)
    );

    let secret = |which| file.web_secret(which).unwrap().unwrap();
    assert_eq!(
        secret(WebSecret::ApiKey).expose(),
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(
        secret(WebSecret::NzbKey).expose(),
        "fedcba9876543210fedcba9876543210"
    );
    assert_eq!(
        secret(WebSecret::FeedKey).expose().len(),
        32,
        "the third key is made"
    );
    assert!(fusenet_server::http::auth::password::verify(
        "ui pass#1",
        secret(WebSecret::PasswordHash).expose()
    ));
    assert!(
        file.web_secret(WebSecret::ProwlarrApiKey)
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_report_of_a_sabnzbd_import_names_what_went_in_and_what_stayed_and_why() {
    let scratch = Scratch::new("import-sab-report");
    let output = import(
        &scratch,
        "sabnzbd",
        &ini(),
        &config_in(&scratch),
        &["--dry-run"],
    );
    ok(&output);
    let text = out(&output);
    no_secret_in(&text);
    let imported = text.split("Not imported").next().unwrap();
    assert!(imported.starts_with("Would import 21:"), "{text}");
    for line in [
        "key       api_key",
        "key       nzb_key",
        "password  web login: fusenet asks for the password only; the user name `webadmin` is not used",
        "setting   work_dir: from download_dir: /tmp/fusenet-sab-fixture/incomplete",
        "setting   bandwidth_max: from bandwidth_max: 50MiB/s",
        "setting   history_retention: from history_retention_option: number:500",
        "server    Primary: news.primary.example.com:563 TLS with 30 connections",
        "server    Backup, Block: backup.example.net:119 no TLS with 8 connections; `optional` is not copied",
        "category  software: priority -2 has no fusenet equivalent",
        "category  anime hd: SABnzbd put its jobs in the complete folder itself",
    ] {
        assert!(imported.contains(line), "{line}\n{text}");
    }
    let left = text.split("Not imported").nth(1).unwrap();
    assert!(
        left.contains("rss feed nzbfeed: fusenet does not read RSS feeds"),
        "{text}"
    );
    assert!(
        left.contains("notifications through ntfosd: fusenet has no notifications"),
        "{text}"
    );
    assert!(
        left.contains("schedlines") && left.contains("schedules, quotas and RSS"),
        "{text}"
    );
    assert!(
        left.contains("enable_tv_sorting") || left.contains("tv_categories"),
        "{text}"
    );
    assert!(text.ends_with("Dry run: nothing was written.\n"), "{text}");
}

#[test]
fn a_dry_run_writes_nothing_where_there_is_no_config_and_where_there_is_one() {
    let scratch = Scratch::new("import-dry");
    let config = config_in(&scratch);
    for (what, source) in [("sabnzbd", ini()), ("prowlarr", backup())] {
        let output = import(&scratch, what, &source, &config, &["--dry-run"]);
        ok(&output);
        assert!(
            !scratch.root.join("conf").exists(),
            "{what}: not even the folder"
        );
        assert!(out(&output).contains("Dry run: nothing was written."));
        assert_eq!(err(&output), "", "{what}: it says nothing about files");
    }
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let text = "# mine\n[web]\nlisten = \"127.0.0.1:7272\"\n";
    fs::write(&config, text).unwrap();
    let before = fs::metadata(&config).unwrap().modified().unwrap();
    for (what, source) in [("sabnzbd", ini()), ("prowlarr", backup())] {
        ok(&import(
            &scratch,
            what,
            &source,
            &config,
            &["--dry-run", "--replace"],
        ));
    }
    assert_eq!(fs::read_to_string(&config).unwrap(), text);
    assert_eq!(fs::metadata(&config).unwrap().modified().unwrap(), before);
    assert!(!config.with_file_name("secrets.toml").exists());
    let entries: Vec<_> = fs::read_dir(config.parent().unwrap()).unwrap().collect();
    assert_eq!(
        entries.len(),
        1,
        "no temp file and no second file: {entries:?}"
    );
}

#[test]
fn a_second_import_changes_nothing_in_either_file_and_says_so() {
    let scratch = Scratch::new("import-twice");
    let config = config_in(&scratch);
    ok(&import(&scratch, "sabnzbd", &ini(), &config, &[]));
    ok(&import(&scratch, "prowlarr", &backup(), &config, &[]));
    let first = fs::read(&config).unwrap();
    for (what, source) in [("sabnzbd", ini()), ("prowlarr", backup())] {
        let output = import(&scratch, what, &source, &config, &[]);
        ok(&output);
        assert!(
            out(&output).starts_with("Imported 0:"),
            "{what}\n{}",
            out(&output)
        );
        assert!(
            err(&output).contains("nothing changed in the config file"),
            "{what}\n{}",
            err(&output)
        );
        assert!(
            !out(&output).contains("--replace"),
            "nothing differs, so nothing to replace"
        );
        assert_eq!(fs::read(&config).unwrap(), first, "{what}");
    }
    assert!(!config.with_file_name("secrets.toml").exists());
}

#[test]
fn what_the_config_holds_with_other_values_is_left_alone_and_replace_uses_the_imported_ones() {
    let scratch = Scratch::new("import-conflict");
    let config = config_in(&scratch);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let old_key = "a".repeat(32);
    let existing = format!(
        "# my notes\n[web]\nlisten = \"127.0.0.1:7272\"\napi_key = \"{old_key}\"\n\n[downloads]\ncomplete_dir = \"/mine\"\n\n[[server]]\nname = \"Mine\"\nhost = \"news.primary.example.com\"\nusername = \"sabuser\"\npassword = \"different\"\n\n[[category]]\nname = \"tv\"\ndir = \"shows\"\nnewznab = [5000]\n"
    );
    fs::write(&config, &existing).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();

    let output = import(&scratch, "sabnzbd", &ini(), &config, &[]);
    ok(&output);
    let text = out(&output);
    no_secret_in(&both(&output));
    assert!(
        text.contains(
            "api_key: the config has another api_key, which apps may use; run with --replace"
        ),
        "{text}"
    );
    assert!(text.contains("complete_dir: the config has complete_dir = /mine; run with --replace to use /tmp/fusenet-sab-fixture/complete"), "{text}");
    assert!(
        text.contains("Primary: the config has one that differs in password, connections"),
        "{text}"
    );
    assert!(
        text.contains("tv: the config has one that differs in dir, pp, newznab"),
        "{text}"
    );
    assert!(
        text.contains("Run with --replace to use the imported values."),
        "{text}"
    );
    let after = open(&scratch, &config);
    assert_eq!(
        after
            .web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        old_key
    );
    assert_eq!(
        after
            .settings()
            .downloads
            .complete_dir
            .as_deref()
            .unwrap()
            .to_str(),
        Some("/mine")
    );
    assert_eq!(inline(&after.settings().servers[0].password), "different");
    assert_eq!(
        after.settings().servers.len(),
        3,
        "the other two servers went in"
    );
    assert_eq!(
        after
            .settings()
            .categories
            .iter()
            .find(|c| c.name == "tv")
            .unwrap()
            .dir
            .to_str(),
        Some("shows")
    );
    assert!(
        fs::read_to_string(&config)
            .unwrap()
            .contains("# my notes\n[web]"),
        "the comment stays on its table"
    );

    let output = import(&scratch, "sabnzbd", &ini(), &config, &["--replace"]);
    ok(&output);
    no_secret_in(&both(&output));
    let replaced = open(&scratch, &config);
    assert_eq!(
        replaced
            .web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(
        replaced
            .settings()
            .downloads
            .complete_dir
            .as_deref()
            .unwrap()
            .to_str(),
        Some("/tmp/fusenet-sab-fixture/complete")
    );
    assert_eq!(inline(&replaced.settings().servers[0].password), "hunter2");
    assert_eq!(
        replaced.settings().servers[0].name,
        "Mine",
        "the name is the config's"
    );
    assert_eq!(replaced.settings().servers.len(), 3);
    let tv = replaced
        .settings()
        .categories
        .iter()
        .find(|c| c.name == "tv")
        .unwrap();
    assert_eq!(
        (tv.dir.to_str(), tv.newznab.as_slice()),
        (Some("TV"), [5000, 5030, 5040].as_slice())
    );
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("# my notes\n[web]"), "{text}");
}

#[test]
fn a_key_that_an_environment_variable_holds_is_not_replaced_even_with_replace() {
    let scratch = Scratch::new("import-env-key");
    let config = config_in(&scratch);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        "[web]\nlisten = \"127.0.0.1:7272\"\napi_key_env = \"FUSENET_IMPORT_TEST_KEY\"\n",
    )
    .unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let mut command = std::process::Command::new(crate::support::fusenet_binary());
    command
        .args([
            "import",
            "sabnzbd",
            path_str(&ini()),
            "--config",
            path_str(&config),
            "--replace",
        ])
        .env("HOME", &scratch.root)
        .env("FUSENET_IMPORT_TEST_KEY", "e".repeat(32));
    let output = command.output().unwrap();
    ok(&output);
    assert!(out(&output).contains("api_key: the config takes api_key from an environment variable or a file; change it there"), "{}", out(&output));
    let text = fs::read_to_string(&config).unwrap();
    assert!(!text.contains("0123456789abcdef0123456789abcdef"), "{text}");
}

#[test]
fn a_password_that_is_too_short_is_left_with_the_way_to_set_one_and_the_rest_still_goes_in() {
    let scratch = Scratch::new("import-short-password");
    let ini_path = scratch.root.join("sabnzbd.ini");
    fs::write(&ini_path, "[misc]\nusername = me\npassword = short\napi_key = 0123456789abcdef0123456789abcdef\n[servers]\n[[s]]\nhost = s.example.com\n").unwrap();
    let config = config_in(&scratch);
    let output = import(&scratch, "sabnzbd", &ini_path, &config, &[]);
    ok(&output);
    let text = out(&output);
    assert!(text.contains("web login: the password must have at least 8 characters; set one with `fusenet auth set-password`"), "{text}");
    let file = open(&scratch, &config);
    assert!(file.web_secret(WebSecret::PasswordHash).unwrap().is_none());
    assert_eq!(file.settings().servers.len(), 1);
}

#[test]
fn prowlarr_imports_the_indexers_with_their_numbers_the_apps_and_the_key_field_by_field() {
    let scratch = Scratch::new("import-prowlarr");
    let config = config_in(&scratch);
    let output = import(&scratch, "prowlarr", &backup(), &config, &[]);
    ok(&output);
    no_secret_in(&both(&output));
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let file = open(&scratch, &config);
    let settings = file.settings();

    assert_eq!(
        file.web_secret(WebSecret::ProwlarrApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "abcdef0123456789abcdef0123456789"
    );
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose()
            .len(),
        32,
        "fusenet's own key is made"
    );
    assert_ne!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "abcdef0123456789abcdef0123456789"
    );

    let ids: Vec<(u16, &str)> = settings
        .indexers
        .iter()
        .map(|i| (i.id.get(), i.name.as_str()))
        .collect();
    assert_eq!(ids, [(1, "Fake Geek"), (3, "Fake Other"), (4, "NZBgeek")]);
    let geek = &settings.indexers[0];
    assert_eq!(
        (geek.url.as_str(), geek.api_path.as_str()),
        (url_in_backup("Fake Geek").as_str(), "/api")
    );
    assert_eq!(inline(&geek.api_key), "fakeindexerkeyA0000000000000000a");
    assert!(geek.enabled && geek.allow_private);
    assert_eq!(
        (
            geek.priority,
            geek.query_limit,
            geek.grab_limit,
            geek.limits_unit
        ),
        (10, Some(100), Some(20), LimitsUnit::Day)
    );
    assert_eq!(geek.timeout.as_secs(), 15);
    assert_eq!(geek.additional_parameters, "&extended=1");
    let other = &settings.indexers[1];
    assert_eq!(
        (other.url.as_str(), other.api_path.as_str()),
        (url_in_backup("Fake Other").as_str(), "/nzbapi")
    );
    assert_eq!(inline(&other.api_key), "fakeindexerkeyB1111111111111111b");
    assert!(!other.enabled);
    assert_eq!(
        (
            other.priority,
            other.query_limit,
            other.grab_limit,
            other.limits_unit
        ),
        (40, Some(50), None, LimitsUnit::Hour)
    );
    assert_eq!(other.timeout.as_secs(), 30);
    let nzbgeek = &settings.indexers[2];
    assert_eq!(
        (nzbgeek.priority, nzbgeek.query_limit, nzbgeek.grab_limit),
        (25, None, None)
    );
    assert_eq!(nzbgeek.url.as_str(), url_in_backup("NZBgeek"));

    let app = |name: &str| settings.apps.iter().find(|a| a.name == name).unwrap();
    assert_eq!(settings.apps.len(), 3);
    let sonarr = app("Sonarr");
    assert_eq!(
        (
            sonarr.kind,
            sonarr.url.as_str(),
            sonarr.fusenet_url.as_str(),
            sonarr.category.as_str(),
            sonarr.sync
        ),
        (
            AppKind::Sonarr,
            "http://127.0.0.1:18989",
            "http://127.0.0.1:19696",
            "tv",
            SyncMode::Full
        )
    );
    assert_eq!(inline(&sonarr.api_key), "sonarrkey0123456789abcdef0123456");
    let radarr = app("Radarr 4K");
    assert_eq!(
        (
            radarr.kind,
            radarr.url.as_str(),
            radarr.category.as_str(),
            radarr.sync
        ),
        (
            AppKind::Radarr,
            "http://127.0.0.1:17878",
            "movies",
            SyncMode::Off
        )
    );
    assert_eq!(inline(&radarr.api_key), "radarrkey0123456789abcdef0123456");
    let lidarr = app("Lidarr");
    assert_eq!(
        (
            lidarr.kind,
            lidarr.fusenet_url.as_str(),
            lidarr.category.as_str(),
            lidarr.sync
        ),
        (
            AppKind::Lidarr,
            "http://prowlarr:9696",
            "music",
            SyncMode::Off
        )
    );
    assert_eq!(inline(&lidarr.api_key), "lidarrkey0123456789abcdef0123456");
    let categories: Vec<(&str, &[u32])> = settings
        .categories
        .iter()
        .map(|c| (c.name.as_str(), c.newznab.as_slice()))
        .collect();
    assert_eq!(
        categories,
        [
            ("music", [3000].as_slice()),
            ("tv", [5000].as_slice()),
            ("movies", [2000].as_slice())
        ]
    );

    let text = out(&output);
    assert!(text.starts_with("Imported 7:"), "{text}");
    assert!(
        text.contains("NZBIndex: a NzbIndex indexer, which is not Newznab"),
        "{text}"
    );
    assert!(
        text.contains("Fake Torznab: a torrent indexer (Torznab)"),
        "{text}"
    );
    assert!(
        text.contains("Mylar: fusenet connects to Sonarr, Radarr and Lidarr, not to Mylar"),
        "{text}"
    );
    assert!(text.contains("Prowlarr's port 19696"), "{text}");
}

#[test]
fn the_unzipped_backup_imports_the_same_config_as_the_zip() {
    let scratch = Scratch::new("import-prowlarr-folder");
    let folder = scratch.root.join("unzipped");
    fs::create_dir_all(&folder).unwrap();
    let mut archive = zip::ZipArchive::new(fs::File::open(backup()).unwrap()).unwrap();
    for name in ["prowlarr.db", "config.xml"] {
        let mut bytes = Vec::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        fs::write(folder.join(name), bytes).unwrap();
    }
    let from_zip = scratch.root.join("a/config.toml");
    let from_folder = scratch.root.join("b/config.toml");
    ok(&import(&scratch, "prowlarr", &backup(), &from_zip, &[]));
    ok(&import(&scratch, "prowlarr", &folder, &from_folder, &[]));
    let strip = |path: &Path| {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|line| !line.contains("_key =") && !line.contains("password_hash"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(strip(&from_zip), strip(&from_folder));
    let a = open(&scratch, &from_zip);
    let b = open(&scratch, &from_folder);
    assert_eq!(
        a.web_secret(WebSecret::ProwlarrApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        b.web_secret(WebSecret::ProwlarrApiKey)
            .unwrap()
            .unwrap()
            .expose()
    );
}

#[test]
fn an_indexer_number_that_the_config_or_its_history_holds_goes_to_the_lowest_free_one() {
    let scratch = Scratch::new("import-ids");
    let config = config_in(&scratch);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        "[web]\nlisten = \"127.0.0.1:7272\"\n\n[[indexer]]\nid = 1\nname = \"Mine\"\nurl = \"https://mine.example\"\n",
    )
    .unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    {
        // The server's memory of every number it has given.
        let db = rusqlite::Connection::open(config.with_file_name("fusenet.db")).unwrap();
        db.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);")
            .unwrap();
        db.execute(
            "INSERT INTO meta VALUES ('indexer_ids_used', ?1)",
            [b"[1,2,3]".as_slice()],
        )
        .unwrap();
    }
    let output = import(&scratch, "prowlarr", &backup(), &config, &[]);
    ok(&output);
    let text = out(&output);
    assert!(text.contains("Fake Geek: allow_private is on, as its address is private; id 5, because id 1 is another indexer's"), "{text}");
    assert!(text.contains("Fake Other: allow_private is on, as its address is private; id 6, because id 3 was once another indexer's, and an id is never given twice"), "{text}");
    assert!(
        text.contains("NZBgeek: allow_private is on, as its address is private; id 4 kept"),
        "{text}"
    );
    let file = open(&scratch, &config);
    let ids: Vec<(u16, &str)> = file
        .settings()
        .indexers
        .iter()
        .map(|i| (i.id.get(), i.name.as_str()))
        .collect();
    assert_eq!(
        ids,
        [
            (1, "Mine"),
            (5, "Fake Geek"),
            (6, "Fake Other"),
            (4, "NZBgeek")
        ]
    );
}

#[test]
fn a_zip_with_a_name_that_climbs_out_of_its_folder_is_refused_and_nothing_is_written() {
    let scratch = Scratch::new("import-traversal");
    let config = config_in(&scratch);
    let zip = stored_zip(&[
        Entry::new("prowlarr.db", b"x"),
        Entry::new("../../outside.txt", b"pwned"),
    ]);
    let path = scratch.root.join("hostile.zip");
    fs::write(&path, zip).unwrap();
    let output = import(&scratch, "prowlarr", &path, &config, &[]);
    assert_eq!(output.status.code(), Some(2), "{}", both(&output));
    assert!(
        err(&output).contains("the zip has an entry named \"../../outside.txt\", which could be written outside a folder; refusing it"),
        "{}",
        err(&output)
    );
    assert_eq!(out(&output), "");
    assert!(!config.exists() && !scratch.root.join("conf").exists());
    assert!(!scratch.root.join("outside.txt").exists());
    assert!(!scratch.root.parent().unwrap().join("outside.txt").exists());
}

#[test]
fn a_member_that_claims_to_be_gigabytes_is_refused_without_being_read() {
    let scratch = Scratch::new("import-huge");
    let zip = stored_zip(&[Entry::new("prowlarr.db", b"x").claiming(3_000_000_000)]);
    let path = scratch.root.join("huge.zip");
    fs::write(&path, zip).unwrap();
    let output = import(&scratch, "prowlarr", &path, &config_in(&scratch), &[]);
    assert_eq!(output.status.code(), Some(2), "{}", both(&output));
    assert!(
        err(&output).contains("prowlarr.db in the zip claims to be 3000000000 bytes"),
        "{}",
        err(&output)
    );
    assert!(!scratch.root.join("conf").exists());
}

#[test]
fn files_that_are_not_what_they_should_be_are_refused_with_the_reason_and_exit_2() {
    let scratch = Scratch::new("import-bad-sources");
    let config = config_in(&scratch);
    let write = |name: &str, bytes: &[u8]| {
        let path = scratch.root.join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let cases: Vec<(&str, PathBuf, &str)> = vec![
        ("sabnzbd", scratch.root.join("missing.ini"), "cannot read"),
        (
            "sabnzbd",
            write("garbage.ini", b"[misc]\nthis is no setting\n"),
            "garbage.ini is not a SABnzbd config file: line 2 is not a section",
        ),
        (
            "sabnzbd",
            write("binary.ini", &[0xff, 0xfe, 0x00, 0x01]),
            "line 1 is not UTF-8 text",
        ),
        (
            "sabnzbd",
            write("dup.ini", b"[misc]\nk = 1\nk = 2\n"),
            "line 3: `k` is there already",
        ),
        ("prowlarr", scratch.root.join("missing.zip"), "cannot read"),
        (
            "prowlarr",
            write("text.zip", b"not a zip"),
            "neither a folder nor a zip file",
        ),
        (
            "prowlarr",
            write(
                "nodb.zip",
                &stored_zip(&[Entry::new("config.xml", b"<Config/>")]),
            ),
            "has no prowlarr.db",
        ),
        (
            "prowlarr",
            write(
                "baddb.zip",
                &stored_zip(&[Entry::new("prowlarr.db", &[7u8; 4096])]),
            ),
            "not a Prowlarr database",
        ),
    ];
    for (what, source, message) in cases {
        let output = import(&scratch, what, &source, &config, &[]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{what} {}: {}",
            source.display(),
            both(&output)
        );
        assert!(
            err(&output).contains(message),
            "{what} {}\nwant {message}\ngot {}",
            source.display(),
            err(&output)
        );
        assert!(err(&output).starts_with("fusenet: "), "{}", err(&output));
        assert_eq!(out(&output), "");
    }
    assert!(
        !config.exists() && !scratch.root.join("conf").exists(),
        "a refused source writes nothing"
    );
}

#[test]
fn an_ini_over_eight_megabytes_is_refused() {
    let scratch = Scratch::new("import-big-ini");
    let path = scratch.root.join("big.ini");
    let mut text = String::from("[misc]\n");
    while text.len() < 8 * 1024 * 1024 + 1024 {
        text.push_str(
            "# padding padding padding padding padding padding padding padding padding\n",
        );
    }
    fs::write(&path, text).unwrap();
    let output = import(&scratch, "sabnzbd", &path, &config_in(&scratch), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        err(&output).contains("larger than 8 MiB"),
        "{}",
        err(&output)
    );
}

#[test]
fn a_config_file_that_is_invalid_is_said_so_before_anything_is_imported() {
    let scratch = Scratch::new("import-bad-config");
    let config = config_in(&scratch);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "[web]\nlisten = \"everywhere\"\n").unwrap();
    let output = import(&scratch, "sabnzbd", &ini(), &config, &[]);
    assert_eq!(output.status.code(), Some(2), "{}", both(&output));
    assert!(err(&output).contains("listen"), "{}", err(&output));
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        "[web]\nlisten = \"everywhere\"\n"
    );
}

#[tokio::test]
async fn a_running_server_reloads_and_uses_the_imported_keys_login_servers_and_categories() {
    let mut serve = Serve::start(
        "import-running",
        Opts {
            config: Some("[web]\nlisten = \"{listen}\"\n".to_owned()),
            password: Some("the old password"),
            ..Opts::default()
        },
    )
    .await;
    let old_key = serve.key("api_key");
    let output = import(&serve.scratch, "sabnzbd", &ini(), &serve.config, &[]);
    ok(&output);
    assert!(
        out(&output).contains("api_key: the config has another api_key"),
        "{}",
        out(&output)
    );
    let output = import(
        &serve.scratch,
        "sabnzbd",
        &ini(),
        &serve.config,
        &["--replace"],
    );
    ok(&output);
    no_secret_in(&both(&output));
    assert!(
        err(&output).contains("the running server reloaded; the import is in use"),
        "{}",
        err(&output)
    );

    let key = "0123456789abcdef0123456789abcdef";
    let queue = serve
        .get(&format!("/api?mode=queue&apikey={key}&output=json"))
        .await;
    assert_eq!(
        queue.status,
        200,
        "SABnzbd's key opens fusenet's API: {}",
        queue.text()
    );
    let old = serve
        .get(&format!("/api?mode=queue&apikey={old_key}&output=json"))
        .await;
    assert_eq!(old.status, 403, "the key it replaced does not");
    let nzb_key = "fedcba9876543210fedcba9876543210";
    let level_one = serve
        .get(&format!("/api?mode=queue&apikey={nzb_key}&output=json"))
        .await;
    assert_ne!(level_one.status, 500, "{}", level_one.text());
    let cats = serve
        .get(&format!("/api?mode=get_cats&apikey={key}&output=json"))
        .await;
    assert_eq!(cats.status, 200, "{}", cats.text());
    let text = cats.text();
    for name in ["tv", "movies", "audio", "software", "anime hd"] {
        assert!(text.contains(&format!("\"{name}\"")), "{name} in {text}");
    }
    let login = |password: &str| {
        Req::post("/login")
            .header("Origin", &format!("http://{}", serve.addr))
            .form(&[("password", password)])
    };
    assert_eq!(
        serve.send(&login("ui pass#1")).await.status,
        303,
        "the imported password logs in"
    );
    assert_eq!(
        serve.send(&login("the old password")).await.status,
        401,
        "the old one does not"
    );
    assert!(serve.stop().await.success());
}

#[test]
fn settings_parse_back_and_hold_nothing_the_importer_did_not_mean_to_write() {
    let scratch = Scratch::new("import-both");
    let config = config_in(&scratch);
    ok(&import(&scratch, "sabnzbd", &ini(), &config, &[]));
    ok(&import(&scratch, "prowlarr", &backup(), &config, &[]));
    let text = fs::read_to_string(&config).unwrap();
    let settings = Settings::parse(&text).unwrap();
    assert_eq!(settings.servers.len(), 3);
    assert_eq!(settings.indexers.len(), 3);
    assert_eq!(settings.apps.len(), 3);
    let names: Vec<&str> = settings
        .categories
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    for name in [
        "*", "tv", "movies", "audio", "software", "anime hd", "music",
    ] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    assert_eq!(
        names
            .iter()
            .filter(|name| name.eq_ignore_ascii_case("tv"))
            .count(),
        1,
        "the app's tv is SABnzbd's tv"
    );
    let tv = settings.categories.iter().find(|c| c.name == "tv").unwrap();
    assert_eq!(tv.newznab, [5030, 5040]);
    assert!(settings.web.prowlarr_api_key.is_some());
}
