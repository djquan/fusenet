//! A backup of the data (`config&name=create_backup`): one directory under `<data_dir>/backups/`
//! named for the version and the second, holding a consistent copy of the database, the settings
//! file and `secrets.toml` when there is one, with the modes HP21 of the plan asks for, since it
//! holds secrets by nature. These tests run it on a real store and real files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::{TempDir, new_job, nzo};
use fusenet_server::backup::{self, BackupError};
use fusenet_server::domain::Timestamp;
use fusenet_server::store::{MetaKey, Store};
use rusqlite::{Connection, OpenFlags};

/// 2027-01-15 08:00:00 UTC.
const NOW: i64 = 1_800_000_000;
const STEM: &str = "fusenet-0.1.0-2027.01.15_08.00.00";

const CONFIG: &str = "# my notes\n[web]\nlisten = \"127.0.0.1:7272\"\napi_key = \"0123456789abcdef0123456789abcdef\"\n";
const SECRETS: &str = "# generated\n[web]\nfeed_key = \"feedfeedfeedfeedfeedfeedfeedfeed\"\n";

struct Rig {
    dir: TempDir,
    store: Store,
}

impl Rig {
    fn data(&self) -> &Path {
        self.dir.path()
    }

    fn config(&self) -> PathBuf {
        self.data().join("config.toml")
    }

    async fn back_up(&self, secs: i64) -> Result<PathBuf, BackupError> {
        backup::create(
            &self.store,
            self.data(),
            &self.config(),
            Timestamp::from_secs(secs),
        )
        .await
    }
}

/// A data directory with a settings file of mode 0644, a store with two jobs, a warning and some
/// meta, and `secrets.toml` if `secrets`.
async fn rig(secrets: bool) -> Rig {
    let dir = TempDir::new("backup");
    std::fs::write(dir.path().join("config.toml"), CONFIG).unwrap();
    std::fs::set_permissions(
        dir.path().join("config.toml"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    if secrets {
        std::fs::write(dir.path().join("secrets.toml"), SECRETS).unwrap();
    }
    let store = Store::open(crate::common::lock(dir.path())).unwrap();
    for n in 1..=2 {
        let staged = store
            .stage(format!(
                "<?xml version=\"1.0\"?><nzb><file subject=\"{n}\"/></nzb>"
            ))
            .await
            .unwrap();
        let mut job = new_job(nzo(n), staged);
        job.name = format!("Show.{n}");
        store.add_job(job).await.unwrap();
    }
    store
        .add_warning(Timestamp::from_secs(NOW), "test", "a warning")
        .await
        .unwrap();
    store.set_meta(MetaKey::BootId, "boot-7").await.unwrap();
    Rig { dir, store }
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

fn read_only(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

mod what_a_backup_holds {
    use super::*;

    #[tokio::test]
    async fn verification_accepts_a_link_above_the_backup_directory() {
        let rig = rig(false).await;
        let parent = TempDir::new("linked-data");
        let alias = parent.path().join("data");
        std::os::unix::fs::symlink(rig.data(), &alias).unwrap();
        let copy = backup::create(
            &rig.store,
            &alias,
            &alias.join("config.toml"),
            Timestamp::from_secs(NOW),
        )
        .await
        .unwrap();
        assert_eq!(copy, alias.join("backups").join(STEM));
        assert_eq!(names(&copy.join("nzb")).len(), 2);
        assert_eq!(
            std::fs::read_to_string(copy.join("config.toml")).unwrap(),
            CONFIG
        );
    }

    #[tokio::test]
    async fn one_private_copy_of_each_queued_nzb_survives_changes_to_the_original() {
        let rig = rig(false).await;
        let live = rig.data().join("nzb");
        let files = names(&live)
            .into_iter()
            .filter(|n| n.ends_with(".nzb"))
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 2);
        let duplicate = rig
            .store
            .stage(std::fs::read(live.join(&files[0])).unwrap())
            .await
            .unwrap();
        rig.store.add_job(new_job(nzo(3), duplicate)).await.unwrap();
        let _staged = rig.store.stage(b"pending".to_vec()).await.unwrap();
        std::fs::write(live.join("orphan.nzb"), "unrelated").unwrap();
        let saved = rig.back_up(NOW).await.unwrap().join("nzb");
        assert_eq!(mode(&saved), 0o700);
        assert_eq!(names(&saved), files);
        for file in files {
            let bytes = std::fs::read(live.join(&file)).unwrap();
            std::fs::write(live.join(&file), "changed").unwrap();
            assert_eq!(mode(&saved.join(&file)), 0o600);
            assert_eq!(std::fs::read(saved.join(file)).unwrap(), bytes);
        }
    }

    #[tokio::test]
    async fn the_queue_directory_cannot_be_replaced_by_a_link_during_uptime() {
        let rig = rig(false).await;
        let nzb = rig.data().join("nzb");
        let moved = rig.data().join("moved");
        std::fs::rename(&nzb, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &nzb).unwrap();
        assert!(rig.back_up(NOW).await.is_err());
        assert!(names(&rig.data().join("backups")).is_empty());
        std::fs::remove_file(&nzb).unwrap();
        std::fs::rename(&moved, &nzb).unwrap();
        assert!(rig.back_up(NOW).await.unwrap().join("nzb").is_dir());
    }

    #[tokio::test]
    async fn missing_corrupt_or_linked_queue_files_cannot_publish_a_backup() {
        let rig = rig(false).await;
        let live = rig.data().join("nzb");
        let file = live.join(
            names(&live)
                .into_iter()
                .find(|n| n.ends_with(".nzb"))
                .unwrap(),
        );
        let real = rig.data().join("real.nzb");
        std::fs::rename(&file, &real).unwrap();
        assert!(rig.back_up(NOW).await.is_err());
        std::os::unix::fs::symlink(&real, &file).unwrap();
        assert!(rig.back_up(NOW).await.is_err());
        std::fs::remove_file(&file).unwrap();
        std::fs::write(file, "wrong").unwrap();
        assert!(rig.back_up(NOW).await.is_err());
        assert!(names(&rig.data().join("backups")).is_empty());
    }

    #[tokio::test]
    async fn one_directory_named_for_the_version_and_the_second_with_the_queue() {
        let rig = rig(true).await;
        let made = rig.back_up(NOW).await.unwrap();
        assert_eq!(made, rig.data().join("backups").join(STEM));
        assert!(made.is_absolute());
        assert_eq!(
            names(&made),
            [
                "SHA256SUMS",
                "config.toml",
                "fusenet.db",
                "nzb",
                "secrets.toml"
            ],
            "no WAL, no shm, nothing else"
        );
        assert_eq!(names(&rig.data().join("backups")), [STEM]);
    }

    #[tokio::test]
    async fn the_settings_and_the_secrets_are_copied_byte_for_byte() {
        let rig = rig(true).await;
        let made = rig.back_up(NOW).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(made.join("config.toml")).unwrap(),
            CONFIG
        );
        assert_eq!(
            std::fs::read_to_string(made.join("secrets.toml")).unwrap(),
            SECRETS
        );
    }

    #[tokio::test]
    async fn without_a_secrets_file_there_is_none_in_the_backup() {
        let rig = rig(false).await;
        let made = rig.back_up(NOW).await.unwrap();
        assert_eq!(
            names(&made),
            ["SHA256SUMS", "config.toml", "fusenet.db", "nzb"]
        );
    }

    #[tokio::test]
    async fn a_settings_file_that_is_a_symlink_is_copied_as_the_file_it_points_to() {
        let rig = rig(false).await;
        let real = rig.data().join("real.toml");
        std::fs::rename(rig.config(), &real).unwrap();
        std::os::unix::fs::symlink(&real, rig.config()).unwrap();
        let made = rig.back_up(NOW).await.unwrap();
        let copy = made.join("config.toml");
        assert!(
            !std::fs::symlink_metadata(&copy)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), CONFIG);
        assert_eq!(mode(&copy), 0o600);
    }

    #[tokio::test]
    async fn the_database_copy_opens_with_the_store_and_holds_what_the_store_held() {
        let rig = rig(false).await;
        let made = rig.back_up(NOW).await.unwrap();

        let restored = TempDir::new("backup-restored");
        std::fs::copy(made.join("fusenet.db"), restored.path().join("fusenet.db")).unwrap();
        let store = Store::open(crate::common::lock(restored.path())).unwrap();
        let queue = store.queue(0, 10).await.unwrap();
        let found: Vec<&str> = queue.iter().map(|job| job.name.as_str()).collect();
        assert_eq!(found, ["Show.1", "Show.2"]);
        let warnings = store.recent_warnings(10).await.unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            store.meta(MetaKey::BootId).await.unwrap(),
            Some(b"boot-7".to_vec())
        );
        store.shutdown().await.unwrap();

        let check: String = read_only(&made.join("fusenet.db"))
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok");
    }

    #[tokio::test]
    async fn the_copy_is_made_while_the_store_is_written_and_is_a_consistent_one() {
        let rig = rig(false).await;
        let writer = {
            let store = rig.store.clone();
            tokio::spawn(async move {
                for n in 0..400 {
                    store
                        .add_warning(Timestamp::from_secs(NOW), "load", &format!("w{n:04}"))
                        .await
                        .unwrap();
                }
            })
        };
        let mut copies = Vec::new();
        for n in 0..5 {
            copies.push(rig.back_up(NOW + n).await.unwrap());
            tokio::task::yield_now().await;
        }
        writer.await.unwrap();
        for copy in copies {
            let conn = read_only(&copy.join("fusenet.db"));
            let check: String = conn
                .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .unwrap();
            assert_eq!(check, "ok");
            let mut statement = conn
                .prepare("SELECT text FROM warning WHERE kind = 'load' ORDER BY id")
                .unwrap();
            let loaded: Vec<String> = statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let want: Vec<String> = (0..loaded.len()).map(|n| format!("w{n:04}")).collect();
            assert_eq!(loaded, want, "a prefix of what was written, not a mixture");
        }
    }
}

mod who_may_read_it {
    use super::*;

    #[tokio::test]
    async fn the_backups_directory_and_each_backup_are_0700_and_every_file_0600() {
        let rig = rig(true).await;
        let made = rig.back_up(NOW).await.unwrap();
        assert_eq!(mode(&rig.data().join("backups")), 0o700);
        assert_eq!(mode(&made), 0o700);
        for file in ["config.toml", "fusenet.db", "secrets.toml", "SHA256SUMS"] {
            assert_eq!(mode(&made.join(file)), 0o600, "{file}");
        }
    }

    #[tokio::test]
    async fn the_modes_hold_when_the_directory_was_made_open_by_someone_else() {
        let rig = rig(true).await;
        let backups = rig.data().join("backups");
        std::fs::create_dir(&backups).unwrap();
        std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o755)).unwrap();
        let made = rig.back_up(NOW).await.unwrap();
        assert_eq!(mode(&backups), 0o700, "the directory is closed again");
        assert_eq!(
            mode(&made.join("config.toml")),
            0o600,
            "though its source is 0644"
        );
    }
}

mod two_in_one_second {
    use super::*;

    #[tokio::test]
    async fn are_two_directories_and_neither_overwrites_the_other() {
        let rig = rig(true).await;
        let first = rig.back_up(NOW).await.unwrap();
        std::fs::write(rig.config(), "# changed\n[web]\n").unwrap();
        let second = rig.back_up(NOW).await.unwrap();
        let third = rig.back_up(NOW).await.unwrap();
        let backups = rig.data().join("backups");
        assert_eq!(first, backups.join(STEM));
        assert_eq!(second, backups.join(format!("{STEM}-1")));
        assert_eq!(third, backups.join(format!("{STEM}-2")));
        assert_eq!(
            std::fs::read_to_string(first.join("config.toml")).unwrap(),
            CONFIG
        );
        assert_eq!(
            std::fs::read_to_string(second.join("config.toml")).unwrap(),
            "# changed\n[web]\n"
        );
        for dir in [first, second, third] {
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
        }
    }

    #[tokio::test]
    async fn at_once_are_as_many_directories_each_complete() {
        let rig = rig(true).await;
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let (store, data, config) = (rig.store.clone(), rig.data().to_owned(), rig.config());
            tasks.push(tokio::spawn(async move {
                backup::create(&store, &data, &config, Timestamp::from_secs(NOW))
                    .await
                    .unwrap()
            }));
        }
        let mut made = Vec::new();
        for task in tasks {
            made.push(task.await.unwrap());
        }
        made.sort();
        made.dedup();
        assert_eq!(made.len(), 8, "{made:?}");
        for dir in made {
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
        }
    }

    #[tokio::test]
    async fn the_next_second_is_a_name_of_its_own() {
        let rig = rig(false).await;
        let first = rig.back_up(NOW).await.unwrap();
        let next = rig.back_up(NOW + 1).await.unwrap();
        assert_eq!(first.file_name().unwrap(), STEM);
        assert_eq!(
            next.file_name().unwrap(),
            "fusenet-0.1.0-2027.01.15_08.00.01"
        );
    }
}

mod when_it_cannot_be_made {
    use super::*;

    #[tokio::test]
    async fn a_backup_cannot_publish_settings_that_exceed_the_restore_limit() {
        const LIMIT: usize = 16 * 1024 * 1024;
        let rig = rig(true).await;
        let mut comment = vec![b'x'; LIMIT + 1];
        comment[0] = b'#';
        for file in [rig.config(), rig.data().join("secrets.toml")] {
            let saved = std::fs::read(&file).unwrap();
            std::fs::write(&file, &comment).unwrap();
            assert!(rig.back_up(NOW).await.is_err(), "{file:?}");
            assert!(names(&rig.data().join("backups")).is_empty());
            std::fs::write(&file, saved).unwrap();
        }
        std::fs::write(rig.config(), &comment[..LIMIT]).unwrap();
        backup::verify(&rig.back_up(NOW).await.unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_backup_rejects_settings_or_local_secrets_the_server_cannot_open() {
        let rig = rig(true).await;
        std::fs::write(rig.config(), "[web]\nlisten = 'invalid'").unwrap();
        assert!(rig.back_up(NOW).await.is_err());
        std::fs::write(rig.config(), CONFIG).unwrap();
        std::fs::write(
            rig.data().join("secrets.toml"),
            "[web]\nunknown = 'sensitive'",
        )
        .unwrap();
        let failure = rig.back_up(NOW).await.unwrap_err();
        assert!(!failure.to_string().contains("sensitive"));
        assert!(names(&rig.data().join("backups")).is_empty());
    }

    const CHILD_DIR: &str = "FUSENET_TEST_INTERRUPTED_BACKUP";

    #[test]
    fn an_interrupted_settings_copy_never_marks_the_backup_complete() {
        use std::os::unix::process::ExitStatusExt;

        // The database fits. The last byte of the settings hits SIGXFSZ before the
        // server can clean up, leaving exactly what a restart would see.
        const LIMIT: usize = 4 * 1024 * 1024;
        let dir = TempDir::new("interrupted-backup");
        let mut settings = vec![b'x'; LIMIT + 1];
        settings[0] = b'#';
        std::fs::write(dir.path().join("config.toml"), settings).unwrap();
        let status = std::process::Command::new("prlimit")
            .arg("--core=0")
            .arg(format!("--fsize={LIMIT}"))
            .args(common::child_invocation(
                "backup::when_it_cannot_be_made::child_copies_the_settings",
            ))
            .env(CHILD_DIR, dir.path())
            .status()
            .unwrap();
        assert!(status.signal().is_some(), "child exited with {status}");
        let copy = dir.path().join("backups").join(STEM);
        assert!(copy.join("fusenet.db").is_file());
        assert!(
            std::fs::read_dir(&copy)
                .unwrap()
                .any(|entry| { entry.unwrap().metadata().unwrap().len() == LIMIT as u64 })
        );
        assert!(
            !copy.join("config.toml").exists(),
            "a truncated config.toml marks the backup complete"
        );
    }

    #[tokio::test]
    async fn child_copies_the_settings() {
        let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) else {
            return;
        };
        let store = Store::open(common::lock(&dir)).unwrap();
        backup::create(
            &store,
            &dir,
            &dir.join("config.toml"),
            Timestamp::from_secs(NOW),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn devices_cannot_stand_in_for_the_settings_or_local_secrets() {
        let rig = rig(false).await;
        let secrets = rig.data().join("secrets.toml");
        std::os::unix::fs::symlink("/dev/null", &secrets).unwrap();
        assert!(rig.back_up(NOW).await.is_err(), "device as secrets");
        std::fs::remove_file(secrets).unwrap();
        std::fs::remove_file(rig.config()).unwrap();
        std::os::unix::fs::symlink("/dev/null", rig.config()).unwrap();
        assert!(rig.back_up(NOW).await.is_err(), "device as settings");
        assert!(names(&rig.data().join("backups")).is_empty());
    }

    #[tokio::test]
    async fn a_broken_link_to_secrets_cannot_produce_an_incomplete_backup() {
        let rig = rig(false).await;
        let target = rig.data().join("private.toml");
        std::os::unix::fs::symlink(&target, rig.data().join("secrets.toml")).unwrap();
        let result = rig.back_up(NOW).await;
        assert!(matches!(result, Err(BackupError::Io { .. })), "{result:?}");
        assert!(names(&rig.data().join("backups")).is_empty());
        std::fs::write(&target, SECRETS).unwrap();
        let saved = rig.back_up(NOW).await.unwrap();
        assert_eq!(
            std::fs::read(saved.join("secrets.toml")).unwrap(),
            SECRETS.as_bytes()
        );
    }

    #[tokio::test]
    async fn a_missing_settings_file_fails_and_leaves_no_directory_behind() {
        let rig = rig(true).await;
        std::fs::remove_file(rig.config()).unwrap();
        let failed = rig.back_up(NOW).await;
        assert!(matches!(failed, Err(BackupError::Io { .. })), "{failed:?}");
        let backups = rig.data().join("backups");
        assert!(
            !backups.exists() || names(&backups).is_empty(),
            "a backup that did not finish is not left looking like one: {:?}",
            names(&backups)
        );
    }

    #[tokio::test]
    async fn a_data_directory_that_cannot_be_written_fails_and_the_store_goes_on() {
        if std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| out.stdout.trim_ascii() == b"0")
        {
            eprintln!("skipped: root can write a read-only directory");
            return;
        }
        let rig = rig(false).await;
        std::fs::set_permissions(rig.data(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = rig.back_up(NOW).await;
        // Restore the mode first, so the temp directory can be removed whatever the assertion says.
        std::fs::set_permissions(rig.data(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(failed, Err(BackupError::Io { .. })), "{failed:?}");
        assert!(!rig.data().join("backups").exists());
        assert_eq!(rig.store.queue(0, 10).await.unwrap().len(), 2);
        rig.back_up(NOW).await.unwrap();
    }

    #[tokio::test]
    async fn a_backups_directory_somebody_made_unwritable_is_closed_to_others_and_written_by_us() {
        let rig = rig(false).await;
        let backups = rig.data().join("backups");
        std::fs::create_dir(&backups).unwrap();
        std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o500)).unwrap();
        let made = rig.back_up(NOW).await.unwrap();
        assert_eq!(mode(&backups), 0o700, "its owner is the one who asked");
        assert!(made.join("fusenet.db").exists());
    }

    #[tokio::test]
    async fn a_backup_never_writes_through_a_link_or_chmods_its_target() {
        let rig = rig(true).await;
        let elsewhere = rig.data().join("unrelated");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, rig.data().join("backups")).unwrap();
        let result = rig.back_up(NOW).await;
        assert_eq!(mode(&elsewhere), 0o750);
        assert!(names(&elsewhere).is_empty());
        assert!(matches!(result, Err(BackupError::Io { .. })));
    }

    #[tokio::test]
    async fn a_file_where_the_backups_directory_goes_fails_and_the_file_stays() {
        let rig = rig(false).await;
        std::fs::write(rig.data().join("backups"), "not a directory").unwrap();
        let failed = rig.back_up(NOW).await;
        assert!(failed.is_err(), "{failed:?}");
        assert_eq!(
            std::fs::read_to_string(rig.data().join("backups")).unwrap(),
            "not a directory"
        );
    }

    #[tokio::test]
    async fn the_error_names_the_path_and_never_what_the_files_hold() {
        let rig = rig(true).await;
        std::fs::remove_file(rig.config()).unwrap();
        let text = format!("{0} {0:?}", rig.back_up(NOW).await.unwrap_err());
        assert!(text.contains("config.toml"), "{text}");
        for secret in [
            "0123456789abcdef0123456789abcdef",
            "feedfeedfeedfeedfeedfeedfeedfeed",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}
