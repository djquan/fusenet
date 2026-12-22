//! Where two features meet, on the real parts of both: the category a library is filed by and the
//! settings that can take it away, a clock that goes back, TVmaze changing its answer while a
//! release is fetched.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use fusenet_config::HistoryRetention;
use fusenet_newznab::{Function, Request};
use fusenet_server::app::AppState;
use fusenet_server::config_edit::{ConfigChange, Deletable, apply};
use fusenet_server::domain::{EpisodeState, GrabOrigin, MovieState, SearchNote, SeriesTarget};
use fusenet_server::indexers::Who;
use fusenet_server::indexers::aggregate::{Scope, Search};
use fusenet_server::release::{Grab, grab};
use fusenet_server::settings::ensure_category;
use fusenet_testserver::FakeShow;

use crate::dispatch_kit::PATIENCE;
use crate::movies_kit;
use crate::series_kit::{DAY, OFFICE};
use crate::series_watch_kit::{Running, Spec, World, files_below, release};

const TVDB: u32 = 73_244;
const YEAR: i64 = 365 * DAY;

fn office(w: &World, episodes: u32) -> FakeShow {
    let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
    (1..=episodes).fold(show, |show, number| {
        show.episode(1, number, format!("Part {number}"), Some(w.now() - DAY))
    })
}

async fn world() -> World {
    World::start(Spec::new(&[
        ("The.Office.S01E01.mkv", 10_000),
        ("The.Office.S01E02.mkv", 20_000),
    ]))
    .await
}

fn listed(w: &World, number: u32) -> fusenet_testserver::Release {
    let title = format!("The.Office.S01E{number:02}.720p.WEB.h264-FUSE");
    release(&title, Some(TVDB), 1, number, w.nzb(number as usize - 1))
}

async fn import(w: &mut World) {
    for grab in w.live_grabs().await {
        w.completed(&grab.nzo_id).await;
    }
    w.step().await;
}

/// Takes the category `name` out of the settings, as an app does by `del_config`.
async fn delete_category(app: &AppState, name: &str) {
    let gone = ConfigChange::DeleteCategory(Deletable::new(name).unwrap());
    let edited = app.writer().edit(move |document| {
        apply(document, HistoryRetention::All, &gone).unwrap();
    });
    edited.await.unwrap();
}

/// Puts the category back in the folder it had.
async fn add_category(app: &AppState, name: &'static str, dir: &Path) {
    let dir = dir.to_str().unwrap().to_owned();
    let edited = app.writer().edit(move |document| {
        ensure_category(document, name, &[]);
        let categories = document["category"].as_array_of_tables_mut().unwrap();
        let last = categories.len() - 1;
        categories.get_mut(last).unwrap()["dir"] = dir.into();
    });
    edited.await.unwrap();
}

/// Without its category the library would be the finished folder, whose next episode no media server
/// finds. What was fetched before waits, and nothing more is.
#[tokio::test]
async fn an_episode_is_filed_nowhere_else_when_the_category_of_the_library_is_deleted() {
    let mut w = world().await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    w.indexer.set_releases(vec![listed(&w, 1), listed(&w, 2)]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let fetched = w.live_grabs().await.remove(0).nzo_id;
    w.completed(&fetched).await;
    delete_category(&w.app, "series").await;
    w.tvmaze.set_shows(vec![office(&w, 2)]);
    w.advance(13 * 3_600);
    w.step().await;
    assert_eq!(
        w.live_titles().await,
        ["The.Office.S01E01.720p.WEB.h264-FUSE"]
    );
    assert_eq!(w.state(id, 1, 2).await, EpisodeState::Wanted);
    let complete = w.places.path().join("complete");
    assert_eq!(files_below(&complete), Vec::<String>::new());
    assert_eq!(w.library_files(), Vec::<String>::new());

    let library = w.library.clone();
    add_category(&w.app, "series", &library).await;
    w.advance(13 * 3_600);
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.library_files().len(), 2);
    assert_eq!(files_below(&complete), Vec::<String>::new());
}

#[tokio::test]
async fn a_movie_is_filed_nowhere_else_when_the_category_of_the_library_is_deleted() {
    let files = [("Film.mkv", 10_000), ("Other.mkv", 20_000)];
    let mut w = movies_kit::World::start(movies_kit::Spec::new(&files)).await;
    w.tmdb.set_movies(vec![
        w.film(1, "First Film", -200, Some(-100)),
        w.film(2, "Second Film", -200, Some(-100)),
    ]);
    let year = w.year(-200);
    let titles = ["First", "Second"].map(|name| format!("{name}.Film.{year}.1080p.WEB.h264-FUSE"));
    w.indexer.set_releases(vec![
        movies_kit::release(&titles[0], Some(1), w.nzb(0)),
        movies_kit::release(&titles[1], Some(2), w.nzb(1)),
    ]);
    let first = w.add(1).await;
    w.step().await;
    let fetched = w.job_of(first).await;
    w.completed(&fetched).await;
    let second = w.add(2).await;
    delete_category(&w.app, "films").await;
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.state(first).await, MovieState::Grabbed(fetched));
    assert_eq!(w.state(second).await, MovieState::Wanted);
    let complete = w.places.path().join("complete");
    assert_eq!(files_below(&complete), Vec::<String>::new());
    assert_eq!(w.library_files(), Vec::<String>::new());
}

/// A machine whose clock was a year ahead when it started: what was written down then is of the
/// future once the clock is right, and is no reason to wait for it.
#[tokio::test]
async fn a_show_goes_on_after_a_clock_that_was_ahead_is_set_right() {
    let mut w = world().await;
    let aired = w.now() - 60 * DAY;
    let show = |episodes: u32| {
        let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
        (1..=episodes).fold(show, |show, number| {
            show.episode(1, number, "Part", Some(aired))
        })
    };
    w.tvmaze.set_shows(vec![show(1)]);
    w.advance(YEAR);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    assert_eq!(w.searched(id, 1, 1).await, Some(w.now()));
    w.advance(-YEAR);
    w.step().await;
    assert_eq!(
        w.searched(id, 1, 1).await,
        Some(w.now()),
        "the schedule goes on"
    );
    w.indexer.set_releases(vec![listed(&w, 1)]);
    w.advance(15 * 60);
    w.step().await;
    assert_eq!(w.live_grabs().await.len(), 1, "and so does the feed");
    w.tvmaze.set_shows(vec![show(2)]);
    w.advance(13 * 3_600);
    w.step().await;
    let detail = w.app.series().detail(id).await.unwrap().unwrap();
    assert_eq!(detail.episodes.len(), 2, "and TVmaze is read again");
}

#[tokio::test]
async fn a_movie_goes_on_after_a_clock_that_was_ahead_is_set_right() {
    let mut w = movies_kit::World::start(movies_kit::Spec::new(&[("Film.mkv", 10_000)])).await;
    let film = |w: &movies_kit::World, id, title| w.film(id, title, -200, Some(-100));
    w.tmdb.set_movies(vec![film(&w, 1, "First Film")]);
    let title = format!("First.Film.{}.1080p.WEB.h264-FUSE", w.year(-200));
    w.advance(YEAR);
    let id = w.add(1).await;
    w.step().await;
    let before = w.searches().len();
    w.advance(-YEAR);
    w.step().await;
    assert!(w.searches().len() > before, "the schedule goes on");
    w.indexer
        .set_releases(vec![movies_kit::release(&title, Some(1), w.nzb(0))]);
    w.advance(15 * 60);
    w.step().await;
    assert!(
        matches!(w.state(id).await, MovieState::Grabbed(_)),
        "and so does the feed"
    );
    w.tmdb.set_movies(vec![film(&w, 1, "First Film Again")]);
    w.advance(25 * 3_600);
    w.step().await;
    assert_eq!(
        w.view(id).await.movie.title,
        "First Film Again",
        "and TMDB is read again"
    );
}

/// An import that failed waits, for minutes to hours: not until the clock is where it was.
#[tokio::test]
async fn an_import_that_waits_is_made_after_a_clock_that_was_ahead_is_set_right() {
    let mut w = world().await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    w.indexer.set_releases(vec![listed(&w, 1)]);
    w.advance(YEAR);
    w.add_all(OFFICE).await;
    w.step().await;
    let job = w.live_grabs().await.remove(0).nzo_id;
    w.completed(&job).await;
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    w.step().await;
    fs::rename(&away, &w.library).unwrap();
    w.advance(-YEAR);
    w.step().await;
    assert_eq!(w.library_files().len(), 1);
}

/// TVmaze leaves an episode out for a while, as it does when somebody sorts a season: what is being
/// fetched is still filed as it.
#[tokio::test]
async fn an_episode_that_tvmaze_leaves_out_while_it_is_fetched_is_filed() {
    let mut w = world().await;
    w.tvmaze.set_shows(vec![office(&w, 2)]);
    w.indexer.set_releases(vec![listed(&w, 2)]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let job = w.live_grabs().await.remove(0).nzo_id;
    w.completed(&job).await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    w.app.series().refresh(id).await.unwrap();
    w.step().await;
    assert_eq!(w.incoming_files(), Vec::<String>::new());
    assert_eq!(w.library_files().len(), 1);
    w.tvmaze.set_shows(vec![office(&w, 2)]);
    w.app.series().refresh(id).await.unwrap();
    assert!(matches!(w.state(id, 1, 2).await, EpisodeState::Have(_)));
}

/// A person who presses Search while the disk of the library is away is told so, where the search
/// waited without a word until the disk was back.
#[tokio::test]
async fn a_persons_search_ends_when_the_library_is_not_there() {
    let mut w = world().await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    let episode = w.episode(id, 1, 1).await.id;
    w.advance(60);
    for target in [SeriesTarget::Show(id), SeriesTarget::Episode(id, episode)] {
        w.app.series().ask_search(target).await.unwrap();
    }
    w.step().await;
    fs::rename(&away, &w.library).unwrap();
    assert_eq!(w.queued().await, 0);
    let last = w.searches(id).pop().unwrap();
    assert_eq!(last.note.as_deref(), Some("the library is not there"));
    let said = w.episode(id, 1, 1).await.search.unwrap();
    assert_eq!(
        said.result.note,
        Some(SearchNote::NoLibrary),
        "its row says so"
    );
    assert_eq!(said.at.secs(), w.now());
}

#[tokio::test]
async fn a_persons_search_of_a_movie_ends_when_the_library_is_not_there() {
    let mut w = movies_kit::World::start(movies_kit::Spec::new(&[("Film.mkv", 10_000)])).await;
    w.tmdb
        .set_movies(vec![w.film(1, "First Film", -200, Some(-100))]);
    let id = w.add(1).await;
    w.step().await;
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    w.app.movies().ask_search(id).await.unwrap();
    w.step().await;
    fs::rename(&away, &w.library).unwrap();
    let view = w.view(id).await;
    assert_eq!(view.waiting, None);
    assert_eq!(
        view.search.unwrap().result.note,
        Some(SearchNote::NoLibrary)
    );
}

/// A database from before the last imports is put back: the files they brought are taken as they are,
/// and no second copy lands beside one.
#[tokio::test]
async fn an_older_database_put_back_finds_the_files_that_came_since() {
    let mut w = world().await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    w.indexer.set_releases(vec![listed(&w, 1)]);
    let id = w.add_all(OFFICE).await;
    let database = w.dir.path().join("fusenet.db");
    let older = w.dir.path().join("older.db");
    w.sql(|conn| conn.execute("VACUUM INTO ?1", [older.to_str().unwrap()]))
        .unwrap();
    w.step().await;
    import(&mut w).await;
    let files = w.library_files();
    assert_eq!(files.len(), 1);

    let stopped = w.stop().await;
    for left in ["fusenet.db-wal", "fusenet.db-shm"] {
        let _ = fs::remove_file(stopped.dir.path().join(left));
    }
    fs::rename(&older, &database).unwrap();
    let mut again = Running::open(stopped.dir.path()).await;
    again.clock.advance(stopped.now - again.clock.now().secs());
    assert!(again.watch.step().await);
    let live = again.store.live_series_grabs().await.unwrap();
    for grab in &live {
        let started = std::time::Instant::now();
        while !(again.store.job(&grab.nzo_id).await.unwrap()).is_some_and(|job| job.is_finished()) {
            assert!(started.elapsed() < PATIENCE);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    assert!(again.watch.step().await);
    let detail = again.app.series().detail(id).await.unwrap().unwrap();
    assert!(matches!(detail.episodes[0].state, EpisodeState::Have(_)));
    let now: Vec<String> = files_below(&stopped.library)
        .into_iter()
        .filter(|path| !path.starts_with(".fusenet/"))
        .collect();
    assert_eq!(now, files);
    again.stop().await;
}

/// A person who has another program unpack turns that off for every download. A release of a show or a
/// movie is fusenet's own to file, and most come packed.
#[tokio::test]
async fn a_packed_release_is_unpacked_and_filed_whatever_other_downloads_are_told() {
    let name = "the.office.s01e01.rar";
    let packed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e/rar-video")
        .join(name);
    let mut w = World::start(Spec {
        posted: vec![(name.to_owned(), fs::read(packed).unwrap())],
        downloads: "default_pp = 1\n",
        ..Spec::new(&[])
    })
    .await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    w.indexer.set_releases(vec![listed(&w, 1)]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.blocks(id), []);
    assert_eq!(w.library_files().len(), 1);
    assert_eq!(w.incoming_files(), Vec::<String>::new());
}

/// A person takes a release on the Search page, or an app by its link, and the show wants it too: each
/// has its copy, and neither job stops the other.
#[tokio::test]
async fn a_release_a_person_took_for_themselves_is_fetched_for_the_show_too() {
    let mut w = world().await;
    w.tvmaze.set_shows(vec![office(&w, 1)]);
    w.indexer.set_releases(vec![listed(&w, 1)]);
    let who = Who::default();
    let snap = w.app.snapshot();
    let mut request = Request::new(Function::TvSearch);
    request.query = Some("The Office".to_owned());
    let found = w.app.indexers().search(Search {
        snap: &snap,
        request: &request,
        scope: Scope::All,
        who: &who,
    });
    assert_eq!(found.await.found.unwrap().posts.len(), 1);
    let title = "The.Office.S01E01.720p.WEB.h264-FUSE";
    let wanted = Grab {
        indexer: 3,
        guid: title,
        category: None,
        origin: GrabOrigin::Ui,
    };
    let taken = grab(&w.app, &snap, &wanted, &who).await;
    let theirs = taken.unwrap().job;
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let ours = w.live_grabs().await.remove(0).nzo_id;
    assert_ne!(ours, theirs);
    let row = w.completed(&theirs).await;
    w.completed(&ours).await;
    w.step().await;
    assert!(matches!(w.state(id, 1, 1).await, EpisodeState::Have(_)));
    assert_eq!(w.library_files().len(), 1);
    assert_eq!(files_below(&w.folder_of(&row)), ["The.Office.S01E01.mkv"]);
}
