//! What a person's Grab on the Search page does to the file a movie has, by the whole watcher on real
//! parts. A file fusenet placed gives way, as after Replace. One it only found is a person's: it stays
//! where it is with every byte, never in `.fusenet/replaced/`, and the new one is filed beside it and is
//! the movie's. `series_picked` has the same of a show, and `movies_crash_points` the crashes between
//! the steps.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;

use fusenet_server::collect::{INCOMING, REPLACED};
use fusenet_server::domain::{MovieId, MovieState};
use fusenet_server::retry::{Retried, Retrier};
use fusenet_testserver::Faults;

use crate::movies_kit::{DAY, Spec, World, any, release};
use crate::series_watch_kit::files_below;

const TMDB: u32 = 7;
/// The movie came to cinemas so many days ago.
const CINEMAS: i64 = -100;
const MINE: &[u8] = b"a person's own copy";

/// What the news server has, and what a release of it says of its picture.
const FILES: [(&str, usize); 3] = [
    ("one.mkv", 10_000),
    ("two.mkv", 20_000),
    ("three.mkv", 30_000),
];
const LOW: (usize, &str) = (0, "720p");
const HIGH: (usize, &str) = (1, "1080p");
const OTHER: (usize, &str) = (2, "1080p");

type Files = BTreeMap<String, Vec<u8>>;

fn title(w: &World, (file, quality): (usize, &str)) -> String {
    let year = w.year(CINEMAS);
    format!("Quiet.Harbor.{year}.{quality}.WEB.h264-GRP{file}")
}

/// A name in the movie's folder of the library.
fn at(w: &World, name: &str) -> String {
    format!("Quiet Harbor ({})/{name}", w.year(CINEMAS))
}

/// The name an import gives a file of `quality`.
fn named(w: &World, mark: &str, quality: &str) -> String {
    let year = w.year(CINEMAS);
    at(
        w,
        &format!("Quiet Harbor ({year}){mark} [{quality} WEB-DL].mkv"),
    )
}

fn put(w: &World, path: &str, bytes: &[u8]) {
    let to = w.library.join(path);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::write(to, bytes).unwrap();
}

/// A world with the releases listed, and the file `mine` in the movie's folder before it is added.
async fn world(mine: Option<&str>) -> (World, MovieId) {
    let w = World::start(Spec::new(&FILES)).await;
    let film = w.film(TMDB, "Quiet Harbor", CINEMAS, Some(-10));
    w.tmdb.set_movies(vec![film]);
    if let Some(name) = mine {
        put(&w, &at(&w, name), MINE);
    }
    let mut how = any();
    how.monitored = false;
    let id = w.app.movies().add(TMDB, how).await.unwrap();
    let listed = [LOW, HIGH, OTHER].map(|of| release(&title(&w, of), Some(TMDB), w.nzb(of.0)));
    w.indexer.set_releases(listed.to_vec());
    (w, id)
}

/// Grabs the release on Search, and has it imported.
async fn pick(w: &mut World, id: MovieId, of: (usize, &str)) {
    let job = w.grab_on_search(id, &title(w, of)).await;
    w.completed(&job).await;
    w.step().await;
    assert!(w.blocks(id).is_empty());
    assert!(!w.folder_of(&w.job(&job).await.unwrap()).exists());
}

fn library(w: &World) -> Files {
    let read = |path: String| (path.clone(), fs::read(w.library.join(path)).unwrap());
    w.library_files().into_iter().map(read).collect()
}

/// The bytes of the files that gave way, in the order they did.
fn replaced(w: &World) -> Vec<Vec<u8>> {
    let root = w.library.join(INCOMING).join(REPLACED);
    let read = |path: String| fs::read(root.join(path)).unwrap();
    files_below(&root).into_iter().map(read).collect()
}

/// The movie has the file at `path`, in the quality it says.
async fn has(w: &World, id: MovieId, path: &str) {
    let view = w.view(id).await;
    let file = view.movie.file.unwrap();
    assert_eq!(file.path.to_str(), Some(path));
    assert_eq!(view.state, MovieState::Have(file.quality));
    assert!(path.contains(&file.quality.to_string()), "{path}");
}

/// Nothing of the person's goes, now or once everything that gave way is removed.
async fn stays(w: &mut World, path: &str) {
    for _ in 0..2 {
        assert_eq!(library(w).get(path).map(Vec::as_slice), Some(MINE));
        assert!(!replaced(w).contains(&MINE.to_vec()));
        w.advance(8 * DAY);
        w.step().await;
    }
}

#[tokio::test]
async fn a_file_that_was_there_stays_and_what_a_person_grabs_is_filed_beside_it() {
    let (mut w, id) = world(Some("Quiet Harbor 2160p remux.mkv")).await;
    let mine = at(&w, "Quiet Harbor 2160p remux.mkv");
    let (low, high) = (named(&w, "", "720p"), named(&w, "", "1080p"));
    pick(&mut w, id, LOW).await;
    let both = [(mine.clone(), MINE.to_vec()), (low.clone(), w.video(0))];
    assert!(library(&w) == both.into(), "{:?}", w.library_files());
    assert!(replaced(&w).is_empty());
    has(&w, id, &low).await;

    // The one that is the movie's now is fusenet's, and gives way to the next.
    pick(&mut w, id, HIGH).await;
    let both = [(mine.clone(), MINE.to_vec()), (high.clone(), w.video(1))];
    assert!(library(&w) == both.into(), "{:?}", w.library_files());
    assert_eq!(replaced(&w), [w.video(0)]);
    has(&w, id, &high).await;
    pick(&mut w, id, OTHER).await;
    assert_eq!(replaced(&w), [w.video(0), w.video(1)]);
    has(&w, id, &named(&w, " (2)", "1080p")).await;
    stays(&mut w, &mine).await;
    assert_eq!(library(&w).len(), 2);
}

/// The person's file has the very name that an import gives.
#[tokio::test]
async fn a_file_of_the_name_an_import_gives_is_a_persons_too() {
    let (mut w, id) = world(None).await;
    w.app.movies().remove(id).await.unwrap();
    let mine = named(&w, "", "1080p");
    put(&w, &mine, MINE);
    let id = w.add(TMDB).await;
    has(&w, id, &mine).await;
    pick(&mut w, id, HIGH).await;
    has(&w, id, &named(&w, " (2)", "1080p")).await;
    assert_eq!(library(&w).len(), 2);
    assert!(replaced(&w).is_empty());
    stays(&mut w, &mine).await;
}

/// No row knows the person's file: it came while the release was on its way.
#[tokio::test]
async fn a_file_that_came_while_the_release_was_fetched_stays_and_the_grab_is_filed() {
    let (mut w, id) = world(None).await;
    let job = w.grab_on_search(id, &title(&w, HIGH)).await;
    w.completed(&job).await;
    let mine = named(&w, "", "1080p");
    put(&w, &mine, MINE);
    w.step().await;
    has(&w, id, &named(&w, " (2)", "1080p")).await;
    assert_eq!(library(&w).len(), 2);
    stays(&mut w, &mine).await;
}

/// The person put a cut of their own in the place of the file fusenet had placed.
#[tokio::test]
async fn a_file_a_person_put_in_the_place_of_fusenets_stays() {
    let (mut w, id) = world(None).await;
    pick(&mut w, id, LOW).await;
    let mine = named(&w, "", "720p");
    put(&w, &mine, MINE);
    pick(&mut w, id, HIGH).await;
    has(&w, id, &named(&w, "", "1080p")).await;
    assert_eq!(library(&w).len(), 2);
    assert!(replaced(&w).is_empty());
    stays(&mut w, &mine).await;
}

/// Replace asks for the person's own file to go. Once it is called off, a grab asks for nothing.
#[tokio::test]
async fn replace_moves_a_file_that_was_found_and_keep_takes_that_back() {
    for keep in [false, true] {
        let (mut w, id) = world(Some("mine 480p.mkv")).await;
        let mine = at(&w, "mine 480p.mkv");
        w.app.movies().replace(id).await.unwrap();
        if keep {
            w.app.movies().keep(id).await.unwrap();
        }
        pick(&mut w, id, LOW).await;
        has(&w, id, &named(&w, "", "720p")).await;
        if keep {
            assert_eq!(library(&w).len(), 2);
            stays(&mut w, &mine).await;
        } else {
            assert_eq!(library(&w).len(), 1);
            assert_eq!(replaced(&w), [MINE]);
        }
    }
}

/// A grab that failed and is retried from History is the person's grab still, and no Replace.
#[tokio::test]
async fn a_grab_that_is_retried_leaves_a_file_that_was_found() {
    let (mut w, id) = world(Some("mine 480p.mkv")).await;
    let mine = at(&w, "mine 480p.mkv");
    w.lose(HIGH.0);
    let job = w.grab_on_search(id, &title(&w, HIGH)).await;
    w.failed(&job).await;
    w.step().await;
    has_mine(&w, id, &mine).await;
    w.news.set_faults(Faults::default());
    let (store, engine) = (w.app.store(), w.app.live().engine());
    let retrier = Retrier::new(store, engine, w.app.adder().grabber(), w.app.dispatcher());
    let Retried::Download(job) = retrier.retry(&job, None).await.unwrap() else {
        panic!("its NZB is downloaded again");
    };
    w.completed(&job).await;
    w.step().await;
    has(&w, id, &named(&w, "", "1080p")).await;
    assert_eq!(library(&w).len(), 2);
    assert!(replaced(&w).is_empty());
    stays(&mut w, &mine).await;
}

async fn has_mine(w: &World, id: MovieId, mine: &str) {
    let file = w.view(id).await.movie.file.unwrap();
    assert_eq!(file.path.to_str(), Some(mine));
}
