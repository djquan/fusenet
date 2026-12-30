//! A file that gives way, on real folders with a real store: what is moved and removed, and every
//! file that is not.

use std::os::unix::fs::symlink;

use rusqlite::Connection;

use super::*;
use crate::store::testing::TempDir;
use crate::store::{DataDirLock, Store};

const PATH: &str = "Show/Season 01/Show - S01E01 [720p].mkv";
const NAME: &str = "Show - S01E01 [720p].mkv";
const OLD: &[u8] = b"the old file";
const AT: Timestamp = Timestamp::from_secs(1_700_000_000);

/// A library with the file that gave way at `AT`, whose row is 1.
struct Rig {
    dir: TempDir,
    store: Store,
}

impl Rig {
    fn new(name: &str) -> Self {
        let dir = TempDir::new(name);
        let store = Store::open(DataDirLock::acquire(&dir.path().join("data")).unwrap()).unwrap();
        let rig = Self { dir, store };
        write(&rig.old(), OLD);
        rig.sql()
            .execute(
                "INSERT INTO replaced_file (library, path, size, at) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    rig.library().to_str().unwrap(),
                    PATH,
                    i64::try_from(OLD.len()).unwrap(),
                    AT.secs()
                ],
            )
            .unwrap();
        rig
    }

    fn library(&self) -> PathBuf {
        self.dir.path().join("library")
    }

    fn old(&self) -> PathBuf {
        self.library().join(PATH)
    }

    /// Where the file of the row 1 is kept.
    fn kept(&self) -> PathBuf {
        let folder = self.library().join(INCOMING).join(REPLACED).join("1");
        folder.join(NAME)
    }

    fn sql(&self) -> Connection {
        Connection::open(self.dir.path().join("data/fusenet.db")).unwrap()
    }

    fn rows(&self) -> i64 {
        self.sql()
            .query_row("SELECT COUNT(*) FROM replaced_file", [], |row| row.get(0))
            .unwrap()
    }

    /// A movie has the file at `path`, as large as the one that gave way.
    fn has(&self, path: &str) {
        self.sql()
            .execute(
                "INSERT INTO movie (tmdb, title, status, folder, resolution, monitored, added, \
                 file, file_size, file_quality) \
                 VALUES (1, 'Film', 'Released', 'Film', 'any', 1, 1, ?1, ?2, '720p')",
                rusqlite::params![path, i64::try_from(OLD.len()).unwrap()],
            )
            .unwrap();
    }

    async fn retire(&self, after: i64) -> Vec<String> {
        let now = Timestamp::from_secs(AT.secs() + after);
        retire(&self.store, now).await.unwrap()
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[tokio::test]
async fn a_file_leaves_the_library_and_goes_a_week_after_it_left() {
    let rig = Rig::new("replaced-week");
    assert!(rig.retire(100).await.is_empty());
    assert!(!rig.old().exists());
    assert_eq!(fs::read(rig.kept()).unwrap(), OLD);
    rig.retire(100 + KEPT_SECS - 1).await;
    assert_eq!(fs::read(rig.kept()).unwrap(), OLD);
    rig.retire(100 + KEPT_SECS).await;
    assert!(!rig.kept().parent().unwrap().exists());
    assert_eq!(rig.rows(), 0);
}

#[tokio::test]
async fn a_file_that_is_not_as_it_was_recorded_stays_and_is_forgotten() {
    for what in ["another size", "a link", "a folder", "nothing"] {
        let rig = Rig::new("replaced-changed");
        let old = rig.old();
        fs::remove_file(&old).unwrap();
        let elsewhere = rig.dir.path().join("elsewhere.mkv");
        write(&elsewhere, OLD);
        match what {
            "another size" => fs::write(&old, b"mine").unwrap(),
            "a link" => symlink(&elsewhere, &old).unwrap(),
            "a folder" => fs::create_dir(&old).unwrap(),
            _ => {}
        }
        assert!(rig.retire(0).await.is_empty(), "{what}");
        let there = fs::symlink_metadata(&old).is_ok();
        assert_eq!(there, what != "nothing", "{what}");
        assert_eq!(fs::read(&elsewhere).unwrap(), OLD, "{what}");
        assert!(!rig.library().join(INCOMING).exists(), "{what}");
        assert_eq!(rig.rows(), 0, "{what}");
    }
}

/// The show was removed and added again before the file left: the episode has it.
#[tokio::test]
async fn a_file_an_episode_or_a_movie_has_again_is_not_moved() {
    for sql in [
        "INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, added) \
           VALUES (1, 1, 'Show', 'Ended', 'Show', 'any', 1, 1); \
         INSERT INTO episode (series, tvmaze, season, number, title, monitored, file) \
           VALUES (1, 1, 1, 1, 'One', 1, 'Show/Season 01/Show - S01E01 [720p].mkv')",
        "INSERT INTO movie (tmdb, title, status, folder, resolution, monitored, added, file) \
           VALUES (1, 'Film', 'Released', 'Film', 'any', 1, 1, \
                   'Show/Season 01/Show - S01E01 [720p].mkv')",
    ] {
        let rig = Rig::new("replaced-named");
        rig.sql().execute_batch(sql).unwrap();
        rig.retire(0).await;
        assert_eq!(fs::read(rig.old()).unwrap(), OLD);
        assert_eq!(rig.rows(), 0);
    }
}

/// The movie's file and the one that gave way to it are one file by two names, as where names that differ
/// in case only are one, or a folder is a link to another: it is not moved.
#[tokio::test]
async fn a_file_that_is_the_one_a_movie_has_by_another_name_is_not_moved() {
    let rig = Rig::new("replaced-one");
    symlink(rig.library().join("Show"), rig.library().join("Film")).unwrap();
    let has = PATH.replacen("Show", "Film", 1);
    rig.has(&has);
    assert!(rig.retire(0).await.is_empty());
    assert_eq!(fs::read(rig.old()).unwrap(), OLD);
    assert_eq!(rig.rows(), 0);
}

/// The same on a filesystem that knows no case, for whoever has one: the folder of it is in
/// `FUSENET_CASELESS_DIR` (`mount -t tmpfs -o casefold`, and `chattr +F` on a folder in it).
#[tokio::test]
async fn a_name_that_differs_in_case_only_is_the_same_file_where_case_is_not_known() {
    let Some(caseless) = std::env::var_os("FUSENET_CASELESS_DIR") else {
        println!("SKIP: FUSENET_CASELESS_DIR is not set");
        return;
    };
    let rig = Rig::new("replaced-case");
    let library = Path::new(&caseless).join(format!("library-{}", std::process::id()));
    write(&library.join(PATH), OLD);
    rig.has(&PATH.to_uppercase());
    let sql = "UPDATE replaced_file SET library = ?1";
    rig.sql().execute(sql, [library.to_str().unwrap()]).unwrap();
    rig.retire(0).await;
    assert_eq!(fs::read(library.join(PATH)).unwrap(), OLD);
    assert_eq!(rig.rows(), 0);
    fs::remove_dir_all(&library).unwrap();
}

/// The disk of the library is not mounted, before the file left and after.
#[tokio::test]
async fn a_library_that_is_away_is_waited_for() {
    let rig = Rig::new("replaced-away");
    let away = rig.dir.path().join("away");
    fs::rename(rig.library(), &away).unwrap();
    assert!(rig.retire(0).await.is_empty());
    assert!(!rig.library().exists(), "it is not made");
    fs::rename(&away, rig.library()).unwrap();
    rig.retire(60).await;
    assert_eq!(fs::read(rig.kept()).unwrap(), OLD);

    fs::rename(rig.library(), &away).unwrap();
    rig.retire(60 + KEPT_SECS).await;
    assert_eq!(rig.rows(), 1, "it is still to go");
    fs::rename(&away, rig.library()).unwrap();
    rig.retire(120 + KEPT_SECS).await;
    assert!(!rig.kept().exists());
    assert_eq!(rig.rows(), 0);
}

#[tokio::test]
async fn what_a_person_changed_or_put_beside_a_kept_file_stays() {
    let rig = Rig::new("replaced-touched");
    rig.retire(0).await;
    fs::write(rig.kept(), b"edited").unwrap();
    let beside = rig.kept().with_file_name("mine.srt");
    fs::write(&beside, b"mine").unwrap();
    assert!(rig.retire(KEPT_SECS).await.is_empty());
    assert_eq!(fs::read(rig.kept()).unwrap(), b"edited");
    assert_eq!(fs::read(&beside).unwrap(), b"mine");
    assert_eq!(rig.rows(), 0);
}

/// A database restored from a backup counts its rows from an earlier number, whose folder holds
/// another file by then: neither is lost.
#[tokio::test]
async fn a_file_never_takes_the_place_of_another_that_is_kept() {
    let rig = Rig::new("replaced-taken");
    let same_size: &[u8] = b"another file";
    assert_eq!(same_size.len(), OLD.len());
    write(&rig.kept(), same_size);
    fs::write(rig.old(), OLD).unwrap();
    rig.retire(0).await;
    assert_eq!(fs::read(rig.old()).unwrap(), OLD);
    assert_eq!(fs::read(rig.kept()).unwrap(), same_size);
    assert_eq!(rig.rows(), 0);
}

/// `replaced/` leads to another filesystem, so the file is copied. A crash left both.
#[tokio::test]
async fn a_file_kept_on_another_filesystem_is_whole_there_before_it_leaves() {
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        println!("SKIP: no /dev/shm");
        return;
    }
    let rig = Rig::new("replaced-across");
    let far = shm.join(format!("fusenet-replaced-{}", std::process::id()));
    fs::create_dir_all(&far).unwrap();
    fs::create_dir_all(rig.library().join(INCOMING)).unwrap();
    symlink(&far, rig.library().join(INCOMING).join(REPLACED)).unwrap();
    rig.retire(0).await;
    assert!(!rig.old().exists());
    assert_eq!(fs::read(rig.kept()).unwrap(), OLD);

    rig.sql()
        .execute("UPDATE replaced_file SET moved = NULL", [])
        .unwrap();
    write(&rig.old(), OLD);
    rig.retire(0).await;
    assert!(!rig.old().exists(), "the copy is finished");
    assert_eq!(fs::read(rig.kept()).unwrap(), OLD);
    fs::remove_dir_all(&far).unwrap();
}

#[test]
fn a_path_that_leaves_the_library_is_never_followed() {
    let library = Path::new("/library");
    for path in ["../elsewhere.mkv", "/etc/passwd", "a/../../b.mkv", ""] {
        assert_eq!(kept(library, Path::new(path), 1), None, "{path}");
    }
}

/// A file removed while a player has it open stays under such a name on a FUSE filesystem, as
/// Unraid's user shares, until the player closes it.
#[tokio::test]
async fn the_folder_of_a_file_that_is_still_open_goes_once_it_is_closed() {
    let rig = Rig::new("replaced-open");
    assert!(rig.retire(0).await.is_empty());
    let folder = rig.kept().parent().unwrap().to_owned();
    let hidden = folder.join(".fuse_hidden0002593a000001a6");
    write(&hidden, OLD);
    assert!(rig.retire(KEPT_SECS).await.is_empty());
    assert!(!rig.kept().exists());
    assert_eq!(rig.rows(), 1, "its folder is still to go");
    fs::remove_file(&hidden).unwrap();
    assert!(rig.retire(KEPT_SECS + 60).await.is_empty());
    assert!(!folder.exists());
    assert_eq!(rig.rows(), 0);
}

#[tokio::test]
async fn malformed_subtitles_do_not_block_the_retirement_queue_or_claim_a_file() {
    let rig = Rig::new("replaced-subtitle-data");
    let subtitle = rig.old().with_extension("en.srt");
    write(&subtitle, b"personal");
    rig.sql()
        .execute("UPDATE replaced_file SET subtitles='{' WHERE id=1", [])
        .unwrap();
    assert_eq!(rig.store.replaced_files().await.unwrap().len(), 1);
    assert!(rig.retire(100).await.is_empty());
    assert_eq!(fs::read(rig.kept()).unwrap(), OLD);
    assert_eq!(fs::read(subtitle).unwrap(), b"personal");
}
