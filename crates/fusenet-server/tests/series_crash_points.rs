//! A crash between each two steps of a file that gives way to a better one, against real processes.
//! The parent runs a whole world until the better release is fetched and stops its server part. A
//! child opens the same data directory, steps the watcher with `FUSENET_CRASH_AT` naming a point,
//! and aborts there. The parent reads what is on the disk then, by its bytes: the old file or the
//! new one is whole. A second child steps with no crash, and the end is the same for every point.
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

use fusenet_server::collect::{INCOMING, REPLACED};
use fusenet_server::domain::{EpisodeId, SeriesId};
use fusenet_testserver::FakeShow;
use fusenet_tv::Resolution;

use crate::common::{TempDir, rerun_as_child};
use crate::dispatch_kit::scratch_root;
use crate::series_kit::{DAY, OFFICE};
use crate::series_watch_kit::{Running, Spec, Stopped, World, files_below, pack, release};

const ENTRY: &str = "series_crash_points::crash_child";
const DIR: &str = "FUSENET_TEST_CHILD_DIR";
const NOW: &str = "FUSENET_TEST_CHILD_NOW";
const SIGABRT: i32 = 6;
const TVDB: u32 = 73_244;
const SEASON: &str = "The Office (2005)/Season 01";

/// The process that dies, or steps once. A plain `cargo test` runs it with no environment and it
/// returns.
#[tokio::test(flavor = "multi_thread")]
async fn crash_child() {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    let now: i64 = std::env::var(NOW).unwrap().parse().unwrap();
    let mut running = Running::open(Path::new(&dir)).await;
    running.clock.advance(now - running.clock.now().secs());
    if std::env::var("FUSENET_CRASH_AT").is_ok_and(|point| point.starts_with("after_undo_")) {
        running
            .app
            .series()
            .undo_upgrade(SeriesId::new(1), EpisodeId::new(1), 1)
            .await
            .unwrap();
    }
    assert!(running.watch.step().await);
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

/// An episode's old file and its new one: the name each has in the season's folder, and its bytes.
struct Swap {
    old: (String, Vec<u8>),
    new: (String, Vec<u8>),
}

/// The world with a better release of each swap fetched and not imported.
struct Scene {
    world: Stopped,
    swaps: Vec<Swap>,
    /// The other filesystem the show's folder leads to, when it does.
    _away: Option<TempDir>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 1080p for 720p.
    Better,
    /// A PROPER, whose name the old file has.
    Proper,
    /// A season pack of two episodes, 1080p for 720p.
    Pack,
    /// `Better`, with the show's folder a link to a folder of another filesystem, which a rename
    /// cannot reach.
    Away,
}

/// The name of a file of the episode: `Pilot` or `Diversity Day`.
fn name(number: u16, title: &str, quality: &str) -> String {
    format!("The Office (2005) - S01E0{number} - {title} [{quality} WEB-DL].mkv")
}

async fn scene(kind: Kind) -> Scene {
    prepare(kind, false).await
}

async fn prepare(kind: Kind, subtitles: bool) -> Scene {
    let files = [
        ("The.Office.S01E01.old.mkv", 10_000),
        ("The.Office.S01E02.old.mkv", 11_000),
        ("The.Office.S01E01.new.mkv", 20_000),
        ("The.Office.S01E02.new.mkv", 21_000),
    ];
    let mut w = World::start(Spec::new(&files)).await;
    let mut show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .tvdb(TVDB)
        .episode(1, 1, "Pilot", Some(w.now() - DAY));
    if kind == Kind::Pack {
        show = show.episode(1, 2, "Diversity Day", Some(w.now() - DAY));
    }
    w.tvmaze.set_shows(vec![show]);
    let away = (kind == Kind::Away).then(|| {
        let away = scratch_root().join(format!("fusenet-away-{}", std::process::id()));
        fs::create_dir_all(&away).unwrap();
        std::os::unix::fs::symlink(&away, w.library.join("The Office (2005)")).unwrap();
        TempDir::adopt(away)
    });
    let old = if kind == Kind::Proper {
        "1080p"
    } else {
        "720p"
    };
    let first = |number: u32| {
        let title = format!("The.Office.S01E0{number}.{old}.WEB.h264-FUSE");
        let file = usize::try_from(number).unwrap() - 1;
        release(&title, Some(TVDB), 1, number, w.nzb(file))
    };
    w.indexer.set_releases(vec![first(1), first(2)]);
    w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    for grab in w.live_grabs().await {
        let row = w.completed(&grab.nzo_id).await;
        if subtitles {
            fs::write(
                w.folder_of(&row).join("The.Office.S01E01.old.en.srt"),
                b"old captions",
            )
            .unwrap();
        }
    }
    w.step().await;

    let better = if kind == Kind::Pack {
        pack(
            "The.Office.S01.1080p.WEB.h264-FUSE",
            Some(TVDB),
            1,
            w.nzb_files(&[2, 3]),
        )
    } else {
        let title = "The.Office.S01E01.PROPER.1080p.WEB.h264-FUSE";
        release(title, Some(TVDB), 1, 1, w.nzb(2))
    };
    w.indexer.set_releases(vec![better]);
    w.advance(15 * 60);
    w.step().await;
    let grab = w.live_grabs().await.remove(0);
    let row = w.completed(&grab.nzo_id).await;
    if subtitles {
        fs::write(
            w.folder_of(&row).join("The.Office.S01E01.new.en.srt"),
            b"new captions",
        )
        .unwrap();
    }

    let mut swaps = vec![Swap {
        old: (name(1, "Pilot", old), w.video(0)),
        new: (
            match kind {
                Kind::Proper => name(1, "Pilot (2)", "1080p"),
                _ => name(1, "Pilot", "1080p"),
            },
            w.video(2),
        ),
    }];
    if kind == Kind::Pack {
        swaps.push(Swap {
            old: (name(2, "Diversity Day", old), w.video(1)),
            new: (name(2, "Diversity Day", "1080p"), w.video(3)),
        });
    }
    let scene = Scene {
        world: w.stop().await,
        swaps,
        _away: away,
    };
    let mut olds: BTreeMap<_, _> = scene.swaps.iter().map(|swap| swap.old.clone()).collect();
    if subtitles {
        let stem = scene.swaps[0].old.0.strip_suffix(".mkv").unwrap();
        olds.insert(format!("{stem}.en.srt"), b"old captions".to_vec());
    }
    assert_eq!(scene.season(), olds, "the world is set");
    scene
}

fn bytes_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    files_below(root)
        .into_iter()
        .map(|path| (path.clone(), fs::read(root.join(path)).unwrap()))
        .collect()
}

impl Scene {
    /// The files of the season's folder.
    fn season(&self) -> BTreeMap<String, Vec<u8>> {
        bytes_of(&self.world.library.join(SEASON))
    }

    /// The files that gave way, as `<n>/<name>`.
    fn replaced(&self) -> BTreeMap<String, Vec<u8>> {
        bytes_of(&self.world.library.join(INCOMING).join(REPLACED))
    }

    /// The file each episode has, by the database.
    fn recorded(&self) -> Vec<(PathBuf, u64)> {
        let conn = rusqlite::Connection::open(self.world.dir.path().join("fusenet.db")).unwrap();
        let mut rows = conn
            .prepare("SELECT file, file_size FROM episode WHERE file IS NOT NULL ORDER BY number")
            .unwrap();
        rows.query_map([], |row| {
            let size: i64 = row.get(1)?;
            Ok((
                PathBuf::from(row.get::<_, String>(0)?),
                u64::try_from(size).unwrap(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    /// Of every episode, the old file or the new one is whole, under its own name in the library or
    /// in `replaced/`, and the library has whole videos and nothing else but the copy's own part.
    fn holds(&self, point: &str) {
        let (season, replaced) = (self.season(), self.replaced());
        for swap in &self.swaps {
            let whole = |(name, bytes): &(String, Vec<u8>)| {
                season.get(name) == Some(bytes)
                    || replaced
                        .iter()
                        .any(|(path, kept)| path.ends_with(name.as_str()) && kept == bytes)
            };
            assert!(
                whole(&swap.old) || whole(&swap.new),
                "{point}: {} is lost",
                swap.old.0
            );
            assert!(whole(&swap.old), "{point}: the old file is kept a week");
        }
        for (name, bytes) in &season {
            let known = self
                .swaps
                .iter()
                .flat_map(|swap| [&swap.old, &swap.new])
                .any(|known| (&known.0, &known.1) == (name, bytes));
            assert!(
                known || name == ".fusenet-import.part",
                "{point}: {name} is no whole file"
            );
        }
    }

    /// The end of every upgrade: the library has the new files and no other, the database names
    /// them, the old ones are kept, and the job's folder has nothing in it.
    fn ended(&self, point: &str) {
        let news: BTreeMap<_, _> = self.swaps.iter().map(|swap| swap.new.clone()).collect();
        assert_eq!(self.season(), news, "{point}");
        let kept: Vec<(String, Vec<u8>)> = self.replaced().into_iter().collect();
        let olds: Vec<(String, Vec<u8>)> = (1..)
            .zip(&self.swaps)
            .map(|(id, swap)| (format!("{id}/{}", swap.old.0), swap.old.1.clone()))
            .collect();
        assert_eq!(kept, olds, "{point}");
        let recorded: Vec<(PathBuf, u64)> = self
            .swaps
            .iter()
            .map(|swap| {
                let size = u64::try_from(swap.new.1.len()).unwrap();
                (Path::new(SEASON).join(&swap.new.0), size)
            })
            .collect();
        assert_eq!(self.recorded(), recorded, "{point}");
        let incoming = files_below(&self.world.library.join(INCOMING));
        assert_eq!(
            incoming.len(),
            self.swaps.len(),
            "{point}: nothing else is left of the job: {incoming:?}"
        );
        let conn = rusqlite::Connection::open(self.world.dir.path().join("fusenet.db")).unwrap();
        let (live, blocks): (i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM series_grab WHERE settled IS NULL), \
                 (SELECT COUNT(*) FROM series_block)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((live, blocks), (0, 0), "{point}");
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
async fn undo_upgrade_resumes_before_and_after_the_move_and_after_the_store_commits() {
    for point in ["after_undo_claim", "after_undo_move", "after_undo_commit"] {
        interrupted_undo(point).await;
    }
}

async fn interrupted_undo(point: &str) {
    let scene = scene(Kind::Better).await;
    let now = scene.world.now;
    lived(&step(&scene.world, now, None), "the upgrade");
    scene.ended("the upgrade");
    died(&step(&scene.world, now + 60, Some(point)), point);
    let swap = &scene.swaps[0];
    if point == "after_undo_claim" {
        scene.ended(point);
    } else {
        assert_eq!(scene.season(), [swap.old.clone(), swap.new.clone()].into());
        let file = if point == "after_undo_move" {
            &swap.new
        } else {
            &swap.old
        };
        assert_eq!(scene.recorded()[0].0, Path::new(SEASON).join(&file.0));
    }
    lived(&step(&scene.world, now + 120, None), "finish the undo");
    assert_eq!(scene.recorded()[0].0, Path::new(SEASON).join(&swap.old.0));
    lived(&step(&scene.world, now + 180, None), "retire the upgrade");
    assert_eq!(scene.season(), [swap.old.clone()].into());
    assert_eq!(
        scene.replaced(),
        [(format!("2/{}", swap.new.0), swap.new.1.clone())].into()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_new_file_is_placed_and_before_the_episode_has_it() {
    survives(Kind::Better, "after_library_place").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_episode_has_the_new_file_and_before_the_old_one_leaves() {
    survives(Kind::Better, "after_library_settle").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_old_file_left_and_before_that_is_noted() {
    survives(Kind::Better, "after_replaced_move").await;
}

/// The new file has a name beside the old one's: the run after the crash finds the new one by it
/// and does not take the old one for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_a_proper_is_placed_beside_the_file_it_replaces() {
    for point in ["after_library_place", "after_library_settle"] {
        survives(Kind::Proper, point).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_first_file_of_a_pack_is_placed_and_after_its_first_old_one_left() {
    for point in [
        "after_library_claim",
        "mid_library_place",
        "after_library_place",
        "after_library_settle",
        "after_replaced_move",
    ] {
        survives(Kind::Pack, point).await;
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
    let news: BTreeMap<_, _> = scene.swaps.iter().map(|swap| swap.new.clone()).collect();
    assert_eq!(scene.season(), news);
    assert!(scene.replaced().is_empty());
    lived(&step(&scene.world, later + 60, None), point);
    assert_eq!(scene.season(), news);
    let conn = rusqlite::Connection::open(scene.world.dir.path().join("fusenet.db")).unwrap();
    let owed: i64 = conn
        .query_row("SELECT COUNT(*) FROM replaced_file", [], |row| row.get(0))
        .unwrap();
    assert_eq!(owed, 0);
}

/// A pack that a person grabbed on the Search page, for an episode whose file is their own, under the
/// very name of the new one, and one whose file fusenet placed. A crash between any two steps leaves
/// theirs where it is, and the end is one filed beside it and one that took the other's place.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_while_a_grab_is_filed_beside_a_persons_file_leaves_it_there() {
    for point in [
        "after_library_claim",
        "mid_library_place",
        "after_library_place",
        "after_library_settle",
        "after_replaced_move",
    ] {
        let files = [
            ("The.Office.S01E02.old.mkv", 11_000),
            ("The.Office.S01E01.new.mkv", 20_000),
            ("The.Office.S01E02.new.mkv", 21_000),
        ];
        let mut w = World::start(Spec::new(&files)).await;
        let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - DAY));
        w.tvmaze.set_shows(vec![show]);
        let mine = (name(1, "Pilot", "1080p"), vec![1; 20_000]);
        let old = (name(2, "Diversity Day", "720p"), w.video(0));
        let pilot = (name(1, "Pilot (2)", "1080p"), w.video(1));
        let second = (name(2, "Diversity Day", "1080p"), w.video(2));
        fs::create_dir_all(w.library.join(SEASON)).unwrap();
        fs::write(w.library.join(SEASON).join(&mine.0), &mine.1).unwrap();
        let id = w.add_all(OFFICE).await;
        let (one, all) = (
            "The.Office.S01E02.720p.WEB.h264-FUSE",
            "The.Office.S01.1080p.WEB.h264-FUSE",
        );
        w.indexer.set_releases(vec![
            release(one, Some(TVDB), 1, 2, w.nzb(0)),
            pack(all, Some(TVDB), 1, w.nzb_files(&[1, 2])),
        ]);
        let job = w.grab_on_search(id, one).await;
        w.completed(&job).await;
        w.step().await;
        let job = w.grab_on_search(id, all).await;
        w.completed(&job).await;
        let world = w.stop().await;
        let season = || bytes_of(&world.library.join(SEASON));
        let replaced = || bytes_of(&world.library.join(INCOMING).join(REPLACED));
        assert!(season() == [mine.clone(), old.clone()].into(), "it is set");

        died(&step(&world, world.now, Some(point)), point);
        assert_eq!(season().get(&mine.0), Some(&mine.1), "{point}");
        let gone: BTreeMap<_, _> = [(format!("1/{}", old.0), old.1.clone())].into();
        assert!(
            season().get(&old.0) == Some(&old.1) || replaced() == gone,
            "{point}"
        );
        for later in [60, 120, 8 * DAY] {
            lived(&step(&world, world.now + later, None), point);
            assert!(
                season() == [mine.clone(), pilot.clone(), second.clone()].into(),
                "{point}: {:?}",
                season().keys()
            );
            let kept = if later < DAY {
                gone.clone()
            } else {
                BTreeMap::new()
            };
            assert!(replaced() == kept, "{point}: {:?}", replaced().keys());
        }
        let conn = rusqlite::Connection::open(world.dir.path().join("fusenet.db")).unwrap();
        let files: Vec<String> = conn
            .prepare("SELECT file FROM episode WHERE file IS NOT NULL ORDER BY number")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let has = [&pilot.0, &second.0].map(|name| format!("{SEASON}/{name}"));
        assert_eq!(files, has, "{point}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn subtitles_resume_across_filing_retirement_and_undo() {
    let scene = prepare(Kind::Better, true).await;
    let now = scene.world.now;
    let run = |seconds, point| step(&scene.world, now + seconds, point);
    let swap = &scene.swaps[0];
    let season = scene.world.library.join(SEASON);
    let old = season.join(&swap.old.0).with_extension("en.srt");
    let new = season.join(&swap.new.0).with_extension("en.srt");
    let retained = scene.world.library.join(INCOMING).join(REPLACED);
    let kept = retained.join("1").join(old.file_name().unwrap());
    let displaced = retained.join("2").join(new.file_name().unwrap());
    died(
        &run(0, Some("mid_library_place")),
        "after moving just the video",
    );
    assert!(!new.exists());
    died(
        &run(60, Some("after_replaced_move")),
        "before recording the old files",
    );
    assert_eq!(fs::read(&new).unwrap(), b"new captions");
    assert_eq!(fs::read(&kept).unwrap(), b"old captions");
    lived(&run(120, None), "finish the upgrade");
    died(
        &run(180, Some("after_undo_move")),
        "before restoring the old subtitle",
    );
    lived(&run(240, None), "finish the undo");
    lived(&run(300, None), "retire the displaced release");
    assert_eq!(fs::read(&old).unwrap(), b"old captions");
    assert_eq!(fs::read(&displaced).unwrap(), b"new captions");
    assert!(!new.exists());
    assert!(!kept.exists());
}
