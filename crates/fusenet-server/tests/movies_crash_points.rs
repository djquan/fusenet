//! A crash between each two steps of a movie's file that gives way to a better one, against real
//! processes, as `series_crash_points` has them for an episode's: the points are the same. The parent
//! runs a world until the better release is fetched and stops its server part. A child opens the same
//! data directory, steps the watcher with `FUSENET_CRASH_AT` naming a point, and aborts there. The
//! parent reads what is on the disk then, by its bytes. A second child steps with no crash, and the
//! end is the same for every point.
//!
//! Run with `cargo test -p fusenet-server --features crash-points --test server crash_points::`.
//! Without the feature the file is empty.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use fusenet_server::collect::{INCOMING, REPLACED};
use fusenet_server::movies::Watch;
use fusenet_tv::Resolution;

use crate::common::{TempDir, rerun_as_child};
use crate::dispatch_kit::scratch_root;
use crate::movies_kit::{DAY, Spec, Stopped, World, release, up_to};
use crate::series_watch_kit::{Running, files_below};

const ENTRY: &str = "movies_crash_points::crash_child";
const DIR: &str = "FUSENET_TEST_CHILD_DIR";
const NOW: &str = "FUSENET_TEST_CHILD_NOW";
const SIGABRT: i32 = 6;
const TMDB: u32 = 7;

/// The process that dies, or steps once. A plain `cargo test` runs it with no environment and it
/// returns.
#[tokio::test(flavor = "multi_thread")]
async fn crash_child() {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    let now: i64 = std::env::var(NOW).unwrap().parse().unwrap();
    let running = Running::open(Path::new(&dir)).await;
    running.clock.advance(now - running.clock.now().secs());
    assert!(Watch::new(running.app.clone()).stepped().step().await);
    running.stop().await;
    println!("done");
    std::process::exit(0);
}

fn step(world: &Stopped, now: i64, crash: Option<&str>) -> Output {
    let mut command = rerun_as_child(ENTRY);
    command
        .env(DIR, world.dir.path())
        .env(NOW, now.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(point) = crash {
        command.env("FUSENET_CRASH_AT", point);
    }
    command.output().unwrap()
}

fn died(output: &Output, point: &str) {
    assert_eq!(
        output.status.signal(),
        Some(SIGABRT),
        "{point}: the child should abort there, and said {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

fn lived(output: &Output, what: &str) {
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("done"),
        "{what}: {:?}",
        output.status
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 1080p for 720p.
    Better,
    /// A PROPER, whose name the old file has.
    Proper,
    /// `Better`, with the movie's folder a link to a folder of another filesystem, which a rename
    /// cannot reach.
    Away,
}

/// The world with a better release fetched and not imported, and the movie's old file and its new
/// one: the name each has in the movie's folder, and its bytes.
struct Scene {
    world: Stopped,
    /// The movie's folder in the library.
    folder: String,
    old: (String, Vec<u8>),
    new: (String, Vec<u8>),
    /// The other filesystem the movie's folder leads to, when it does.
    _away: Option<TempDir>,
}

async fn scene(kind: Kind) -> Scene {
    let files = [("quiet.old.mkv", 10_000), ("quiet.new.mkv", 20_000)];
    let mut w = World::start(Spec::new(&files)).await;
    w.tmdb
        .set_movies(vec![w.film(TMDB, "Quiet Harbor", -100, Some(-10))]);
    let year = w.year(-100);
    let folder = format!("Quiet Harbor ({year})");
    let away = (kind == Kind::Away).then(|| {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let away = scratch_root().join(format!("fusenet-movie-away-{process}-{n}"));
        fs::create_dir_all(&away).unwrap();
        std::os::unix::fs::symlink(&away, w.library.join(&folder)).unwrap();
        TempDir::adopt(away)
    });
    let had = if kind == Kind::Proper {
        "1080p"
    } else {
        "720p"
    };
    let title = format!("Quiet.Harbor.{year}.{had}.WEB.h264-FUSE");
    w.indexer
        .set_releases(vec![release(&title, Some(TMDB), w.nzb(0))]);
    let how = up_to(Resolution::R1080);
    let id = w.app.movies().add(TMDB, how).await.unwrap();
    w.step().await;
    let job = w.job_of(id).await;
    w.completed(&job).await;
    w.step().await;

    let title = format!("Quiet.Harbor.{year}.PROPER.1080p.WEB.h264-FUSE");
    w.indexer
        .set_releases(vec![release(&title, Some(TMDB), w.nzb(1))]);
    w.advance(15 * 60);
    w.step().await;
    let job = w.view(id).await.better.unwrap();
    w.completed(&job).await;

    let mark = if kind == Kind::Proper { " (2)" } else { "" };
    let scene = Scene {
        old: (format!("{folder} [{had} WEB-DL].mkv"), w.video(0)),
        new: (format!("{folder}{mark} [1080p WEB-DL].mkv"), w.video(1)),
        folder,
        world: w.stop().await,
        _away: away,
    };
    let only: BTreeMap<_, _> = [scene.old.clone()].into();
    assert_eq!(scene.filed(), only, "the world is set");
    scene
}

fn bytes_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    files_below(root)
        .into_iter()
        .map(|path| (path.clone(), fs::read(root.join(path)).unwrap()))
        .collect()
}

impl Scene {
    /// The files of the movie's folder.
    fn filed(&self) -> BTreeMap<String, Vec<u8>> {
        bytes_of(&self.world.library.join(&self.folder))
    }

    /// The files that gave way, as `<n>/<name>`.
    fn replaced(&self) -> BTreeMap<String, Vec<u8>> {
        bytes_of(&self.world.library.join(INCOMING).join(REPLACED))
    }

    fn sql<T>(&self, read: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        read(&rusqlite::Connection::open(self.world.dir.path().join("fusenet.db")).unwrap())
    }

    /// The old file is whole, in the library or in `replaced/`, and the library has whole videos and
    /// nothing else but the copy's own part.
    fn holds(&self, point: &str) {
        let (filed, replaced) = (self.filed(), self.replaced());
        let (name, bytes) = &self.old;
        let left = replaced
            .iter()
            .any(|(path, kept)| path.ends_with(name.as_str()) && kept == bytes);
        assert!(
            filed.get(name) == Some(bytes) || left,
            "{point}: the old file is kept a week"
        );
        for (name, bytes) in &filed {
            let known = [&self.old, &self.new].contains(&&(name.clone(), bytes.clone()));
            assert!(
                known || name == ".fusenet-import.part",
                "{point}: {name} is no whole file"
            );
        }
    }

    /// The end of every upgrade: the library has the new file and no other, the database names it,
    /// the old one is kept, and the job's folder has nothing in it.
    fn ended(&self, point: &str) {
        assert_eq!(self.filed(), [self.new.clone()].into(), "{point}");
        let kept = (format!("1/{}", self.old.0), self.old.1.clone());
        assert_eq!(self.replaced(), [kept].into(), "{point}");
        let incoming = files_below(&self.world.library.join(INCOMING));
        assert_eq!(incoming.len(), 1, "{point}: {incoming:?}");
        let recorded: (String, i64, i64, i64, i64) = self.sql(|conn| {
            conn.query_row(
                "SELECT file, file_size, \
                   (SELECT COUNT(*) FROM movie_grab WHERE settled IS NULL), \
                   (SELECT COUNT(*) FROM movie_block), \
                   (SELECT COUNT(*) FROM notice_event) FROM movie",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap()
        });
        let path: PathBuf = [&self.folder, &self.new.0].iter().collect();
        let size = i64::try_from(self.new.1.len()).unwrap();
        let path = path.to_str().unwrap().to_owned();
        assert_eq!(
            recorded,
            (path, size, 0, 0, 1),
            "{point}: no grab is live, none is blocked, and only the first file was news"
        );
    }
}

/// Crashes at `point`, looks, and goes on to the end.
async fn survives(kind: Kind, point: &str) {
    let scene = scene(kind).await;
    let now = scene.world.now;
    died(&step(&scene.world, now, Some(point)), point);
    scene.holds(point);
    lived(&step(&scene.world, now + 60, None), point);
    scene.holds(point);
    scene.ended(point);
    lived(&step(&scene.world, now + 120, None), point);
    scene.ended(point);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_place_is_claimed_and_before_the_new_file_is_there() {
    for kind in [Kind::Better, Kind::Proper, Kind::Away] {
        survives(kind, "after_library_claim").await;
    }
}

/// A person puts a file of their own at the very name that was claimed, as large as the new one, before
/// the import runs again. It is not what the claim was for.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_of_a_person_at_a_claimed_name_is_not_taken_for_the_import() {
    let scene = scene(Kind::Better).await;
    let now = scene.world.now;
    let point = "after_library_claim";
    died(&step(&scene.world, now, Some(point)), point);
    let mine = vec![1; scene.new.1.len()];
    let folder = scene.world.library.join(&scene.folder);
    fs::write(folder.join(&scene.new.0), &mine).unwrap();
    lived(&step(&scene.world, now + 60, None), point);
    lived(&step(&scene.world, now + 8 * DAY, None), "a week later");
    let filed = scene.filed();
    assert_eq!(filed.get(&scene.new.0), Some(&mine), "it stays");
    let beside = format!("{} (2) [1080p WEB-DL].mkv", scene.folder);
    assert_eq!(filed.get(&beside), Some(&scene.new.1));
    assert_eq!(filed.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_new_file_is_placed_and_before_the_movie_has_it() {
    survives(Kind::Better, "after_library_place").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_movie_has_the_new_file_and_before_the_old_one_leaves() {
    survives(Kind::Better, "after_library_settle").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_old_file_left_and_before_that_is_noted() {
    survives(Kind::Better, "after_replaced_move").await;
}

/// The new file has a name beside the old one's: the run after the crash finds the new one by it and
/// does not take the old one for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_a_proper_is_placed_beside_the_file_it_replaces() {
    for point in ["after_library_place", "after_library_settle"] {
        survives(Kind::Proper, point).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_in_a_copy_to_another_filesystem() {
    for point in ["mid_library_copy", "after_library_copy"] {
        survives(Kind::Away, point).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_old_file_is_removed_and_before_it_is_forgotten() {
    let scene = scene(Kind::Better).await;
    let now = scene.world.now;
    lived(&step(&scene.world, now, None), "the upgrade");
    scene.ended("the upgrade");
    let later = now + 7 * DAY;
    let point = "after_replaced_removal";
    died(&step(&scene.world, later, Some(point)), point);
    assert_eq!(scene.filed(), [scene.new.clone()].into());
    assert!(scene.replaced().is_empty());
    lived(&step(&scene.world, later + 60, None), point);
    assert_eq!(scene.filed(), [scene.new.clone()].into());
    let owed: i64 = scene.sql(|conn| {
        conn.query_row("SELECT COUNT(*) FROM replaced_file", [], |row| row.get(0))
            .unwrap()
    });
    assert_eq!(owed, 0);
}

/// A person's own copy has the name of the new file, which they grabbed on the Search page. A crash
/// between any two steps leaves the copy where it is, and the end is the new file beside it.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_while_a_grab_is_filed_beside_a_persons_file_leaves_it_there() {
    for point in [
        "after_library_claim",
        "after_library_place",
        "after_library_settle",
    ] {
        let w = World::start(Spec::new(&[("quiet.new.mkv", 20_000)])).await;
        w.tmdb
            .set_movies(vec![w.film(TMDB, "Quiet Harbor", -100, Some(-10))]);
        let year = w.year(-100);
        let folder = format!("Quiet Harbor ({year})");
        let mine = (format!("{folder} [1080p WEB-DL].mkv"), vec![1; 20_000]);
        let new = (format!("{folder} (2) [1080p WEB-DL].mkv"), w.video(0));
        fs::create_dir_all(w.library.join(&folder)).unwrap();
        fs::write(w.library.join(&folder).join(&mine.0), &mine.1).unwrap();
        let id = w.add(TMDB).await;
        let title = format!("Quiet.Harbor.{year}.1080p.WEB.h264-FUSE");
        w.indexer
            .set_releases(vec![release(&title, Some(TMDB), w.nzb(0))]);
        let job = w.grab_on_search(id, &title).await;
        w.completed(&job).await;
        let world = w.stop().await;
        let filed = || bytes_of(&world.library.join(&folder));

        died(&step(&world, world.now, Some(point)), point);
        assert_eq!(filed().get(&mine.0), Some(&mine.1), "{point}");
        for later in [60, 120, 8 * DAY] {
            lived(&step(&world, world.now + later, None), point);
            assert!(
                filed() == [mine.clone(), new.clone()].into(),
                "{point}: {:?}",
                filed().keys()
            );
            let incoming = files_below(&world.library.join(INCOMING));
            assert!(incoming.is_empty(), "{point}: {incoming:?}");
        }
        let conn = rusqlite::Connection::open(world.dir.path().join("fusenet.db")).unwrap();
        let file: String = conn
            .query_row("SELECT file FROM movie", [], |row| row.get(0))
            .unwrap();
        assert_eq!(file, format!("{folder}/{}", new.0), "{point}");
    }
}
