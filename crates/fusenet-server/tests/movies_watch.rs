//! The watcher of the movies: what it asks for and when, what it takes, and what it files.

use fusenet_newznab::Function;
use fusenet_server::domain::{MovieState, SearchNote};
use fusenet_server::movies::{AddMovie, MovieError, Watch};
use fusenet_testserver::{Faults, IndexerFaults, Release, SeenKind, Takedown};
use fusenet_tv::Resolution;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;

use crate::dispatch_kit::PATIENCE;
use crate::movies_kit::{DAY, Spec, World, any, release};

const HOUR: i64 = 3_600;

async fn world() -> World {
    World::start(Spec::new(&[("film.mkv", 100_000), ("other.mkv", 60_000)])).await
}

/// The name of a release of Quiet Harbor, which came to cinemas `days` from now.
fn named(world: &World, days: i64, rest: &str) -> String {
    format!("Quiet.Harbor.{}.{rest}-GRP", world.year(days))
}

fn offer(world: &World, titles: &[String]) {
    let releases: Vec<Release> = titles
        .iter()
        .map(|title| release(title, Some(7), world.nzb(0)))
        .collect();
    world.indexer.set_releases(releases);
}

#[tokio::test]
async fn a_movie_that_is_out_is_grabbed_and_filed_under_its_title_and_year() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let best = named(&world, -100, "1080p.WEB-DL.H264");
    offer(
        &world,
        &[
            named(&world, -100, "1080p.HDCAM.x264"),
            named(&world, -100, "720p.WEB-DL.H264"),
            best.clone(),
        ],
    );
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    assert_eq!(world.downloaded(), std::slice::from_ref(&best));
    world.completed(&job).await;
    world.step().await;
    let name = format!("Quiet Harbor ({})", world.year(-100));
    let path = format!("{name}/{name} [1080p WEB-DL].mkv");
    assert_eq!(world.library_files(), std::slice::from_ref(&path));
    assert_eq!(
        std::fs::read(world.library.join(&path)).unwrap(),
        world.video(0)
    );
    assert_eq!(world.incoming_files(), [""; 0], "the job's folder is gone");
    let view = world.view(id).await;
    assert!(matches!(view.state, MovieState::Have(_)));
    let file = view.movie.file.unwrap();
    assert_eq!(file.path.to_str(), Some(path.as_str()));
    assert_eq!(
        world.notices(),
        [format!("movie:{id}")],
        "it is told of once"
    );
    let release: String = world.sql(|conn| {
        conn.query_row("SELECT file_release FROM movie", [], |row| row.get(0))
            .unwrap()
    });
    assert_eq!(release, best);
    let asked = world.indexer.requests().len();
    world.advance(40 * DAY);
    world.step().await;
    assert_eq!(
        world.indexer.requests().len(),
        asked,
        "nothing is looked for any more"
    );
}

#[tokio::test]
async fn a_movie_in_cinemas_is_not_asked_for_until_its_day() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -5, Some(20))]);
    offer(&world, &[named(&world, -5, "1080p.WEB-DL.H264")]);
    let id = world.add(7).await;
    world.step().await;
    let midnight = (world.now() / DAY + 20) * DAY;
    world.advance(midnight - 1 - world.now());
    world.step().await;
    assert_eq!(world.indexer.requests().len(), 0);
    assert!(matches!(world.state(id).await, MovieState::ToHome(_)));
    world.advance(1);
    world.step().await;
    assert!(
        matches!(world.state(id).await, MovieState::Grabbed(_)),
        "by the feed, on the second"
    );
}

#[tokio::test]
async fn one_with_no_day_at_home_is_asked_for_ninety_days_after_cinemas() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", 0, None)]);
    world.add(7).await;
    let midnight = (world.now() / DAY + 90) * DAY;
    world.advance(midnight - 1 - world.now());
    world.step().await;
    assert_eq!(world.searches().len(), 0);
    world.advance(1);
    world.step().await;
    assert!(!world.searches().is_empty());
}

#[tokio::test]
async fn no_leak_is_taken_from_the_feed_the_schedule_or_a_persons_search() {
    let mut world = world().await;
    world.tmdb.set_movies(vec![
        world.film(7, "Quiet Harbor", -100, Some(-10)),
        world.film(8, "Low Tide", -5, Some(60)),
    ]);
    let mut titles: Vec<String> = [
        "CAM.x264",
        "HDCAM.1080p.x264",
        "TS.1080p.x264",
        "HDTS.720p.x264",
        "TELESYNC.x264",
        "TC.x264",
        "TELECINE.x264",
        "DVDSCR.x264",
        "SCREENER.1080p.WEB-DL.x264",
        "WORKPRINT.x264",
    ]
    .iter()
    .map(|rest| named(&world, -100, rest))
    .collect();
    titles.push(format!("Low.Tide.{}.1080p.HDCAM.x264-GRP", world.year(-5)));
    let offered: Vec<Release> = titles
        .iter()
        .map(|title| {
            let id = if title.starts_with("Low") { 8 } else { 7 };
            release(title, Some(id), world.nzb(0))
        })
        .collect();
    world.indexer.set_releases(offered);
    let (out, early) = (world.add(7).await, world.add(8).await);
    world.step().await;
    for id in [out, early] {
        world.app.movies().ask_search(id).await.unwrap();
    }
    world.step().await;
    world.advance(DAY);
    world.step().await;
    assert_eq!(world.downloaded(), [""; 0]);
    let found = world.view(early).await.search.unwrap().result;
    assert_eq!(found.note, Some(SearchNote::OnlyLeaks));

    // Nothing is listed, and then the movie in a resolution that is not wanted.
    world.indexer.set_releases(Vec::new());
    world.advance(DAY);
    world.app.movies().ask_search(out).await.unwrap();
    world.step().await;
    let note = world.view(out).await.search.unwrap().result.note;
    assert_eq!(note, Some(SearchNote::NothingFound));
    let title = named(&world, -100, "720p.WEB-DL.H264-GRP");
    let leak = named(&world, -100, "HDCAM.1080p.x264");
    let both = [&leak, &title].map(|title| release(title, Some(7), world.nzb(0)));
    world.indexer.set_releases(both.to_vec());
    let wish = Wish {
        resolution: ResolutionFilter::Only(Resolution::R1080),
        upgrade: false,
    };
    world.app.movies().set_wish(out, wish).await.unwrap();
    world.advance(DAY);
    world.app.movies().ask_search(out).await.unwrap();
    world.step().await;
    let note = world.view(out).await.search.unwrap().result.note;
    assert_eq!(note, Some(SearchNote::OtherResolutions));
    assert_eq!(world.downloaded(), [""; 0]);
}

#[tokio::test]
async fn a_person_searches_whatever_the_date_and_the_flag_say() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", 10, Some(60))]);
    offer(&world, &[named(&world, 10, "1080p.WEB-DL.H264")]);
    let how = AddMovie {
        monitored: false,
        ..any()
    };
    let id = world.app.movies().add(7, how).await.unwrap();
    world.step().await;
    assert_eq!(world.indexer.requests().len(), 0);
    world.app.movies().ask_search(id).await.unwrap();
    assert!(world.view(id).await.waiting.is_some());
    world.step().await;
    let view = world.view(id).await;
    assert!(matches!(view.state, MovieState::Grabbed(_)));
    let result = view.search.unwrap().result;
    assert_eq!((result.grabbed, result.note), (1, None));
}

#[tokio::test]
async fn it_asks_by_the_ids_and_then_by_the_title_and_year() {
    let mut world = world().await;
    let film = world.film(7, "Quiet Harbor: Low Tide", -100, Some(-10));
    world
        .tmdb
        .set_movies(vec![film.imdb("tt0000099").original_title("Stiller Hafen")]);
    let year = world.year(-100);
    let title = format!("Stiller.Hafen.{year}.1080p.BluRay.x264-GRP");
    world
        .indexer
        .set_releases(vec![release(&title, None, world.nzb(0))]);
    let id = world.add(7).await;
    world.step().await;
    assert!(matches!(world.state(id).await, MovieState::Grabbed(_)));
    let asked: Vec<(SeenKind, String)> = world
        .searches()
        .into_iter()
        .map(|seen| {
            let of = |name: &str| seen.param(name).unwrap_or_default().to_owned();
            let asked = format!("q={} tmdb={} imdb={}", of("q"), of("tmdbid"), of("imdbid"));
            (seen.kind.clone(), asked)
        })
        .collect();
    assert_eq!(
        asked,
        [
            (
                SeenKind::Search(Function::Movie),
                "q= tmdb=7 imdb=0000099".to_owned()
            ),
            (
                SeenKind::Search(Function::Search),
                format!("q=Quiet Harbor Low Tide {year} tmdb= imdb=")
            ),
            (
                SeenKind::Search(Function::Search),
                format!("q=Stiller Hafen {year} tmdb= imdb=")
            ),
        ]
    );
}

#[tokio::test]
async fn a_remake_is_never_the_other_one() {
    let mut world = world().await;
    let film = fusenet_testserver::FakeMovie::new(7, "Dune", Some("2021-09-15")).release(
        "US",
        fusenet_testserver::ReleaseKind::Digital,
        world.day(-1),
    );
    world.tmdb.set_movies(vec![film]);
    world.indexer.set_releases(vec![
        release("Dune.1984.2160p.UHD.BluRay.x265-GRP", None, world.nzb(0)),
        release("Dune.Part.Two.2024.2160p.WEB-DL-GRP", None, world.nzb(0)),
        release("Dune.2021.S01E01.1080p.WEB-DL-GRP", None, world.nzb(0)),
        release("Dune.Trilogy.2021.1080p.BluRay-GRP", None, world.nzb(0)),
    ]);
    let id = world.add(7).await;
    world.step().await;
    assert_eq!(world.state(id).await, MovieState::Wanted);
    assert_eq!(world.downloaded(), [""; 0]);
    let own = "Dune.2021.1080p.BluRay.x264-GRP";
    world
        .indexer
        .set_releases(vec![release(own, None, world.nzb(0))]);
    world.advance(HOUR);
    world.step().await;
    assert_eq!(world.downloaded(), [own]);
}

#[tokio::test]
async fn a_release_that_fails_is_blocked_and_the_next_best_is_taken() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let bad = named(&world, -100, "1080p.BluRay.x264");
    let good = named(&world, -100, "720p.BluRay.x264");
    world.indexer.set_releases(vec![
        release(&bad, Some(7), world.nzb(0)),
        release(&good, Some(7), world.nzb(1)),
    ]);
    world.lose(0);
    let id = world.add(7).await;
    world.step().await;
    let first = world.job_of(id).await;
    world.failed(&first).await;
    world.step().await;
    assert_eq!(world.blocks(id), [(bad, "failed: incomplete".to_owned())]);
    let second = world.job_of(id).await;
    assert_ne!(first, second);
    world.completed(&second).await;
    world.step().await;
    assert!(matches!(world.state(id).await, MovieState::Have(_)));
}

#[tokio::test]
async fn a_job_with_no_video_blocks_its_release_and_one_the_user_removes_too() {
    let mut world = World::start(Spec::new(&[("readme.txt", 50_000)])).await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let title = named(&world, -100, "1080p.BluRay.x264");
    offer(&world, std::slice::from_ref(&title));
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    world.completed(&job).await;
    world.step().await;
    assert_eq!(
        world.blocks(id),
        [(title.clone(), "no video for Quiet Harbor".to_owned())]
    );
    assert_eq!(world.state(id).await, MovieState::Wanted);
    assert_eq!(world.library_files(), [""; 0]);
    assert_eq!(world.incoming_files(), [""; 0]);

    world.advance(DAY);
    world.step().await;
    assert_eq!(
        world.downloaded().len(),
        1,
        "a blocked release is not taken again"
    );
    world.app.movies().ask_search(id).await.unwrap();
    world.step().await;
    assert_eq!(world.downloaded().len(), 2, "but by a person");
}

#[tokio::test]
async fn a_file_that_is_in_the_way_is_never_replaced() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let title = named(&world, -100, "1080p.BluRay.x264");
    offer(&world, &[title]);
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    let row = world.completed(&job).await;
    let name = format!("Quiet Harbor ({})", world.year(-100));
    let dir = world.library.join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    let own = dir.join(format!("{name} [1080p BluRay].mkv"));
    std::fs::write(&own, b"the user's own").unwrap();
    world.step().await;
    assert_eq!(std::fs::read(&own).unwrap(), b"the user's own");
    let video = world.folder_of(&row).join("film.mkv");
    assert_eq!(
        std::fs::read(video).unwrap(),
        world.video(0),
        "the job keeps its own"
    );
    assert_eq!(world.view(id).await.movie.file.unwrap().size, 14);
}

#[tokio::test]
async fn a_second_video_stays_with_the_job() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let title = named(&world, -100, "1080p.BluRay.x264");
    world
        .indexer
        .set_releases(vec![release(&title, Some(7), world.nzb_all())]);
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    world.completed(&job).await;
    world.step().await;
    assert_eq!(
        world.view(id).await.movie.file.unwrap().size,
        100_000,
        "the largest"
    );
    let left = world.incoming_files();
    assert!(
        matches!(&left[..], [one] if one.ends_with("other.mkv")),
        "{left:?}"
    );
}

#[tokio::test]
async fn an_import_a_crash_cut_short_is_finished_and_not_made_twice() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    offer(&world, &[named(&world, -100, "1080p.BluRay.x264")]);
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    let row = world.completed(&job).await;
    // The move was made and the grab not settled.
    let name = format!("Quiet Harbor ({})", world.year(-100));
    let dir = world.library.join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join(format!("{name} [1080p BluRay].mkv"));
    std::fs::rename(world.folder_of(&row).join("film.mkv"), &target).unwrap();
    world.claimed(&job, target.strip_prefix(&world.library).unwrap(), 100_000);
    world.step().await;
    let view = world.view(id).await;
    assert!(matches!(view.state, MovieState::Have(_)));
    assert_eq!(world.blocks(id), []);
    assert_eq!(world.library_files().len(), 1);
}

#[tokio::test]
async fn a_grab_whose_day_moves_away_is_filed_all_the_same() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    offer(&world, &[named(&world, -100, "1080p.BluRay.x264")]);
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    let folder = world.view(id).await.movie.folder;
    world
        .tmdb
        .set_movies(vec![fusenet_testserver::FakeMovie::new(
            7,
            "Another Name",
            None,
        )]);
    world.advance(DAY);
    world.completed(&job).await;
    world.step().await;
    let view = world.view(id).await;
    assert!(matches!(view.state, MovieState::Have(_)));
    assert_eq!(view.movie.title, "Another Name");
    assert_eq!(view.movie.folder, folder, "it stays where its files are");
}

#[tokio::test]
async fn the_resolution_that_is_wanted_is_the_one_that_is_taken() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let titles = ["1080p.BluRay.x264", "720p.BluRay.x264"].map(|rest| named(&world, -100, rest));
    offer(&world, &titles);
    let only = |resolution| Wish {
        resolution: ResolutionFilter::Only(resolution),
        upgrade: false,
    };
    let how = AddMovie {
        availability: Default::default(),
        wish: only(Resolution::R2160),
        monitored: true,
    };
    let id = world.app.movies().add(7, how).await.unwrap();
    world.step().await;
    assert_eq!(world.state(id).await, MovieState::Wanted);
    world
        .app
        .movies()
        .set_wish(id, only(Resolution::R720))
        .await
        .unwrap();
    world.advance(HOUR);
    world.step().await;
    assert_eq!(world.downloaded(), [titles[1].clone()]);
}

#[tokio::test]
async fn it_is_searched_for_an_hour_a_day_a_week_and_thirty_days_after_its_day_and_then_monthly() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -5, Some(1))]);
    world.add(7).await;
    let out = (world.now() / DAY + 1) * DAY;
    let mut searched = Vec::new();
    for at in [
        out,
        out + HOUR - 1,
        out + HOUR,
        out + DAY - 1,
        out + DAY,
        out + 7 * DAY - 1,
        out + 7 * DAY,
        out + 30 * DAY - 1,
        out + 30 * DAY,
        out + 60 * DAY - 1,
        out + 60 * DAY,
    ] {
        world.advance(at - world.now());
        let before = world.searches().len();
        world.step().await;
        let by_id = world.searches()[before..]
            .iter()
            .any(|seen| seen.param("tmdbid").is_some());
        if by_id {
            searched.push(at - out);
        }
    }
    assert_eq!(searched, [HOUR, DAY, 7 * DAY, 30 * DAY, 60 * DAY]);
}

#[tokio::test]
async fn after_five_blocked_releases_in_a_week_only_a_person_grabs_it() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let titles: Vec<String> = (1..=6)
        .map(|n| named(&world, -100, &format!("1080p.BluRay.x264.V{n}")))
        .collect();
    offer(&world, &titles);
    world.lose(0);
    let id = world.add(7).await;
    for _ in 0..5 {
        world.step().await;
        let job = world.job_of(id).await;
        world.failed(&job).await;
    }
    world.step().await;
    assert_eq!(world.blocks(id).len(), 5);
    assert_eq!(world.state(id).await, MovieState::Wanted);
    let warnings = world.warnings();
    assert!(
        warnings
            .iter()
            .any(|text| text.starts_with("Quiet Harbor: weekly limit reached")),
        "{warnings:?}"
    );
    world.advance(HOUR);
    world.step().await;
    assert_eq!(world.downloaded().len(), 5);
    world.app.movies().ask_search(id).await.unwrap();
    world.step().await;
    assert_eq!(world.downloaded().len(), 6);
}

/// Bad releases only, for weeks. The five of a week run out one by one, so the watcher gives the movie
/// up again and again, and says so once until something is new.
#[tokio::test]
async fn a_movie_that_is_given_up_is_told_of_once_until_a_person_asks_for_it() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let titles: Vec<String> = (1..=30)
        .map(|n| named(&world, -100, &format!("1080p.BluRay.x264.V{n}")))
        .collect();
    offer(&world, &titles);
    world.lose(0);
    let id = world.add(7).await;
    for _ in 0..(16 * 24) {
        world.step().await;
        for grab in world.store.live_movie_grabs().await.unwrap() {
            world.failed(&grab.nzo_id).await;
        }
        world.advance(HOUR);
    }
    assert!(world.downloaded().len() > 10, "it was tried in each week");
    assert_eq!(world.notices(), ["failed"]);

    world.app.movies().ask_search(id).await.unwrap();
    for _ in 0..3 {
        world.step().await;
        for grab in world.store.live_movie_grabs().await.unwrap() {
            world.failed(&grab.nzo_id).await;
        }
    }
    assert_eq!(world.notices().len(), 2, "what a person asked for failed");
}

/// The fifth release of a week that comes to nothing has no video in it: it is given up all the same.
#[tokio::test]
async fn a_movie_whose_releases_hold_no_video_is_told_of_when_it_is_given_up() {
    let files = [("a.txt", 5_000), ("b.txt", 5_000), ("c.txt", 5_000)];
    let mut world = World::start(Spec::new(&files)).await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let titles: Vec<String> = (1..=6)
        .map(|n| named(&world, -100, &format!("1080p.BluRay.x264.V{n}")))
        .collect();
    let listed = |(n, title): (usize, &String)| release(title, Some(7), world.nzb(n % 3));
    world
        .indexer
        .set_releases(titles.iter().enumerate().map(listed).collect());
    world.add(7).await;
    for _ in 0..6 {
        world.step().await;
        for grab in world.store.live_movie_grabs().await.unwrap() {
            world.completed(&grab.nzo_id).await;
        }
    }
    assert_eq!(world.downloaded().len(), 5);
    assert_eq!(world.notices(), ["failed"]);
}

#[tokio::test]
async fn with_no_indexer_a_search_is_refused_and_the_watcher_waits() {
    let mut spec = Spec::new(&[("film.mkv", 100_000)]);
    spec.indexer = false;
    let mut world = World::start(spec).await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let id = world.add(7).await;
    assert!(matches!(
        world.app.movies().ask_search(id).await,
        Err(MovieError::NoIndexer)
    ));
    world.step().await;
    assert_eq!(world.state(id).await, MovieState::Wanted);
    assert!(
        world.view(id).await.waiting.is_some(),
        "it runs once there is one"
    );
}

#[tokio::test]
async fn a_key_that_is_refused_is_said_once_and_the_movies_go_on() {
    let mut world = world().await;
    world.hold(0);
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let id = world.add(7).await;
    let change = fusenet_server::settings::MoviesChange {
        api_key: Some("ffffffffffffffffffffffffffffffff".to_owned()),
        ..Default::default()
    };
    world.app.movies().set_settings(change).await.unwrap();
    offer(&world, &[named(&world, -100, "1080p.BluRay.x264")]);
    for _ in 0..3 {
        world.advance(DAY);
        world.step().await;
    }
    assert_eq!(
        world.warnings(),
        ["TMDB refused the key of Settings, Movies."]
    );
    assert!(matches!(world.state(id).await, MovieState::Grabbed(_)));
}

/// What was said is kept while the trouble is met, and a week after: a disk that goes away again a
/// month later is news.
#[tokio::test]
async fn a_library_that_goes_away_is_said_once_and_again_when_it_goes_away_weeks_later() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    world.add(7).await;
    let away = |world: &World| std::fs::remove_dir_all(&world.library).unwrap();
    away(&world);
    for _ in 0..20 {
        world.step().await;
        world.advance(DAY);
    }
    assert_eq!(world.warnings().len(), 1, "{:?}", world.warnings());
    std::fs::create_dir(&world.library).unwrap();
    for _ in 0..8 {
        world.step().await;
        world.advance(DAY);
    }
    away(&world);
    world.step().await;
    let warnings = world.warnings();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert_eq!(warnings[0], warnings[1]);
}

#[tokio::test]
async fn a_movie_that_is_removed_while_it_downloads_leaves_its_job_alone() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    offer(&world, &[named(&world, -100, "1080p.BluRay.x264")]);
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    world.app.movies().remove(id).await.unwrap();
    world.completed(&job).await;
    world.step().await;
    assert_eq!(world.library_files(), [""; 0]);
    assert_eq!(world.incoming_files().len(), 1);
}

/// An indexer whose releases are all gone costs a search ten of its grabs, not one for each release
/// it lists, and the next movie is looked for all the same.
#[tokio::test]
async fn a_search_asks_an_indexer_for_at_most_ten_releases_it_does_not_have() {
    let mut world = world().await;
    world.tmdb.set_movies(vec![
        world.film(7, "Quiet Harbor", -100, Some(-10)),
        world.film(8, "Loud Harbor", -100, Some(-10)),
    ]);
    let gone: Vec<String> = (0..30)
        .map(|n| named(&world, -100, &format!("1080p.WEB-DL.H264.{n:02}")))
        .collect();
    let here = format!("Loud.Harbor.{}.720p.WEB-DL.H264-GRP", world.year(-100));
    let mut listed: Vec<Release> = gone
        .iter()
        .map(|title| release(title, Some(7), world.nzb(0)))
        .collect();
    listed.push(release(&here, Some(8), world.nzb(1)));
    world.indexer.set_releases(listed);
    world.indexer.set_faults(IndexerFaults {
        takedowns: (gone.iter())
            .map(|title| (title.clone(), Takedown::NotFound))
            .collect(),
        ..IndexerFaults::default()
    });
    world.add(7).await;
    let other = world.add(8).await;
    world.step().await;
    let of_gone = |world: &World| {
        let asked = world.downloaded().into_iter();
        asked.filter(|title| gone.contains(title)).count()
    };
    // The search, and then the feed.
    assert_eq!(of_gone(&world), 20);
    world.job_of(other).await;
    // What it did not have is not asked for again, so the next look goes on to the rest.
    world.advance(HOUR);
    world.step().await;
    assert_eq!(of_gone(&world), 30);
}

/// The watcher as `fusenet serve` runs it. An indexer that does not answer a grab holds the search
/// up, and a movie that finished downloading meanwhile is filed.
#[tokio::test]
async fn a_finished_movie_is_filed_while_an_indexer_holds_a_search_up() {
    let mut world = world().await;
    world.tmdb.set_movies(vec![
        world.film(7, "Quiet Harbor", -100, Some(-10)),
        world.film(8, "Loud Harbor", -100, Some(-10)),
    ]);
    let first = named(&world, -100, "1080p.WEB-DL.H264");
    offer(&world, std::slice::from_ref(&first));
    world.hold(0);
    let filed = world.add(7).await;
    world.step().await;
    world.job_of(filed).await;

    let held = format!("Loud.Harbor.{}.1080p.WEB-DL.H264-GRP", world.year(-100));
    world
        .indexer
        .set_releases(vec![release(&held, Some(8), world.nzb(1))]);
    world.indexer.set_faults(IndexerFaults {
        hold_download: true,
        ..IndexerFaults::default()
    });
    world.add(8).await;
    let watcher = Watch::new(world.app.clone()).spawn();
    let started = std::time::Instant::now();
    while !world.downloaded().contains(&held) {
        assert!(started.elapsed() < PATIENCE, "it was never asked for");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    world.news.set_faults(Faults::default());
    while !matches!(world.state(filed).await, MovieState::Have(_)) {
        assert!(started.elapsed() < PATIENCE, "it was never filed");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let ended: i64 = world.sql(|conn| {
        conn.query_row(
            "SELECT count(*) FROM grab WHERE error IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
    });
    watcher.abort();
    assert_eq!(ended, 0, "the search is still waiting for the indexer");
}

/// An old film, whose releases no feed lists any more. The ten best of them are gone from the
/// indexer and the next one is not. A search is made every thirty days, and what was gone is
/// remembered for one.
#[tokio::test]
async fn a_release_that_can_be_had_is_reached_behind_ten_that_are_gone() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -900, Some(-800))]);
    let gone: Vec<String> = (0..10)
        .map(|n| named(&world, -900, &format!("1080p.WEB-DL.H264.{n:02}")))
        .collect();
    let here = named(&world, -900, "720p.WEB-DL.H264");
    let mut listed: Vec<Release> = (gone.iter().chain([&here]))
        .map(|title| release(title, Some(7), world.nzb(0)))
        .collect();
    // What the feed lists: a page of newer releases of other films.
    for n in 0..200 {
        let title = format!("Another.Film.{n:03}.2020.1080p.WEB-DL.H264-GRP");
        let mut newer = release(&title, Some(1_000 + n), world.nzb(1));
        newer.item.posted = Some(1_700_000_100 + i64::from(n));
        listed.push(newer);
    }
    world.indexer.set_releases(listed);
    world.indexer.set_faults(IndexerFaults {
        takedowns: (gone.iter())
            .map(|title| (title.clone(), Takedown::NotFound))
            .collect(),
        ..IndexerFaults::default()
    });
    let id = world.add(7).await;
    for _ in 0..12 {
        world.step().await;
        if world.downloaded().contains(&here) {
            break;
        }
        world.advance(30 * DAY);
    }
    assert!(
        matches!(world.state(id).await, MovieState::Grabbed(_)),
        "a year of searches asked for {:?}",
        world.downloaded()
    );
}

/// Lists `gone` releases of the movie 7 that the indexer does not have, one worse release that it has,
/// and a page of newer ones of other movies, which is what the feed reads. Gives the one it has.
fn list_behind(world: &World, gone: usize) -> String {
    let titles: Vec<String> = (0..gone)
        .map(|n| named(world, -900, &format!("1080p.WEB-DL.H264.{n:03}")))
        .collect();
    let here = named(world, -900, "720p.WEB-DL.H264");
    let mut listed: Vec<Release> = (titles.iter().chain([&here]))
        .map(|title| release(title, Some(7), world.nzb(0)))
        .collect();
    for n in 0..200 {
        let title = format!("Another.Film.{n:03}.2020.1080p.WEB-DL.H264-GRP");
        let mut newer = release(&title, Some(1_000 + n), world.nzb(1));
        newer.item.posted = Some(1_700_000_100 + i64::from(n));
        listed.push(newer);
    }
    world.indexer.set_releases(listed);
    world.indexer.set_faults(IndexerFaults {
        takedowns: (titles.iter())
            .map(|title| (title.clone(), Takedown::NotFound))
            .collect(),
        ..IndexerFaults::default()
    });
    here
}

/// The search goes on in the next steps, ten at a time, while the watcher looks for the other movies
/// beside it. All of the first page is gone, so the release is on the second.
#[tokio::test]
async fn a_search_goes_on_behind_a_whole_page_that_is_gone_and_holds_no_other_up() {
    let mut world = world().await;
    world.hold(0);
    world.tmdb.set_movies(vec![
        world.film(7, "Quiet Harbor", -900, Some(-800)),
        world.film(8, "Loud Harbor", -900, Some(-800)),
    ]);
    let here = list_behind(&world, 100);
    let id = world.add(7).await;
    let other = world.add(8).await;
    world.step().await;
    assert_eq!(world.downloaded().len(), 10);
    assert_eq!(
        world.view(other).await.waiting,
        None,
        "the other movie was looked for in the same step"
    );
    for _ in 0..12 {
        world.advance(60);
        world.step().await;
    }
    assert_eq!(world.downloaded().last(), Some(&here));
    assert_eq!(world.downloaded().len(), 101, "none is asked for twice");
    world.job_of(id).await;
}

/// What the searches ask for when they go on has a limit for each indexer and day, as an indexer that
/// has nothing of what it lists would cost all its grabs.
#[tokio::test]
async fn going_on_costs_an_indexer_at_most_a_hundred_grabs_a_day() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -900, Some(-800))]);
    list_behind(&world, 300);
    let id = world.add(7).await;
    for _ in 0..40 {
        world.step().await;
        world.advance(60);
    }
    assert_eq!(world.downloaded().len(), 110);
    assert_eq!(world.view(id).await.waiting, None, "the search is over");
}

#[tokio::test]
async fn a_cached_second_page_still_yields_the_wanted_movie() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let old = named(&world, -100, "720p.WEB-DL.H264");
    let mut listed = vec![release(&old, Some(7), world.nzb(0))];
    for n in 1..=100 {
        let title = named(&world, -100, &format!("1080p.WEB-DL.H264.{n}"));
        let mut newer = release(&title, Some(7), world.nzb(1));
        newer.item.posted = Some(1_700_000_000 + n);
        listed.push(newer);
    }
    world.indexer.set_releases(listed);
    let only = |resolution| Wish {
        resolution: ResolutionFilter::Only(resolution),
        upgrade: false,
    };
    let id = world
        .app
        .movies()
        .add(
            7,
            AddMovie {
                availability: Default::default(),
                monitored: true,
                wish: only(Resolution::R2160),
            },
        )
        .await
        .unwrap();
    world.step().await;
    assert_eq!(world.state(id).await, MovieState::Wanted);
    let asked = world.searches().len();
    world
        .app
        .movies()
        .set_wish(id, only(Resolution::R720))
        .await
        .unwrap();
    world.app.movies().ask_search(id).await.unwrap();
    world.step().await;
    assert_eq!(world.downloaded(), [old]);
    assert_eq!(
        world.searches().len(),
        asked,
        "both pages were in the cache"
    );
}

#[tokio::test]
async fn a_matching_release_gone_from_a_title_search_rules_out_only_leaks_by_id() {
    let mut world = world().await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let leak = named(&world, -100, "1080p.HDCAM");
    let gone = named(&world, -100, "1080p.WEB-DL.H264");
    world.indexer.set_releases(vec![
        release(&leak, Some(7), world.nzb(0)),
        release(&gone, None, world.nzb(1)),
    ]);
    world.indexer.set_faults(IndexerFaults {
        takedowns: [(gone.clone(), Takedown::NotFound)].into_iter().collect(),
        ..IndexerFaults::default()
    });
    let id = world
        .app
        .movies()
        .add(
            7,
            AddMovie {
                monitored: false,
                ..any()
            },
        )
        .await
        .unwrap();
    world.app.movies().ask_search(id).await.unwrap();
    world.step().await;
    assert_eq!(world.downloaded(), [gone]);
    assert_eq!(
        world.view(id).await.search.unwrap().result.note,
        Some(SearchNote::NothingFound)
    );
}

#[tokio::test]
async fn movie_naming_uses_the_catalog_title_year_and_id_and_keeps_the_extension() {
    let mut spec = Spec::new(&[("film.mkv", 100_000)]);
    spec.downloads = "movie_format = '{title} - {year} [tmdb-{tmdb}] [{quality}]'";
    let mut world = World::start(spec).await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    offer(&world, &[named(&world, -100, "1080p.WEB-DL.H264")]);
    let id = world.add(7).await;
    world.step().await;
    let job = world.job_of(id).await;
    world.completed(&job).await;
    world.step().await;
    let year = world.year(-100);
    let path = format!("Quiet Harbor ({year})/Quiet Harbor - {year} [tmdb-7] [1080p WEB-DL].mkv");
    assert_eq!(world.library_files(), std::slice::from_ref(&path));
    assert_eq!(
        std::fs::read(world.library.join(&path)).unwrap(),
        world.video(0)
    );
    assert_eq!(
        world.view(id).await.movie.file.unwrap().path.to_str(),
        Some(path.as_str())
    );
}

#[tokio::test]
async fn the_earliest_delayed_movie_that_passes_all_rules_gets_one_new_search() {
    use fusenet_server::domain::Timestamp;
    use fusenet_tv::formats::Rules;
    let mut w = world().await;
    let now = w.now();
    w.tmdb
        .set_movies(vec![w.film(7, "Quiet Harbor", -100, Some(-10))]);
    let best = named(&w, -100, "1080p.WEB-DL.HEVC");
    let mut post = release(&best, Some(7), w.nzb(0));
    post.item.posted = Some(now);
    let mut other = release(&named(&w, -100, "1080p.WEB-DL.H264"), Some(7), w.nzb(1));
    other.item.posted = Some(now - 300);
    w.indexer.set_releases(vec![post, other]);
    let id = w.add(7).await;
    let rules = Rules::read(14, 10, 0, 0, 0, "require HEVC").unwrap();
    w.app
        .movies()
        .set_wish(
            id,
            Wish {
                resolution: ResolutionFilter::Any.with_rules(rules),
                upgrade: false,
            },
        )
        .await
        .unwrap();
    w.step().await;
    assert!(w.downloaded().is_empty());
    let note = w.view(id).await.search.unwrap().result.note.unwrap();
    assert_eq!(note.as_str(), "waiting for minimum age");
    assert_eq!(note.said(), Some("Waiting for minimum age"));
    for (after, count) in [(300, 0), (599, 0), (600, 1), (600, 0)] {
        assert_eq!(
            w.store
                .queue_due_movie_searches(Timestamp::from_secs(now + after), 1)
                .await
                .unwrap(),
            count
        );
    }
    w.advance(600);
    w.step().await;
    assert_eq!(w.downloaded(), [best]);
}

#[tokio::test]
async fn a_weekly_replacement_limit_allows_one_alternative_then_only_a_manual_search() {
    let mut world = world().await;
    world.store.set_meta(fusenet_server::store::MetaKey::Automation,
        r#"{"period":"month","quota":"","windows":[],"providers":{},"backup":"","replacements":1}"#).await.unwrap();
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", -100, Some(-10))]);
    let titles: Vec<_> = (1..=3)
        .map(|n| named(&world, -100, &format!("1080p.BluRay.x264.V{n}")))
        .collect();
    offer(&world, &titles);
    world.lose(0);
    let id = world.add(7).await;
    for _ in 0..2 {
        world.step().await;
        let job = world.job_of(id).await;
        world.failed(&job).await;
    }
    world.step().await;
    assert_eq!(world.blocks(id).len(), 2);
    assert_eq!(world.downloaded().len(), 2);
    assert!(
        world.warnings().iter().any(|s| s.contains("weekly limit")),
        "{:?}",
        world.warnings()
    );
    world.advance(DAY);
    world.step().await;
    assert_eq!(world.downloaded().len(), 2);
    world.app.movies().ask_search(id).await.unwrap();
    world.step().await;
    assert_eq!(world.downloaded().len(), 3);
}
