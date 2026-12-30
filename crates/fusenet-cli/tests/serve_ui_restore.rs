//! The backup browser and recovery through a real server, including its fresh start.
use crate::support::{
    browser::{Browser, FACES},
    eventually,
    markup::attr,
    serve::{Req, Resp},
    stack::Stack,
    ui::{PASSWORD, Visit, stack},
};
use fusenet_server::backup::verify;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

const LIST: &str = "/settings/downloads/backups";
const CHECK: &str = "/settings/downloads/backups/verify";
const RESTORE: &str = "/settings/downloads/backups/restore";

async fn post(stack: &Stack, user: &Visit, path: &str, fields: &[(&str, &str)]) -> Resp {
    stack
        .serve
        .send(
            &Req::post(path)
                .cookie(&user.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .header("X-CSRF-Token", &user.token)
                .form(fields),
        )
        .await
}

async fn backup(stack: &Stack) -> PathBuf {
    let answer = stack.call("mode=config&name=create_backup").await;
    let value = answer.get("value");
    assert!(value.get("result").bool(), "{answer:?}");
    PathBuf::from(value.get("message").str())
}

fn name(path: &Path) -> &str {
    path.file_name().unwrap().to_str().unwrap()
}

// A complete backup can still be unsafe to restore. Recompute the manifest
// so these tests get past the corruption check and exercise the preview.
fn write_manifest(copy: &Path) {
    let mut manifest = String::new();
    for file in ["config.toml", "fusenet.db", "secrets.toml"] {
        if copy.join(file).exists() {
            let digest = crate::support::sha256_file(&copy.join(file));
            let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            manifest.push_str(&format!("{hex}  {file}\n"));
        }
    }
    fs::write(copy.join("SHA256SUMS"), manifest).unwrap();
}

fn reseal(copy: &Path) {
    write_manifest(copy);
    verify(copy).unwrap();
}

// Keep the queued input, live login and settings from a real backup.
// Rebuild the tables instead of merely changing SQLite's version number.
fn older_database(copy: &Path, version: usize) {
    let path = copy.join("fusenet.db");
    let older = copy.join("earlier.db");
    crate::serve_backup::database_of_version(&older, version);
    let db = rusqlite::Connection::open(&older).unwrap();
    db.execute("ATTACH DATABASE ?1 AS source", [path.to_str().unwrap()])
        .unwrap();
    db.execute_batch(
        "INSERT INTO main.session SELECT * FROM source.session;
         INSERT INTO main.meta SELECT * FROM source.meta;
         INSERT INTO main.job(nzo_id, content, name, output_dir, folder, category, priority,
                              position, pp, source, source_name, bytes_total, files_total, added, phase)
             SELECT nzo_id, content, name, output_dir, folder, category, priority,
                    position, pp, source, source_name, bytes_total, files_total, added, phase
             FROM source.job;
         INSERT INTO main.movie(tmdb, title, status, folder, resolution, monitored, added)
             VALUES (123, 'Saved film', 'Released', 'Saved film', 'any', 0, 1);",
    ).unwrap();
    drop(db);
    fs::rename(older, path).unwrap();
    reseal(copy);
}

async fn preview(stack: &Stack, user: &Visit, copy: &Path) -> String {
    let response = post(stack, user, CHECK, &[("copy", name(copy))]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let page = response.text();
    assert!(
        page.contains("Verified") && page.contains(RESTORE),
        "{page}"
    );
    assert!(page.contains("Discard pending notifications"));
    assert!(!page.contains(&stack.key()) && !page.contains(PASSWORD));
    assert!(!page.contains(&stack.serve.data_dir().display().to_string()));
    attr(page.split_once("name=\"preview\"").unwrap().1, "value").unwrap()
}

async fn restore(
    stack: &Stack,
    user: &Visit,
    copy: &Path,
    stamp: &str,
    password: &str,
    confirm: &str,
) -> Resp {
    post(
        stack,
        user,
        RESTORE,
        &[
            ("copy", name(copy)),
            ("preview", stamp),
            ("password", password),
            ("confirm", confirm),
        ],
    )
    .await
}

async fn listening(stack: &Stack, count: usize) {
    eventually("the recovered server listens", || {
        stack
            .serve
            .stderr_text()
            .matches("fusenet_server::serve: listening listen=")
            .count()
            >= count
    })
    .await;
}

#[tokio::test]
async fn the_browser_lists_completed_copies_and_refuses_links_partial_copies_and_paths() {
    let stack = stack("backup-list", true, "").await;
    let user = Visit::of(&stack).await;
    let first = backup(&stack).await;
    let root = first.parent().unwrap();
    let linked = root.join("fusenet-0.1.0-2025.12.05_00.00.00");
    symlink(&first, &linked).unwrap();
    let partial = root.join("fusenet-0.1.0-2025.12.06_00.00.00");
    fs::create_dir(&partial).unwrap();
    fs::write(partial.join("config.toml"), "[web]\n").unwrap();
    fs::write(partial.join("unfinished"), "").unwrap();

    assert_eq!(stack.serve.get(LIST).await.status, 303);
    let response = stack.serve.send(&user.get(LIST)).await;
    assert_eq!(response.status, 200);
    assert!(response.text().contains(name(&first)));
    for hidden in [&linked, &partial] {
        assert!(!response.text().contains(name(hidden)));
    }
    assert!(!response.text().contains(&stack.key()));
    for value in [
        name(&linked),
        name(&partial),
        "../",
        first.to_str().unwrap(),
    ] {
        let response = post(&stack, &user, CHECK, &[("copy", value)]).await;
        assert_eq!(response.status, 404, "{value}");
    }
    let settings = first.join("config.toml");
    let mut text = fs::read_to_string(&settings).unwrap();
    text.push_str("\n# private edits\n");
    fs::write(&settings, text).unwrap();
    let bad = post(&stack, &user, CHECK, &[("copy", name(&first))]).await;
    assert_eq!(bad.status, 422);
    assert!(!bad.text().contains("private edits") && !bad.text().contains(RESTORE));
    fs::remove_file(first.join("SHA256SUMS")).unwrap();
    let legacy = post(&stack, &user, CHECK, &[("copy", name(&first))]).await;
    assert!(legacy.text().contains("No checksums") && !legacy.text().contains(RESTORE));
    let moved = root.with_file_name("saved-backups");
    fs::rename(root, &moved).unwrap();
    symlink(moved, root).unwrap();
    assert!(
        !stack
            .serve
            .send(&user.get(LIST))
            .await
            .text()
            .contains(name(&first))
    );
    assert_ne!(
        post(&stack, &user, CHECK, &[("copy", name(&first))])
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn restore_needs_a_fresh_preview_the_current_password_and_explicit_consent() {
    let stack = stack("restore-guard", true, "").await;
    let user = Visit::of(&stack).await;
    let first = backup(&stack).await;
    let stamp = preview(&stack, &user, &first).await;
    let request = Req::post(RESTORE)
        .cookie(&user.session)
        .header("Origin", &format!("http://{}", stack.serve.addr))
        .form(&[
            ("copy", name(&first)),
            ("preview", &stamp),
            ("password", PASSWORD),
            ("confirm", "yes"),
        ]);
    assert_eq!(stack.serve.send(&request).await.status, 403);
    let wrong = restore(&stack, &user, &first, &stamp, "dont-print-this", "yes").await;
    assert_eq!(wrong.status, 403);
    assert!(!wrong.everything().contains("dont-print-this"));
    assert_eq!(
        restore(&stack, &user, &first, &stamp, PASSWORD, "")
            .await
            .status,
        400
    );
    let second = backup(&stack).await;
    assert_eq!(
        restore(&stack, &user, &second, &stamp, PASSWORD, "yes")
            .await
            .status,
        409
    );
    stack
        .call("mode=set_config&section=misc&keyword=default_pp&value=1")
        .await;
    assert_eq!(
        restore(&stack, &user, &first, &stamp, PASSWORD, "yes")
            .await
            .status,
        409
    );
    let stamp = preview(&stack, &user, &first).await;
    let id = stack.add("Never.Discard").await;
    let held = post(&stack, &user, CHECK, &[("copy", name(&first))]).await;
    assert!(held.text().contains("Current queue must be empty"));
    assert!(!held.text().contains(RESTORE));
    assert_eq!(
        restore(&stack, &user, &first, &stamp, PASSWORD, "yes")
            .await
            .status,
        409
    );
    assert!(stack.find(&id).await.is_some());
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    let stamp = preview(&stack, &user, &first).await;
    fs::write(first.join("fusenet.db"), b"changed").unwrap();
    let refused = restore(&stack, &user, &first, &stamp, PASSWORD, "yes").await;
    assert!(!refused.text().contains(PASSWORD));
    assert!(matches!(refused.status, 409 | 422));
    assert_eq!(stack.serve.send(&user.get(LIST)).await.status, 200);
    assert!(!stack.serve.stderr_text().contains("dont-print-this"));
}

#[tokio::test]
async fn the_preview_blocks_a_copy_made_before_any_password_was_set() {
    use crate::support::{stack::Make, ui::set_password};
    let mut stack = Stack::start(
        "restore-blockers",
        Make {
            no_server: true,
            files: vec![("a.bin", 1000)],
            ..Make::default()
        },
    )
    .await;
    // A fallback file can hold API keys without a UI password.
    assert!(stack.serve.stop().await.success());
    fs::write(
        stack.serve.data_dir().join("secrets.toml"),
        b"[web]\napi_key = \"just-a-key\"\n",
    )
    .unwrap();
    stack.serve.restart().await;
    let before_setup = backup(&stack).await;
    set_password(&stack);
    let user = Visit::of(&stack).await;
    let response = post(&stack, &user, CHECK, &[("copy", name(&before_setup))]).await;
    assert_eq!(response.status, 200);
    assert!(response.text().contains("No saved password"));
    assert!(!response.text().contains(RESTORE));
}

#[tokio::test]
async fn the_preview_blocks_a_queued_input_that_would_clobber_a_file() {
    let stack = stack("restore-conflict", true, "").await;
    let user = Visit::of(&stack).await;
    let id = stack.add("Ready.To.Recover").await;
    let saved = backup(&stack).await;
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    let input = fs::read_dir(saved.join("nzb"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let target = stack.serve.data_dir().join("nzb").join(input.file_name());
    fs::write(&target, b"unrelated file").unwrap();
    let fields = [("copy", name(&saved))];
    let conflict = post(&stack, &user, CHECK, &fields).await;
    assert!(conflict.text().contains("NZB conflict") && !conflict.text().contains(RESTORE));
    assert_eq!(fs::read(&target).unwrap(), b"unrelated file");
    fs::remove_file(&target).unwrap();
    symlink(input.path(), &target).unwrap();
    let linked = post(&stack, &user, CHECK, &fields).await;
    assert!(linked.text().contains("NZB conflict") && !linked.text().contains(RESTORE));
    assert!(target.is_symlink());
    fs::remove_file(&target).unwrap();
    fs::copy(input.path(), &target).unwrap();
    let stamp = preview(&stack, &user, &saved).await;
    fs::write(&target, b"changed after preview").unwrap();
    assert_eq!(
        restore(&stack, &user, &saved, &stamp, PASSWORD, "yes")
            .await
            .status,
        409
    );
    assert_eq!(fs::read(&target).unwrap(), b"changed after preview");
    assert_eq!(stack.serve.send(&user.get(LIST)).await.status, 200);
}

#[tokio::test]
async fn the_preview_rejects_an_incompatible_login_and_rechecks_a_resealed_copy_at_the_same_path() {
    let stack = stack("restore-access", true, "").await;
    let user = Visit::of(&stack).await;
    let copy = backup(&stack).await;
    let stamp = preview(&stack, &user, &copy).await;
    let settings = copy.join("config.toml");
    let original = fs::read_to_string(&settings).unwrap();
    let hash = original
        .lines()
        .find(|line| line.starts_with("password_hash = "))
        .unwrap();
    for altered in [
        original.replace("[web]", "[web]\nallowed_hosts = [\"backup.invalid\"]"),
        original.replace(hash, "password_hash = \"pbkdf2-sha256$1$00$00\""),
    ] {
        fs::write(&settings, altered).unwrap();
        reseal(&copy);
        let blocked = post(&stack, &user, CHECK, &[("copy", name(&copy))]).await;
        assert_eq!(blocked.status, 200);
        assert!(
            blocked.text().contains("Restore unavailable") && !blocked.text().contains(RESTORE)
        );
        assert!(!blocked.text().contains("pbkdf2-sha256"));
    }
    fs::write(&settings, format!("{original}\n# updated copy\n")).unwrap();
    reseal(&copy);
    assert_ne!(stamp, preview(&stack, &user, &copy).await);
    assert_eq!(
        restore(&stack, &user, &copy, &stamp, PASSWORD, "yes")
            .await
            .status,
        409
    );
}

#[tokio::test]
async fn a_paused_queue_cannot_protect_media_from_a_saved_import_or_replacement() {
    let stack = stack("restore-import", false, "").await;
    let user = Visit::of(&stack).await;
    let job = stack.add("Downloaded").await;
    stack.completed(&job).await;
    for sql in [
        "INSERT INTO movie(tmdb, title, status, folder, resolution, monitored, added)
            VALUES (1, 'A', 'Released', 'A', 'any', 0, 1);
         INSERT INTO replaced_file(library, path, size, at, moved)
            VALUES ('library', 'previous.mkv', 1234, 1, 2);
         INSERT INTO upgrade(replaced, movie, revision, placed, current_path, current_size, current_identity, restoring)
            VALUES (last_insert_rowid(), 1, 1, 1, 'replacement.mkv', 2345, 'test', 1)",
        "INSERT INTO replaced_file(library, path, size, at)
         VALUES ('library', 'previous.mkv', 1234, 1)",
        "INSERT INTO movie(tmdb, title, status, folder, resolution, monitored, added)
            VALUES (1, 'A', 'Released', 'A', 'any', 0, 1);
         INSERT INTO movie_grab(nzo_id, movie, indexer, guid, title, quality, grabbed)
            SELECT nzo_id, 1, 1, 'guid', 'movie', '1080p', 1 FROM job WHERE outcome='completed'",
    ] {
        let copy = backup(&stack).await;
        let db = rusqlite::Connection::open(copy.join("fusenet.db")).unwrap();
        db.execute_batch(sql).unwrap();
        assert_eq!(db.changes(), 1);
        drop(db);
        reseal(&copy);
        let response = post(&stack, &user, CHECK, &[("copy", name(&copy))]).await;
        assert_eq!(response.status, 200);
        assert!(
            response.text().contains("Unfinished") && !response.text().contains(RESTORE),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn a_restore_keeps_delivery_history_without_replaying_old_notifications() {
    let stack = stack("restore-notices", true, "").await;
    let user = Visit::of(&stack).await;
    let copy = backup(&stack).await;
    let db = rusqlite::Connection::open(copy.join("fusenet.db")).unwrap();
    // A future due time keeps the sender from consuming the evidence.
    db.execute_batch(
        r#"INSERT INTO notice_event(topic, data, at, routed, told)
           VALUES ('saved-event', '{"event":"movie_ready","movie":1,"title":"A","year":null}',
                   unixepoch() + 86400, NULL, 0);
           INSERT INTO notice_message(destination, data, at, due)
              SELECT 'saved-destination', data, at, at FROM notice_event WHERE topic='saved-event';
           INSERT INTO notice_event(topic, data, at, routed, told)
              SELECT topic, data, at, at, 1 FROM notice_event WHERE topic='saved-event';
           INSERT INTO notice_message(destination, data, at, due, ended)
              SELECT destination, data, at, due, at FROM notice_message WHERE destination='saved-destination'"#,
    ).unwrap();
    drop(db);
    reseal(&copy);
    let stamp = preview(&stack, &user, &copy).await;
    let response = restore(&stack, &user, &copy, &stamp, PASSWORD, "yes").await;
    assert_eq!(response.status, 200);
    listening(&stack, 2).await;
    let rows = |root: &Path| {
        let db = rusqlite::Connection::open_with_flags(
            root.join("fusenet.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT (SELECT count(*) FROM notice_event WHERE topic='saved-event' AND routed IS NULL),
                    (SELECT count(*) FROM notice_event WHERE topic='saved-event' AND told=1),
                    (SELECT count(*) FROM notice_message WHERE destination='saved-destination' AND ended IS NULL),
                    (SELECT count(*) FROM notice_message WHERE destination='saved-destination' AND ended IS NOT NULL)",
            [], |row| Ok([row.get::<_,i64>(0)?, row.get(1)?, row.get(2)?, row.get(3)?]),
        ).unwrap()
    };
    assert_eq!(rows(&stack.serve.data_dir()), [0, 1, 0, 1]);
    assert_eq!(rows(&copy), [1, 1, 1, 1]);
}

#[tokio::test]
async fn the_rollback_copy_recovers_the_pre_restore_password_and_secrets_file() {
    let mut stack = stack("restore-credentials", true, "").await;
    let first = backup(&stack).await;
    let secrets = stack.serve.data_dir().join("secrets.toml");
    assert!(!secrets.exists());
    assert!(stack.serve.stop().await.success());
    let local = b"[web]\napi_key = \"private-key-in-fallback-file\"\n";
    fs::write(&secrets, local).unwrap();
    stack.serve.restart().await;
    let old = Visit::of(&stack).await;
    let new_password = "different current password";
    let changed = post(
        &stack,
        &old,
        "/settings/security/password",
        &[
            ("current", PASSWORD),
            ("new", new_password),
            ("confirm", new_password),
        ],
    )
    .await;
    assert_eq!(changed.status, 303);
    let session = changed.session_cookie().unwrap();
    let list = stack
        .serve
        .send(&Req::get(LIST).cookie(&session))
        .await
        .text();
    let token = attr(list.split_once("name=\"csrf\"").unwrap().1, "value").unwrap();
    let current = Visit { session, token };
    let stamp = preview(&stack, &current, &first).await;
    assert_eq!(
        restore(&stack, &current, &first, &stamp, PASSWORD, "yes")
            .await
            .status,
        403
    );
    let response = restore(&stack, &current, &first, &stamp, new_password, "yes").await;
    assert_eq!(response.status, 200);
    assert!(!response.everything().contains(new_password));
    listening(&stack, 2).await;
    assert!(!secrets.exists());
    let rollback = fs::read_dir(first.parent().unwrap())
        .unwrap()
        .map(|item| item.unwrap().path())
        .find(|path| *path != first)
        .unwrap();
    assert_eq!(fs::read(rollback.join("secrets.toml")).unwrap(), local);
    let saved = Visit::of(&stack).await;
    let stamp = preview(&stack, &saved, &rollback).await;
    let response = restore(&stack, &saved, &rollback, &stamp, PASSWORD, "yes").await;
    assert_eq!(response.status, 200);
    listening(&stack, 3).await;
    assert_eq!(fs::read(&secrets).unwrap(), local);
    let login = |password: &str| {
        Req::post("/login")
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .form(&[("password", password)])
    };
    assert_eq!(stack.serve.send(&login(PASSWORD)).await.status, 401);
    assert_eq!(stack.serve.send(&login(new_password)).await.status, 303);
    let log = stack.serve.stderr_text();
    assert!(!log.contains(new_password) && !log.contains("private-key-in-fallback-file"));
}

#[tokio::test]
async fn restoring_a_copy_restarts_once_recovers_the_queue_and_settings_and_keeps_a_verified_rollback()
 {
    let mut stack = stack("restore-restart", true, "").await;
    let user = Visit::of(&stack).await;
    let id = stack
        .add_nzb("A.Saved.Job", stack.nzb.as_bytes(), "&priority=2")
        .await;
    let copy = backup(&stack).await;
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    let root = stack.serve.data_dir();
    let input = fs::read_dir(copy.join("nzb"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let live_input = root.join("nzb").join(input.file_name());
    if live_input.exists() {
        fs::remove_file(&live_input).unwrap();
    }
    let unrelated = root.join("nzb/keep.me");
    fs::write(&unrelated, b"untouched").unwrap();
    stack
        .call("mode=set_config&section=misc&keyword=default_pp&value=1")
        .await;
    let before = fs::read(&stack.serve.config).unwrap();
    let saved = fs::read(copy.join("config.toml")).unwrap();
    assert_ne!(before, saved);
    let stamp = preview(&stack, &user, &copy).await;
    let answer = restore(&stack, &user, &copy, &stamp, PASSWORD, "yes").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(!answer.everything().contains(PASSWORD));
    listening(&stack, 2).await;
    assert_eq!(
        stack.serve.send(&user.get(LIST)).await.status,
        303,
        "a saved session became valid again"
    );
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!(list, "queue");
    assert_eq!(
        slot.get("status").str(),
        "Paused",
        "Force overrides a global pause"
    );
    assert!(
        stack
            .call("mode=queue")
            .await
            .get("queue")
            .get("paused")
            .bool()
    );
    assert_eq!(fs::read(&stack.serve.config).unwrap(), saved);
    assert_eq!(
        fs::read(&live_input).unwrap(),
        fs::read(input.path()).unwrap()
    );
    assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
    assert_eq!(
        fs::metadata(&live_input).unwrap().permissions().mode() & 0o777,
        0o600
    );
    verify(&copy).unwrap();
    let copies: Vec<_> = fs::read_dir(root.join("backups"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p != &copy)
        .collect();
    assert_eq!(copies.len(), 1);
    let rollback = &copies[0];
    assert_eq!(verify(rollback).unwrap().queued_nzbs, 0);
    assert_eq!(fs::read(rollback.join("config.toml")).unwrap(), before);
    let signed_in = Visit::of(&stack).await;
    let page = stack.serve.send(&signed_in.get(LIST)).await.text();
    assert!(page.contains("Restored") && page.contains(name(rollback)));
    assert!(stack.serve.stop().await.success());
    stack.serve.restart().await;
    assert_eq!(stack.find(&id).await.unwrap().0, "queue");
    assert_eq!(fs::read_dir(root.join("backups")).unwrap().count(), 2);
}

#[tokio::test]
async fn an_older_backup_upgrades_in_private_and_restores_the_previewed_queue_and_movies() {
    let stack = stack("restore-older", true, "").await;
    let user = Visit::of(&stack).await;
    let id = stack
        .add_nzb("Saved", stack.nzb.as_bytes(), "&priority=2")
        .await;
    let copy = backup(&stack).await;
    let target = verify(&copy).unwrap().schema;
    older_database(&copy, 38);
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    let data = stack.serve.data_dir();
    let before = || {
        ["fusenet.db", "config.toml", "SHA256SUMS"]
            .map(|file| crate::support::sha256_file(&copy.join(file)))
    };
    let original = before();
    let response = post(&stack, &user, CHECK, &[("copy", name(&copy))]).await;
    assert_eq!(response.status, 200);
    let page = response.text();
    assert!(page.contains(&format!("Schema 38 → {target}")), "{page}");
    assert!(page.contains("Upgrade verified"));
    assert!(page.contains("Queue</dt><dd>0 → 1"));
    assert!(page.contains("Movies</dt><dd>0 → 1"));
    assert!(page.contains("1 verified"));
    assert_eq!(before(), original);
    assert_eq!(fs::read_dir(data.join("nzb/tmp")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(data.join("backups")).unwrap().count(), 1);
    assert!(stack.find(&id).await.is_none());
    let stamp = preview(&stack, &user, &copy).await;
    assert_eq!(
        restore(&stack, &user, &copy, &stamp, PASSWORD, "yes")
            .await
            .status,
        200
    );
    listening(&stack, 2).await;
    assert_eq!(stack.serve.send(&user.get(LIST)).await.status, 303);
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!(list, "queue");
    assert_eq!(slot.get("status").str(), "Paused");
    let db = rusqlite::Connection::open_with_flags(
        data.join("fusenet.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let version: u32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, target);
    let title: String = db
        .query_row("SELECT title FROM movie WHERE tmdb=123", [], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "Saved film");
    assert_eq!(before(), original);
    assert_eq!(verify(&copy).unwrap().schema, 38);
    let other: Vec<_> = fs::read_dir(data.join("backups"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p != &copy)
        .collect();
    assert_eq!(other.len(), 1, "the only new backup is the rollback copy");
    let rollback = verify(&other[0]).unwrap();
    assert_eq!(rollback.schema, target);
    assert_eq!(rollback.queued_nzbs, 0);
}

#[tokio::test]
async fn an_older_backup_still_blocks_unfinished_moves_and_changes_after_preview() {
    let stack = stack("restore-upgrade-guards", true, "").await;
    let user = Visit::of(&stack).await;
    let copy = backup(&stack).await;
    let current = verify(&copy).unwrap().schema;
    for version in 35..current {
        older_database(&copy, version as usize);
        preview(&stack, &user, &copy).await;
        assert_eq!(verify(&copy).unwrap().schema, version);
    }
    older_database(&copy, 34);
    let stamp = preview(&stack, &user, &copy).await;
    let path = copy.join("fusenet.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("UPDATE movie SET title='Changed'")
        .unwrap();
    drop(db);
    let fields = [("copy", name(&copy))];
    assert_eq!(post(&stack, &user, CHECK, &fields).await.status, 422);
    reseal(&copy);
    assert_eq!(
        restore(&stack, &user, &copy, &stamp, PASSWORD, "yes")
            .await
            .status,
        409
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "INSERT INTO replaced_file(library, path, size, at) VALUES ('library', 'previous.mkv', 1234, 1)",
    ).unwrap();
    drop(db);
    reseal(&copy);
    let response = post(&stack, &user, CHECK, &fields).await;
    assert_eq!(response.status, 200);
    assert!(response.text().contains("Unfinished") && !response.text().contains(RESTORE));
    fs::remove_file(copy.join("SHA256SUMS")).unwrap();
    let response = post(&stack, &user, CHECK, &fields).await;
    assert!(response.text().contains("No checksums") && !response.text().contains(RESTORE));
    assert!(!response.text().contains("Upgrade verified"));
    assert_eq!(verify(&copy).unwrap().schema, 34);
}

#[tokio::test]
async fn restore_refuses_a_queue_pause_or_schedule_that_the_server_cannot_load() {
    let stack = stack("restore-queue-check", true, "").await;
    let user = Visit::of(&stack).await;
    let job = stack.add("Queued").await;
    let copy = backup(&stack).await;
    stack
        .call(&format!("mode=queue&name=delete&value={job}"))
        .await;
    let path = copy.join("fusenet.db");
    for older in [false, true] {
        if older {
            older_database(&copy, 38);
        }
        let saved = fs::read(&path).unwrap();
        for edit in [
            "UPDATE job SET source_name=NULL WHERE source='upload'",
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('pause_reasons', x'ff')",
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('automation', x'ff')",
            r#"INSERT OR REPLACE INTO meta(key, value) VALUES ('automation',
                CAST('{"windows":[],"period":"month","quota":"","providers":{},"backup":"02:30","keep":366}' AS BLOB))"#,
        ] {
            let db = rusqlite::Connection::open(&path).unwrap();
            assert_eq!(db.execute(edit, []).unwrap(), 1);
            drop(db);
            reseal(&copy);
            let response = post(&stack, &user, CHECK, &[("copy", name(&copy))]).await;
            assert!(!response.text().contains(RESTORE), "{edit}, older={older}");
            assert!(response.status == 422 || response.text().contains("Restore unavailable"));
            assert_eq!(stack.serve.send(&user.get(LIST)).await.status, 200);
            fs::write(&path, &saved).unwrap();
        }
    }
}

#[tokio::test]
async fn a_failed_upgrade_or_unknown_schema_never_replaces_the_live_database() {
    let stack = stack("restore-upgrade-failed", true, "").await;
    let user = Visit::of(&stack).await;
    let copy = backup(&stack).await;
    let target = verify(&copy).unwrap().schema;
    let fields = [("copy", name(&copy))];
    let path = copy.join("fusenet.db");
    let data = stack.serve.data_dir();
    let settings = fs::read(&stack.serve.config).unwrap();
    older_database(&copy, 33);
    let unsupported = post(&stack, &user, CHECK, &fields).await;
    assert!(
        unsupported.text().contains("Restore unavailable") && !unsupported.text().contains(RESTORE)
    );
    for edit in [
        "CREATE TABLE manual_import (id INTEGER)",
        "CREATE TRIGGER forget_saved_movies AFTER DELETE ON session BEGIN DELETE FROM movie; END",
        "DROP TRIGGER reset_failure;
         CREATE TRIGGER reset_failure AFTER UPDATE OF phase ON job BEGIN DELETE FROM movie; END",
        &format!("PRAGMA user_version={}", target + 1),
    ] {
        older_database(&copy, 38);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(edit).unwrap();
        drop(db);
        write_manifest(&copy);
        let before = crate::support::sha256_file(&path);
        let response = post(&stack, &user, CHECK, &fields).await;
        assert!(!response.text().contains(RESTORE), "{edit}");
        assert!(response.status == 422 || response.text().contains("Restore unavailable"));
        assert!(!response.text().contains("Upgrade verified"));
        assert_eq!(crate::support::sha256_file(&path), before);
        assert_eq!(fs::read_dir(data.join("nzb/tmp")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(data.join("backups")).unwrap().count(), 1);
        assert_eq!(stack.serve.send(&user.get(LIST)).await.status, 200);
        assert_eq!(fs::read(&stack.serve.config).unwrap(), settings);
    }
}

#[tokio::test]
async fn the_backup_browser_and_preview_fit_a_phone_and_require_confirmation() {
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let stack = stack("backup-phone", true, "").await;
    let user = Visit::of(&stack).await;
    let copy = backup(&stack).await;
    older_database(&copy, 38);
    let base = format!("http://{}", stack.serve.addr);
    browser.sign_in(&base, &user.session).await;
    browser.goto(&format!("{base}/settings/downloads")).await;
    browser.click("a[href$='/downloads/backups']").await;
    browser
        .wait_for("!!document.querySelector('button[data-verify]')", 15)
        .await;
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen("backup browser").await;
    }
    browser.click("button[data-verify]").await;
    browser
        .wait_for("!!document.querySelector('input[name=confirm]')", 15)
        .await;
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen("restore preview").await;
        assert_eq!(
            browser
                .eval("document.documentElement.scrollWidth <= innerWidth")
                .await,
            serde_json::json!(true)
        );
    }
    assert_eq!(browser.eval("!document.querySelector('input[name=confirm]').checked && !document.querySelector('form[action$=\"/restore\"]').checkValidity()").await, serde_json::json!(true));
    browser.assert_clean("backup preview").await;
    browser
        .eval(&format!(
            "document.querySelector('input[name=password]').value={PASSWORD:?}"
        ))
        .await;
    browser.click("input[name=confirm]").await;
    browser.click("form[action$='/restore'] button").await;
    browser
        .wait_for("!!document.querySelector('form[action$=\"/login\"]')", 35)
        .await;
    browser
        .eval(&format!(
            "document.getElementById('password').value={PASSWORD:?}"
        ))
        .await;
    browser.click("form[action$='/login'] button").await;
    browser
        .wait_for("document.body.innerText.includes('Rollback copy')", 15)
        .await;
    assert_eq!(
        browser.eval("location.pathname").await,
        serde_json::json!(LIST)
    );
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen("restore report").await;
    }
}

#[cfg(feature = "crash-points")]
#[tokio::test]
async fn a_crash_during_a_restore_puts_the_original_settings_and_database_back_at_startup() {
    use crate::support::stack::Make;
    use crate::support::ui::set_password;
    use std::os::unix::process::ExitStatusExt;
    for (point, upgrade) in [
        ("mid_restore", false),
        ("before_restore_commit", false),
        ("before_restore_commit", true),
    ] {
        let mut stack = Stack::start(
            "restore-interrupted",
            Make {
                no_server: true,
                files: vec![("a.bin", 1000)],
                env: vec![("FUSENET_CRASH_AT".to_owned(), point.to_owned())],
                ..Make::default()
            },
        )
        .await;
        set_password(&stack);
        let user = Visit::of(&stack).await;
        let copy = backup(&stack).await;
        if upgrade {
            older_database(&copy, 38);
        }
        // The first rename installs a config that needs the new secrets file.
        // At mid_restore there is no usable password until rollback succeeds.
        let settings = copy.join("config.toml");
        let text = fs::read_to_string(&settings).unwrap();
        let hash = text
            .lines()
            .find(|line| line.starts_with("password_hash = "))
            .unwrap();
        fs::write(copy.join("secrets.toml"), format!("[web]\n{hash}\n")).unwrap();
        fs::write(
            &settings,
            text.replace(hash, "password_hash_env = \"FUSENET_TEST_RESTORE_UNSET\""),
        )
        .unwrap();
        reseal(&copy);
        let secrets = stack.serve.data_dir().join("secrets.toml");
        assert!(!secrets.exists());
        stack
            .call("mode=set_config&section=misc&keyword=default_pp&value=1")
            .await;
        let before = fs::read(&stack.serve.config).unwrap();
        let stamp = preview(&stack, &user, &copy).await;
        assert_eq!(
            restore(&stack, &user, &copy, &stamp, PASSWORD, "yes")
                .await
                .status,
            200
        );
        assert_eq!(stack.serve.exit_status().await.signal(), Some(6));
        assert_ne!(fs::read(&stack.serve.config).unwrap(), before);
        assert_eq!(secrets.exists(), point == "before_restore_commit");
        stack.serve.set_env("FUSENET_CRASH_AT", "");
        stack.serve.restart().await;
        assert!(!secrets.exists());
        assert_eq!(fs::read(&stack.serve.config).unwrap(), before);
        let response = stack.serve.send(&user.get(LIST)).await;
        assert_eq!(response.status, 200);
        assert!(response.text().contains("Restore interrupted"));
        assert!(
            !stack
                .call("mode=queue")
                .await
                .get("queue")
                .get("paused")
                .bool()
        );
        let checked = verify(&copy).unwrap();
        if upgrade {
            assert_eq!(checked.schema, 38);
            let db = rusqlite::Connection::open_with_flags(
                stack.serve.data_dir().join("fusenet.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            assert_eq!(
                db.query_row("SELECT count(*) FROM movie", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        assert_eq!(
            fs::read_dir(stack.serve.data_dir().join("nzb/tmp"))
                .unwrap()
                .count(),
            0
        );
        assert!(!fs::read_dir(stack.serve.data_dir()).unwrap().any(|item| {
            item.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".fusenet-restore")
        }));
    }
}
