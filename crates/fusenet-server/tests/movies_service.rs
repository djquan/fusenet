//! The movies service: TMDB, the key, adding a movie and keeping its dates, against a fake TMDB.

use fusenet_server::domain::MovieState;
use fusenet_server::movies::{
    AddMovie, MovieError, REFRESH_EVERY_SECS, REFRESH_PER_CALL, TmdbError,
};
use fusenet_server::settings::MoviesChange;
use fusenet_testserver::{FakeMovie, HttpFaults, ReleaseKind};
use fusenet_tv::tmdb::MovieHit;

use crate::movies_kit::{DAY, Spec, TMDB_KEY, World, any};

const WRONG_KEY: &str = "ffffffffffffffffffffffffffffffff";

async fn world() -> World {
    World::start(Spec::new(&[("film.mkv", 100_000)])).await
}

fn ids(hits: &[MovieHit]) -> Vec<u32> {
    hits.iter().map(|hit| hit.id).collect()
}

#[tokio::test]
async fn a_search_finds_a_title_and_a_title_with_its_year() {
    let world = world().await;
    world.tmdb.set_movies(vec![
        FakeMovie::new(1, "Quiet Harbor", Some("1984-10-05")),
        FakeMovie::new(2, "Quiet Harbor", Some("2019-02-10")).popularity(9.0),
        FakeMovie::new(3, "Night Train 2049", Some("2017-01-01")),
    ]);
    let movies = world.app.movies();
    let find = async |q: &str| ids(&movies.lookup(q).await.unwrap());
    assert_eq!(find("quiet harbor").await, [2, 1]);
    assert_eq!(find("  quiet harbor 1984 ").await, [1]);
    assert_eq!(find("Quiet Harbor (2019)").await, [2]);
    assert_eq!(find("night train 2049").await, [3]);
    assert_eq!(find("nothing").await, [0; 0]);
    let asked = world.tmdb.requests().len();
    assert_eq!(find("   ").await, [0; 0]);
    assert_eq!(
        world.tmdb.requests().len(),
        asked,
        "nothing to look for asks nothing"
    );
    find(&"é".repeat(5_000)).await;
    assert!(world.tmdb.requests().iter().all(|url| url.len() < 2_000));
}

#[tokio::test]
async fn each_failure_of_tmdb_is_told_apart_and_none_says_the_key() {
    let world = world().await;
    let movies = world.app.movies();
    let fails = async |faults: HttpFaults| {
        world.tmdb.set_faults(faults);
        match movies.lookup("x").await {
            Err(MovieError::Tmdb(error)) => {
                let text = format!("{error} {error:?} {}", error.plain());
                assert!(!text.contains(TMDB_KEY), "{text}");
                error
            }
            other => panic!("{other:?}"),
        }
    };
    let too_many = HttpFaults {
        too_many: 1,
        ..HttpFaults::default()
    };
    assert!(matches!(fails(too_many).await, TmdbError::RateLimited));
    let error = HttpFaults {
        error: true,
        ..HttpFaults::default()
    };
    assert!(matches!(fails(error).await, TmdbError::Status(500)));
    let lose = HttpFaults {
        lose: 1,
        ..HttpFaults::default()
    };
    assert!(matches!(fails(lose).await, TmdbError::Unreachable(_)));
    world.tmdb.set_faults(HttpFaults::default());
    assert!(matches!(
        movies.add(404, any()).await,
        Err(MovieError::Tmdb(TmdbError::NotFound))
    ));
}

#[tokio::test]
async fn a_key_is_checked_before_it_is_saved_and_the_set_one_when_none_is_given() {
    let mut spec = Spec::new(&[("film.mkv", 100_000)]);
    spec.key = String::new();
    let world = World::start(spec).await;
    let movies = world.app.movies();
    assert!(!movies.has_key());
    assert!(matches!(
        movies.check_key(None).await,
        Err(TmdbError::NoKey)
    ));
    assert!(matches!(
        movies.lookup("x").await,
        Err(MovieError::Tmdb(TmdbError::NoKey))
    ));
    assert_eq!(
        world.tmdb.requests(),
        [""; 0],
        "nothing is asked without a key"
    );
    assert!(matches!(
        movies.check_key(Some(WRONG_KEY)).await,
        Err(TmdbError::KeyRefused)
    ));
    movies.check_key(Some(TMDB_KEY)).await.unwrap();
    assert!(!movies.has_key(), "a test saves nothing");
    let change = MoviesChange {
        api_key: Some(TMDB_KEY.to_owned()),
        ..MoviesChange::default()
    };
    movies.set_settings(change).await.unwrap();
    assert!(movies.has_key());
    movies.check_key(None).await.unwrap();
}

#[tokio::test]
async fn a_movie_is_stored_with_its_days_and_its_folder_and_added_once() {
    let world = world().await;
    world.tmdb.set_movies(vec![
        world
            .film(7, "Quiet Harbor", 10, Some(40))
            .original_title("Stiller Hafen")
            .imdb("tt0000007"),
        FakeMovie::new(8, "Quiet Harbor", Some(&world.day(20))),
    ]);
    let movies = world.app.movies();
    let how = AddMovie {
        monitored: false,
        ..any()
    };
    let id = movies.add(7, how).await.unwrap();
    let view = world.view(id).await;
    let year = world.year(10);
    assert_eq!(view.movie.folder, format!("Quiet Harbor ({year})"));
    assert_eq!(view.movie.original.as_deref(), Some("Stiller Hafen"));
    assert!(!view.movie.monitored);
    assert!(matches!(view.state, MovieState::ToCinemas(_)));
    assert!(matches!(movies.add(7, any()).await, Err(MovieError::Already(have)) if have == id));

    let twin = world.add(8).await;
    let folder = world.view(twin).await.movie.folder;
    if world.year(20) == year {
        assert_eq!(folder, format!("Quiet Harbor ({year}) [8]"));
    }
    movies.remove(id).await.unwrap();
    assert!(matches!(movies.remove(id).await, Err(MovieError::NotFound)));
    assert!(movies.detail(id).await.unwrap().is_none());
    assert_eq!(movies.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_state_turns_on_the_very_second_of_its_day() {
    let world = world().await;
    let film = world.film(7, "Quiet Harbor", 10, Some(40)).release(
        "US",
        ReleaseKind::Physical,
        world.day(50),
    );
    world
        .tmdb
        .set_movies(vec![film, world.film(8, "Low Tide", 10, None)]);
    let (both, cinemas) = (world.add(7).await, world.add(8).await);
    let midnight = (world.now() / DAY + 10) * DAY;
    let until = |at: i64| at - world.now();
    for (at, home, no_home) in [
        (midnight - 1, "ToCinemas", "ToCinemas"),
        (midnight, "ToHome", "InCinemas"),
        (midnight + 30 * DAY - 1, "ToHome", "InCinemas"),
        (midnight + 30 * DAY, "Wanted", "InCinemas"),
        (midnight + 90 * DAY - 1, "Wanted", "InCinemas"),
        (midnight + 90 * DAY, "Wanted", "Wanted"),
    ] {
        world.advance(until(at));
        let word = async |id| {
            let state = format!("{:?}", world.state(id).await);
            state.split('(').next().unwrap().to_owned()
        };
        assert_eq!(word(both).await, home, "{}", at - midnight);
        assert_eq!(word(cinemas).await, no_home, "{}", at - midnight);
    }
}

#[tokio::test]
async fn a_refresh_takes_the_days_that_moved_and_those_that_are_gone() {
    let world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -30, Some(-2))]);
    let id = world.add(7).await;
    assert_eq!(world.state(id).await, MovieState::Wanted);
    let refresh = async || {
        world.advance(REFRESH_EVERY_SECS);
        let movies = world.app.movies();
        let report = movies.refresh_due(movies.clock().now()).await;
        assert!(report.failed.is_empty(), "{report:?}");
        report.refreshed.len()
    };
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -30, Some(20))]);
    let now = world.app.movies().clock().now();
    let early = world.app.movies().refresh_due(now).await;
    assert!(early.refreshed.is_empty(), "it was just read");
    assert_eq!(refresh().await, 1);
    assert!(
        matches!(world.state(id).await, MovieState::ToHome(_)),
        "put off"
    );
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -30, None)]);
    refresh().await;
    assert_eq!(
        world.state(id).await,
        MovieState::InCinemas,
        "no day at home is known"
    );
    world
        .tmdb
        .set_movies(vec![FakeMovie::new(7, "Quiet Harbor", None)]);
    refresh().await;
    let view = world.view(id).await;
    assert_eq!(view.state, MovieState::Announced);
    assert_eq!(
        view.movie.year.unwrap().to_string(),
        world.year(-33),
        "the year stays"
    );
}

#[tokio::test]
async fn a_year_that_moves_is_kept_and_the_folder_follows_until_a_file_is_in_it() {
    let world = world().await;
    world
        .tmdb
        .set_movies(vec![FakeMovie::new(7, "Quiet Harbor", Some("2019-12-20"))]);
    let id = world.add(7).await;
    world
        .tmdb
        .set_movies(vec![FakeMovie::new(7, "Quiet Harbour", Some("2020-01-10"))]);
    world.advance(REFRESH_EVERY_SECS);
    let movies = world.app.movies();
    movies.refresh_due(movies.clock().now()).await;
    let movie = world.view(id).await.movie;
    assert_eq!((movie.year, movie.year_was), (Some(2020), Some(2019)));
    assert_eq!(movie.folder, "Quiet Harbour (2020)");
}

/// The first film was in the library's `Twin (year)`, so the second has a folder of its own, and keeps
/// it once the first is no longer watched: its file is still there.
#[tokio::test]
async fn a_film_of_the_same_title_and_year_keeps_its_folder_when_the_first_is_removed() {
    let world = world().await;
    world.tmdb.set_movies(vec![
        world.film(1, "Twin", -30, Some(20)),
        world.film(2, "Twin", -30, Some(20)),
    ]);
    let movies = world.app.movies();
    let first = world.add(1).await;
    let second = world.add(2).await;
    let folder = format!("Twin ({}) [2]", world.year(-30));
    assert_eq!(world.view(second).await.movie.folder, folder);
    movies.remove(first).await.unwrap();
    world.advance(REFRESH_EVERY_SECS);
    let report = movies.refresh_due(movies.clock().now()).await;
    assert_eq!(report.refreshed, [second]);
    assert_eq!(world.view(second).await.movie.folder, folder);
}

/// A title TMDB moves is no reason to move into a folder that is in the library already: what is in
/// it is another film's, or a person's.
#[tokio::test]
async fn a_folder_that_is_in_the_library_already_is_not_moved_into() {
    let world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -30, Some(20))]);
    let id = world.add(7).await;
    let was = world.view(id).await.movie.folder;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Low Tide", -30, Some(20))]);
    let there = world
        .library
        .join(format!("Low Tide ({})", world.year(-30)));
    std::fs::create_dir(&there).unwrap();
    world.advance(REFRESH_EVERY_SECS);
    let movies = world.app.movies();
    movies.refresh_due(movies.clock().now()).await;
    let movie = world.view(id).await.movie;
    assert_eq!((movie.title.as_str(), &movie.folder), ("Low Tide", &was));
}

/// TMDB answers 500 for one movie and well for the others, whose days move meanwhile.
#[tokio::test]
async fn a_movie_tmdb_cannot_give_holds_up_no_other() {
    let world = world().await;
    let films = |home: i64| {
        (1..=5)
            .map(|id| world.film(id, &format!("Film {id}"), -20, Some(home)))
            .collect::<Vec<_>>()
    };
    world.tmdb.set_movies(films(300));
    let mut ids = Vec::new();
    for id in 1..=5 {
        ids.push(world.add(id).await);
        world.advance(1);
    }
    world.tmdb.set_movies(films(40));
    world.tmdb.set_faults(HttpFaults {
        error: true,
        only: "/movie/1",
        ..HttpFaults::default()
    });
    let movies = world.app.movies();
    let dates = async |id| world.view(id).await.movie.dates.digital;
    let was = dates(ids[0]).await;
    world.advance(REFRESH_EVERY_SECS);
    let asked = world.tmdb.requests().len();
    for _ in 0..4 {
        movies.refresh_due(movies.clock().now()).await;
        world.advance(15 * 60);
    }
    assert_eq!(dates(ids[0]).await, was);
    for id in &ids[1..] {
        assert_ne!(dates(*id).await, was, "{id} is as it was yesterday");
    }
    let tries = world.tmdb.requests().len() - asked;
    assert_eq!(
        tries,
        4 + 4,
        "the others once, and the one every quarter of an hour"
    );
}

#[tokio::test]
async fn a_movie_tmdb_has_no_longer_stays_and_is_asked_for_once_a_day() {
    let world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -30, Some(-2))]);
    let id = world.add(7).await;
    world.tmdb.set_movies(Vec::new());
    let movies = world.app.movies();
    world.advance(REFRESH_EVERY_SECS);
    let report = movies.refresh_due(movies.clock().now()).await;
    let gone = &report.failed[..];
    assert!(
        matches!(gone, [(_, MovieError::Tmdb(TmdbError::NotFound))]),
        "{gone:?}"
    );
    assert_eq!(world.state(id).await, MovieState::Wanted);
    let asked = world.tmdb.requests().len();
    world.advance(REFRESH_EVERY_SECS - 1);
    movies.refresh_due(movies.clock().now()).await;
    assert_eq!(world.tmdb.requests().len(), asked);
    world.advance(1);
    movies.refresh_due(movies.clock().now()).await;
    assert_eq!(world.tmdb.requests().len(), asked + 1);
}

#[tokio::test]
async fn a_key_that_stops_working_ends_the_reads_for_a_while_and_a_new_one_begins_them_at_once() {
    let world = world().await;
    let films = |world: &World| {
        (1..=12)
            .map(|id| world.film(id, &format!("Film {id}"), -30, Some(-2)))
            .collect::<Vec<_>>()
    };
    world.tmdb.set_movies(films(&world));
    for id in 1..=12 {
        world.add(id).await;
    }
    let movies = world.app.movies();
    let set = async |key: &str| {
        let change = MoviesChange {
            api_key: Some(key.to_owned()),
            ..MoviesChange::default()
        };
        movies.set_settings(change).await.unwrap();
    };
    set(WRONG_KEY).await;
    world.advance(REFRESH_EVERY_SECS);
    let asked = world.tmdb.requests().len();
    let report = movies.refresh_due(movies.clock().now()).await;
    let failed = &report.failed[..];
    assert!(
        matches!(failed, [(_, MovieError::Tmdb(TmdbError::KeyRefused))]),
        "{failed:?}"
    );
    world.advance(14 * 60);
    movies.refresh_due(movies.clock().now()).await;
    assert_eq!(
        world.tmdb.requests().len(),
        asked + 1,
        "one call, then none"
    );
    set(TMDB_KEY).await;
    let report = movies.refresh_due(movies.clock().now()).await;
    assert_eq!(report.refreshed.len(), REFRESH_PER_CALL);
    set("").await;
    let asked = world.tmdb.requests().len();
    assert!(
        movies
            .refresh_due(movies.clock().now())
            .await
            .failed
            .is_empty()
    );
    assert_eq!(world.tmdb.requests().len(), asked, "no key asks nothing");
}

#[tokio::test]
async fn another_region_has_other_days() {
    let world = world().await;
    let film = world.film(7, "Quiet Harbor", -30, Some(40)).release(
        "GB",
        ReleaseKind::Digital,
        world.day(-1),
    );
    world.tmdb.set_movies(vec![film]);
    let id = world.add(7).await;
    assert!(matches!(world.state(id).await, MovieState::ToHome(_)));
    let movies = world.app.movies();
    let change = MoviesChange {
        region: Some("GB".to_owned()),
        ..MoviesChange::default()
    };
    movies.set_settings(change).await.unwrap();
    movies.refresh_due(movies.clock().now()).await;
    assert_eq!(world.state(id).await, MovieState::Wanted);
}

#[tokio::test]
async fn a_video_that_is_in_the_folder_already_is_the_file() {
    let world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -300, Some(-200))]);
    let folder = format!("Quiet Harbor ({})", world.year(-300));
    let dir = world.library.join(&folder);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, size) in [
        ("Quiet.Harbor.sample.mkv", 900),
        ("trailer.mp4", 10),
        ("Quiet.Harbor.2019.1080p.BluRay.x264-GRP.mkv", 500),
        ("notes.txt", 9_000),
    ] {
        std::fs::write(dir.join(name), vec![1; size]).unwrap();
    }
    let id = world.add(7).await;
    let view = world.view(id).await;
    let file = view.movie.file.unwrap();
    assert_eq!(file.size, 500);
    assert_eq!(file.quality.to_string(), "1080p BluRay");
    assert!(matches!(view.state, MovieState::Have(_)));
    assert_eq!(view.waiting, None, "nothing is searched for");
}

#[tokio::test]
async fn an_answer_that_is_no_movie_changes_nothing() {
    let world = world().await;
    world
        .tmdb
        .set_movies(vec![FakeMovie::new(7, " \n ", Some("2019-01-01"))]);
    assert!(matches!(
        world.app.movies().add(7, any()).await,
        Err(MovieError::Tmdb(TmdbError::Malformed(_)))
    ));
    assert!(world.app.movies().list().await.unwrap().is_empty());
}

#[tokio::test]
async fn following_a_collection_adds_only_new_entries_and_leaves_removals_alone() {
    use fusenet_tv::tmdb::Group;
    let mut world = world().await;
    let movies = world.app.movies().clone();
    let collection = Group::Collection(9);
    let series = |n| {
        (1..=n)
            .map(|id| FakeMovie::new(id, format!("Part {id}"), None).collection(9, "Harbor"))
            .collect()
    };
    world.tmdb.set_movies(series(2));
    movies.follow(collection, false, any()).await.unwrap();
    world.step().await;
    assert!(
        movies.list().await.unwrap().is_empty(),
        "the first two are excluded"
    );
    let asked = world.tmdb.requests();
    world.tmdb.set_movies(series(3));
    world.step().await;
    assert_eq!(
        world.tmdb.requests(),
        asked,
        "a wake is not a reason to poll"
    );
    world.advance(DAY);
    world.step().await;
    let third = movies.watched_as(3).await.unwrap().unwrap();
    assert!(world.view(third).await.movie.monitored);
    movies.remove(third).await.unwrap();
    world.advance(DAY);
    world.step().await;
    assert!(movies.list().await.unwrap().is_empty());
    movies.unfollow(collection).await.unwrap();
    world.tmdb.set_movies(series(4));
    world.advance(DAY);
    world.step().await;
    assert!(movies.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_followed_list_checks_every_page_and_keeps_existing_choices() {
    use fusenet_tv::tmdb::Group;
    let mut world = world().await;
    world.tmdb.set_movies(
        (1..=21)
            .map(|id| FakeMovie::new(id, format!("Part {id}"), None).list(4, "List"))
            .collect(),
    );
    let movies = world.app.movies().clone();
    let first = movies
        .add(
            1,
            AddMovie {
                monitored: false,
                ..any()
            },
        )
        .await
        .unwrap();
    movies.follow(Group::List(4), true, any()).await.unwrap();
    for _ in 0..22 {
        world.step().await;
    }
    assert_eq!(movies.list().await.unwrap().len(), 21);
    assert!(!world.view(first).await.movie.monitored);
    assert_eq!(
        world
            .tmdb
            .requests()
            .iter()
            .filter(|path| path.contains("/3/list/4"))
            .count(),
        2
    );
}
