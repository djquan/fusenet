//! Schema migrations. The database's `PRAGMA user_version` counts the migrations it has had; the
//! list below is in order, and migration N takes version N-1 to N.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::StoreError;
use super::files;
use crate::domain::Timestamp;

/// Every migration, oldest first. Never edit one that has shipped: add the next.
pub(super) const MIGRATIONS: &[&str] = &[
    include_str!("migrations/001_initial.sql"),
    include_str!("migrations/002_fetch_credential.sql"),
    include_str!("migrations/003_script_log.sql"),
    include_str!("migrations/004_app_remote_key.sql"),
    include_str!("migrations/005_indexer_hold_kind.sql"),
    include_str!("migrations/006_release_indexer_url.sql"),
    include_str!("migrations/007_session_credentials.sql"),
    include_str!("migrations/008_job_read_indexes.sql"),
    include_str!("migrations/009_grab_pruned.sql"),
    include_str!("migrations/010_failed_storage_kind.sql"),
    include_str!("migrations/011_series.sql"),
    include_str!("migrations/012_series_reads.sql"),
    include_str!("migrations/013_grab_release.sql"),
    include_str!("migrations/014_notifications.sql"),
    include_str!("migrations/015_upgrades.sql"),
    include_str!("migrations/016_movies.sql"),
    include_str!("migrations/017_numbering.sql"),
    include_str!("migrations/018_movie_placing.sql"),
    include_str!("migrations/019_series_titles.sql"),
    include_str!("migrations/020_file_placed.sql"),
    include_str!("migrations/021_reads.sql"),
    include_str!("migrations/022_seasons_asked.sql"),
    include_str!("migrations/023_availability.sql"),
    include_str!("migrations/024_movie_details.sql"),
    include_str!("migrations/025_movie_follows.sql"),
    include_str!("migrations/026_tags.sql"),
    include_str!("migrations/027_series_details.sql"),
    include_str!("migrations/028_series_scene.sql"),
    include_str!("migrations/029_release_delays.sql"),
    include_str!("migrations/030_library_roots.sql"),
    include_str!("migrations/031_release_profiles.sql"),
    include_str!("migrations/032_library_choices.sql"),
    include_str!("migrations/033_quota_days.sql"),
    include_str!("migrations/034_failure_attention.sql"),
    include_str!("migrations/035_activity.sql"),
    include_str!("migrations/036_rejected.sql"),
    include_str!("migrations/037_undo_upgrade.sql"),
    include_str!("migrations/038_undo_activity.sql"),
    include_str!("migrations/039_server_delivery.sql"),
    include_str!("migrations/040_manual_import.sql"),
    include_str!("migrations/041_recipient.sql"),
    include_str!("migrations/042_subtitles.sql"),
];

/// Check a snapshot against the objects its recorded version needs. Build
/// the reference from our own migrations in memory, never in the snapshot.
/// ALTER can rewrite table definitions. Compare columns for tables, and
/// check views and triggers verbatim before letting a restore run their SQL.
pub(crate) fn matches_schema(db: &Connection, version: usize) -> rusqlite::Result<bool> {
    let Some(migrations) = MIGRATIONS.get(..version).filter(|steps| !steps.is_empty()) else {
        return Ok(false);
    };
    let expected = Connection::open_in_memory()?;
    for sql in migrations {
        expected.execute_batch(sql)?;
    }
    const OBJECTS: &str = "SELECT type, name, tbl_name,
        CASE WHEN type IN ('view', 'trigger') THEN sql END
        FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY type, name";
    let mut objects = expected.prepare(OBJECTS)?;
    let mut found = db.prepare(OBJECTS)?;
    let mut rows = objects.query([])?;
    let mut actual = found.query([])?;
    while let Some(row) = rows.next()? {
        let Some(object) = actual.next()? else {
            return Ok(false);
        };
        for column in 0..4 {
            if row.get_ref(column)? != object.get_ref(column)? {
                return Ok(false);
            }
        }
        let kind: String = row.get(0)?;
        let name: String = row.get(1)?;
        if kind == "table" || kind == "view" {
            // Only identifiers from the embedded migrations enter this query.
            let sql = format!(r#"SELECT * FROM main."{name}" LIMIT 0"#);
            if expected
                .prepare(&sql)?
                .column_names()
                .ne(db.prepare(&sql)?.column_names())
            {
                return Ok(false);
            }
        }
    }
    Ok(actual.next()?.is_none())
}

/// Takes `conn`'s database to the version of the last of `migrations`, each step in its own
/// transaction with the version bump.
///
/// A database that already holds data (version 1 or more) gets a copy first, `VACUUM INTO` a
/// 0600 file in `backups`, and beside it the configured settings and any local secrets: this
/// version may write to those what an older one refuses. A database from a newer fusenet is refused and left as it is.
pub(super) fn migrate_keeping(
    conn: &mut Connection,
    migrations: &[&str],
    backups: &Path,
    settings: &[(&str, PathBuf)],
) -> Result<(), StoreError> {
    run(conn, migrations, |conn, found| {
        let backup = back_up(conn, backups, found, settings, Timestamp::now())?;
        tracing::info!(from = found, to = migrations.len(), backup = %backup.display(), "migrating the database");
        Ok(())
    })
}

/// The original is already a verified backup. Keep startup snapshots out
/// of the real backups folder when rehearsing a restore.
pub(super) fn upgrade_copy(conn: &mut Connection) -> Result<(), StoreError> {
    run(conn, MIGRATIONS, |_, _| Ok(()))
}

fn run(
    conn: &mut Connection,
    migrations: &[&str],
    before_upgrade: impl FnOnce(&Connection, u32) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let supported = u32::try_from(migrations.len()).unwrap_or(u32::MAX);
    if found > supported {
        return Err(StoreError::SchemaTooNew { found, supported });
    }
    if found == supported {
        return Ok(());
    }
    if found > 0 {
        before_upgrade(conn, found)?;
    }
    let pending = usize::try_from(found).unwrap_or(usize::MAX);
    for (index, sql) in migrations.iter().enumerate().skip(pending) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(index + 1).unwrap_or(i64::MAX),
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// The name a copy has until it is whole, so that one a kill cut short is never taken for a good one.
/// The next upgrade removes it.
const UNFINISHED: &str = "unfinished";

/// The store lock serializes upgrades. Reserve the same stem for all three files,
/// even after a restart between publishing the settings and the database.
fn unused_stem(dir: &Path, version: u32, now: Timestamp) -> io::Result<String> {
    let base = format!("fusenet-v{version}-{}", now.secs());
    'candidate: for n in 0..1000 {
        let stem = if n == 0 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        for suffix in ["db", "config.toml", "secrets.toml"] {
            match dir.join(format!("{stem}.{suffix}")).symlink_metadata() {
                Ok(meta) if !meta.is_dir() => continue 'candidate,
                Ok(_) => {} // A directory blocks publication and the upgrade must fail.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        return Ok(stem);
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// A consistent copy of the database and of the settings files, `fusenet-v13-<time>.db` and
/// `fusenet-v13-<time>.config.toml`, synced to disk before the migration changes anything. The
/// database's comes last, so one that is there has its settings beside it.
fn back_up(
    conn: &Connection,
    dir: &Path,
    version: u32,
    settings: &[(&str, PathBuf)],
    now: Timestamp,
) -> Result<PathBuf, StoreError> {
    files::prepare_private_dir(dir)?;
    if let Some(parent) = dir.parent().filter(|path| !path.as_os_str().is_empty()) {
        files::sync_dir(parent)?;
    }
    let stem = unused_stem(dir, version, now)?;
    let unfinished = dir.join(UNFINISHED);
    match fs::remove_file(&unfinished) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    for (name, file) in settings {
        let text = match *name {
            "secrets.toml" => match files::backup_secrets(file)? {
                Some(bytes) => bytes,
                None => continue,
            },
            _ => files::backup_settings(file)?,
        };
        let mut copy = files::create_new_private(&unfinished)?;
        copy.write_all(&text)?;
        copy.sync_all()?;
        fs::rename(&unfinished, dir.join(format!("{stem}.{name}")))?;
    }
    let path = dir.join(format!("{stem}.db"));
    copy_into(conn, &unfinished)?;
    // Persist the settings names before the database name can mark this set complete.
    files::sync_dir(dir)?;
    fs::rename(&unfinished, &path)?;
    files::sync_dir(dir)?;
    Ok(path)
}

/// A copy of the database in a new file at `path`, made `VACUUM INTO` a file created empty with
/// mode 0600, so it is private from the first byte. The copy is one transaction's view of the
/// database, and `conn` may be read-only. The file is synced; its directory is the caller's.
pub(super) fn copy_into(conn: &Connection, path: &Path) -> Result<(), StoreError> {
    files::create_new_private(path)?;
    let target = path.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the backup path is not UTF-8",
        )
    })?;
    conn.execute("VACUUM INTO ?1", [target])?;
    files::sync_dir(path)?;
    Ok(())
}

/// [`migrate_keeping`] of a database with no settings beside it.
#[cfg(test)]
pub(super) fn migrate(
    conn: &mut Connection,
    migrations: &[&str],
    backups: &Path,
) -> Result<(), StoreError> {
    migrate_keeping(conn, migrations, backups, &[])
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, StatementStatus};

    use super::super::testing::TempDir;
    use super::*;

    fn names(conn: &Connection, kind: &str) -> Vec<String> {
        let mut statement = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = ?1 \
                 AND name NOT LIKE 'sqlite_autoindex%' ORDER BY name",
            )
            .unwrap();
        statement
            .query_map([kind], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn version(conn: &Connection) -> u32 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn each_migration_file_is_listed_at_the_place_its_number_says() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store/migrations");
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(files.len(), MIGRATIONS.len(), "{files:?}");
        for (index, (file, listed)) in files.iter().zip(MIGRATIONS).enumerate() {
            assert!(
                file.starts_with(&format!("{:03}_", index + 1)) && file.ends_with(".sql"),
                "{file} is file {} of the folder",
                index + 1
            );
            assert_eq!(
                std::fs::read_to_string(dir.join(file)).unwrap(),
                *listed,
                "{file} is migration {} of the list",
                index + 1
            );
        }
    }

    #[test]
    fn an_empty_database_is_taken_to_the_latest_version_with_every_table() {
        let dir = TempDir::new("migrate-empty");
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, MIGRATIONS, &dir.path().join("backups")).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len() as u32);
        assert_eq!(
            names(&conn, "table"),
            [
                "app_remote",
                "episode",
                "grab",
                "grab_pruned",
                "indexer_event",
                "indexer_state",
                "job",
                "library_root",
                "manual_import",
                "meta",
                "movie",
                "movie_block",
                "movie_follow",
                "movie_grab",
                "movie_member",
                "movie_search",
                "movie_watchlist",
                "notice_event",
                "notice_message",
                "notice_subscription",
                "release",
                "release_profile",
                "replaced_file",
                "series",
                "series_asked",
                "series_block",
                "series_grab",
                "series_grab_episode",
                "series_scene",
                "series_search",
                "series_title",
                "server_day",
                "session",
                "sqlite_sequence",
                "undo_activity",
                "upgrade",
                "warning"
            ]
        );
        assert_eq!(
            names(&conn, "index"),
            [
                "episode_airs",
                "episode_arrived",
                "episode_file",
                "episode_missing",
                "episode_replace",
                "grab_at",
                "grab_content",
                "grab_release",
                "indexer_event_at",
                "indexer_event_window",
                "job_attention",
                "job_content",
                "job_finished",
                "job_history",
                "job_name",
                "job_queue",
                "job_release",
                "job_target",
                "manual_pending",
                "movie_arrived",
                "movie_file",
                "movie_folder",
                "movie_grab_live",
                "movie_grab_movie",
                "movie_member_due",
                "movie_missing",
                "movie_replace",
                "movie_search_history",
                "movie_search_once",
                "notice_event_told",
                "notice_event_waiting",
                "notice_message_due",
                "notice_message_last",
                "release_seen",
                "series_folder",
                "series_grab_episode_episode",
                "series_grab_live",
                "series_grab_series",
                "series_search_episode",
                "series_search_once",
                "series_search_series",
                "server_day_period",
                "undo_activity_episode",
                "undo_activity_movie",
                "upgrade_episode",
                "upgrade_movie"
            ]
        );
        assert!(
            !dir.path().join("backups").exists(),
            "a database with nothing in it has nothing to back up"
        );
    }

    fn job_row(columns: &str, values: &str) -> String {
        format!(
            "INSERT INTO job (nzo_id, name, priority, position, pp, source, added, {columns}) \
             VALUES ('SABnzbd_nzo_aaaaaaaa', 'n', 0, 1, 3, 'upload', 1, {values})"
        )
    }

    #[test]
    fn upgrading_resolves_replacements_but_reading_history_was_never_a_dismissal() {
        let dir = TempDir::new("migrate-failures");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &MIGRATIONS[..33], &backups).unwrap();
        let job = job_row("phase, outcome, finished", "'finished', 'failed', 10");
        conn.execute(&job, []).unwrap();
        conn.execute(&job.replace("aaaaaaaa", "bbbbbbbb"), [])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO meta VALUES ('failed_seen', CAST('1:10' AS BLOB));
             INSERT INTO movie (id,tmdb,title,status,folder,resolution,monitored,added,file,file_at,file_placed)
               VALUES (1,1,'Film','Released','Film','any',1,1,'replacement',11,1);
             INSERT INTO movie_grab (nzo_id,movie,indexer,guid,title,quality,grabbed,settled,outcome)
               VALUES ('SABnzbd_nzo_bbbbbbbb',1,1,'b','Film','720p',1,10,'failed');",
        ).unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let dismissed = || {
            conn.prepare("SELECT dismissed_failure FROM job ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get::<_, Option<i64>>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(dismissed(), [None, Some(10)]);
        conn.execute_batch(
            "UPDATE job SET phase='grabbing', outcome=NULL, finished=NULL WHERE id=2;
             UPDATE job SET phase='finished', outcome='failed', finished=10 WHERE id=2;",
        )
        .unwrap();
        assert_eq!(
            dismissed(),
            [None, None],
            "a new failure in the same second"
        );
    }

    #[test]
    fn the_job_table_refuses_the_states_the_plan_rules_out() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        let dir = TempDir::new("migrate-checks");
        migrate(&mut conn, MIGRATIONS, dir.path()).unwrap();
        let hash = "x'00000000000000000000000000000000000000000000000000000000000000ff'";
        let legal = [
            job_row("phase", "'grabbing'"),
            job_row("phase, content, folder", &format!("'waiting', {hash}, 'f'")),
            job_row(
                "phase, content, folder, hold",
                &format!("'held', {hash}, 'f', 'disk'"),
            ),
            job_row(
                "phase, content, folder, post_step",
                &format!("'active', {hash}, 'f', 'moving'"),
            ),
            job_row(
                "phase, outcome, content, folder, storage",
                &format!("'finished', 'completed', {hash}, 'f', '/s'"),
            ),
            job_row(
                "phase, outcome, journal_untrusted",
                "'finished', 'failed', 1",
            ),
        ];
        for sql in &legal {
            conn.execute("DELETE FROM job", []).unwrap();
            conn.execute(sql, [])
                .unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
        let illegal = [
            (
                "a finished job with no outcome",
                job_row("phase", "'finished'"),
            ),
            (
                "an outcome on a job that is not finished",
                job_row("phase, outcome", "'waiting', 'failed'"),
            ),
            (
                "a grabbing job with a content hash",
                job_row("phase, content", &format!("'grabbing', {hash}")),
            ),
            (
                "a waiting job with no content",
                job_row("phase, folder", "'waiting', 'f'"),
            ),
            (
                "a waiting job with no folder",
                job_row("phase, content", &format!("'waiting', {hash}")),
            ),
            (
                "a held job with no cause",
                job_row("phase, content, folder", &format!("'held', {hash}, 'f'")),
            ),
            (
                "a cause on a job that is not held",
                job_row(
                    "phase, content, folder, hold",
                    &format!("'waiting', {hash}, 'f', 'disk'"),
                ),
            ),
            (
                "a cause nobody wrote",
                job_row(
                    "phase, content, folder, hold",
                    &format!("'held', {hash}, 'f', 'tired'"),
                ),
            ),
            (
                "a server step on a job that is not active",
                job_row(
                    "phase, content, folder, post_step",
                    &format!("'waiting', {hash}, 'f', 'moving'"),
                ),
            ),
            (
                "a completed job with no storage",
                job_row(
                    "phase, outcome, content, folder",
                    &format!("'finished', 'completed', {hash}, 'f'"),
                ),
            ),
            (
                "an untrusted journal on a job that did not fail",
                job_row(
                    "phase, outcome, content, folder, storage, journal_untrusted",
                    &format!("'finished', 'completed', {hash}, 'f', '/s', 1"),
                ),
            ),
            ("a phase nobody wrote", job_row("phase", "'sleeping'")),
        ];
        for (what, sql) in illegal {
            conn.execute("DELETE FROM job", []).unwrap();
            assert!(conn.execute(&sql, []).is_err(), "the table took {what}");
        }
    }

    #[test]
    fn a_link_that_was_being_fetched_before_the_key_was_kept_is_fetched_as_the_nzb_key() {
        let dir = TempDir::new("migrate-credential");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &MIGRATIONS[..1], &backups).unwrap();
        let hash = "x'00000000000000000000000000000000000000000000000000000000000000ff'";
        let grabbing = job_row(
            "phase, fetch_url, grab_attempts, next_try",
            "'grabbing', 'http://x.test/a.nzb', 1, 9",
        );
        let waiting = job_row(
            "phase, content, output_dir, folder",
            &format!("'waiting', {hash}, '/o', 'f'"),
        )
        .replace("aaaaaaaa", "bbbbbbbb");
        for sql in [grabbing, waiting] {
            conn.execute(&sql, []).unwrap();
        }
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let credentials: Vec<(String, Option<String>)> = conn
            .prepare("SELECT phase, fetch_credential FROM job ORDER BY phase")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            credentials,
            [
                ("grabbing".to_owned(), Some("nzb".to_owned())),
                ("waiting".to_owned(), None)
            ]
        );
        assert!(
            conn.execute(
                "UPDATE job SET fetch_credential = 'root' WHERE phase = 'grabbing'",
                []
            )
            .is_err(),
            "the column holds the two keys and nothing else"
        );
    }

    #[test]
    fn a_failed_jobs_storage_kept_before_its_kind_was_is_its_published_folder_or_the_engines() {
        let dir = TempDir::new("migrate-storage-kind");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &MIGRATIONS[..5], &backups).unwrap();
        let hash = "x'00000000000000000000000000000000000000000000000000000000000000ff'";
        let failed = |id: &str, output_dir: &str, storage: &str| {
            job_row(
                "phase, outcome, content, output_dir, folder, storage",
                &format!("'finished', 'failed', {hash}, '{output_dir}', 'Show', {storage}"),
            )
            .replace("aaaaaaaa", id)
        };
        for sql in [
            failed("aaaaaaa1", "/data/complete/tv", "'/data/complete/tv/Show'"),
            failed("aaaaaaa2", "/data/complete/tv/", "'/data/complete/tv/Show'"),
            failed("aaaaaaa3", "/data/complete/tv", "'/data/incomplete/00ff'"),
            failed("aaaaaaa4", "/data/complete/tv", "NULL"),
            job_row(
                "phase, outcome, content, output_dir, folder, storage",
                &format!("'finished', 'completed', {hash}, '/o', 'Show', '/o/Show'"),
            )
            .replace("aaaaaaaa", "aaaaaaa5"),
        ] {
            conn.execute(&sql, []).unwrap();
        }
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let kinds: Vec<Option<String>> = conn
            .prepare("SELECT storage_kind FROM job ORDER BY nzo_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let kind = |text: &str| Some(text.to_owned());
        assert_eq!(
            kinds,
            [
                kind("published"),
                kind("published"),
                kind("work"),
                None,
                None
            ]
        );
        assert!(
            conn.execute("UPDATE job SET storage_kind = 'mine'", [])
                .is_err(),
            "the column holds the two kinds and nothing else"
        );
    }

    /// 017 has every show read from TVmaze again. They are due one a minute, and none later than it
    /// would have been.
    #[test]
    fn the_shows_that_are_here_are_read_again_one_after_the_other() {
        for (shows, apart) in [(1, 60), (30, 60), (1_440, 30)] {
            let dir = TempDir::new("migrate-spread");
            let backups = dir.path().join("backups");
            let mut conn = Connection::open(dir.path().join("db")).unwrap();
            migrate(&mut conn, &MIGRATIONS[..13], &backups).unwrap();
            for id in 1..=shows {
                conn.execute(
                    "INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, \
                       added, refreshed) VALUES (?1, ?1, 'Show', 'Ended', 'Show ' || ?1, 'any', 1, 1, 5)",
                    [id],
                )
                .unwrap();
            }
            migrate(&mut conn, MIGRATIONS, &backups).unwrap();
            let now: i64 = conn
                .query_row("SELECT CAST(strftime('%s', 'now') AS INTEGER)", [], |row| {
                    row.get(0)
                })
                .unwrap();
            let read: Vec<i64> = conn
                .prepare("SELECT refreshed FROM series ORDER BY id")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let due = |at: i64| at + 12 * 3_600;
            assert!(due(read[0]) <= now, "the first is due now");
            assert!(
                read.windows(2).all(|two| two[1] - two[0] == apart),
                "{shows}"
            );
            assert!(due(read[read.len() - 1]) < now + 12 * 3_600);
        }
    }

    #[test]
    fn a_hold_kept_before_its_kind_was_gets_the_kind_that_version_meant_and_every_row_stays() {
        let dir = TempDir::new("migrate-hold-kind");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &MIGRATIONS[..4], &backups).unwrap();
        conn.execute_batch(
            "INSERT INTO indexer_state (indexer_id, caps, failures, disabled_until, last_error) \
             VALUES (1, x'01', 0, 9223372036854775807, 'Incorrect user credentials'), \
                    (2, NULL, 2, 1700000900, 'HTTP 503'), \
                    (3, NULL, 0, 1700003600, 'error 500: Request limit reached'), \
                    (4, x'04', 0, NULL, NULL);",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        type Row = (i64, i64, Option<i64>, Option<String>, Option<String>);
        let read = |conn: &Connection| -> Vec<Row> {
            conn.prepare(
                "SELECT indexer_id, failures, disabled_until, hold_kind, last_error \
                 FROM indexer_state ORDER BY indexer_id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
        let rows = read(&conn);
        let kinds: Vec<(i64, Option<&str>)> =
            rows.iter().map(|row| (row.0, row.3.as_deref())).collect();
        assert_eq!(
            kinds,
            [
                (1, Some("auth")),
                (2, Some("backoff")),
                (3, Some("limit")),
                (4, None)
            ]
        );
        assert_eq!(rows[1].2, Some(1_700_000_900), "the times are kept");
        assert_eq!(
            rows[2].4.as_deref(),
            Some("error 500: Request limit reached")
        );
        let caps: Vec<Option<Vec<u8>>> = conn
            .prepare("SELECT caps FROM indexer_state ORDER BY indexer_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(caps, [Some(vec![1]), None, None, Some(vec![4])]);

        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        assert_eq!(read(&conn), rows, "a second run changes nothing");
        assert!(
            conn.execute(
                "UPDATE indexer_state SET hold_kind = 'paused' WHERE indexer_id = 2",
                []
            )
            .is_err(),
            "the column holds the three kinds and nothing else"
        );
    }

    #[test]
    fn the_indexes_of_the_reads_of_jobs_are_built_over_the_jobs_a_version_5_store_holds() {
        let dir = TempDir::new("migrate-job-reads");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &MIGRATIONS[..5], &backups).unwrap();
        conn.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300) \
             INSERT INTO job (nzo_id, content, name, output_dir, folder, category, priority, \
             position, pp, source, added, phase, outcome, storage, finished, archived) \
             SELECT printf('SABnzbd_nzo_%08d', i), randomblob(32), 'Show.' || i, '/o', \
             'f' || i, 'tv', 0, i, 3, 'upload', i, 'finished', \
             CASE WHEN i % 3 = 0 THEN 'failed' ELSE 'completed' END, '/o/f' || i, i, \
             i % 10 = 0 FROM n",
            [],
        )
        .unwrap();
        conn.execute(
            &job_row(
                "phase, content, output_dir, folder",
                "'waiting', randomblob(32), '/o', 'w'",
            ),
            [],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO release (id, indexer_id, guid, title, upstream_url, last_seen) \
             VALUES (7, 1, 'g', 'Show.7', 'http://x.example/get', 1); \
             UPDATE job SET release_id = 7 WHERE name = 'Show.7';",
        )
        .unwrap();

        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len() as u32);
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM job"), 301, "every row stays");
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM job INDEXED BY job_finished \
                 WHERE phase = 'finished' AND archived = 0 AND outcome = 'failed'"
            ),
            90,
            "the index holds the finished jobs that were there"
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM job INDEXED BY job_name WHERE name = 'SHOW.7' COLLATE NOCASE"
            ),
            1
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM job INDEXED BY job_release WHERE release_id = 7"),
            1
        );
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok");
    }

    /// A grab outlives its release, so each release the prune deletes has its grabs looked up to
    /// forget it.
    #[test]
    fn deleting_releases_finds_the_grabs_of_each_in_a_version_12_store_without_reading_them_all() {
        let dir = TempDir::new("migrate-grab-release");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&mut conn, &MIGRATIONS[..12], &backups).unwrap();
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300) \
             INSERT INTO release (id, indexer_id, guid, title, upstream_url, last_seen) \
             SELECT i, 1, 'g' || i, 't', 'http://x.example/get', i FROM n; \
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000) \
             INSERT INTO grab (release_id, indexer_id, at, origin, ok) \
             SELECT 1 + i % 300, 1, i, 'ui', 1 FROM n;",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();

        let mut delete = conn
            .prepare("DELETE FROM release WHERE last_seen <= 200")
            .unwrap();
        assert_eq!(delete.execute([]).unwrap(), 200);
        let read = delete.get_status(StatementStatus::FullscanStep);
        assert!(read <= 300, "{read} rows read one by one for 300 releases");
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM grab"), 1000, "every grab stays");
        assert_eq!(
            count("SELECT COUNT(*) FROM grab WHERE release_id <= 200"),
            0,
            "and names no release that is gone"
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM grab WHERE release_id IS NULL"),
            i64::from((1..=1000).filter(|i| i % 300 < 200).count() as u32)
        );
    }

    #[test]
    fn the_series_tables_are_added_to_a_version_10_store_and_keep_the_rows_of_a_show_together() {
        let dir = TempDir::new("migrate-series");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&mut conn, &MIGRATIONS[..10], &backups).unwrap();
        conn.execute(&job_row("phase", "'grabbing'"), []).unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        };
        assert_eq!(count("job"), 1, "what the store held stays");
        assert_eq!(count("series"), 0);

        conn.execute_batch(
            "INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, added) \
               VALUES (1, 10, 'A', 'Running', 'A (2020)', 'any', 1, 1), \
                      (2, 20, 'B', 'Running', 'B (2020)', 'any', 1, 1); \
             INSERT INTO episode (id, series, tvmaze, season, number, title, monitored) \
               VALUES (1, 1, 100, 1, 1, 'x', 1), (2, 2, 200, 1, 1, 'y', 1); \
             INSERT INTO series_grab (nzo_id, series, indexer, guid, title, quality, grabbed) \
               VALUES ('SABnzbd_nzo_aaaaaaaa', 1, 3, 'g', 't', '720p', 1); \
             INSERT INTO series_grab_episode (nzo_id, episode) VALUES ('SABnzbd_nzo_aaaaaaaa', 1); \
             INSERT INTO series_block (series, title, reason, blocked) VALUES (1, 't', 'r', 1); \
             INSERT INTO series_scene (series, mapping) VALUES (1, 'S02E02 = S01E01'); \
             INSERT INTO series_search (series, season, episode, asked) \
               VALUES (1, NULL, NULL, 1), (1, 1, NULL, 1), (1, NULL, 1, 1);",
        )
        .unwrap();
        conn.execute("DELETE FROM series WHERE id = 1", []).unwrap();
        for table in [
            "episode",
            "series_grab",
            "series_grab_episode",
            "series_block",
            "series_scene",
            "series_search",
            "series_title",
        ] {
            assert_eq!(
                count(table),
                i64::from(table == "episode"),
                "{table}: a removed show leaves only the other's episode"
            );
        }
        assert_eq!(count("series"), 1);
        assert_eq!(count("job"), 1, "and no job");
    }

    #[test]
    fn the_series_tables_refuse_what_the_plan_rules_out() {
        let dir = TempDir::new("migrate-series-checks");
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&mut conn, MIGRATIONS, &dir.path().join("backups")).unwrap();
        let series = "INSERT INTO series (id, tvmaze, title, status, folder, resolution, \
                      monitored, added) VALUES";
        conn.execute(
            &format!("{series} (1, 10, 'A', 'Running', 'A (2020)', 'any', 1, 1)"),
            [],
        )
        .unwrap();
        let refused = |sql: &str| conn.execute(sql, []).is_err();
        assert!(
            refused(&format!(
                "{series} (2, 10, 'B', 'Running', 'B', 'any', 1, 1)"
            )),
            "one row for each TVmaze show"
        );
        assert!(
            refused(&format!(
                "{series} (3, 30, 'B', 'Running', 'a (2020)', 'any', 1, 1)"
            )),
            "one row for each folder, in any case"
        );
        assert!(
            refused(&format!(
                "{series} (4, 40, 'B', 'Running', 'B', 'any', 2, 1)"
            )),
            "monitored is 0 or 1"
        );
        let episode = "INSERT INTO episode (series, tvmaze, season, number, title, monitored) \
                       VALUES";
        conn.execute(&format!("{episode} (1, 100, 1, 1, 'x', 1)"), [])
            .unwrap();
        assert!(
            refused(&format!("{episode} (1, 101, 1, 1, 'y', 1)")),
            "one row for each place"
        );
        assert!(
            refused(&format!("{episode} (1, 100, 1, 2, 'y', 1)")),
            "one for each TVmaze episode"
        );
        assert!(
            refused(&format!("{episode} (9, 102, 1, 3, 'y', 1)")),
            "of a show that is there"
        );
        assert!(refused(&format!("{episode} (1, 103, 1, 3, 'y', 7)")));
        let search = "INSERT INTO series_search (series, season, episode, asked) VALUES";
        assert!(
            refused(&format!("{search} (1, 1, 1, 1)")),
            "a search is of a season or of an episode"
        );
        conn.execute(&format!("{search} (1, NULL, NULL, 1)"), [])
            .unwrap();
        assert!(
            refused(&format!("{search} (1, NULL, NULL, 2)")),
            "and waits once"
        );
        conn.execute(&format!("{search} (1, 1, NULL, 1)"), [])
            .unwrap();
        conn.execute(&format!("{search} (1, NULL, 1, 1)"), [])
            .unwrap();
        assert!(refused(&format!("{search} (1, NULL, 1, 9)")));
    }

    /// A file from before says which release it came from and when, so that Replace can block that
    /// release, and has no first time, so that nothing upgrades it by itself.
    #[test]
    fn the_files_a_version_13_store_holds_get_the_release_they_came_from_and_no_window() {
        let dir = TempDir::new("migrate-upgrades");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &MIGRATIONS[..13], &backups).unwrap();
        conn.execute_batch(
            "INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, added, \
               refreshed) VALUES (1, 10, 'Show', 'Running', 'Show', '1080p', 1, 1, 9);
             INSERT INTO episode (id, series, tvmaze, season, number, title, monitored, file) \
               VALUES (1, 1, 11, 1, 1, 'One', 1, 'a.mkv'), (2, 1, 12, 1, 2, 'Two', 1, NULL), \
                      (3, 1, 13, 1, 3, 'Three', 1, 'found.mkv');
             INSERT INTO series_grab (nzo_id, series, indexer, guid, title, quality, grabbed, \
               settled, outcome) VALUES \
               ('a', 1, 1, 'g', 'Failed', '720p', 1, 2, 'failed: incomplete'), \
               ('b', 1, 1, 'g', 'Pack', '720p', 3, 4, 'no video for S01E02');
             INSERT INTO series_grab_episode VALUES ('a', 1), ('b', 1), ('b', 2);",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        type Row = (Option<String>, Option<i64>, Option<i64>, i64);
        let rows: Vec<Row> = conn
            .prepare(
                "SELECT file_release, file_at, file_first, file_revision FROM episode ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let none = (None, None, None, 1);
        assert_eq!(
            rows,
            [(Some("Pack".into()), Some(4), None, 1), none.clone(), none]
        );
        let (upgrade, refreshed): (bool, Option<i64>) = conn
            .query_row("SELECT upgrade, refreshed FROM series", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert!(!upgrade, "off for everything watched");
        let now: i64 = conn
            .query_row("SELECT CAST(strftime('%s', 'now') AS INTEGER)", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(
            refreshed.unwrap() <= now - 12 * 3_600,
            "due now, for the days its episodes air"
        );
    }

    /// A file that has a first time is one fusenet placed since it writes that down. Every other may be a
    /// person's, a release it is said to be of or not.
    #[test]
    fn of_the_files_a_version_19_store_holds_only_those_with_a_first_time_are_fusenets() {
        let dir = TempDir::new("migrate-placed");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &MIGRATIONS[..19], &backups).unwrap();
        conn.execute_batch(
            "INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, added) \
               VALUES (1, 10, 'Show', 'Running', 'Show', '1080p', 1, 1);
             INSERT INTO episode (id, series, tvmaze, season, number, title, monitored, file, \
               file_release, file_first) VALUES \
               (1, 1, 11, 1, 1, 'One', 1, 'a.mkv', 'Old', NULL), \
               (2, 1, 12, 1, 2, 'Two', 1, 'b.mkv', NULL, NULL), \
               (3, 1, 13, 1, 3, 'Three', 1, 'c.mkv', 'New', 5), \
               (4, 1, 14, 1, 4, 'Four', 1, NULL, NULL, NULL);
             INSERT INTO movie (id, tmdb, title, status, folder, resolution, monitored, added, file, \
               file_release, file_first) VALUES \
               (1, 21, 'One', 'Released', 'One', 'any', 1, 1, 'a.mkv', 'Old', NULL), \
               (2, 22, 'Two', 'Released', 'Two', 'any', 1, 1, 'b.mkv', 'New', 5);",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let placed = |table: &str| -> Vec<bool> {
            conn.prepare(&format!("SELECT file_placed FROM {table} ORDER BY id"))
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(placed("episode"), [false, false, true, false]);
        assert_eq!(placed("movie"), [false, true]);
    }

    #[test]
    fn the_indexes_of_the_repeated_reads_are_built_over_what_a_version_20_store_holds() {
        let dir = TempDir::new("migrate-reads");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &MIGRATIONS[..20], &backups).unwrap();
        conn.execute_batch(
            "INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, added) \
               VALUES (1, 10, 'Show', 'Running', 'Show', '1080p', 1, 1);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300) \
             INSERT INTO episode (series, tvmaze, season, number, title, monitored, file, replace_asked) \
               SELECT 1, i, 1, i, 'x', 1, 'a.mkv', CASE WHEN i % 100 = 0 THEN i END FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300) \
             INSERT INTO movie (tmdb, title, status, folder, resolution, monitored, added, file, replace_asked) \
               SELECT i, 'x', 'Released', 'x' || i, 'any', i % 2, 1, CASE WHEN i > 40 THEN 'a.mkv' END, \
                 CASE WHEN i % 60 = 0 THEN i END FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000) \
             INSERT INTO indexer_event (indexer_id, at, kind, ok) SELECT i % 5, i, 'rss', 1 FROM n;",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        for (held, count) in [
            (
                "episode INDEXED BY episode_replace WHERE replace_asked IS NOT NULL",
                3,
            ),
            (
                "movie INDEXED BY movie_replace WHERE replace_asked IS NOT NULL",
                5,
            ),
            (
                "movie INDEXED BY movie_missing WHERE file IS NULL AND monitored = 1",
                20,
            ),
            (
                "indexer_event INDEXED BY indexer_event_at WHERE at > 1000",
                2_000,
            ),
        ] {
            let found: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {held}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(found, count, "{held}");
        }
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        // The prune of every hour, which holds the writer.
        let mut prune = conn
            .prepare("DELETE FROM indexer_event WHERE at < 11")
            .unwrap();
        assert_eq!(prune.execute([]).unwrap(), 10);
        let read = prune.get_status(StatementStatus::VmStep);
        assert!(read < 1_000, "{read} steps to delete 10 of 3,000 events");
    }

    /// A supervisor starts the server again in the second it was killed in, in the middle of the copy.
    #[test]
    fn an_upgrade_goes_on_after_one_that_was_killed_in_the_same_second() {
        let dir = TempDir::new("migrate-killed");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &MIGRATIONS[..20], &backups).unwrap();
        std::fs::create_dir_all(&backups).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        for second in 0..60 {
            let half = format!("fusenet-v20-{}.db", now.as_secs() + second);
            std::fs::write(backups.join(half), b"half").unwrap();
        }
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
    }

    /// Whoever goes back to an older version takes the newest copy that has a good name.
    #[test]
    fn a_copy_that_was_cut_short_has_no_good_name_and_goes_with_the_next_upgrade() {
        let dir = TempDir::new("migrate-cut-short");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &MIGRATIONS[..20], &backups).unwrap();
        // A folder that is not empty stands where the copy goes: it is begun and cannot be kept.
        let now = Timestamp::now().secs();
        for second in 0..60 {
            let taken = backups.join(format!("fusenet-v20-{}.db", now + second));
            std::fs::create_dir_all(taken.join("x")).unwrap();
        }
        migrate(&mut conn, MIGRATIONS, &backups).unwrap_err();
        assert_eq!(version(&conn), 20, "nothing changes without a copy");
        let unfinished = backups.join(UNFINISHED);
        assert!(unfinished.is_file());
        for second in 0..60 {
            let taken = backups.join(format!("fusenet-v20-{}.db", now + second));
            std::fs::remove_dir_all(taken).unwrap();
        }
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let kept: Vec<_> = std::fs::read_dir(&backups)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(version(&Connection::open(&kept[0]).unwrap()), 20);
    }

    #[test]
    fn a_current_database_is_left_alone_and_gets_no_backup() {
        let dir = TempDir::new("migrate-reopen");
        let db = dir.path().join("db");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(&db).unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        conn.execute("INSERT INTO meta (key, value) VALUES ('k', x'01')", [])
            .unwrap();
        let before = names(&conn, "table");
        drop(conn);

        let mut conn = Connection::open(&db).unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        assert_eq!(names(&conn, "table"), before);
        assert_eq!(version(&conn), MIGRATIONS.len() as u32);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM meta", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, 1);
        assert!(!backups.exists());
    }

    #[test]
    fn a_database_from_a_newer_fusenet_is_refused_and_left_alone() {
        let dir = TempDir::new("migrate-newer");
        let db = dir.path().join("db");
        let mut conn = Connection::open(&db).unwrap();
        let newer = MIGRATIONS.len() as u32 + 1;
        conn.pragma_update(None, "user_version", newer).unwrap();
        let error = migrate(&mut conn, MIGRATIONS, &dir.path().join("backups")).unwrap_err();
        assert!(
            matches!(error, StoreError::SchemaTooNew { found, supported } if found == newer && supported == MIGRATIONS.len() as u32),
            "{error:?}"
        );
        assert_eq!(version(&conn), newer);
        assert!(names(&conn, "table").is_empty());
        assert!(!dir.path().join("backups").exists());
    }

    const V1: &str = "CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1);";
    const V2: &str = "ALTER TABLE t ADD COLUMN b INTEGER; UPDATE t SET b = a + 1;";

    #[test]
    fn an_upgrade_stops_if_the_servers_settings_disappear_before_the_copy() {
        let dir = TempDir::new("migrate-missing-settings");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &[V1], &backups).unwrap();
        let config = dir.path().join("custom.toml");
        let settings = [("config.toml", config.clone())];
        let attempt = migrate_keeping(&mut conn, &[V1, V2], &backups, &settings);
        assert_eq!(
            version(&conn),
            1,
            "the schema changed without a settings backup"
        );
        assert!(matches!(attempt, Err(StoreError::Io(_))));
        fs::write(&config, b"[web]\n").unwrap();
        migrate_keeping(&mut conn, &[V1, V2], &backups, &settings).unwrap();
        assert_eq!(version(&conn), 2);
    }

    #[test]
    fn an_upgrade_refuses_a_link_before_touching_any_previous_files() {
        let dir = TempDir::new("migrate-link");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join(UNFINISHED), b"keep").unwrap();
        std::os::unix::fs::symlink(&other, &backups).unwrap();
        migrate(&mut conn, &[V1], &backups).unwrap();
        assert!(migrate(&mut conn, &[V1, V2], &backups).is_err());
        assert_eq!(version(&conn), 1);
        assert_eq!(fs::read(other.join(UNFINISHED)).unwrap(), b"keep");
    }

    #[test]
    fn a_second_upgrade_in_one_second_preserves_the_first_snapshot() {
        let dir = TempDir::new("migrate-twice");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        let backups = dir.path().join("backups");
        migrate(&mut conn, &[V1], &backups).unwrap();
        let now = Timestamp::from_secs(123);
        let first = back_up(&conn, &backups, 1, &[], now).unwrap();
        conn.execute("UPDATE t SET a = 2", []).unwrap();
        let second = back_up(&conn, &backups, 1, &[], now).unwrap();
        let value = |path| {
            Connection::open(path)
                .unwrap()
                .query_row("SELECT a FROM t", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(value(first), 1);
        assert_eq!(value(second), 2);
    }

    #[test]
    fn an_upgrade_copies_the_old_database_into_a_private_backup_first() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("migrate-upgrade");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &[V1], &backups).unwrap();
        assert!(!backups.exists(), "version 0 held nothing to lose");

        migrate(&mut conn, &[V1, V2], &backups).unwrap();
        assert_eq!(version(&conn), 2);
        let b: i64 = conn
            .query_row("SELECT b FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(b, 2);

        let found: Vec<_> = std::fs::read_dir(&backups)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&backups), 0o700);
        assert_eq!(mode(&found[0]), 0o600);
        let name = found[0].file_name().unwrap().to_string_lossy();
        assert!(
            name.starts_with("fusenet-v1-") && name.ends_with(".db"),
            "{name}"
        );

        let old = Connection::open(&found[0]).unwrap();
        assert_eq!(version(&old), 1, "the copy is the database as it was");
        let a: i64 = old
            .query_row("SELECT a FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(a, 1);
        assert!(
            old.prepare("SELECT b FROM t").is_err(),
            "the copy predates the new column"
        );
    }

    #[test]
    fn a_failing_migration_undoes_itself_alone_and_keeps_the_ones_before_it() {
        let dir = TempDir::new("migrate-failure");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &[V1], &backups).unwrap();

        let bad = "CREATE TABLE half (x); INSERT INTO nowhere VALUES (1);";
        let error = migrate(&mut conn, &[V1, V2, bad], &backups).unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
        assert_eq!(version(&conn), 2, "V2 committed on its own");
        assert!(!names(&conn, "table").contains(&"half".to_owned()));
        assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 1);
    }

    #[test]
    fn a_backups_dir_an_older_run_left_looser_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("migrate-backups-mode");
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut conn = Connection::open(dir.path().join("db")).unwrap();
        migrate(&mut conn, &[V1], &backups).unwrap();
        migrate(&mut conn, &[V1, V2], &backups).unwrap();
        let mode = std::fs::metadata(&backups).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}
