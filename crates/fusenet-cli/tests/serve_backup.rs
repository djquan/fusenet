//! `config&name=create_backup` against the running binary: one directory under
//! `<data_dir>/backups/` with a copy of the database, the settings file and `secrets.toml` when
//! there is one, the modes of a thing that holds secrets, the answer 4.5.4 gives (the path, or
//! `false` when it failed), and several at once.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fusenet_server::store::{DataDirLock, Store};
use support::config_edit::{call, call_with};
use support::sab::{nzb, upload};
use support::serve::{Opts, Serve, config_text, is_root};
use support::stack::{Make, Stack};

const KEYS_IN_SECRETS: &str = "api_key_env = \"FUSENET_TEST_API_KEY\"\n";
const FAILED: &str = r#"{"value":{"result":false,"message":false}}"#;

/// A server whose full key is kept in `secrets.toml` (its variable is not set), with a job added.
async fn start(name: &str) -> Serve {
    let serve = Serve::start(
        name,
        Opts {
            config: Some(config_text(&format!("# my notes\n{KEYS_IN_SECRETS}"))),
            verbose: 1,
            ..Opts::default()
        },
    )
    .await;
    let added = upload(
        &serve,
        "mode=addfile&nzbname=Show.One",
        &serve.key("nzb_key"),
        &[("name", "Show.One.nzb", &nzb("backup-one", None))],
    )
    .await;
    assert!(added.get("status").bool(), "{added:?}");
    serve
}

fn backups(serve: &Serve) -> PathBuf {
    serve.data_dir().join("backups")
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The directory a successful answer names.
fn made(answer: &str) -> PathBuf {
    let json = support::json::Json::parse(answer);
    assert!(json.get("value").get("result").bool(), "{answer}");
    PathBuf::from(json.get("value").get("message").str())
}

/// The seconds after the epoch that a backup's name says: `fusenet-<version>-YYYY.MM.DD_HH.MM.SS`
/// with an optional `-<n>`.
fn stamped(name: &str) -> (String, i64) {
    let rest = name.strip_prefix("fusenet-").unwrap();
    let (version, stamp) = rest.split_once('-').unwrap();
    let stamp = stamp.split('-').next().unwrap();
    let (date, time) = stamp.split_once('_').unwrap();
    let number = |text: &str| -> Vec<i64> { text.split('.').map(|n| n.parse().unwrap()).collect() };
    let (d, t) = (number(date), number(time));
    // Days from 1970-01-01 of a civil date (Howard Hinnant's algorithm).
    let (y, m, day) = (d[0] - i64::from(d[1] <= 2), d[1], d[2]);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (
        version.to_owned(),
        days * 86_400 + t[0] * 3600 + t[1] * 60 + t[2],
    )
}

fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

#[tokio::test]
async fn a_backup_is_a_directory_with_the_database_the_settings_and_the_secrets_and_its_path_is_the_answer()
 {
    let serve = start("backup-one").await;
    let before = now();
    let answer = call(&serve, "mode=config&name=create_backup").await;
    let after = now();
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("application/json;charset=UTF-8")
    );
    let dir = made(&answer.text());
    assert_eq!(
        answer.text(),
        format!(
            r#"{{"value":{{"result":true,"message":{:?}}}}}"#,
            dir.to_str().unwrap()
        ),
        "the answer holds the path and nothing else"
    );
    assert!(dir.is_absolute());
    assert_eq!(dir.parent().unwrap(), backups(&serve));
    let (version, at) = stamped(dir.file_name().unwrap().to_str().unwrap());
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
    assert!(
        (before..=after + 1).contains(&at),
        "{at} not in {before}..{after}"
    );
    assert_eq!(
        names(&dir),
        [
            "SHA256SUMS",
            "config.toml",
            "fusenet.db",
            "nzb",
            "secrets.toml"
        ]
    );
    assert_eq!(
        names(&backups(&serve)),
        [dir.file_name().unwrap().to_str().unwrap()]
    );

    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml")).unwrap(),
        std::fs::read_to_string(&serve.config).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("secrets.toml")).unwrap(),
        std::fs::read_to_string(serve.data_dir().join("secrets.toml")).unwrap()
    );
}

#[tokio::test]
async fn the_directories_are_0700_and_the_files_0600() {
    let serve = start("backup-modes").await;
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    assert_eq!(mode(&backups(&serve)), 0o700);
    assert_eq!(mode(&dir), 0o700);
    for file in ["config.toml", "fusenet.db", "secrets.toml"] {
        assert_eq!(mode(&dir.join(file)), 0o600, "{file}");
    }
}

#[tokio::test]
async fn the_database_copy_opens_with_the_store_and_holds_the_job() {
    let serve = start("backup-db").await;
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    let restored = serve.scratch.root.join("restored");
    std::fs::create_dir_all(&restored).unwrap();
    std::fs::copy(dir.join("fusenet.db"), restored.join("fusenet.db")).unwrap();
    let store = Store::open(DataDirLock::acquire(&restored).unwrap()).unwrap();
    let queue = store.queue(0, 10).await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].name, "Show.One");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_restored_backup_resumes_the_paused_download_with_its_original_key_and_job_id() {
    let mut stack = Stack::start(
        "backup-resume",
        Make {
            files: vec![("episode.bin", 600_000)],
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await;
    let last = support::last_article(&stack.source, 0);
    stack
        .news
        .set_faults(support::holding(&Default::default(), [last]));
    let key = stack.key();
    let id = stack.add("Show.One").await;
    stack
        .until(&id, "partly downloaded", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str() != slot.get("mb").str()
        })
        .await;
    let pause = stack
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    assert!(pause.get("status").bool());
    stack
        .until(&id, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    let answer = call(&stack.serve, "mode=config&name=create_backup").await;
    let copy = made(&answer.text());
    assert!(stack.serve.stop().await.success());

    // Restore only the backup set into an empty directory. Keep the separate work
    // directory but leave the original NZBs behind.
    let data = stack.serve.data_dir();
    let old = stack.serve.scratch.root.join("before-restore");
    std::fs::rename(&data, &old).unwrap();
    std::fs::create_dir(&data).unwrap();
    let saved = old.join(copy.strip_prefix(&data).unwrap());
    for file in ["fusenet.db", "config.toml"] {
        std::fs::copy(saved.join(file), data.join(file)).unwrap();
    }
    std::fs::rename(saved.join("nzb"), data.join("nzb")).unwrap();
    stack.news.set_faults(Default::default());
    stack.serve.restart().await;
    assert!(stack.key() == key);
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("queue", "Paused"));
    let resume = stack
        .call(&format!("mode=queue&name=resume&value={id}"))
        .await;
    assert!(resume.get("status").bool());
    stack.completed(&id).await;
    assert_eq!(
        support::sha256_file(&stack.folder("Show.One").join("episode.bin")),
        stack.source.expected_sha256(0).unwrap()
    );
}

#[tokio::test]
async fn in_xml_the_answer_is_a_value_with_a_result_and_a_message() {
    let serve = start("backup-xml").await;
    let key = serve.key("api_key");
    let answer = serve
        .get(&format!(
            "/api?mode=config&name=create_backup&apikey={key}&output=xml"
        ))
        .await;
    assert_eq!(answer.status, 200);
    let text = answer.text();
    let dir = names(&backups(&serve));
    assert_eq!(dir.len(), 1);
    assert_eq!(
        text,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<value><result>True</result>\n<message>{}</message>\n</value>\n\n",
            backups(&serve).join(&dir[0]).display()
        )
    );
}

#[tokio::test]
async fn only_the_full_key_may_ask_and_a_refusal_makes_no_backup() {
    let serve = start("backup-keys").await;
    for key in [
        serve.key("nzb_key"),
        serve.key("feed_key"),
        "wrong".to_owned(),
    ] {
        let response = call_with(&serve, "mode=config&name=create_backup", &key).await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (403, "API Key Incorrect")
        );
    }
    let none = serve
        .get("/api?mode=config&name=create_backup&output=json")
        .await;
    assert_eq!(
        (none.status, none.text().as_str()),
        (403, "API Key Required")
    );
    assert!(!backups(&serve).exists(), "nothing was made");
}

#[tokio::test]
async fn a_request_cannot_say_where_the_backup_goes() {
    let serve = start("backup-where").await;
    let elsewhere = serve.scratch.root.join("elsewhere");
    let answer = call(
        &serve,
        &format!(
            "mode=config&name=create_backup&value={0}&dir={0}&backup_dir={0}",
            elsewhere.display()
        ),
    )
    .await;
    let dir = made(&answer.text());
    assert_eq!(dir.parent().unwrap(), backups(&serve));
    assert!(!elsewhere.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn several_at_once_are_several_complete_directories() {
    let serve = start("backup-many").await;
    let serve = std::sync::Arc::new(serve);
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let serve = std::sync::Arc::clone(&serve);
        tasks.push(tokio::spawn(async move {
            call(&serve, "mode=config&name=create_backup").await.text()
        }));
    }
    let mut dirs = Vec::new();
    for task in tasks {
        dirs.push(made(&task.await.unwrap()));
    }
    dirs.sort();
    dirs.dedup();
    assert_eq!(dirs.len(), 6, "{dirs:?}");
    let stems: Vec<(String, i64)> = dirs
        .iter()
        .map(|dir| stamped(dir.file_name().unwrap().to_str().unwrap()))
        .collect();
    let first = stems[0].1;
    assert!(
        stems.iter().filter(|(_, at)| *at == first).count() >= 2
            || stems.iter().filter(|(_, at)| *at == first + 1).count() >= 2,
        "six requests in a few milliseconds share a second: {dirs:?}"
    );
    for dir in &dirs {
        assert_eq!(
            names(dir),
            [
                "SHA256SUMS",
                "config.toml",
                "fusenet.db",
                "nzb",
                "secrets.toml"
            ],
            "{dir:?}"
        );
        assert_eq!(mode(dir), 0o700);
    }
    assert_eq!(names(&backups(&serve)).len(), 6);
}

#[tokio::test]
async fn a_backup_that_cannot_be_made_answers_false_and_leaves_no_directory_and_the_server_goes_on()
{
    if is_root() {
        eprintln!("skipped: root can write a read-only directory");
        return;
    }
    let serve = start("backup-fails").await;
    let data = serve.data_dir();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500)).unwrap();

    let failed = call(&serve, "mode=config&name=create_backup").await;
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((failed.status, failed.text().as_str()), (200, FAILED));
    assert!(!backups(&serve).exists(), "nothing was left");

    let queue = call(&serve, "mode=queue").await;
    assert_eq!(queue.status, 200);
    assert_eq!(
        queue.json().get("queue").get("noofslots").uint(),
        1,
        "the server is as it was"
    );
    assert!(
        serve.log().contains("the backup could not be made"),
        "the log says it: {}",
        serve.log()
    );
    let again = made(&call(&serve, "mode=config&name=create_backup").await.text());
    assert!(
        again.join("fusenet.db").exists(),
        "and it can be asked again"
    );
}

#[tokio::test]
async fn in_xml_a_failed_backup_is_false_twice() {
    if is_root() {
        eprintln!("skipped: root can write a read-only directory");
        return;
    }
    let serve = start("backup-fails-xml").await;
    let data = serve.data_dir();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500)).unwrap();
    let key = serve.key("api_key");
    let failed = serve
        .get(&format!(
            "/api?mode=config&name=create_backup&apikey={key}&output=xml"
        ))
        .await;
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        failed.text(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<value><result>False</result>\n<message>False</message>\n</value>\n\n"
    );
}

#[tokio::test]
async fn neither_the_answer_nor_the_log_holds_a_key_and_the_backup_is_where_they_are() {
    let serve = start("backup-secrets").await;
    let keys = ["api_key", "nzb_key", "feed_key"].map(|name| serve.key(name));
    let answer = call(&serve, "mode=config&name=create_backup").await;
    let dir = made(&answer.text());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let everything = format!(
        "{}\n{}\n{}",
        answer.text(),
        serve.log(),
        serve.stderr_text()
    );
    for key in &keys {
        assert!(!everything.contains(key.as_str()), "{key}");
    }
    let secrets = std::fs::read_to_string(dir.join("secrets.toml")).unwrap();
    let config = std::fs::read_to_string(dir.join("config.toml")).unwrap();
    for key in &keys {
        assert!(
            secrets.contains(key.as_str()) || config.contains(key.as_str()),
            "the backup holds {key}"
        );
    }
}

/// Rebuild a historical database using the migrations shipped with that version.
pub(super) fn database_of_version(path: &Path, version: usize) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fusenet-server/src/store/migrations");
    let conn = rusqlite::Connection::open(path).unwrap();
    for name in &names(&dir)[..version] {
        let sql = std::fs::read_to_string(dir.join(name)).unwrap();
        conn.execute_batch(&sql).unwrap();
    }
    conn.pragma_update(None, "user_version", version as i64)
        .unwrap();
}

/// A first start of this version writes keys that an older one refuses, in the settings and in the
/// secrets. What they were is kept beside the database as it was, so the older one can run again.
#[tokio::test]
async fn an_upgrade_keeps_the_settings_as_they_were_beside_the_database_as_it_was() {
    check_upgrade("config.toml").await;
}

#[tokio::test]
async fn an_upgrade_preserves_the_settings_even_if_their_input_name_is_db() {
    check_upgrade("db").await;
}

async fn check_upgrade(filename: &str) {
    let scratch = support::Scratch::new("backup-upgrade");
    let port = support::serve::reserve();
    let data = scratch.root.join("conf");
    std::fs::create_dir_all(&data).unwrap();
    let config = data.join(filename);
    let key = |n: u8| format!("{n}").repeat(32);
    let settings = config_text(&format!(
        "# mine\napi_key = \"{}\"\nnzb_key = \"{}\"\n",
        key(1),
        key(2)
    ))
    .replace("{listen}", &port.addr.to_string());
    let secrets = format!("[web]\nfeed_key = \"{}\"\n", key(3));
    for (path, text) in [(&config, &settings), (&data.join("secrets.toml"), &secrets)] {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    database_of_version(&data.join("fusenet.db"), 13);

    let mut serve = Serve::spawn(scratch, port.addr, config.clone(), Opts::default());
    serve.wait_ready().await;
    let now = std::fs::read_to_string(&config).unwrap();
    assert!(now.contains("calendar_key"), "{now}");

    let kept = names(&backups(&serve));
    let stem = kept[0].split('.').next().unwrap().to_owned();
    assert!(stem.starts_with("fusenet-v13-"), "{kept:?}");
    assert_eq!(
        kept,
        ["config.toml", "db", "secrets.toml"].map(|end| format!("{stem}.{end}"))
    );
    let read = |end: &str| {
        let path = backups(&serve).join(format!("{stem}.{end}"));
        assert_eq!(mode(&path), 0o600, "{end}");
        std::fs::read_to_string(path).unwrap()
    };
    assert_eq!(read("config.toml"), settings);
    assert_eq!(read("secrets.toml"), secrets);

    assert!(serve.stop().await.success());
    serve.restart().await;
    assert_eq!(names(&backups(&serve)), kept, "only a migration keeps one");
}

fn verify_backup(dir: &Path) -> serde_json::Value {
    let output = std::process::Command::new(support::fusenet_binary())
        .args(["backup", "verify", "--json"])
        .arg(dir)
        .env_remove("FUSENET_TEST_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let valid = report["valid"].as_bool().unwrap();
    assert_eq!(output.status.code(), Some(if valid { 0 } else { 2 }));
    report
}

#[tokio::test]
async fn offline_verification_checks_a_moved_backup_without_changing_it_or_resolving_secrets() {
    let serve = start("backup-verify").await;
    let old = made(&call(&serve, "mode=config&name=create_backup").await.text());
    let dir = old.with_file_name("copy #1 ?mode=rwc%2F");
    std::fs::rename(old, &dir).unwrap();
    let before = names(&dir);
    let db = dir.join("fusenet.db");
    let digest = support::sha256_file(&db);
    let report = verify_backup(&dir);
    assert_eq!(report["valid"], true, "{report}");
    assert_eq!(report["queued_nzbs"], 1);
    assert_eq!(report["secrets"], true);
    assert_eq!(report["checksums"], true);
    assert!(report["schema"].as_u64().unwrap() > 0);
    assert!(!report.to_string().contains(&serve.key("api_key")));
    assert_eq!(names(&dir), before);
    assert_eq!(support::sha256_file(&db), digest);
    let plain = std::process::Command::new(support::fusenet_binary())
        .args(["backup", "verify"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(plain.status.success());
    assert!(
        String::from_utf8(plain.stdout)
            .unwrap()
            .contains("1 queued NZB")
    );
    let nzb = dir.join("nzb").join(&names(&dir.join("nzb"))[0]);
    std::fs::write(&nzb, b"wrong NZB").unwrap();
    assert_eq!(verify_backup(&dir)["error"], "queue");
    std::fs::remove_file(&nzb).unwrap();
    assert_eq!(verify_backup(&dir)["error"], "queue");
    std::fs::write(db, b"not a database").unwrap();
    assert_eq!(verify_backup(&dir)["error"], "database");
}

#[tokio::test]
async fn offline_verification_refuses_incomplete_sets_links_and_unreadable_settings() {
    use std::os::unix::fs::symlink;
    let serve = start("backup-verify-private").await;
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    for file in [
        "unfinished",
        "fusenet.db-wal",
        "fusenet.db-shm",
        "fusenet.db-journal",
    ] {
        let path = dir.join(file);
        std::fs::write(&path, b"").unwrap();
        assert_eq!(verify_backup(&dir)["error"], "incomplete");
        std::fs::remove_file(path).unwrap();
    }
    for file in [
        "secrets.toml",
        "config.toml",
        "fusenet.db",
        "nzb",
        "SHA256SUMS",
    ] {
        let path = dir.join(file);
        let target = dir.join("outside");
        std::fs::rename(&path, &target).unwrap();
        symlink(&target, &path).unwrap();
        assert_eq!(verify_backup(&dir)["valid"], false, "{file}");
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(target, path).unwrap();
    }
    for file in ["secrets.toml", "config.toml"] {
        let path = dir.join(file);
        let saved = std::fs::read(&path).unwrap();
        std::fs::write(&path, "key = 'secret-value-never-printed").unwrap();
        let report = verify_backup(&dir);
        assert_eq!(report["error"], "settings");
        assert!(!report.to_string().contains("secret-value-never-printed"));
        std::fs::write(path, saved).unwrap();
    }
}

#[tokio::test]
async fn backup_checks_the_end_of_a_large_nzb_and_never_publishes_a_damaged_copy() {
    let serve = Serve::start("backup-stream", Opts::default()).await;
    let mut data = nzb("large", None);
    data.extend_from_slice(b"<!--");
    data.extend(std::iter::repeat_n(b'x', 512 * 1024 + 17));
    data.extend_from_slice(b"-->");
    let added = upload(
        &serve,
        "mode=addfile",
        &serve.key("nzb_key"),
        &[("name", "Large.nzb", &data)],
    )
    .await;
    assert!(added.get("status").bool(), "{added:?}");
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    let name = &names(&dir.join("nzb"))[0];
    let copy = dir.join("nzb").join(name);
    assert_eq!(std::fs::read(&copy).unwrap(), data);
    assert_eq!(verify_backup(&dir)["queued_nzbs"], 1);
    let last = data.len() - 4;
    data[last] = b'y';
    std::fs::write(&copy, &data).unwrap();
    assert_eq!(verify_backup(&dir)["error"], "queue");
    std::fs::write(serve.data_dir().join("nzb").join(name), &data).unwrap();
    let failed = call(&serve, "mode=config&name=create_backup").await;
    assert_eq!(failed.text(), FAILED);
    assert_eq!(names(&backups(&serve)).len(), 1);
}

#[tokio::test]
async fn offline_verification_checks_the_structure_for_the_saved_version_without_migrating() {
    let serve = Serve::start("backup-structure", Opts::default()).await;
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    let db = dir.join("fusenet.db");
    let report = verify_backup(&dir);
    assert_eq!(report["queued_nzbs"], 0);
    let version = report["schema"].as_i64().unwrap();

    // Each change leaves a valid SQLite file and an empty queue.
    let pristine = std::fs::read(&db).unwrap();
    for edit in [
        "DROP TABLE warning",
        "ALTER TABLE warning RENAME COLUMN text TO other",
        "DROP TRIGGER reset_failure",
    ] {
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer.execute_batch(edit).unwrap();
        drop(writer);
        assert_eq!(verify_backup(&dir)["error"], "database", "{edit}");
        std::fs::write(&db, &pristine).unwrap();
    }

    let writer = rusqlite::Connection::open(&db).unwrap();
    writer
        .pragma_update(None, "user_version", version + 1)
        .unwrap();
    drop(writer);
    assert_eq!(verify_backup(&dir)["error"], "newer_schema");

    std::fs::remove_file(&db).unwrap();
    std::fs::remove_file(dir.join("SHA256SUMS")).unwrap();
    database_of_version(&db, 13);
    let before = support::sha256_file(&db);
    let report = verify_backup(&dir);
    assert_eq!(report["valid"], true, "{report}");
    assert_eq!(report["schema"], 13);
    assert_eq!(report["checksums"], false);
    assert_eq!(support::sha256_file(&db), before);
}

#[tokio::test]
async fn offline_verification_refuses_a_link_in_place_of_an_empty_queue_directory() {
    let serve = Serve::start("backup-empty-nzb", Opts::default()).await;
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    let nzbs = dir.join("nzb");
    assert!(!nzbs.exists());
    std::os::unix::fs::symlink("missing", &nzbs).unwrap();
    assert_eq!(verify_backup(&dir)["error"], "queue");
    std::fs::remove_file(&nzbs).unwrap();
    std::fs::create_dir(&nzbs).unwrap();
    assert_eq!(verify_backup(&dir)["valid"], true);
}

#[tokio::test]
async fn verification_detects_lost_secrets_and_swapped_but_valid_files() {
    let serve = start("verify-checksums").await;
    let dir = made(&call(&serve, "mode=config&name=create_backup").await.text());
    let manifest = dir.join("SHA256SUMS");
    let expected = ["config.toml", "fusenet.db", "secrets.toml"]
        .map(|name| {
            let digest = support::sha256_file(&dir.join(name));
            let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("{hex}  {name}\n")
        })
        .concat();
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), expected);
    let secrets = dir.join("secrets.toml");
    let local = std::fs::read(&secrets).unwrap();
    std::fs::remove_file(&secrets).unwrap();
    assert_eq!(verify_backup(&dir)["error"], "checksum");
    std::fs::write(&secrets, local).unwrap();
    for name in ["config.toml", "secrets.toml"] {
        let path = dir.join(name);
        let original = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{original}\n# edited\n")).unwrap();
        assert_eq!(verify_backup(&dir)["error"], "checksum", "{name}");
        std::fs::write(path, original).unwrap();
    }
    for damaged in [
        String::new(),
        expected.replace("config.toml", "../other"),
        "x".repeat(1024),
    ] {
        std::fs::write(&manifest, damaged).unwrap();
        assert_eq!(verify_backup(&dir)["error"], "checksum");
    }
    std::fs::write(&manifest, expected).unwrap();
    assert_eq!(verify_backup(&dir)["checksums"], true);
    let db = rusqlite::Connection::open(dir.join("fusenet.db")).unwrap();
    db.execute("UPDATE job SET name = 'Another job'", [])
        .unwrap();
    drop(db);
    assert_eq!(verify_backup(&dir)["error"], "checksum");
    // Before checksums, this was a complete, valid snapshot.
    std::fs::remove_file(manifest).unwrap();
    let report = verify_backup(&dir);
    assert_eq!(report["valid"], true);
    assert_eq!(report["checksums"], false);
}
