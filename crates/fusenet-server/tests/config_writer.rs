//! The config writer task against real files, a real store and the live settings it applies to:
//! edits serialize, a file changed behind its back is refused until reloaded, and a change to a
//! key or the password ends the sessions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;

use common::TempDir;
use fusenet_config::toml_edit::{self, ArrayOfTables, Table, value};
use fusenet_config::{ConfigFile, Env, Secret, Settings, WebSecret, WriteError};
use fusenet_server::config_writer::{ConfigWriter, ConfigWriterError};
use fusenet_server::domain::Timestamp;
use fusenet_server::http::key::{KeyLevel, KeySource};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::Store;
use fusenet_testserver::{ArticleSource, Faults, ServerConfig, TestServer};

const USER: &str = "tester";
const PASSWORD: &str = "correct horse battery staple";

/// A news server with a login and nothing to fetch, which refuses every login when `refuse`.
async fn news(refuse: bool) -> TestServer {
    let source = ArticleSource::Files {
        files: vec![("a.bin".into(), vec![1; 10])],
        part_size: 10,
    };
    TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            auth_fail: refuse,
            ..Faults::default()
        },
        ..ServerConfig::new(source)
    })
    .await
    .unwrap()
}

/// The `[[server]]` for `news`, as a user's file would have it.
fn server_at(
    server: &TestServer,
    password: &str,
) -> impl FnOnce(&mut toml_edit::DocumentMut) + Send + use<> {
    let (port, password) = (i64::from(server.addr().port()), password.to_owned());
    move |document| {
        let servers = document
            .entry("server")
            .or_insert_with(|| toml_edit::Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .unwrap();
        let mut table = Table::new();
        table["host"] = value("127.0.0.1");
        table["port"] = value(port);
        table["tls"] = value(false);
        table["username"] = value(USER);
        table["password"] = value(password);
        servers.push(table);
    }
}

/// Whether each configured server of the engine lets a client in, in the order of the file.
async fn logins(rig: &Rig) -> Vec<bool> {
    let engine = rig.live.engine().get().expect("an engine");
    engine
        .check_servers()
        .await
        .iter()
        .map(|check| check.outcome.is_ok())
        .collect()
}

struct Rig {
    dir: TempDir,
    path: PathBuf,
    writer: ConfigWriter,
    live: Arc<Live>,
    store: Store,
    redactor: Redactor,
}

const HEADER: &str = "# my notes, kept\n\n[web]\nlisten = \"127.0.0.1:7272\"\n";

fn rig(text: &str) -> Rig {
    let dir = TempDir::new("config-writer");
    let path = dir.path().join("config.toml");
    let env = Env::fixed(Some(dir.path().to_owned()), None, None);
    let mut file = ConfigFile::create(&path, env, text).unwrap();
    file.ensure_keys().unwrap();
    let store = Store::open(crate::common::lock(dir.path())).unwrap();
    let redactor = Redactor::new();
    let live = Arc::new(Live::start(&file, redactor.clone()).unwrap());
    let writer = ConfigWriter::spawn(file, Arc::clone(&live), store.clone()).unwrap();
    Rig {
        dir,
        path,
        writer,
        live,
        store,
        redactor,
    }
}

fn add_category(name: String) -> impl FnOnce(&mut toml_edit::DocumentMut) + Send + 'static {
    move |document| {
        let categories = document
            .entry("category")
            .or_insert_with(|| toml_edit::Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .unwrap();
        let mut table = Table::new();
        table["name"] = value(name);
        categories.push(table);
    }
}

fn server_table(host: &str, password: &str) -> impl FnOnce(&mut toml_edit::DocumentMut) + Send {
    let (host, password) = (host.to_owned(), password.to_owned());
    move |document| {
        let servers = document
            .entry("server")
            .or_insert_with(|| toml_edit::Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .unwrap();
        let mut table = Table::new();
        table["host"] = value(host);
        table["port"] = value(1119);
        table["tls"] = value(false);
        table["username"] = value("user");
        table["password"] = value(password);
        servers.push(table);
    }
}

fn on_disk(rig: &Rig) -> Settings {
    Settings::parse(&std::fs::read_to_string(&rig.path).unwrap()).unwrap()
}

#[tokio::test]
async fn edits_from_many_tasks_all_land_and_the_comments_survive() {
    let rig = rig(HEADER);
    let mut tasks = Vec::new();
    for n in 0..32 {
        let writer = rig.writer.clone();
        tasks.push(tokio::spawn(async move {
            writer.edit(add_category(format!("c{n}"))).await.unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let on_disk = on_disk(&rig);
    let mut names: Vec<String> = on_disk.categories.iter().map(|c| c.name.clone()).collect();
    assert_eq!(names.len(), 32, "no edit was lost to another");
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 32);
    assert!(
        std::fs::read_to_string(&rig.path)
            .unwrap()
            .starts_with("# my notes, kept\n\n[web]\n"),
        "comments and order survive"
    );
    assert_eq!(rig.live.snapshot().settings.categories.len(), 32);
}

#[tokio::test]
async fn an_edit_that_would_make_the_file_invalid_is_refused_and_changes_nothing() {
    let rig = rig(HEADER);
    let before = std::fs::read_to_string(&rig.path).unwrap();
    let refused = rig
        .writer
        .edit(|document| {
            document["web"]["listen"] = value("everywhere");
        })
        .await;
    assert!(matches!(
        refused,
        Err(ConfigWriterError::Write(WriteError::Invalid(_)))
    ));
    assert_eq!(std::fs::read_to_string(&rig.path).unwrap(), before);
    assert_eq!(
        rig.live.snapshot().settings.web.listen,
        Some("127.0.0.1:7272".parse().unwrap())
    );
}

#[tokio::test]
async fn a_file_changed_behind_the_writers_back_refuses_the_next_edit_until_it_reloads() {
    let rig = rig(HEADER);
    rig.writer.edit(add_category("first".into())).await.unwrap();
    let mut text = std::fs::read_to_string(&rig.path).unwrap();
    text.push_str("\n[[category]]\nname = \"by-hand\"\n");
    std::fs::write(&rig.path, text).unwrap();

    let refused = rig.writer.edit(add_category("second".into())).await;
    assert!(
        matches!(
            refused,
            Err(ConfigWriterError::Write(WriteError::Changed { .. }))
        ),
        "{refused:?}"
    );
    assert!(
        !std::fs::read_to_string(&rig.path)
            .unwrap()
            .contains("second"),
        "the by-hand change is not overwritten"
    );

    rig.writer.reload().await.unwrap();
    let names: Vec<String> = rig
        .live
        .snapshot()
        .settings
        .categories
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["first", "by-hand"], "the reload took the change up");
    rig.writer
        .edit(add_category("second".into()))
        .await
        .unwrap();
    assert_eq!(on_disk(&rig).categories.len(), 3);
}

#[tokio::test]
async fn a_reload_of_a_file_that_is_now_invalid_keeps_the_old_settings() {
    let rig = rig(HEADER);
    rig.writer.edit(add_category("kept".into())).await.unwrap();
    std::fs::write(&rig.path, "not = [valid").unwrap();
    assert!(rig.writer.reload().await.is_err());
    assert_eq!(rig.live.snapshot().settings.categories[0].name, "kept");
}

/// What a refused reload says of a variable that is not set.
fn variable_not_set(variable: &str) -> String {
    format!(
        "Not reloaded: the environment variable {variable} is not set. Set it and restart fusenet, or put the value back in config.toml."
    )
}

/// What a refused reload says of a file that is missing or empty.
fn file_missing(path: &std::path::Path) -> String {
    format!(
        "Not reloaded: {} is missing or empty. Put the value in it, or put the value back in config.toml.",
        path.display()
    )
}

#[tokio::test]
async fn a_reload_of_a_file_whose_secret_source_gives_nothing_is_refused_and_the_old_settings_stay()
{
    let rig = rig(HEADER);
    let written = std::fs::read_to_string(&rig.path).unwrap();
    let line = |key: &str| {
        written
            .lines()
            .find(|line| line.starts_with(&format!("{key} = ")))
            .unwrap()
            .to_owned()
    };
    let api_key = line("api_key").split('"').nth(1).unwrap().to_owned();
    rig.store
        .create_session([5; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    let absent = rig.dir.path().join("absent.key");
    std::fs::write(rig.dir.path().join("empty.key"), "\n").unwrap();
    let empty = rig.dir.path().join("empty.key");
    let cases = [
        (
            "the full key from a variable",
            written.replace(&line("api_key"), "api_key_env = \"FUSENET_TEST_NEVER_SET\""),
            variable_not_set("FUSENET_TEST_NEVER_SET"),
        ),
        (
            "the NZB key from a file that is missing",
            written.replace(&line("nzb_key"), "nzb_key_file = \"absent.key\""),
            file_missing(&absent),
        ),
        (
            "the password hash from a variable",
            format!("{written}password_hash_env = \"FUSENET_TEST_HASH\"\n"),
            variable_not_set("FUSENET_TEST_HASH"),
        ),
        (
            "a news server's password",
            format!(
                "{written}\n[[server]]\nhost = \"127.0.0.1\"\nport = 9\ntls = false\nusername = \"u\"\npassword_env = \"FUSENET_TEST_NEWS_PW\"\n"
            ),
            variable_not_set("FUSENET_TEST_NEWS_PW"),
        ),
        (
            "an indexer's key",
            format!(
                "{written}\n[[indexer]]\nid = 3\nname = \"Indexer\"\nurl = \"https://indexer.example\"\napi_key_env = \"FUSENET_TEST_INDEXER_KEY\"\n"
            ),
            variable_not_set("FUSENET_TEST_INDEXER_KEY"),
        ),
        (
            "an app's key from a file that is empty",
            format!(
                "{written}\n[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\napi_key_file = \"empty.key\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
            ),
            file_missing(&empty),
        ),
    ];
    for (case, text, said) in cases {
        std::fs::write(&rig.path, &text).unwrap();
        let refused = rig.writer.reload().await;
        assert_eq!(
            refused.as_ref().map_err(ToString::to_string).err(),
            Some(said),
            "{case}"
        );
        let snapshot = rig.live.snapshot();
        assert_eq!(
            snapshot.keys.level(&api_key, KeySource::Header),
            Some(KeyLevel::Full),
            "{case}: the running key still opens the API"
        );
        assert!(
            snapshot.settings.servers.is_empty()
                && snapshot.settings.indexers.is_empty()
                && snapshot.settings.apps.is_empty(),
            "{case}: the running settings stay"
        );
        assert!(
            rig.store.session([5; 32]).await.unwrap().is_some(),
            "{case}: no session ended"
        );
    }
    std::fs::write(&rig.path, &written).unwrap();
    rig.writer.reload().await.unwrap();
}

#[tokio::test]
async fn a_variable_that_is_not_set_still_reloads_while_secrets_toml_holds_its_key() {
    let rig = rig(&format!(
        "{HEADER}api_key_env = \"FUSENET_TEST_NEVER_SET\"\n"
    ));
    let secrets = std::fs::read_to_string(rig.dir.path().join("secrets.toml")).unwrap();
    let key = secrets
        .lines()
        .find_map(|line| line.strip_prefix("api_key = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap()
        .to_owned();
    rig.writer.reload().await.unwrap();
    assert_eq!(
        rig.live.snapshot().keys.level(&key, KeySource::Header),
        Some(KeyLevel::Full)
    );
}

#[tokio::test]
async fn the_generated_keys_are_live_with_the_levels_the_plan_gives() {
    let rig = rig(HEADER);
    let snapshot = rig.live.snapshot();
    let text = std::fs::read_to_string(&rig.path).unwrap();
    let key_of = |name: &str| -> String {
        let line = text.lines().find(|l| l.starts_with(name)).unwrap();
        line.split('"').nth(1).unwrap().to_owned()
    };
    let (api, nzb, feed) = (key_of("api_key"), key_of("nzb_key"), key_of("feed_key"));
    assert_eq!(api.len(), 32);
    assert_eq!(
        snapshot.keys.level(&api, KeySource::Header),
        Some(KeyLevel::Full)
    );
    assert_eq!(
        snapshot.keys.level(&nzb, KeySource::Param),
        Some(KeyLevel::Nzb)
    );
    assert_eq!(
        snapshot.keys.level(&feed, KeySource::Header),
        Some(KeyLevel::Feed)
    );
    assert_eq!(snapshot.keys.level(&nzb, KeySource::Header), None);
    assert!(!snapshot.password_set());
}

#[tokio::test]
async fn setting_the_password_ends_every_session_and_a_new_session_survives() {
    let rig = rig(HEADER);
    rig.store
        .create_session([1; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    rig.store
        .create_session([2; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    let hash = Secret::new("pbkdf2-sha256$600000$aa$bb");
    rig.writer
        .store_secrets(vec![(WebSecret::PasswordHash, hash)])
        .await
        .unwrap();
    assert!(rig.live.snapshot().password_set());
    assert_eq!(rig.store.session([1; 32]).await.unwrap(), None);
    assert_eq!(rig.store.session([2; 32]).await.unwrap(), None);
    rig.store
        .create_session([3; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    rig.writer
        .edit(add_category("unrelated".into()))
        .await
        .unwrap();
    assert!(
        rig.store.session([3; 32]).await.unwrap().is_some(),
        "an edit that touches no credential leaves sessions alone"
    );
}

#[tokio::test]
async fn rotating_a_key_ends_the_sessions_and_the_old_key_stops_working_at_once() {
    let rig = rig(HEADER);
    let old = {
        let snapshot = rig.live.snapshot();
        let text = std::fs::read_to_string(&rig.path).unwrap();
        let line = text.lines().find(|l| l.starts_with("api_key")).unwrap();
        let key = line.split('"').nth(1).unwrap().to_owned();
        assert!(snapshot.keys.level(&key, KeySource::Param).is_some());
        key
    };
    rig.store
        .create_session([9; 32], Timestamp::now(), [0; 32])
        .await
        .unwrap();
    let new = fusenet_config::generate_key().unwrap();
    let new_text = new.expose().to_owned();
    rig.writer
        .store_secrets(vec![(WebSecret::ApiKey, new)])
        .await
        .unwrap();
    let snapshot = rig.live.snapshot();
    assert_eq!(snapshot.keys.level(&old, KeySource::Param), None);
    assert_eq!(
        snapshot.keys.level(&new_text, KeySource::Param),
        Some(KeyLevel::Full)
    );
    assert_eq!(rig.store.session([9; 32]).await.unwrap(), None);
}

#[tokio::test]
async fn the_first_enabled_server_builds_the_engine_without_a_restart() {
    let rig = rig(HEADER);
    assert!(rig.live.engine().get().is_none());
    assert!(rig.live.engine_error().is_none());
    rig.writer
        .edit(server_table("127.0.0.1", "server-password"))
        .await
        .unwrap();
    assert!(rig.live.engine().get().is_some(), "the slot is filled");
    assert!(!rig.live.restart_pending());
}

#[tokio::test]
async fn a_server_edit_after_the_engine_exists_applies_to_the_next_job_with_no_restart() {
    let (refusing, good) = (news(true).await, news(false).await);
    let rig = rig(HEADER);
    rig.writer
        .edit(server_at(&refusing, PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        logins(&rig).await,
        [false],
        "the server refuses every login"
    );

    let port = i64::from(good.addr().port());
    rig.writer
        .edit(move |document| {
            document["server"][0]["port"] = value(port);
        })
        .await
        .unwrap();
    assert!(!rig.live.restart_pending(), "nothing waits for a restart");
    assert!(rig.live.engine_error().is_none());
    assert_eq!(
        logins(&rig).await,
        [true],
        "the engine logs in to the new one"
    );

    rig.writer
        .edit(server_at(&refusing, PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        logins(&rig).await,
        [true, false],
        "a second server is in the list"
    );
    rig.writer
        .edit(|document| {
            document["server"][1]["enabled"] = value(false);
        })
        .await
        .unwrap();
    assert_eq!(logins(&rig).await, [true], "a disabled one is out of it");

    rig.writer
        .edit(|document| {
            document["server"][0]["password"] = value("not the password");
        })
        .await
        .unwrap();
    assert_eq!(logins(&rig).await, [false], "and so is a changed password");
    assert!(!rig.live.restart_pending());
}

#[tokio::test]
async fn a_server_edit_the_engine_cannot_take_is_saved_with_its_reason_and_the_old_servers_stay() {
    let good = news(false).await;
    let rig = rig(HEADER);
    rig.writer.edit(server_at(&good, PASSWORD)).await.unwrap();
    rig.writer
        .edit(|document| {
            document["server"][0]["enabled"] = value(false);
        })
        .await
        .unwrap();
    assert!(
        !on_disk(&rig).servers[0].enabled,
        "the file says what the user wrote"
    );
    assert!(rig.live.restart_pending(), "an engine needs a server");
    assert!(
        rig.live.engine_error().is_some_and(|text| !text.is_empty()),
        "and says why"
    );
    assert_eq!(logins(&rig).await, [true], "the servers it has stay");

    rig.writer
        .edit(|document| {
            document["server"][0]["enabled"] = value(true);
        })
        .await
        .unwrap();
    assert!(!rig.live.restart_pending());
    assert!(rig.live.engine_error().is_none());
}

#[tokio::test]
async fn a_rate_limit_edit_applies_to_the_engine_at_once_and_lifting_it_does_too() {
    let good = news(false).await;
    let rig = rig(HEADER);
    rig.writer.edit(server_at(&good, PASSWORD)).await.unwrap();
    let engine = rig.live.engine().get().unwrap();
    assert_eq!(engine.rate_limit(), None);
    rig.writer
        .edit(|document| {
            document["rate_limit"] = value("1MB/s");
        })
        .await
        .unwrap();
    assert_eq!(
        engine.rate_limit().map(|rate| rate.bytes_per_second()),
        Some(1_000_000)
    );
    assert!(!rig.live.restart_pending());
    rig.writer
        .edit(|document| {
            document["rate_limit"] = value("250kB/s");
        })
        .await
        .unwrap();
    assert_eq!(
        engine.rate_limit().map(|rate| rate.bytes_per_second()),
        Some(250_000)
    );
    rig.writer
        .edit(|document| {
            document.remove("rate_limit");
        })
        .await
        .unwrap();
    assert_eq!(engine.rate_limit(), None, "no key lifts the limit");
}

#[tokio::test]
async fn a_work_dir_edit_still_waits_for_a_restart_because_the_engine_fixes_it_at_new() {
    let good = news(false).await;
    let rig = rig(HEADER);
    rig.writer.edit(server_at(&good, PASSWORD)).await.unwrap();
    assert!(!rig.live.restart_pending());
    let before = rig.live.engine().get().unwrap().work_dir().to_owned();
    rig.writer
        .edit(|document| {
            document["work_dir"] = value("/elsewhere/work");
        })
        .await
        .unwrap();
    assert!(rig.live.restart_pending());
    assert_eq!(rig.live.engine().get().unwrap().work_dir(), before);
    rig.writer
        .edit(move |document| {
            document["work_dir"] = value(before.to_string_lossy().as_ref());
        })
        .await
        .unwrap();
    assert!(
        !rig.live.restart_pending(),
        "back to where the engine works"
    );
}

#[tokio::test]
async fn an_edit_unrelated_to_the_servers_needs_no_restart() {
    let rig = rig(HEADER);
    rig.writer
        .edit(server_table("127.0.0.1", "server-password"))
        .await
        .unwrap();
    rig.writer.edit(add_category("tv".into())).await.unwrap();
    assert!(!rig.live.restart_pending());
}

#[tokio::test]
async fn a_server_password_is_known_to_the_redactor_once_it_is_saved() {
    let rig = rig(HEADER);
    assert_eq!(
        rig.redactor.redact("x hunter2hunter2 y"),
        "x hunter2hunter2 y"
    );
    rig.writer
        .edit(server_table("127.0.0.1", "hunter2hunter2"))
        .await
        .unwrap();
    assert_eq!(rig.redactor.redact("x hunter2hunter2 y"), "x *** y");
    let key = {
        let text = std::fs::read_to_string(&rig.path).unwrap();
        let line = text.lines().find(|l| l.starts_with("api_key")).unwrap();
        line.split('"').nth(1).unwrap().to_owned()
    };
    assert_eq!(rig.redactor.redact(&format!("key {key}")), "key ***");
}

#[tokio::test]
async fn the_writer_works_while_the_data_dir_is_the_configs_own_and_secrets_stay_private() {
    let rig = rig(HEADER);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&rig.path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    rig.writer.edit(add_category("x".into())).await.unwrap();
    let mode = std::fs::metadata(&rig.path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "a replaced file keeps its mode");
    assert!(rig.dir.path().join("config.toml").exists());
}

#[tokio::test]
async fn a_closure_that_edits_and_stores_secrets_is_one_step_no_other_edit_can_split() {
    let rig = rig(HEADER);
    let mut tasks = Vec::new();
    for n in 0..8 {
        let writer = rig.writer.clone();
        tasks.push(tokio::spawn(async move {
            writer
                .run(move |file| {
                    file.edit(add_category(format!("pair-{n}-a")))?;
                    file.edit(add_category(format!("pair-{n}-b")))
                })
                .await
                .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let names: Vec<String> = on_disk(&rig)
        .categories
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names.len(), 16);
    for pair in names.chunks(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert_eq!(
            a.trim_end_matches("-a").to_owned() + "-b",
            *b,
            "each task's two edits are next to each other: {names:?}"
        );
    }
}
