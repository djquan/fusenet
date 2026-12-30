//! Upgrades and Replace of a movie, by the whole watcher on real parts, as `series_upgrades` has them
//! for an episode. Each test reads the bytes of both files after: at every moment the old file or the
//! new one is whole in the library or in `.fusenet/replaced/`, and nothing that fusenet did not place
//! and record is moved or removed. `movies_crash_points` has the crashes between the steps.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use fusenet_server::collect::{INCOMING, REPLACED, replaced as retiring};
use fusenet_server::domain::{MovieId, MovieState, NzoId, SearchNote};
use fusenet_server::movies::{AddMovie, MovieError};
use fusenet_server::retry::{Retried, Retrier};
use fusenet_server::store::{GaveWay, MovieEnd, MovieFile};
use fusenet_testserver::{Faults, Release};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{Resolution, Source};

use crate::common::{new_job, nzo};
use crate::movies_kit::{DAY, Spec, World, any, release, up_to};
use crate::series_watch_kit::files_below;

/// What the news server has, by the number a test names it by.
const FILES: [(&str, usize); 5] = [
    ("quiet.720p.mkv", 10_000),
    ("quiet.1080p.mkv", 20_000),
    ("quiet.proper.mkv", 21_000),
    ("quiet.real.proper.mkv", 22_000),
    ("quiet.other.720p.mkv", 12_000),
];
const P720: usize = 0;
const P1080: usize = 1;
const PROPER: usize = 2;
const REAL_PROPER: usize = 3;
const OTHER_720: usize = 4;

/// The movie came to cinemas so many days ago.
const CINEMAS: i64 = -100;
const TMDB: u32 = 7;

fn title(w: &World, file: usize) -> String {
    let rest = match file {
        P720 => "720p.WEB.h264-FUSE",
        P1080 => "1080p.WEB.h264-FUSE",
        PROPER => "PROPER.1080p.WEB.h264-FUSE",
        REAL_PROPER => "REAL.PROPER.1080p.WEB.h264-FUSE",
        OTHER_720 => "720p.WEB.h264-OTHER",
        other => panic!("{other}"),
    };
    format!("Quiet.Harbor.{}.{rest}", w.year(CINEMAS))
}

fn list(w: &World, files: &[usize]) {
    let listed = |file: &usize| release(&title(w, *file), Some(TMDB), w.nzb(*file));
    w.indexer.set_releases(files.iter().map(listed).collect());
}

/// Where the movie's file of `quality` goes, the `copy`th of its name.
fn path(w: &World, copy: u32, quality: &str) -> String {
    let name = format!("Quiet Harbor ({})", w.year(CINEMAS));
    match copy {
        1 => format!("{name}/{name} [{quality} WEB-DL].mkv"),
        copy => format!("{name}/{name} ({copy}) [{quality} WEB-DL].mkv"),
    }
}

/// A world whose movie came out at home ten days ago, with nothing listed.
async fn world() -> World {
    let w = World::start(Spec::new(&FILES)).await;
    w.tmdb
        .set_movies(vec![w.film(TMDB, "Quiet Harbor", CINEMAS, Some(-10))]);
    w
}

async fn add(w: &World, how: AddMovie) -> MovieId {
    w.app.movies().add(TMDB, how).await.unwrap()
}

/// Reads the feed: the watcher does each fifteen minutes.
async fn feed(w: &mut World) {
    w.advance(15 * 60);
    w.step().await;
}

/// The job of the movie's live grab.
async fn fetching(w: &World) -> Option<NzoId> {
    let mut live = w.store.live_movie_grabs().await.unwrap();
    assert!(live.len() <= 1, "{live:?}");
    live.pop().map(|grab| grab.nzo_id)
}

/// Waits for the job of the live grab and lets the watcher import it.
async fn import(w: &mut World) {
    let job = fetching(w).await.expect("something is being fetched");
    w.completed(&job).await;
    w.step().await;
    sound(w).await;
}

/// A world whose movie is here in 720p, with 1080p wanted.
async fn with_720() -> (World, MovieId) {
    let mut w = world().await;
    list(&w, &[P720]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [path(&w, 1, "720p")]);
    (w, id)
}

/// [`with_720`] with a 1080p release fetched and not imported yet.
async fn with_1080_fetched() -> (World, MovieId, NzoId) {
    let (mut w, id) = with_720().await;
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    let job = w.view(id).await.better.expect("a better one is fetched");
    w.completed(&job).await;
    (w, id, job)
}

/// The files that were replaced, each as `<n>/<name>` with its bytes.
fn replaced(w: &World) -> Vec<(String, Vec<u8>)> {
    let root = w.library.join(INCOMING).join(REPLACED);
    files_below(&root)
        .into_iter()
        .map(|path| (path.clone(), fs::read(root.join(path)).unwrap()))
        .collect()
}

fn name_of(path: &str) -> &str {
    Path::new(path).file_name().unwrap().to_str().unwrap()
}

/// The file the store has of the movie.
async fn recorded(w: &World, id: MovieId) -> (PathBuf, u64) {
    let file = w.view(id).await.movie.file.unwrap();
    (file.path, file.size)
}

/// The file the movie has is whole in the library.
async fn sound(w: &World) {
    for view in w.app.movies().list().await.unwrap() {
        let Some(file) = view.movie.file else {
            continue;
        };
        let there = fs::symlink_metadata(w.library.join(&file.path)).unwrap();
        assert!(there.is_file() && there.len() == file.size, "{file:?}");
    }
}

fn library_bytes(w: &World, path: &str) -> Vec<u8> {
    fs::read(w.library.join(path)).unwrap()
}

fn rows(w: &World, table: &str) -> i64 {
    w.sql(|conn| {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    })
}

fn titles(w: &World, files: &[usize]) -> Vec<String> {
    files.iter().map(|file| title(w, *file)).collect()
}

// Upgrades.

#[tokio::test]
async fn undo_upgrade_checks_the_retained_movie_and_the_current_one_even_at_the_same_size() {
    for change_old in [true, false] {
        let (mut w, id, _) = with_1080_fetched().await;
        w.step().await;
        let old = path(&w, 1, "720p");
        let current = w.library.join(path(&w, 1, "1080p"));
        let kept = w
            .library
            .join(INCOMING)
            .join(REPLACED)
            .join("1")
            .join(name_of(&old));
        let changed = if change_old { &kept } else { &current };
        let mine = vec![42; fs::metadata(changed).unwrap().len() as usize];
        let new = changed.with_extension("mine");
        fs::write(&new, &mine).unwrap();
        fs::rename(new, changed).unwrap();
        assert!(!w.app.movies().undo_upgrade(id, 1).await.unwrap());
        assert!(!w.library.join(old).exists());
        assert_eq!(fs::read(changed).unwrap(), mine);
        assert_eq!(recorded(&w, id).await.0, Path::new(&path(&w, 1, "1080p")));
        w.advance(7 * DAY);
        w.step().await;
        assert_eq!(
            fs::read(changed).unwrap(),
            mine,
            "cleanup leaves a person's file alone"
        );
    }
}

#[tokio::test]
async fn undo_upgrade_cannot_claim_a_movie_changed_while_the_old_file_waited_to_leave() {
    for change_old in [true, false] {
        let (mut w, id, _) = with_1080_fetched().await;
        let kept = w.library.join(INCOMING).join(REPLACED);
        fs::remove_dir(&kept).unwrap();
        fs::write(&kept, b"no room here").unwrap();
        w.step().await;
        let old = w.library.join(path(&w, 1, "720p"));
        let new = w.library.join(path(&w, 1, "1080p"));
        assert!(old.is_file() && new.is_file());
        let changed = if change_old { old } else { new };
        let mine = vec![37; fs::metadata(&changed).unwrap().len() as usize];
        let other = changed.with_extension("mine");
        fs::write(&other, &mine).unwrap();
        fs::rename(other, &changed).unwrap();
        fs::remove_file(kept).unwrap();
        w.step().await;
        assert!(!w.app.movies().undo_upgrade(id, 1).await.unwrap());
        assert_eq!(fs::read(&changed).unwrap(), mine);
        w.advance(7 * DAY);
        w.step().await;
        assert_eq!(fs::read(changed).unwrap(), mine);
    }
}

#[tokio::test]
async fn undo_upgrade_never_claims_a_strangers_copy_or_publishes_into_a_linked_folder() {
    for linked in [false, true] {
        let (mut w, id, _) = with_1080_fetched().await;
        w.step().await;
        let current = path(&w, 1, "1080p");
        let hidden = w.library.join(INCOMING).join(REPLACED).join("2");
        let outside = w.library.join("outside");
        let copy = hidden.join(name_of(&current));
        if linked {
            fs::create_dir(&outside).unwrap();
            symlink(&outside, &hidden).unwrap();
        } else {
            fs::create_dir(&hidden).unwrap();
            fs::write(&copy, w.video(P1080)).unwrap();
        }
        assert!(w.app.movies().undo_upgrade(id, 1).await.unwrap());
        assert_eq!(library_bytes(&w, &current), w.video(P1080));
        assert_eq!(library_bytes(&w, &path(&w, 1, "720p")), w.video(P720));
        w.advance(7 * DAY);
        w.step().await;
        assert_eq!(rows(&w, "replaced_file"), 0, "a collision is not retried");
        if linked {
            assert!(fs::read_dir(&outside).unwrap().next().is_none());
        } else {
            assert_eq!(fs::read(copy).unwrap(), w.video(P1080));
        }
    }
}

#[tokio::test]
async fn undo_upgrade_returns_to_the_previous_revision_without_reviving_an_older_offer() {
    let (mut w, id, _) = with_1080_fetched().await;
    w.step().await;
    for better in [PROPER, REAL_PROPER] {
        list(&w, &[better]);
        feed(&mut w).await;
        import(&mut w).await;
    }
    assert!(w.app.movies().undo_upgrade(id, 3).await.unwrap());
    assert_eq!(library_bytes(&w, &path(&w, 2, "1080p")), w.video(PROPER));
    assert_eq!(w.view(id).await.movie.age.revision, 2);
    assert_eq!(rows(&w, "replaced_file"), 3);
    assert_eq!(rows(&w, "upgrade"), 0, "no older offer can reappear");
    assert!(!w.app.movies().undo_upgrade(id, 2).await.unwrap());
    list(&w, &[REAL_PROPER]);
    feed(&mut w).await;
    assert!(fetching(&w).await.is_none());
}

#[tokio::test]
async fn undo_upgrade_never_applies_to_a_later_grab_or_an_expired_movie() {
    let (mut w, id, _) = with_1080_fetched().await;
    w.step().await;
    list(&w, &[PROPER]);
    feed(&mut w).await;
    assert!(fetching(&w).await.is_some());
    assert!(!w.app.movies().undo_upgrade(id, 1).await.unwrap());
    import(&mut w).await;
    assert!(!w.app.movies().undo_upgrade(id, 1).await.unwrap());
    w.advance(7 * DAY);
    assert!(!w.app.movies().undo_upgrade(id, 2).await.unwrap());
    assert_eq!(replaced(&w).len(), 2, "the watcher has not run cleanup");
    assert_eq!(w.library_files(), [path(&w, 2, "1080p")]);
    assert_eq!(library_bytes(&w, &path(&w, 2, "1080p")), w.video(PROPER));
}

#[tokio::test]
async fn the_first_acceptable_release_is_taken_at_once_and_the_wanted_one_replaces_it() {
    let (mut w, id) = with_720().await;
    let (sd, hd) = (path(&w, 1, "720p"), path(&w, 1, "1080p"));
    assert_eq!(w.notices(), [format!("movie:{id}")], "the movie is ready");
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    let view = w.view(id).await;
    assert!(
        matches!(view.state, MovieState::Have(quality) if quality.resolution == Resolution::R720),
        "it is had while a better one is fetched: {:?}",
        view.state
    );
    assert!(view.better.is_some());
    import(&mut w).await;

    assert_eq!(w.library_files(), std::slice::from_ref(&hd));
    assert_eq!(library_bytes(&w, &hd), w.video(P1080));
    let gone = format!("1/{}", name_of(&sd));
    assert_eq!(replaced(&w), [(gone.clone(), w.video(P720))]);
    assert_eq!(
        w.incoming_files(),
        [format!("{REPLACED}/{gone}")],
        "the finished folder went"
    );
    assert_eq!(w.notices().len(), 1, "an upgrade is told to nobody");

    // It is kept a week, and nothing else is ever fetched.
    w.advance(7 * DAY - 1);
    w.step().await;
    assert_eq!(replaced(&w).len(), 1, "a week is not over");
    w.advance(1);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert_eq!(rows(&w, "replaced_file"), 0);
    assert_eq!(library_bytes(&w, &hd), w.video(P1080));
    assert_eq!(w.downloaded(), titles(&w, &[P720, P1080]));
}

/// The feed lists every release there is, for weeks: each step up is one grab, and there are few.
#[tokio::test]
async fn the_same_feed_read_for_weeks_replaces_a_file_step_by_step_and_never_back() {
    let (mut w, _) = with_720().await;
    for next in [P1080, PROPER, REAL_PROPER] {
        let so_far: Vec<usize> = (0..=next).collect();
        list(&w, &so_far);
        feed(&mut w).await;
        assert_eq!(w.downloaded().last(), Some(&title(&w, next)));
        import(&mut w).await;
    }
    let hd = path(&w, 1, "1080p");
    assert_eq!(
        w.library_files(),
        std::slice::from_ref(&hd),
        "the name the first 1080p had is free again"
    );
    assert_eq!(library_bytes(&w, &hd), w.video(REAL_PROPER));
    let kept: Vec<Vec<u8>> = replaced(&w).into_iter().map(|(_, bytes)| bytes).collect();
    assert_eq!(kept, [w.video(P720), w.video(P1080), w.video(PROPER)]);
    list(&w, &[P720, P1080, PROPER, REAL_PROPER, OTHER_720]);
    for _ in 0..60 {
        w.advance(DAY / 2);
        w.step().await;
    }
    assert_eq!(w.downloaded().len(), 4);
}

#[tokio::test]
async fn a_movie_with_no_upgrades_or_not_monitored_or_after_two_weeks_keeps_what_it_has() {
    let (mut w, id) = with_720().await;
    let movies = w.app.movies().clone();
    let wish = |upgrade| Wish {
        upgrade,
        ..up_to(Resolution::R1080).wish
    };
    list(&w, &[P1080, PROPER]);
    movies.set_wish(id, wish(false)).await.unwrap();
    feed(&mut w).await;
    assert_eq!(fetching(&w).await, None, "no upgrades");
    movies.set_wish(id, wish(true)).await.unwrap();
    movies.set_monitored(id, false).await.unwrap();
    feed(&mut w).await;
    assert_eq!(fetching(&w).await, None, "not monitored");
    movies.set_monitored(id, true).await.unwrap();
    w.advance(14 * DAY);
    w.step().await;
    feed(&mut w).await;
    assert_eq!(w.downloaded(), titles(&w, &[P720]), "the window is over");
    assert_eq!(w.library_files(), [path(&w, 1, "720p")]);
}

/// A file that was in the library when the movie was added, and the row an update leaves.
#[tokio::test]
async fn a_file_that_was_found_downloads_nothing_by_itself_with_upgrades_turned_on() {
    let mut w = world().await;
    let sd = path(&w, 1, "720p");
    fs::create_dir_all(w.library.join(&sd).parent().unwrap()).unwrap();
    fs::write(w.library.join(&sd), b"from before").unwrap();
    let id = add(&w, up_to(Resolution::R1080)).await;
    assert!(matches!(w.state(id).await, MovieState::Have(_)));
    list(&w, &[P1080, PROPER]);
    for _ in 0..40 {
        w.advance(DAY);
        w.step().await;
    }
    assert!(w.indexer.requests().is_empty(), "no indexer is asked");
}

/// What was in the way of a first import is the person's: it is the movie's file, and no upgrade ever
/// takes its place.
#[tokio::test]
async fn a_file_of_a_person_that_was_in_the_way_is_never_upgraded() {
    let mut w = world().await;
    list(&w, &[P1080]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    let hd = path(&w, 1, "1080p");
    fs::create_dir_all(w.library.join(&hd).parent().unwrap()).unwrap();
    fs::write(w.library.join(&hd), b"mine").unwrap();
    import(&mut w).await;
    assert_eq!(recorded(&w, id).await, (PathBuf::from(&hd), 4));
    list(&w, &[P1080, PROPER, REAL_PROPER]);
    for _ in 0..5 {
        feed(&mut w).await;
    }
    assert_eq!(library_bytes(&w, &hd), b"mine");
    assert_eq!(w.downloaded(), titles(&w, &[P1080]));
}

/// The world of the tests of a job that holds no video.
async fn with_a_fake() -> World {
    let files = [("readme.txt", 5_000), ("good.mkv", 20_000)];
    let w = World::start(Spec::new(&files)).await;
    w.tmdb
        .set_movies(vec![w.film(TMDB, "Quiet Harbor", CINEMAS, Some(-10))]);
    w
}

fn offer(w: &World, rest: &str, file: usize) {
    let title = format!("Quiet.Harbor.{}.{rest}", w.year(CINEMAS));
    w.indexer
        .set_releases(vec![release(&title, Some(TMDB), w.nzb(file))]);
}

/// A person's own file is where an import would have put one, and the job brings no video. It is the
/// movie's, and nothing fusenet does by itself takes it away.
#[tokio::test]
async fn a_persons_file_is_never_taken_for_the_import_of_a_job_with_no_video() {
    let mut w = with_a_fake().await;
    offer(&w, "720p.WEB.h264-FAKE", 0);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    let mine = path(&w, 1, "720p");
    fs::create_dir_all(w.library.join(&mine).parent().unwrap()).unwrap();
    fs::write(w.library.join(&mine), b"mine, the only copy").unwrap();
    import(&mut w).await;
    assert_eq!(recorded(&w, id).await, (PathBuf::from(&mine), 19));
    offer(&w, "1080p.WEB.h264-GOOD", 1);
    for _ in 0..3 {
        feed(&mut w).await;
        assert_eq!(fetching(&w).await, None, "it is never upgraded by itself");
    }
    w.advance(8 * DAY);
    w.step().await;
    assert_eq!(library_bytes(&w, &mine), b"mine, the only copy");
    assert_eq!(w.library_files(), [mine]);
}

/// The person deletes fusenet's file and puts a cut of their own there, under the name a better one
/// would get. The better release holds no video, so theirs is not what it brought.
#[tokio::test]
async fn a_persons_file_is_not_the_one_an_upgrade_with_no_video_brought() {
    let mut w = with_a_fake().await;
    offer(&w, "720p.WEB.h264-GOOD", 1);
    let id = add(&w, up_to(Resolution::R2160)).await;
    w.step().await;
    import(&mut w).await;
    offer(&w, "1080p.WEB.h264-FAKE", 0);
    feed(&mut w).await;
    let job = fetching(&w).await.unwrap();
    w.completed(&job).await;
    let mine = path(&w, 1, "1080p");
    fs::remove_file(w.library.join(path(&w, 1, "720p"))).unwrap();
    fs::write(w.library.join(&mine), b"mine").unwrap();
    w.step().await;
    assert_eq!(w.blocks(id).len(), 1, "the release brought nothing");
    assert_ne!(recorded(&w, id).await.0, Path::new(&mine));
    offer(&w, "2160p.WEB.h264-GOOD", 1);
    feed(&mut w).await;
    import(&mut w).await;
    w.advance(8 * DAY);
    w.step().await;
    assert_eq!(library_bytes(&w, &mine), b"mine");
}

/// A person copied the same release there themselves. That its bytes are those of the job's is no
/// record of who put it there.
#[tokio::test]
async fn a_persons_copy_of_the_very_same_file_is_theirs() {
    let mut w = world().await;
    list(&w, &[P720]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    let sd = path(&w, 1, "720p");
    fs::create_dir_all(w.library.join(&sd).parent().unwrap()).unwrap();
    fs::write(w.library.join(&sd), w.video(P720)).unwrap();
    import(&mut w).await;
    assert_eq!(recorded(&w, id).await.0, Path::new(&sd));
    list(&w, &[P1080]);
    feed(&mut w).await;
    assert_eq!(fetching(&w).await, None);
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
}

/// The disk of the library is not mounted, and its mount point is there and empty: nothing is written
/// below it, and the import is made once the disk is back.
#[tokio::test]
async fn an_upgrade_waits_while_the_disk_of_the_file_is_away() {
    let (mut w, id, _) = with_1080_fetched().await;
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    fs::create_dir(&w.library).unwrap();
    for _ in 0..3 {
        w.step().await;
        w.advance(DAY);
    }
    let on_the_mount_point = w.library_files();
    fs::remove_dir_all(&w.library).unwrap();
    fs::rename(&away, &w.library).unwrap();
    assert_eq!(on_the_mount_point, [""; 0]);
    sound(&w).await;
    let warnings = w.warnings();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].contains("could not be imported"));
    assert!(warnings[1].contains("no movie is grabbed"));

    w.advance(DAY);
    w.step().await;
    sound(&w).await;
    let hd = path(&w, 1, "1080p");
    assert_eq!(w.library_files(), std::slice::from_ref(&hd));
    assert_eq!(recorded(&w, id).await.0, Path::new(&hd));
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

/// The better release is fetched while the disk is away, so its job is on the mount point too. The movie
/// is never said to have a file that is not in its library.
#[tokio::test]
async fn an_upgrade_that_is_fetched_while_the_disk_is_away_is_not_filed_below_its_mount_point() {
    let (mut w, id) = with_720().await;
    let sd = path(&w, 1, "720p");
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    fs::create_dir(&w.library).unwrap();
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    if let Some(job) = fetching(&w).await {
        w.completed(&job).await;
        w.step().await;
    }
    assert_eq!(w.library_files(), [""; 0]);
    fs::remove_dir_all(&w.library).unwrap();
    fs::rename(&away, &w.library).unwrap();
    w.advance(DAY);
    w.step().await;
    sound(&w).await;
    assert_eq!(recorded(&w, id).await.0, Path::new(&sd));
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
}

/// Puts an empty folder in the place of the library, as the mount point of a disk that is not mounted.
fn unmount(w: &World) -> PathBuf {
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    fs::create_dir(&w.library).unwrap();
    away
}

/// Lists a release of a second movie, which has no file yet, and adds the movie.
async fn add_second(w: &World) -> MovieId {
    w.tmdb.set_movies(vec![
        w.film(TMDB, "Quiet Harbor", CINEMAS, Some(-10)),
        w.film(8, "Loud River", CINEMAS, Some(-10)),
    ]);
    let title = format!("Loud.River.{}.1080p.WEB.h264-FUSE", w.year(CINEMAS));
    w.indexer
        .set_releases(vec![release(&title, Some(8), w.nzb(P1080))]);
    w.app.movies().add(8, any()).await.unwrap()
}

/// The movie has no file whose folder could be missed, so only the library itself can tell.
#[tokio::test]
async fn the_first_file_of_a_movie_waits_while_the_library_is_an_empty_mount_point() {
    let (mut w, _) = with_720().await;
    let away = unmount(&w);
    let id = add_second(&w).await;
    w.step().await;
    assert!(fetching(&w).await.is_none(), "nothing is grabbed");
    assert_eq!(files_below(&w.library), [""; 0]);

    fs::remove_dir(&w.library).unwrap();
    fs::rename(&away, &w.library).unwrap();
    w.app.movies().ask_search(id).await.unwrap();
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.library_files().len(), 2);
}

/// It was grabbed before the disk went, and its job is published on the mount point.
#[tokio::test]
async fn a_first_file_that_was_fetched_is_not_filed_below_an_empty_mount_point() {
    let (mut w, _) = with_720().await;
    let id = add_second(&w).await;
    w.news.set_faults(Faults {
        hold: [w.source.message_id(P1080, 1)].into(),
        ..Faults::default()
    });
    w.step().await;
    let job = fetching(&w).await.expect("the second movie is fetched");
    unmount(&w);
    w.news.set_faults(Faults::default());
    w.completed(&job).await;
    w.step().await;
    assert_eq!(w.library_files(), [""; 0]);
    assert_eq!(w.view(id).await.movie.file, None);
    assert_eq!(fetching(&w).await, Some(job), "it is tried again");
}

/// Takes away what this version tells a library by, the folder and the row, which the one before it left
/// neither of.
fn as_the_version_before_left_it(w: &World) {
    fs::remove_dir_all(w.library.join(INCOMING)).unwrap();
    w.sql(|conn| conn.execute("DELETE FROM meta WHERE key = 'libraries'", []))
        .unwrap();
}

/// The version before this one filed the first movie. The store has the file it filed there.
#[tokio::test]
async fn a_library_that_an_earlier_version_filed_in_is_told_from_an_empty_mount_point() {
    let (mut w, _) = with_720().await;
    as_the_version_before_left_it(&w);
    unmount(&w);
    add_second(&w).await;
    w.step().await;
    assert!(fetching(&w).await.is_none(), "nothing is grabbed");
}

/// This version saw the library with its movies in it before somebody emptied it, or chose an empty
/// folder in its place. Neither is a mount point.
#[tokio::test]
async fn a_library_of_an_earlier_version_that_is_emptied_or_moved_takes_movies_again() {
    for moved in [false, true] {
        let (mut w, _) = with_720().await;
        as_the_version_before_left_it(&w);
        w.step().await;
        if moved {
            let dir = w.places.path().join("moved");
            fs::create_dir(&dir).unwrap();
            put_library_at(&w, &dir).await;
        } else {
            for entry in fs::read_dir(&w.library).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() != INCOMING {
                    fs::remove_dir_all(entry.path()).unwrap();
                }
            }
        }
        add_second(&w).await;
        w.step().await;
        assert!(fetching(&w).await.is_some(), "moved: {moved}");
    }
}

/// A person chooses a new, empty folder before this version looked at the library for the first time. The
/// store has a movie's file, and none in that folder, so it is the library and takes the next movie.
#[tokio::test]
async fn a_new_empty_folder_is_the_library_whatever_was_filed_in_another() {
    let (mut w, _) = with_720().await;
    as_the_version_before_left_it(&w);
    let dir = w.places.path().join("new");
    fs::create_dir(&dir).unwrap();
    put_library_at(&w, &dir).await;
    let id = add_second(&w).await;
    w.step().await;
    let job = fetching(&w).await.expect("the movie is fetched");
    w.completed(&job).await;
    w.step().await;
    let file = w.view(id).await.movie.file.expect("it is filed").path;
    assert_eq!(fs::read(dir.join(file)).unwrap(), w.video(P1080));
}

/// Writes `dir` as the folder of the movies' category.
async fn put_library_at(w: &World, dir: &Path) {
    let dir = dir.display().to_string();
    let edit = w.app.writer().edit(move |document| {
        let categories = document["category"].as_array_of_tables_mut().unwrap();
        let films = (categories.iter_mut())
            .find(|table| table["name"].as_str() == Some("films"))
            .unwrap();
        films["dir"] = fusenet_config::toml_edit::value(dir);
    });
    edit.await.unwrap();
}

/// A person's own download of the category goes in the category's folder, which on a disk that is not
/// mounted is made on the disk below. It is no sign of the library.
#[tokio::test]
async fn a_persons_job_published_on_the_empty_mount_point_does_not_make_it_the_library() {
    let (mut w, _) = with_720().await;
    unmount(&w);
    let staged = w.store.stage(w.nzb(OTHER_720)).await.unwrap();
    let mut mine = new_job(nzo(90), staged);
    mine.target.output_dir = w.library.clone();
    mine.target.folder = "Mine.2020.720p".to_owned();
    w.store.add_job(mine).await.unwrap();
    w.dispatcher.wake();
    w.completed(&nzo(90)).await;
    let published = w.library_files();
    assert_eq!(published.len(), 1, "{published:?}");

    add_second(&w).await;
    w.step().await;
    assert!(fetching(&w).await.is_none(), "nothing is grabbed");
    assert_eq!(w.library_files(), published);
}

/// The person clears History while the disk is away, or it is pruned. Their download stays on the disk
/// below the mount point, and is no more a sign of the library than it was before.
#[tokio::test]
async fn a_persons_job_that_history_forgot_does_not_make_the_mount_point_the_library() {
    let (mut w, _) = with_720().await;
    unmount(&w);
    let staged = w.store.stage(w.nzb(OTHER_720)).await.unwrap();
    let mut mine = new_job(nzo(90), staged);
    mine.target.output_dir = w.library.clone();
    mine.target.folder = "Mine.2020.720p".to_owned();
    w.store.add_job(mine).await.unwrap();
    w.dispatcher.wake();
    w.completed(&nzo(90)).await;
    let id = nzo(90).to_string();
    w.sql(move |conn| conn.execute("DELETE FROM job WHERE nzo_id = ?1", [id]))
        .unwrap();
    add_second(&w).await;
    w.step().await;
    assert!(fetching(&w).await.is_none(), "nothing is grabbed");
}

/// Whoever empties a library leaves what is hidden in it, or puts something in it.
#[tokio::test]
async fn a_library_that_somebody_emptied_takes_movies_again() {
    for whole in [false, true] {
        let (mut w, _) = with_720().await;
        for entry in fs::read_dir(&w.library).unwrap() {
            let entry = entry.unwrap();
            if whole || entry.file_name() != INCOMING {
                fs::remove_dir_all(entry.path()).unwrap();
            }
        }
        if whole {
            fs::create_dir(w.library.join("Mine (2001)")).unwrap();
        }
        add_second(&w).await;
        w.step().await;
        let job = fetching(&w).await.expect("the second movie is fetched");
        w.completed(&job).await;
        w.step().await;
        assert_eq!(w.library_files().len(), 1, "{whole}");
    }
}

/// The feed missed it: a file below the wanted resolution is searched for a day and a week after it
/// came.
#[tokio::test]
async fn a_better_file_is_searched_for_a_day_and_a_week_after_the_first() {
    let (mut w, _) = with_720().await;
    list(&w, &[]);
    let searches = |w: &World| {
        let seen = w.searches();
        seen.iter()
            .filter(|seen| seen.param("tmdbid").is_some())
            .count()
    };
    let mut when = Vec::new();
    for hour in 1..=24 * 20 {
        w.advance(3_600);
        let before = searches(&w);
        w.step().await;
        if searches(&w) > before {
            when.push(hour / 24);
        }
    }
    assert_eq!(when, [1, 7]);
}

/// A person's Search of a movie that is below what is wanted finds the better one, and of one that is
/// as wanted asks for nothing.
#[tokio::test]
async fn a_persons_search_upgrades_a_movie_that_is_below_what_is_wanted() {
    let (mut w, id) = with_720().await;
    w.app.movies().set_monitored(id, false).await.unwrap();
    list(&w, &[P720, P1080]);
    w.advance(11 * 60);
    w.app.movies().ask_search(id).await.unwrap();
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [path(&w, 1, "1080p")]);
    let asked = w.searches().len();
    w.app.movies().ask_search(id).await.unwrap();
    w.step().await;
    assert_eq!(w.searches().len(), asked);
    let result = w.view(id).await.search.unwrap().result;
    assert_eq!(result.note, Some(SearchNote::NothingWanted));
}

#[tokio::test]
async fn an_upgrade_that_fails_blocks_its_release_tells_nobody_and_the_file_stays() {
    let (mut w, id) = with_720().await;
    w.lose(P1080);
    list(&w, &[P1080]);
    feed(&mut w).await;
    let job = fetching(&w).await.unwrap();
    w.failed(&job).await;
    w.step().await;
    let sd = path(&w, 1, "720p");
    assert_eq!(w.library_files(), std::slice::from_ref(&sd));
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
    assert_eq!(w.blocks(id).len(), 1);
    assert_eq!(rows(&w, "movie_search WHERE finished IS NULL"), 0);
    w.news.set_faults(Faults::default());
    for _ in 0..5 {
        feed(&mut w).await;
    }
    assert_eq!(w.downloaded(), titles(&w, &[P720, P1080]));
    assert_eq!(w.notices().len(), 1, "it was ready, and it still is");
}

/// A spammer posts better releases that hold no video. Five in a week and no more are fetched.
#[tokio::test]
async fn bad_upgrades_cost_an_indexer_five_grabs_a_week_and_say_no_failure() {
    let mut files = vec![("quiet.720p.mkv", 10_000)];
    files.extend(
        [
            "a.nfo", "b.nfo", "c.nfo", "d.nfo", "e.nfo", "f.nfo", "g.nfo",
        ]
        .map(|n| (n, 5_000)),
    );
    let mut w = World::start(Spec::new(&files)).await;
    w.tmdb
        .set_movies(vec![w.film(TMDB, "Quiet Harbor", CINEMAS, Some(-10))]);
    list(&w, &[P720]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    import(&mut w).await;
    let bad: Vec<Release> = (1..files.len())
        .map(|file| {
            let title = format!("Quiet.Harbor.{}.1080p.WEB.h264-BAD{file}", w.year(CINEMAS));
            release(&title, Some(TMDB), w.nzb(file))
        })
        .collect();
    w.indexer.set_releases(bad);
    for _ in 0..12 {
        feed(&mut w).await;
        if let Some(job) = fetching(&w).await {
            w.completed(&job).await;
        }
    }
    assert_eq!(w.blocks(id).len(), 5);
    assert_eq!(w.downloaded().len(), 1 + 5);
    assert_eq!(library_bytes(&w, &path(&w, 1, "720p")), w.video(P720));
    assert!(replaced(&w).is_empty());
    assert_eq!(w.notices().len(), 1);
}

#[tokio::test]
async fn a_better_source_of_the_same_resolution_is_left_alone() {
    let mut w = world().await;
    list(&w, &[P1080]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    import(&mut w).await;
    let remux = format!("Quiet.Harbor.{}.1080p.BluRay.REMUX-FUSE", w.year(CINEMAS));
    w.indexer
        .set_releases(vec![release(&remux, Some(TMDB), w.nzb(PROPER))]);
    feed(&mut w).await;
    assert_eq!(fetching(&w).await, None);
    let state = w.state(id).await;
    assert!(matches!(state, MovieState::Have(quality) if quality.source == Source::WebDl));
}

// What a person does to the files meanwhile.

#[tokio::test]
async fn a_file_a_person_replaced_while_a_better_one_was_fetched_is_theirs_and_stays() {
    let (mut w, id, job) = with_1080_fetched().await;
    let sd = path(&w, 1, "720p");
    fs::write(w.library.join(&sd), b"my own copy").unwrap();
    w.step().await;
    assert_eq!(w.library_files(), std::slice::from_ref(&sd));
    assert_eq!(library_bytes(&w, &sd), b"my own copy");
    assert!(replaced(&w).is_empty());
    assert!(w.blocks(id).is_empty(), "the release is not to blame");
    assert_eq!(fetching(&w).await, None);
    let row = w.job(&job).await.unwrap();
    assert_eq!(
        files_below(&w.folder_of(&row)).len(),
        1,
        "the job keeps its own"
    );
    assert_eq!(recorded(&w, id).await, (PathBuf::from(&sd), 11));
    // It is never upgraded by itself from now on.
    list(&w, &[P1080, PROPER, REAL_PROPER]);
    for _ in 0..10 {
        w.advance(DAY);
        w.step().await;
    }
    assert_eq!(w.downloaded(), titles(&w, &[P720, P1080]));
    assert_eq!(library_bytes(&w, &sd), b"my own copy");
}

#[tokio::test]
async fn a_file_a_person_deleted_or_renamed_is_not_missed_and_the_new_one_is_filed() {
    for renamed in [true, false] {
        let (mut w, id, _) = with_1080_fetched().await;
        let old = w.library.join(path(&w, 1, "720p"));
        let mine = old.with_file_name("favourite.mkv");
        if renamed {
            fs::rename(&old, &mine).unwrap();
        } else {
            fs::remove_file(&old).unwrap();
        }
        w.step().await;
        sound(&w).await;
        let hd = path(&w, 1, "1080p");
        assert_eq!(library_bytes(&w, &hd), w.video(P1080));
        assert_eq!(recorded(&w, id).await.0, Path::new(&hd));
        assert!(replaced(&w).is_empty(), "there was nothing to move");
        assert_eq!(rows(&w, "replaced_file"), 0);
        if renamed {
            assert_eq!(fs::read(&mine).unwrap(), w.video(P720));
        }
    }
}

#[tokio::test]
async fn a_link_or_a_folder_in_the_place_of_the_file_is_never_touched() {
    let (mut w, id, _) = with_1080_fetched().await;
    let sd = path(&w, 1, "720p");
    let old = w.library.join(&sd);
    let elsewhere = w.dir.path().join("elsewhere.mkv");
    fs::copy(&old, &elsewhere).unwrap();
    fs::remove_file(&old).unwrap();
    symlink(&elsewhere, &old).unwrap();
    w.step().await;
    assert_eq!(fs::read_link(&old).unwrap(), elsewhere);
    assert_eq!(fs::read(&elsewhere).unwrap(), w.video(P720));
    assert!(replaced(&w).is_empty());
    assert_eq!(recorded(&w, id).await.0, Path::new(&sd));

    let (mut w, _, _) = with_1080_fetched().await;
    let old = w.library.join(path(&w, 1, "720p"));
    fs::remove_file(&old).unwrap();
    fs::create_dir(&old).unwrap();
    fs::write(old.join("inside.txt"), b"mine").unwrap();
    w.step().await;
    assert_eq!(fs::read(old.join("inside.txt")).unwrap(), b"mine");
    assert!(replaced(&w).is_empty());
}

/// Somebody's own file has the name the new one would get, and the next one too.
#[tokio::test]
async fn files_of_a_person_at_the_names_the_new_one_would_get_are_passed_by() {
    let (mut w, id, _) = with_1080_fetched().await;
    let [first, second, third] = [1, 2, 3].map(|copy| path(&w, copy, "1080p"));
    fs::write(w.library.join(&first), b"mine").unwrap();
    fs::write(w.library.join(&second), vec![0; 20_000]).unwrap();
    w.step().await;
    sound(&w).await;
    assert_eq!(library_bytes(&w, &first), b"mine");
    assert_eq!(
        library_bytes(&w, &second),
        vec![0; 20_000],
        "a file of the same size that is another"
    );
    assert_eq!(library_bytes(&w, &third), w.video(P1080));
    assert_eq!(recorded(&w, id).await.0, Path::new(&third));
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

/// The movie's folder cannot be written: the new file waits where it is, and the old one is had.
#[tokio::test]
async fn a_library_that_takes_no_file_keeps_the_old_one_and_the_import_is_made_later() {
    use std::os::unix::fs::PermissionsExt;
    let (mut w, id, _) = with_1080_fetched().await;
    let sd = path(&w, 1, "720p");
    let folder = w.library.join(&sd).parent().unwrap().to_owned();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(folder.join("probe"), b"").is_ok() {
        println!("SKIP: this user writes where nobody may");
        return;
    }
    w.step().await;
    assert_eq!(w.library_files(), std::slice::from_ref(&sd));
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
    assert_eq!(
        rows(&w, "movie_grab WHERE settled IS NULL AND tries = 1"),
        1
    );
    assert!(replaced(&w).is_empty());

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    w.advance(60);
    w.step().await;
    let hd = path(&w, 1, "1080p");
    assert_eq!(w.library_files(), std::slice::from_ref(&hd));
    assert_eq!(replaced(&w)[0].1, w.video(P720));
    assert_eq!(recorded(&w, id).await.0, Path::new(&hd));
}

/// The new file is in its place and the old one cannot leave: both are whole, it is said once, also
/// when the watcher of the shows tries too, and the next step that can moves it.
#[tokio::test]
async fn a_replaced_file_that_cannot_leave_stays_and_is_moved_once_it_can() {
    let (mut w, _, _) = with_1080_fetched().await;
    let (sd, hd) = (path(&w, 1, "720p"), path(&w, 1, "1080p"));
    let kept = w.library.join(INCOMING).join(REPLACED);
    fs::remove_dir(&kept).unwrap();
    fs::write(&kept, b"a file where the folder goes").unwrap();
    let mut shows = fusenet_server::series::Watch::new(w.app.clone()).stepped();
    for _ in 0..3 {
        w.step().await;
        assert!(shows.step().await);
        w.advance(60);
    }
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
    assert_eq!(library_bytes(&w, &hd), w.video(P1080));
    let said = w.warnings();
    let said = said
        .iter()
        .filter(|text| text.contains("could not be moved"));
    assert_eq!(said.count(), 1);

    fs::remove_file(&kept).unwrap();
    w.step().await;
    assert_eq!(w.library_files(), [hd]);
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

/// The watcher of the shows and that of the movies both move what gave way, of one table. At once
/// they take turns: nothing is moved twice, and nothing is said to have failed.
#[tokio::test(flavor = "multi_thread")]
async fn two_watchers_that_retire_at_once_move_each_file_once() {
    let (mut w, id) = with_720().await;
    let mut olds = Vec::new();
    for number in 0..40 {
        // Another file takes the movie's place each time, as an import would settle it.
        let had = recorded(&w, id).await;
        olds.push(fs::read(w.library.join(&had.0)).unwrap());
        let job = NzoId::parse(&format!("SABnzbd_nzo_{number:08}")).unwrap();
        w.sql(|conn| {
            conn.execute(
                "INSERT INTO movie_grab (nzo_id, movie, indexer, guid, title, quality, grabbed) \
                 VALUES (?1, ?2, 3, 'g', 'Release', '720p WEB-DL', 1)",
                rusqlite::params![job.as_str(), id.get()],
            )
            .unwrap()
        });
        let next = had.0.with_file_name(format!("n{number}.mkv"));
        fs::write(w.library.join(&next), format!("file {number}")).unwrap();
        let size = fs::metadata(w.library.join(&next)).unwrap().len();
        let end = MovieEnd::Filed {
            file: MovieFile {
                path: next,
                size,
                quality: "720p WEB-DL".parse().unwrap(),
            },
            replaced: Some(GaveWay::new(w.library.clone(), had.0, had.1)),
        };
        let now = w.clock.now();
        assert!(w.store.settle_movie_grab(&job, now, end).await.unwrap());
    }
    let calls = (0..4).map(|_| {
        let (store, now) = (w.store.clone(), w.clock.now());
        tokio::spawn(async move { retiring::retire(&store, now).await.unwrap() })
    });
    for call in calls.collect::<Vec<_>>() {
        assert_eq!(call.await.unwrap(), Vec::<String>::new());
    }
    let mut kept = replaced(&w);
    kept.sort_by_key(|(path, _)| path.split('/').next().unwrap().parse::<u32>().unwrap());
    let kept: Vec<Vec<u8>> = kept.into_iter().map(|(_, bytes)| bytes).collect();
    assert_eq!(kept, olds);
    w.step().await;
    sound(&w).await;
}

/// Two grabs of one movie: a job that failed is retried from History after a better release was filed.
/// The worse one does not replace the better.
#[tokio::test]
async fn a_worse_release_that_arrives_after_a_better_one_replaces_nothing() {
    let mut w = world().await;
    w.lose(P720);
    list(&w, &[P720]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    let failed = fetching(&w).await.unwrap();
    w.failed(&failed).await;
    list(&w, &[P1080]);
    w.advance(11 * 60);
    w.step().await;
    import(&mut w).await;
    let hd = path(&w, 1, "1080p");
    assert_eq!(w.library_files(), std::slice::from_ref(&hd));

    w.news.set_faults(Faults::default());
    let retried = Retrier::new(
        w.app.store(),
        w.app.live().engine(),
        w.app.adder().grabber(),
        w.app.dispatcher(),
    )
    .retry(&failed, None)
    .await
    .unwrap();
    let Retried::Download(job) = retried else {
        panic!("{retried:?}");
    };
    w.completed(&job).await;
    w.step().await;
    assert_eq!(w.library_files(), std::slice::from_ref(&hd));
    assert_eq!(library_bytes(&w, &hd), w.video(P1080));
    assert_eq!(recorded(&w, id).await.0, Path::new(&hd));
    assert!(replaced(&w).is_empty());
    assert_eq!(fetching(&w).await, None);
}

/// The clock of a machine that boots with none: it goes back years, and then on.
#[tokio::test]
async fn a_clock_that_jumps_loses_no_file_and_never_downloads_again() {
    let (mut w, _, _) = with_1080_fetched().await;
    let (hd, fetched) = (path(&w, 1, "1080p"), titles(&w, &[P720, P1080]));
    w.step().await;
    w.advance(-3_000 * DAY);
    w.step().await;
    assert_eq!(replaced(&w).len(), 1, "a clock gone back removes nothing");
    w.advance(3_000 * DAY + 6 * DAY);
    w.step().await;
    assert_eq!(replaced(&w).len(), 1);
    w.advance(4_000 * DAY);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert_eq!(library_bytes(&w, &hd), w.video(P1080));
    assert_eq!(w.downloaded(), fetched);
}

/// The movie is removed while its old file waits out its week, and added again.
#[tokio::test]
async fn a_movie_that_is_removed_leaves_its_replaced_file_to_its_week() {
    let (mut w, id, _) = with_1080_fetched().await;
    w.step().await;
    w.app.movies().remove(id).await.unwrap();
    w.step().await;
    assert_eq!(replaced(&w).len(), 1);
    let hd = path(&w, 1, "1080p");
    assert_eq!(w.library_files(), std::slice::from_ref(&hd));
    let again = add(&w, up_to(Resolution::R1080)).await;
    assert_eq!(recorded(&w, again).await.0, Path::new(&hd));
    w.advance(7 * DAY);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert_eq!(library_bytes(&w, &hd), w.video(P1080));
}

// Replace.

/// Presses Replace once the indexer client has forgotten what the first search was answered.
async fn press_replace(w: &World, id: MovieId) -> Result<(), MovieError> {
    w.advance(11 * 60);
    w.app.movies().replace(id).await.map(|_| ())
}

#[tokio::test]
async fn replace_takes_another_release_of_the_same_resolution_and_blocks_the_one_it_had() {
    let mut w = world().await;
    list(&w, &[P720]);
    let only = AddMovie {
        availability: Default::default(),
        wish: Wish {
            resolution: ResolutionFilter::Only(Resolution::R720),
            upgrade: false,
        },
        monitored: true,
    };
    let id = add(&w, only).await;
    w.step().await;
    import(&mut w).await;
    let (first, second) = (path(&w, 1, "720p"), path(&w, 2, "720p"));
    list(&w, &[P720, OTHER_720]);

    press_replace(&w, id).await.unwrap();
    press_replace(&w, id).await.unwrap();
    assert_eq!(w.blocks(id), [(title(&w, P720), "replaced".to_owned())]);
    assert_eq!(
        rows(&w, "movie_search WHERE finished IS NULL"),
        1,
        "pressed twice is asked once"
    );
    assert!(w.view(id).await.replacing());
    assert_eq!(
        w.library_files(),
        std::slice::from_ref(&first),
        "the file stays until then"
    );

    w.step().await;
    assert_eq!(w.downloaded().last(), Some(&title(&w, OTHER_720)));
    let again = press_replace(&w, id).await;
    assert!(matches!(again, Err(MovieError::Fetching)));
    import(&mut w).await;
    assert_eq!(w.library_files(), std::slice::from_ref(&second));
    assert_eq!(library_bytes(&w, &second), w.video(OTHER_720));
    assert_eq!(
        replaced(&w),
        [(format!("1/{}", name_of(&first)), w.video(P720))]
    );
    assert!(!w.view(id).await.replacing());
    assert_eq!(w.notices().len(), 2, "what a person asked for is told");

    // The next Replace does not bring the first one back.
    press_replace(&w, id).await.unwrap();
    w.step().await;
    assert_eq!(fetching(&w).await, None);
    assert_eq!(w.blocks(id).len(), 2);
    assert_eq!(w.library_files(), [second]);
}

#[tokio::test]
async fn a_replace_that_finds_nothing_stays_asked_and_is_served_by_the_feed_and_the_schedule() {
    let mut w = world().await;
    list(&w, &[P1080]);
    let id = add(&w, any()).await;
    w.step().await;
    import(&mut w).await;
    w.app.movies().set_monitored(id, false).await.unwrap();
    press_replace(&w, id).await.unwrap();
    w.step().await;
    assert_eq!(fetching(&w).await, None);
    assert!(w.view(id).await.replacing());
    let asked = rows(&w, "movie_search");
    w.advance(DAY);
    w.step().await;
    assert_eq!(
        rows(&w, "movie_search"),
        asked + 1,
        "a day after it was asked"
    );
    list(&w, &[P1080, P720, PROPER]);
    feed(&mut w).await;
    assert_eq!(w.downloaded().last(), Some(&title(&w, PROPER)));
    import(&mut w).await;
    assert_eq!(library_bytes(&w, &path(&w, 2, "1080p")), w.video(PROPER));
    assert_eq!(replaced(&w)[0].1, w.video(P1080));
}

#[tokio::test]
async fn keep_calls_replace_off_and_undoes_what_it_wrote() {
    let (mut w, id) = with_720().await;
    let movies = w.app.movies().clone();
    press_replace(&w, id).await.unwrap();
    movies.keep(id).await.unwrap();
    movies.keep(id).await.unwrap();
    assert!(!w.view(id).await.replacing());
    assert!(w.blocks(id).is_empty());
    assert_eq!(rows(&w, "movie_search WHERE finished IS NULL"), 0);
    list(&w, &[OTHER_720]);
    feed(&mut w).await;
    assert_eq!(w.downloaded(), titles(&w, &[P720]));
    let nobody = movies.keep(MovieId::new(9_999)).await;
    assert!(matches!(nobody, Err(MovieError::NotFound)));

    // Kept while the release that was to replace it is fetched: it stays.
    press_replace(&w, id).await.unwrap();
    w.step().await;
    assert!(fetching(&w).await.is_some());
    movies.keep(id).await.unwrap();
    import(&mut w).await;
    let sd = path(&w, 1, "720p");
    assert_eq!(w.library_files(), std::slice::from_ref(&sd));
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
    assert!(replaced(&w).is_empty());
}

/// Replace moves the file that is there when it is pressed, and blames no release for a person's own.
#[tokio::test]
async fn replace_moves_the_file_that_is_there_when_it_is_pressed() {
    let (mut w, id) = with_720().await;
    let sd = path(&w, 1, "720p");
    fs::write(w.library.join(&sd), b"a broken copy").unwrap();
    press_replace(&w, id).await.unwrap();
    assert!(w.blocks(id).is_empty());
    list(&w, &[OTHER_720]);
    w.step().await;
    import(&mut w).await;
    assert_eq!(library_bytes(&w, &path(&w, 2, "720p")), w.video(OTHER_720));
    assert_eq!(
        replaced(&w),
        [(format!("1/{}", name_of(&sd)), b"a broken copy".to_vec())]
    );
    list(&w, &[P1080]);
    feed(&mut w).await;
    assert_eq!(fetching(&w).await, None, "it began as the person's own");
}

/// Pressed, and then the person puts a good file there themselves while the other is fetched.
#[tokio::test]
async fn a_file_put_there_after_replace_was_pressed_is_the_one_asked_for() {
    let (mut w, id) = with_720().await;
    list(&w, &[OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    let job = fetching(&w).await.unwrap();
    w.completed(&job).await;
    let sd = path(&w, 1, "720p");
    fs::write(w.library.join(&sd), b"a good copy of mine").unwrap();
    w.step().await;
    assert_eq!(library_bytes(&w, &sd), b"a good copy of mine");
    assert_eq!(w.library_files(), [sd]);
    assert!(replaced(&w).is_empty());
    assert!(!w.view(id).await.replacing());
}

#[tokio::test]
async fn replace_of_a_file_that_is_gone_or_a_link_brings_another_and_touches_no_link() {
    for linked in [false, true] {
        let (mut w, id) = with_720().await;
        let old = w.library.join(path(&w, 1, "720p"));
        fs::remove_file(&old).unwrap();
        if linked {
            symlink("/nowhere/at/all.mkv", &old).unwrap();
        }
        list(&w, &[P720, OTHER_720]);
        press_replace(&w, id).await.unwrap();
        w.step().await;
        import(&mut w).await;
        assert_eq!(library_bytes(&w, &path(&w, 2, "720p")), w.video(OTHER_720));
        assert!(replaced(&w).is_empty());
        if linked {
            let to = fs::read_link(&old).unwrap();
            assert_eq!(to, Path::new("/nowhere/at/all.mkv"));
        }
    }
}

#[tokio::test]
async fn a_failed_replacement_is_followed_by_the_next_and_the_file_stays_until_one_is_good() {
    let (mut w, id) = with_720().await;
    let sd = path(&w, 1, "720p");
    w.lose(OTHER_720);
    list(&w, &[OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    let job = fetching(&w).await.unwrap();
    w.failed(&job).await;
    list(&w, &[OTHER_720, P1080]);
    w.advance(11 * 60);
    w.step().await;
    assert_eq!(library_bytes(&w, &sd), w.video(P720));
    assert!(w.view(id).await.replacing());
    assert_eq!(
        w.downloaded().last(),
        Some(&title(&w, P1080)),
        "the failure searches again at once"
    );
    import(&mut w).await;
    assert_eq!(w.library_files(), [path(&w, 1, "1080p")]);
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

#[tokio::test]
async fn replace_is_refused_for_what_has_no_file_and_with_no_indexer_and_writes_nothing() {
    let w = world().await;
    let id = add(&w, any()).await;
    for movie in [id, MovieId::new(9_999)] {
        let refused = w.app.movies().replace(movie).await;
        assert!(matches!(refused, Err(MovieError::NotFound)));
    }
    let mut spec = Spec::new(&FILES);
    spec.indexer = false;
    let w = World::start(spec).await;
    let refused = w.app.movies().replace(id).await;
    assert!(matches!(refused, Err(MovieError::NoIndexer)));
}

/// The old files cannot leave for a while, so the movie's folder has one that gave way, the movie's,
/// and the one a crash left unsettled. The import that runs again takes the last, and neither of the
/// others for it.
#[tokio::test]
async fn an_import_that_runs_again_tells_the_new_file_from_those_that_gave_way() {
    let mut w = world().await;
    let named =
        |w: &World, file: usize| format!("Quiet.Harbor.{}.720p.WEB.h264-N{file}", w.year(CINEMAS));
    let offer = |w: &World, file: usize| {
        let release = release(&named(w, file), Some(TMDB), w.nzb(file));
        w.indexer.set_releases(vec![release]);
    };
    offer(&w, 4);
    let id = add(&w, any()).await;
    w.step().await;
    import(&mut w).await;
    let kept = w.library.join(INCOMING).join(REPLACED);
    fs::remove_dir(&kept).unwrap();
    fs::write(&kept, b"in the way").unwrap();
    let bring = async |w: &mut World, file: usize| {
        offer(w, file);
        press_replace(w, id).await.unwrap();
        w.step().await;
        let job = fetching(w).await.unwrap();
        let row = w.completed(&job).await;
        w.folder_of(&row)
    };
    bring(&mut w, 1).await;
    w.step().await;
    let [first, second, third] = [1, 2, 3].map(|copy| path(&w, copy, "720p"));
    assert_eq!(recorded(&w, id).await.0, Path::new(&second));

    // The third, smaller than both, is placed, and the process dies before it is settled.
    let folder = bring(&mut w, 0).await;
    let [video] = files_below(&folder).try_into().unwrap();
    fs::rename(folder.join(video), w.library.join(&third)).unwrap();
    let job = fetching(&w).await.unwrap();
    w.claimed(&job, Path::new(&third), 10_000);
    w.step().await;
    assert_eq!(recorded(&w, id).await.0, Path::new(&third));
    assert_eq!(library_bytes(&w, &third), w.video(0));
    assert_eq!(library_bytes(&w, &first), w.video(4));
    assert_eq!(library_bytes(&w, &second), w.video(1));
    fs::remove_file(&kept).unwrap();
    w.step().await;
    assert_eq!(w.library_files(), [third]);
    let left: Vec<Vec<u8>> = replaced(&w).into_iter().map(|(_, bytes)| bytes).collect();
    assert_eq!(left, [w.video(4), w.video(1)]);
}

/// The jobs a movie grabbed are known to be its, and a queue with none reads nothing of the movies.
#[tokio::test]
async fn a_job_of_a_movie_names_its_movie_until_the_movie_is_removed() {
    let (mut w, id) = with_720().await;
    list(&w, &[P1080]);
    feed(&mut w).await;
    let job = fetching(&w).await.unwrap();
    let row = w.job(&job).await.unwrap();
    let movies = w.app.movies().clone();
    let of = movies.movies_of(std::slice::from_ref(&row)).await;
    assert_eq!(of[&job].title, "Quiet Harbor");
    assert_eq!(of[&job].path(), format!("/movies/{id}"));
    assert!(
        w.app
            .series()
            .shows_of(std::slice::from_ref(&row))
            .await
            .is_empty()
    );
    movies.remove(id).await.unwrap();
    assert!(movies.movies_of(&[row]).await.is_empty());
}

#[tokio::test]
async fn a_score_cutoff_searches_again_then_stops_after_the_preferred_movie_is_filed() {
    let mut w = world().await;
    list(&w, &[P1080]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    import(&mut w).await;
    let wish = Wish {
        resolution: "balanced|14|0|0|0|@10:0|+10 HEVC\n+5 Atmos"
            .parse()
            .unwrap(),
        upgrade: true,
    };
    w.app.movies().set_wish(id, wish).await.unwrap();
    let searches = |w: &World| {
        w.searches()
            .iter()
            .filter(|seen| seen.param("tmdbid").is_some())
            .count()
    };
    list(&w, &[]);
    let first = searches(&w);
    w.advance(DAY);
    w.step().await;
    assert!(
        searches(&w) > first,
        "a file below the target score gets the day-one search"
    );
    let named = |tags: &str| format!("Quiet.Harbor.{}.1080p.WEB.{tags}-FUSE", w.year(CINEMAS));
    let better = named("HEVC");
    let top = named("HEVC.Atmos");
    w.indexer
        .set_releases(vec![release(&better, Some(TMDB), w.nzb(PROPER))]);
    feed(&mut w).await;
    import(&mut w).await;
    let (file, _) = recorded(&w, id).await;
    assert_eq!(fs::read(w.library.join(file)).unwrap(), w.video(PROPER));
    assert_eq!(replaced(&w)[0].1, w.video(P1080));
    let after = searches(&w);
    w.indexer
        .set_releases(vec![release(&top, Some(TMDB), w.nzb(REAL_PROPER))]);
    w.advance(7 * DAY);
    w.step().await;
    assert_eq!(searches(&w), after);
    assert_eq!(fetching(&w).await, None);
}

#[tokio::test]
async fn a_score_upgrade_that_lost_its_advantage_during_fetch_leaves_the_file_in_place() {
    let mut w = world().await;
    list(&w, &[P1080]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    import(&mut w).await;
    let target = |codec: &str| Wish {
        resolution: format!("balanced|14|0|0|0|@10:0|+10 {codec}")
            .parse()
            .unwrap(),
        upgrade: true,
    };
    w.app.movies().set_wish(id, target("HEVC")).await.unwrap();
    let name = format!("Quiet.Harbor.{}.1080p.WEB.HEVC-FUSE", w.year(CINEMAS));
    w.indexer
        .set_releases(vec![release(&name, Some(TMDB), w.nzb(PROPER))]);
    feed(&mut w).await;
    let job = fetching(&w).await.unwrap();
    w.completed(&job).await;
    w.app.movies().set_wish(id, target("h264")).await.unwrap();
    w.step().await;
    assert!(fetching(&w).await.is_none());
    assert!(replaced(&w).is_empty());
    assert_eq!(library_bytes(&w, &path(&w, 1, "1080p")), w.video(P1080));
}

#[tokio::test]
async fn subtitles_with_an_occupied_name_on_undo_stay_in_retention() {
    let mut w = world().await;
    list(&w, &[P720]);
    let id = add(&w, up_to(Resolution::R1080)).await;
    w.step().await;
    let job = fetching(&w).await.unwrap();
    let folder = w.folder_of(&w.completed(&job).await);
    fs::write(folder.join("quiet.720p.fr.srt"), b"French").unwrap();
    fs::write(folder.join("quiet.720p.de.srt"), b"German").unwrap();
    w.step().await;
    let old = w.library.join(path(&w, 1, "720p"));
    assert_eq!(fs::read(old.with_extension("fr.srt")).unwrap(), b"French");
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    import(&mut w).await;
    let kept = w
        .library
        .join(INCOMING)
        .join(REPLACED)
        .join("1")
        .join(old.file_name().unwrap());
    assert_eq!(fs::read(kept.with_extension("de.srt")).unwrap(), b"German");
    let outside = w.library.join("outside");
    fs::write(&outside, b"mine").unwrap();
    symlink(&outside, old.with_extension("de.srt")).unwrap();
    assert!(w.app.movies().undo_upgrade(id, 1).await.unwrap());
    assert_eq!(fs::read(old.with_extension("fr.srt")).unwrap(), b"French");
    assert_eq!(fs::read(kept.with_extension("de.srt")).unwrap(), b"German");
    assert!(old.with_extension("de.srt").is_symlink());
    assert_eq!(fs::read(&outside).unwrap(), b"mine");
}
