//! The watcher's looking: the queue of searches and the feed, what each asks of the indexer, and
//! which release it grabs. Everything is real: the store, the settings, the indexer client on a
//! clock the test moves, the dispatcher with a real engine and NNTP server, a fake TVmaze and a
//! fake Newznab indexer, each on a socket. A release is grabbed as a job, and where a test needs
//! the job's end it waits for the row, never for a time.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit::{DAY, OFFICE, office};
use crate::series_watch_kit::{SearchRow, Spec, World, pack, release};

use fusenet_server::domain::{EpisodeState, Monitor, SearchNote, SeriesId, SeriesTarget};
use fusenet_server::series::{SeriesError, ShowDetail, Watch};
use fusenet_server::store::{LastSearch, SearchResult};
use fusenet_testserver::{ErrorReply, FakeShow, Faults, IndexerFaults, Release, Takedown};
use fusenet_tv::Resolution;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;
use futures_util::FutureExt;

const TVDB: u32 = 73_244;

const E1: &str = "The.Office.S01E01.1080p.WEB.h264-FUSE";
const E2: &str = "The.Office.S01E02.1080p.WEB.h264-FUSE";
const E3: &str = "The.Office.S01E03.1080p.WEB.h264-FUSE";

/// Five videos, one for each release a test lists.
fn spec() -> Spec {
    Spec::new(&[
        ("The.Office.S01E01.mkv", 10_000),
        ("The.Office.S01E02.mkv", 10_000),
        ("The.Office.S01E03.mkv", 10_000),
        ("The.Office.S02E01.mkv", 10_000),
        ("The.Office.S02E02.mkv", 10_000),
    ])
}

/// A show of one season of three aired episodes, and a second season that has one aired episode
/// and one to come.
fn two_seasons(now: i64) -> FakeShow {
    FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .tvdb(TVDB)
        .episode(1, 1, "Pilot", Some(now - 30 * DAY))
        .episode(1, 2, "Diversity Day", Some(now - 20 * DAY))
        .episode(1, 3, "Health Care", Some(now - 10 * DAY))
        .episode(2, 1, "The Dundies", Some(now - DAY))
        .episode(2, 2, "Sexual Harassment", Some(now + 10 * DAY))
}

/// The searches for an episode: the feed is no search for one.
fn episode_searches(w: &World) -> Vec<fusenet_testserver::SeenRequest> {
    w.tv_searches()
        .into_iter()
        .filter(|seen| seen.param("ep").is_some())
        .collect()
}

/// How many times the feed was read: a search of the TV category that names no season.
fn feeds(w: &World) -> usize {
    w.tv_searches()
        .iter()
        .filter(|seen| seen.param("season").is_none())
        .count()
}

/// The searches for a season or an episode of one: the feed names no season.
fn season_searches(w: &World) -> Vec<fusenet_testserver::SeenRequest> {
    w.tv_searches()
        .into_iter()
        .filter(|seen| seen.param("season").is_some())
        .collect()
}

/// The pairs of a search that say what was asked.
fn asked(
    seen: &fusenet_testserver::SeenRequest,
) -> (String, Option<String>, Option<String>, Option<String>) {
    (
        seen.param("t").unwrap_or_default(),
        seen.param("tvdbid"),
        seen.param("season"),
        seen.param("ep"),
    )
}

#[tokio::test]
async fn a_search_grabs_the_wanted_aired_episode_and_not_an_unaired_an_unmonitored_or_a_had_one() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![office(w.now())]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
        release(E3, Some(TVDB), 1, 3, w.nzb(2)),
        release(
            "The.Office.S02E01.1080p.WEB.h264-FUSE",
            Some(TVDB),
            2,
            1,
            w.nzb(3),
        ),
        release(
            "The.Office.S02E02.1080p.WEB.h264-FUSE",
            Some(TVDB),
            2,
            2,
            w.nzb(4),
        ),
    ]);
    let id = w.add_all(OFFICE).await;
    let e2 = w.episode(id, 1, 2).await;
    w.app
        .series()
        .set_monitored(SeriesTarget::Episode(id, e2.id), false)
        .await
        .unwrap();
    w.have(id, 1, 3).await;

    w.step().await;

    let grabs = w.live_grabs().await;
    assert_eq!(grabs.len(), 1, "{grabs:?}");
    assert_eq!(grabs[0].title, E1);
    assert_eq!(grabs[0].series, id);
    assert_eq!(grabs[0].indexer, 3);
    assert_eq!(grabs[0].episodes, [w.episode(id, 1, 1).await.id]);
    assert_eq!(w.downloaded(), [E1], "no other release was fetched");
    assert_eq!(
        w.state(id, 1, 1).await,
        EpisodeState::Grabbed(grabs[0].nzo_id.clone())
    );
    let job = grabs[0].nzo_id.clone();
    let shows = w.app.series().shows_of(&[w.job(&job).await.unwrap()]).await;
    assert_eq!(
        (shows[&job].title.as_str(), shows[&job].path()),
        (
            "The Office",
            format!("/series/{id}#episode-{}", grabs[0].episodes[0])
        ),
        "the job leads back to the row of its episode"
    );
    assert_eq!(w.state(id, 1, 2).await, EpisodeState::Unmonitored);
    assert!(matches!(w.state(id, 1, 3).await, EpisodeState::Have(_)));
    assert_eq!(w.state(id, 2, 1).await, EpisodeState::Unaired);
    assert_eq!(w.state(id, 2, 2).await, EpisodeState::Unaired);
    let searches = w.tv_searches();
    assert_eq!(
        searches.iter().map(asked).collect::<Vec<_>>(),
        [(
            "tvsearch".to_owned(),
            Some(TVDB.to_string()),
            Some("1".to_owned()),
            Some("1".to_owned())
        )],
        "one search, for the one episode that is wanted: no pack of a season that has a file, and nothing of the season to come"
    );
    assert_eq!(searches[0].param("cat").as_deref(), Some("5000"));
}

#[tokio::test]
async fn the_job_of_a_grab_is_in_the_series_category_and_says_a_show_asked() {
    use fusenet_server::domain::{GrabOrigin, Source};
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![office(w.now())]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    w.add_all(OFFICE).await;
    w.step().await;

    let grab = w.live_grabs().await.remove(0);
    let job = w.job(&grab.nzo_id).await.unwrap();
    assert_eq!(job.category.as_str(), "series");
    assert_eq!(
        job.source,
        Source::Grab {
            origin: GrabOrigin::Series
        }
    );
    assert_eq!(job.name, E1);
    assert_eq!(job.release.as_ref().unwrap().title, E1);
    assert_eq!(job.release.as_ref().unwrap().indexer, "Fake");
}

#[tokio::test]
async fn an_episode_with_a_grab_is_never_grabbed_again_whoever_asks() {
    let mut w = World::start(spec()).await;
    // The job never ends, so the grab is live all the while.
    w.dispatcher.pause_all(None).await.unwrap();
    w.tvmaze.set_shows(vec![office(w.now())]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(
            "The.Office.S01E01.720p.WEB.h264-OTHER",
            Some(TVDB),
            1,
            1,
            w.nzb(1),
        ),
    ]);
    let id = w.add_all(OFFICE).await;
    w.have(id, 1, 2).await;
    w.have(id, 1, 3).await;
    w.step().await;
    assert_eq!(w.live_titles().await, [E1]);

    // Asked again for the show, the season and the episode, a minute and a day later.
    let e1 = w.episode(id, 1, 1).await;
    for target in [
        SeriesTarget::Show(id),
        SeriesTarget::Season(id, 1),
        SeriesTarget::Episode(id, e1.id),
    ] {
        w.app.series().ask_search(target).await.unwrap();
        w.advance(60);
        w.step().await;
    }
    w.advance(DAY);
    w.step().await;

    assert_eq!(w.live_titles().await, [E1]);
    assert_eq!(w.downloaded(), [E1]);
    assert_eq!(
        w.tv_searches().len(),
        1,
        "nothing is wanted, so nothing is asked"
    );
    assert_eq!(w.queued().await, 0);
}

#[tokio::test]
async fn a_search_of_an_episode_gets_it_though_neither_it_nor_its_show_is_monitored() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    w.indexer.set_releases(vec![
        pack(
            "The.Office.S01.1080p.BluRay.x264-FUSE",
            Some(TVDB),
            1,
            w.nzb(1),
        ),
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
    ]);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::None).await;
    let show = SeriesTarget::Show(id);
    w.app.series().set_monitored(show, false).await.unwrap();
    let pilot = w.episode(id, 1, 1).await.id;
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(id, pilot))
        .await
        .unwrap();

    w.step().await;

    assert_eq!(
        w.live_titles().await,
        [E1],
        "the episode, and neither the pack it is in nor another episode"
    );
    assert_eq!(
        w.searches(id),
        [SearchRow::done(
            &format!("episode {}", pilot.get()),
            w.now(),
            1,
            None
        )]
    );
    let detail = w.app.series().detail(id).await.unwrap().unwrap();
    assert!(!detail.show.monitored);
    assert!(
        detail.episodes.iter().all(|episode| !episode.monitored),
        "a search changes no choice of what is monitored"
    );
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.downloaded().len(), 1, "and nothing else is looked for");
}

#[tokio::test]
async fn a_search_of_a_season_gets_all_of_one_nobody_monitors_and_only_the_monitored_of_another() {
    let mut w = World::start(spec()).await;
    w.dispatcher.pause_all(None).await.unwrap();
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    let first = "The.Office.S01.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![pack(first, Some(TVDB), 1, w.nzb(0))]);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::None).await;
    let ask = |w: &World, target| {
        let series = w.app.series().clone();
        async move { series.ask_search(target).await.unwrap() }
    };
    ask(&w, SeriesTarget::Show(id)).await;
    w.step().await;
    assert_eq!(
        w.searches(id),
        [SearchRow::done("show", w.now(), 0, Some("nothing wanted"))],
        "a show is searched for what it wants, which is nothing"
    );
    ask(&w, SeriesTarget::Season(id, 1)).await;
    w.step().await;
    assert_eq!(w.live_titles().await, [first]);
    assert_eq!(
        w.searches(id)[1],
        SearchRow::done("season 1", w.now(), 3, None)
    );

    // Season 1 again, in a world where one of its episodes is monitored.
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    w.indexer.set_releases(vec![
        pack(first, Some(TVDB), 1, w.nzb(0)),
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
        release(E3, Some(TVDB), 1, 3, w.nzb(2)),
    ]);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::None).await;
    for number in [1, 2] {
        let episode = SeriesTarget::Episode(id, w.episode(id, 1, number).await.id);
        w.app.series().set_monitored(episode, true).await.unwrap();
    }
    w.have(id, 1, 1).await;
    ask(&w, SeriesTarget::Season(id, 1)).await;
    w.step().await;
    assert_eq!(w.live_titles().await, [E2]);
}

#[tokio::test]
async fn a_search_of_an_episode_that_is_here_asks_the_indexers_for_nothing() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::None).await;
    w.have(id, 1, 1).await;
    let pilot = w.episode(id, 1, 1).await.id;
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(id, pilot))
        .await
        .unwrap();
    w.step().await;
    assert!(w.tv_searches().is_empty());
    assert!(w.live_grabs().await.is_empty());
}

#[tokio::test]
async fn an_episode_can_favor_an_alternative_after_a_failed_manual_download() {
    use fusenet_server::domain::{GrabOrigin, Timestamp};
    use fusenet_server::indexers::Who;
    use fusenet_server::store::MetaKey;

    const ALTERNATIVE: &str = "The.Office.S01E01.1080p.WEB.h264-NEXT";
    for enabled in [false, true] {
        let mut w = World::start(spec()).await;
        w.lose(0);
        let mut later = release(ALTERNATIVE, Some(TVDB), 1, 1, w.nzb(1));
        later.item.posted = Some(1_700_000_001);
        w.indexer
            .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0)), later]);
        let requested = crate::series_watch_kit::found_on_search(&w.app, E1).await;
        let first = fusenet_server::release::grab_first(
            &w.app,
            &w.app.snapshot(),
            &[requested],
            None,
            GrabOrigin::Ui,
            &Who::default(),
            None,
        )
        .await
        .unwrap();
        w.failed(&first.job).await;
        // The dispatcher uses wall time. Bring the watcher's manual clock up
        // to the job it must see, even when a second rolled over.
        w.advance(Timestamp::now().secs() - w.now());
        if enabled {
            w.store
                .set_meta(MetaKey::ReleaseHistory, b"1")
                .await
                .unwrap();
        }
        w.tvmaze.set_shows(vec![
            FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
                .tvdb(TVDB)
                .episode(1, 1, "Pilot", Some(w.now() - DAY)),
        ]);
        w.add_all(OFFICE).await;
        w.step().await;
        assert_eq!(
            w.live_titles().await,
            [if enabled { ALTERNATIVE } else { E1 }]
        );
    }
}

#[tokio::test]
async fn a_show_of_any_resolution_gets_the_best_picture_and_then_the_best_source() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(
            "The.Office.S01E01.720p.BluRay.x264-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(0),
        ),
        release(
            "The.Office.S01E01.1080p.WEB.h264-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(1),
        ),
        release(
            "The.Office.S01E01.2160p.WEB.h265-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(2),
        ),
        release(
            "The.Office.S01E01.1080p.BluRay.x264-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(3),
        ),
        release(
            "The.Office.S01E01.1080p.HDTV.x264-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(4),
        ),
    ]);
    w.add_all(OFFICE).await;
    w.step().await;
    assert_eq!(
        w.live_titles().await,
        ["The.Office.S01E01.1080p.BluRay.x264-FUSE"]
    );
    assert_eq!(w.downloaded(), ["The.Office.S01E01.1080p.BluRay.x264-FUSE"]);
}

#[tokio::test]
async fn a_show_of_one_resolution_gets_only_that_one() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(
            "The.Office.S01E01.1080p.BluRay.x264-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(0),
        ),
        release(
            "The.Office.S01E01.720p.HDTV.x264-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(1),
        ),
        release(
            "The.Office.S01E01.2160p.WEB.h265-FUSE",
            Some(TVDB),
            1,
            1,
            w.nzb(2),
        ),
    ]);
    w.add(
        OFFICE,
        ResolutionFilter::Only(Resolution::R720),
        Monitor::All,
    )
    .await;
    w.step().await;
    assert_eq!(
        w.live_titles().await,
        ["The.Office.S01E01.720p.HDTV.x264-FUSE"]
    );

    // And a show that wants a resolution nobody lists gets nothing, and keeps looking.
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![release(
        "The.Office.S01E01.1080p.BluRay.x264-FUSE",
        Some(TVDB),
        1,
        1,
        w.nzb(0),
    )]);
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R480),
            Monitor::All,
        )
        .await;
    w.step().await;
    assert!(w.live_grabs().await.is_empty());
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
}

#[tokio::test]
async fn a_changed_resolution_is_that_of_later_grabs_and_searches_for_nothing_by_itself() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    let small = "The.Office.S01E02.720p.HDTV.x264-FUSE";
    w.indexer.set_releases(vec![
        release(E2, Some(TVDB), 1, 2, w.nzb(0)),
        release(small, Some(TVDB), 1, 2, w.nzb(1)),
    ]);
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R1080),
            Monitor::None,
        )
        .await;
    w.have(id, 1, 1).await;
    let had = w.episode(id, 1, 1).await;
    let series = w.app.series().clone();
    let wanted = ResolutionFilter::Only(Resolution::R720);
    let wish = Wish {
        resolution: wanted.clone(),
        upgrade: false,
    };
    series.set_wish(id, wish.clone()).await.unwrap();

    let detail = series.detail(id).await.unwrap().unwrap();
    assert_eq!(detail.show.resolution, wanted);
    assert_eq!(w.episode(id, 1, 1).await, had, "what is here stays");
    assert!(
        series.wake().notified().now_or_never().is_none(),
        "the watcher has nothing to do because of it"
    );
    w.step().await;
    assert!(w.searches(id).is_empty() && w.tv_searches().is_empty());

    let second = w.episode(id, 1, 2).await.id;
    series
        .ask_search(SeriesTarget::Episode(id, second))
        .await
        .unwrap();
    w.step().await;
    assert_eq!(w.live_titles().await, [small]);

    assert!(matches!(
        series.set_wish(SeriesId::new(99), wish).await,
        Err(SeriesError::NotFound)
    ));
}

#[tokio::test]
async fn a_fully_aired_season_is_one_search_and_one_pack() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 30 * DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - 20 * DAY))
            .episode(1, 3, "Health Care", Some(w.now() - 10 * DAY)),
    ]);
    let season = "The.Office.S01.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
        release(E3, Some(TVDB), 1, 3, w.nzb(2)),
        pack(season, Some(TVDB), 1, w.nzb_all()),
    ]);
    let id = w.add_all(OFFICE).await;
    w.step().await;

    assert_eq!(w.live_titles().await, [season]);
    assert_eq!(w.downloaded(), [season]);
    let grab = w.live_grabs().await.remove(0);
    assert_eq!(grab.episodes.len(), 3);
    for number in 1..=3 {
        assert_eq!(
            w.state(id, 1, number).await,
            EpisodeState::Grabbed(grab.nzo_id.clone()),
            "episode {number}"
        );
    }
    assert_eq!(
        w.tv_searches().iter().map(asked).collect::<Vec<_>>(),
        [(
            "tvsearch".to_owned(),
            Some(TVDB.to_string()),
            Some("1".to_owned()),
            None
        )],
        "a season that could be taken whole is asked for once, with no episode"
    );
}

#[tokio::test]
async fn a_season_with_an_episode_to_come_is_asked_for_by_episode_and_no_pack_is_taken() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    let season = "The.Office.S02.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        release(
            "The.Office.S02E01.1080p.WEB.h264-FUSE",
            Some(TVDB),
            2,
            1,
            w.nzb(3),
        ),
        pack(season, Some(TVDB), 2, w.nzb_all()),
    ]);
    let id = w.add_all(OFFICE).await;
    for number in 1..=3 {
        w.have(id, 1, number).await;
    }
    w.step().await;

    assert_eq!(
        w.live_titles().await,
        ["The.Office.S02E01.1080p.WEB.h264-FUSE"],
        "a pack of a season that has not aired is refused whatever it is called"
    );
    assert_eq!(
        w.tv_searches().iter().map(asked).collect::<Vec<_>>(),
        [(
            "tvsearch".to_owned(),
            Some(TVDB.to_string()),
            Some("2".to_owned()),
            Some("1".to_owned())
        )]
    );
    assert_eq!(w.state(id, 2, 2).await, EpisodeState::Unaired);
}

#[tokio::test]
async fn a_release_whose_id_or_name_is_another_shows_is_not_grabbed() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB + 1), 1, 1, w.nzb(0)),
        release(
            "Parks.and.Recreation.S01E01.1080p.WEB.h264-FUSE",
            None,
            1,
            1,
            w.nzb(1),
        ),
        release(
            "The.Office.UK.S01E01.1080p.WEB.h264-FUSE",
            None,
            1,
            1,
            w.nzb(2),
        ),
    ]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    assert!(
        w.live_grabs().await.is_empty(),
        "the same name with another show's id, another name and another name that begins the same"
    );
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
    assert!(
        w.tv_searches().len() >= 2,
        "both the search and the feed looked: {:?}",
        w.tv_searches()
    );
}

#[tokio::test]
async fn a_release_with_no_id_is_the_show_it_names_when_the_feed_lists_it() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, None, 1, 1, w.nzb(0))]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    assert_eq!(w.live_titles().await, [E1]);
    assert!(matches!(w.state(id, 1, 1).await, EpisodeState::Grabbed(_)));
}

#[tokio::test]
async fn the_feed_grabs_an_episode_that_airs_after_the_show_was_added() {
    let mut w = World::start(spec()).await;
    let airs = w.now() + 2 * DAY;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(airs))
            .episode(1, 2, "Diversity Day", Some(airs)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::Future).await;

    w.step().await;
    assert!(
        w.indexer.requests().is_empty(),
        "nothing is wanted yet, so no indexer is asked for anything: {:?}",
        w.indexer.requests()
    );

    // Half an hour after it airs, before a search would ask for it.
    w.advance(2 * DAY + 30 * 60);
    w.step().await;
    assert_eq!(w.live_titles().await, [E1]);
    assert_eq!(
        w.state(id, 1, 2).await,
        EpisodeState::Wanted,
        "the other episode is not on the indexer yet"
    );
    let searches = w.tv_searches();
    assert_eq!(searches.len(), 1, "{searches:?}");
    assert_eq!(
        asked(&searches[0]),
        ("tvsearch".to_owned(), None, None, None),
        "the feed is the newest releases of the TV category, of no show"
    );
    assert_eq!(searches[0].param("cat").as_deref(), Some("5000"));
}

#[tokio::test]
async fn the_feed_is_read_every_fifteen_minutes_and_not_between() {
    let mut w = World::start(spec()).await;
    let airs = w.now() + DAY;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(airs))
            .episode(1, 2, "Diversity Day", Some(airs)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    // Neither job ends, so both grabs are live at the end.
    w.news.set_faults(Faults {
        hold: [0, 1].map(|file| w.source.message_id(file, 1)).into(),
        ..Faults::default()
    });
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::Future).await;
    w.advance(2 * DAY);

    w.step().await;
    assert_eq!(feeds(&w), 1, "read when the show wants something");
    assert_eq!(w.live_titles().await, [E1]);

    w.advance(14 * 60);
    w.step().await;
    assert_eq!(feeds(&w), 1, "fourteen minutes later");

    w.advance(60);
    w.step().await;
    assert_eq!(feeds(&w), 2, "fifteen minutes later");

    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
    ]);
    w.advance(15 * 60);
    w.step().await;
    assert_eq!(feeds(&w), 3);
    assert_eq!(w.live_titles().await, [E1, E2]);
    assert_eq!(w.downloaded(), [E1, E2], "the first was not fetched again");
    assert!(matches!(w.state(id, 1, 2).await, EpisodeState::Grabbed(_)));
}

#[tokio::test]
async fn the_feed_interval_is_the_one_the_settings_say() {
    let mut spec = spec();
    spec.series = "rss_every = \"30m\"\n";
    let mut w = World::start(spec).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() + DAY)),
    ]);
    w.add(OFFICE, ResolutionFilter::Any, Monitor::Future).await;
    w.advance(2 * DAY);
    w.step().await;
    assert_eq!(feeds(&w), 1);
    w.advance(30 * 60 - 1);
    w.step().await;
    assert_eq!(feeds(&w), 1);
    w.advance(1);
    w.step().await;
    assert_eq!(feeds(&w), 2);
}

/// Two shows of one title: a release that has only the title could be of either, and its year or
/// country says which.
#[tokio::test]
async fn a_release_of_a_title_two_shows_have_is_taken_when_it_says_which() {
    let mut w = World::start(Spec::new(&[("Twin.Peaks.S01E01.mkv", 10_000)])).await;
    let aired = w.now() - DAY;
    let twin = |id, premiered| {
        FakeShow::new(id, "Twin Peaks", Some(premiered)).episode(1, 1, "Pilot", Some(aired))
    };
    w.tvmaze
        .set_shows(vec![twin(1, "1990-04-08"), twin(2, "2017-05-21")]);
    w.add_all(1).await;
    let second = w.add_all(2).await;
    let nzb = w.nzb(0);
    let list = |title| vec![release(title, None, 1, 1, nzb.clone())];
    w.indexer
        .set_releases(list("Twin.Peaks.S01E01.1080p.WEB.h264-FUSE"));
    w.step().await;
    assert_eq!(w.live_titles().await, [""; 0]);
    w.indexer
        .set_releases(list("Twin.Peaks.2017.S01E01.1080p.WEB.h264-FUSE"));
    w.advance(15 * 60);
    w.step().await;
    let grabs = w.live_grabs().await;
    assert_eq!(grabs.len(), 1);
    assert_eq!(grabs[0].series, second);
}

#[tokio::test]
async fn two_shows_that_a_release_fits_never_grab_it_twice() {
    let mut w = World::start(Spec::new(&[("Twin.Peaks.S01E01.mkv", 10_000)])).await;
    let aired = w.now() - DAY;
    w.tvmaze.set_shows(vec![
        FakeShow::new(1, "Twin Peaks", Some("1990-04-08"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(aired)),
        FakeShow::new(2, "Twin Peaks", Some("2017-05-21"))
            .tvdb(TVDB)
            .episode(1, 1, "Part 1", Some(aired)),
    ]);
    let title = "Twin.Peaks.S01E01.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![release(title, Some(TVDB), 1, 1, w.nzb(0))]);
    let first = w.add_all(1).await;
    let second = w.add_all(2).await;

    w.hold(0);
    w.step().await;
    assert_eq!(w.live_titles().await, [title], "one job for one release");
    assert_eq!(w.downloaded(), [title]);

    w.advance(15 * 60);
    w.step().await;
    w.advance(15 * 60);
    w.step().await;
    assert_eq!(w.live_titles().await, [title]);
    assert_eq!(
        w.downloaded(),
        [title],
        "not by the show that missed it either"
    );
    let states = [w.state(first, 1, 1).await, w.state(second, 1, 1).await];
    assert_eq!(
        states
            .iter()
            .filter(|state| matches!(state, EpisodeState::Grabbed(_)))
            .count(),
        1,
        "{states:?}"
    );
    assert_eq!(
        states
            .iter()
            .filter(|state| matches!(state, EpisodeState::Wanted))
            .count(),
        1,
        "{states:?}"
    );

    // The job ends and is imported for the show that has it. The other still does not take it,
    // also when a person asks for its episode.
    let grab = w.live_grabs().await.remove(0);
    w.news.set_faults(Faults::default());
    w.completed(&grab.nzo_id).await;
    let missed = if grab.series == first { second } else { first };
    let episode = w.episode(missed, 1, 1).await.id;
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(missed, episode))
        .await
        .unwrap();
    w.advance(15 * 60);
    w.step().await;
    assert!(w.live_grabs().await.is_empty());
    w.advance(15 * 60);
    w.step().await;
    assert_eq!(w.downloaded(), [title]);
    assert!(w.live_grabs().await.is_empty());
}

#[tokio::test]
async fn with_no_indexer_the_searches_wait_in_the_queue() {
    let mut spec = spec();
    spec.indexer = false;
    let mut w = World::start(spec).await;
    w.tvmaze.set_shows(vec![office(w.now())]);
    w.add_all(OFFICE).await;
    assert_eq!(w.queued().await, 1);
    w.step().await;
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.queued().await, 1, "kept for the indexer that is added");
    assert!(w.live_grabs().await.is_empty());
    assert!(w.indexer.requests().is_empty());
}

#[tokio::test]
async fn a_search_no_indexer_answers_stays_in_the_queue_and_is_run_when_one_does() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    w.indexer.set_faults(IndexerFaults {
        error: Some(ErrorReply {
            status: 503,
            code: 900,
            description: "down".into(),
        }),
        ..IndexerFaults::default()
    });
    let id = w.add_all(OFFICE).await;
    w.step().await;
    assert!(w.live_grabs().await.is_empty());
    assert!(
        w.queued().await >= 1,
        "the search is not lost because the indexer was down"
    );

    w.indexer.set_faults(IndexerFaults::default());
    w.advance(3_600);
    w.step().await;
    assert_eq!(w.live_titles().await, [E1]);
    assert_eq!(w.queued().await, 0);
    assert!(matches!(w.state(id, 1, 1).await, EpisodeState::Grabbed(_)));
}

/// The error of an indexer that is down.
fn down() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 503,
            code: 900,
            description: "down".into(),
        }),
        ..IndexerFaults::default()
    }
}

#[tokio::test]
async fn a_search_a_person_asked_for_ends_when_no_indexer_answers_and_the_watchers_waits() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    w.indexer.set_faults(down());
    let id = w.add_all(OFFICE).await;
    let pilot = w.episode(id, 1, 1).await.id;
    for target in [
        SeriesTarget::Season(id, 1),
        SeriesTarget::Episode(id, pilot),
    ] {
        w.app.series().ask_search(target).await.unwrap();
    }

    w.step().await;

    let ended: Vec<SearchRow> = w
        .searches(id)
        .into_iter()
        .filter(|row| row.finished.is_some() && row.note.is_some())
        .collect();
    let now = w.now();
    assert_eq!(
        ended,
        [
            SearchRow::done("season 1", now, 0, Some("no indexer answered")),
            SearchRow::done(
                &format!("episode {}", pilot.get()),
                now,
                0,
                Some("no indexer answered")
            ),
        ],
        "both are over, though the search the add asked for was before them"
    );
    assert!(w.queued().await >= 1, "the search of the add waits");
    assert_eq!(
        w.searched(id, 1, 1).await,
        None,
        "an episode no indexer was heard of was not searched for"
    );

    w.indexer.set_faults(IndexerFaults::default());
    w.advance(3_600);
    w.step().await;
    assert_eq!(w.live_titles().await, [E1], "and is run when one answers");
}

#[tokio::test]
async fn a_search_that_waits_when_the_last_indexer_is_turned_off_ends_if_a_person_asked_for_it() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    let id = w.add_all(OFFICE).await;
    w.app
        .series()
        .ask_search(SeriesTarget::Season(id, 2))
        .await
        .unwrap();
    w.app
        .writer()
        .edit(|document| {
            let indexers = document["indexer"].as_array_of_tables_mut().unwrap();
            indexers.get_mut(0).unwrap()["enabled"] = fusenet_config::toml_edit::value(false);
        })
        .await
        .unwrap();

    w.step().await;

    let now = w.now();
    assert_eq!(
        w.searches(id)[1],
        SearchRow::done("season 2", now, 0, Some("no indexer answered"))
    );
    assert_eq!(w.queued().await, 1, "the search the add asked for waits");
    assert!(w.indexer.requests().is_empty());
}

/// An indexer that refuses the request of a search (error 201) refuses it at every ask, and
/// nothing holds the indexer for it. So the search is over, and the searches after it are run.
#[tokio::test]
async fn a_search_the_indexer_refuses_is_over_and_those_after_it_are_run() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 40 * DAY))
            .episode(2, 1, "The Dundies", Some(w.now() - 40 * DAY)),
    ]);
    w.app
        .indexers()
        .category_ids(&w.live.snapshot(), 3)
        .await
        .unwrap();
    w.indexer.set_faults(IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 201,
            description: "Incorrect parameter (season)".into(),
        }),
        ..IndexerFaults::default()
    });
    w.add_all(OFFICE).await;
    let seasons = |w: &World| -> Vec<String> {
        season_searches(w)
            .iter()
            .filter_map(|seen| seen.param("season"))
            .collect()
    };

    w.step().await;
    assert_eq!(seasons(&w), ["1", "2"], "the second search is not held up");
    assert_eq!(w.queued().await, 0);
    for _ in 0..3 {
        w.advance(60);
        w.step().await;
    }
    assert_eq!(
        seasons(&w),
        ["1", "2"],
        "the indexer is not asked every minute for what it refused"
    );
}

/// A release that was taken down stays in a feed that few others push it out of, and each ask for
/// its NZB is one of the grabs the indexer allows. It is asked for once a day.
#[tokio::test]
async fn a_release_the_indexer_took_down_is_asked_for_once_a_day_and_not_at_every_feed() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    w.indexer.set_faults(IndexerFaults {
        takedowns: [(E1.to_owned(), Takedown::NotFound)].into(),
        ..IndexerFaults::default()
    });
    w.add_all(OFFICE).await;
    for _ in 0..90 {
        w.step().await;
        w.advance(900);
    }
    assert!(feeds(&w) >= 80, "the feed is read all the while");
    assert_eq!(w.downloaded(), [E1]);

    w.indexer.set_faults(IndexerFaults::default());
    w.advance(DAY - 90 * 900);
    w.step().await;
    assert_eq!(w.live_titles().await, [E1], "it is there again a day later");
}

#[tokio::test]
async fn a_step_asks_the_indexers_at_most_twenty_times_and_the_rest_waits_for_the_next() {
    let mut w = World::start(spec()).await;
    // Twenty-four seasons that each want one episode: a search for each.
    let mut show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
    for season in 1..=24 {
        show = show.episode(season, 1, format!("Season {season}"), Some(w.now() - DAY));
    }
    w.tvmaze.set_shows(vec![show]);
    w.indexer.set_releases(Vec::new());
    w.add_all(OFFICE).await;

    w.step().await;
    assert_eq!(season_searches(&w).len(), 20);
    assert_eq!(w.queued().await, 1, "the search of the show goes on");

    w.step().await;
    let searches = season_searches(&w);
    assert_eq!(searches.len(), 24, "{searches:?}");
    assert_eq!(w.queued().await, 0);
    let seasons: std::collections::BTreeSet<u32> = searches
        .iter()
        .map(|seen| seen.param("season").unwrap().parse().unwrap())
        .collect();
    assert_eq!(
        seasons,
        (1..=24).collect(),
        "every season that wants an episode was asked for, each once"
    );
}

/// Twenty-four seasons of three episodes each, and a pack of the first. The queue is paused, so
/// that no job ends and every grab stays live.
async fn many_seasons() -> (World, SeriesId) {
    let w = World::start(spec()).await;
    w.dispatcher.pause_all(None).await.unwrap();
    let mut show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
    for season in 1..=24 {
        for number in 1..=3 {
            show = show.episode(season, number, "Episode", Some(w.now() - DAY));
        }
    }
    w.tvmaze.set_shows(vec![show]);
    w.indexer.set_releases(vec![pack(
        "The.Office.S01.1080p.WEB.h264-FUSE",
        Some(TVDB),
        1,
        w.nzb(0),
    )]);
    let id = w.add_all(OFFICE).await;
    (w, id)
}

/// Lists two episodes of the last season, after the feed of the first step was read.
fn list_the_last_season(w: &World) {
    let of = |number, file| {
        let title = format!("The.Office.S24E{number:02}.1080p.WEB.h264-FUSE");
        release(&title, Some(TVDB), 24, number, w.nzb(file))
    };
    w.indexer.set_releases(vec![of(1, 1), of(2, 2)]);
}

#[tokio::test]
async fn a_search_of_a_show_ends_once_with_the_episodes_it_grabbed_over_all_its_seasons() {
    let (mut w, id) = many_seasons().await;
    w.step().await;
    assert_eq!(w.live_titles().await.len(), 1);
    assert!(
        w.searches(id).iter().all(|row| row.finished.is_none()),
        "twenty seasons are asked for, and the search says nothing yet"
    );

    list_the_last_season(&w);
    w.advance(60);
    w.step().await;
    assert_eq!(w.live_titles().await.len(), 3);
    assert_eq!(
        w.searches(id),
        [SearchRow::done("show", w.now(), 5, None)],
        "a pack of three episodes and two by themselves are five, and no season has a row"
    );
}

#[tokio::test]
async fn a_persons_search_of_a_show_says_what_it_grabbed_before_the_indexers_went_silent() {
    let (mut w, id) = many_seasons().await;
    w.app
        .series()
        .ask_search(SeriesTarget::Show(id))
        .await
        .unwrap();
    w.step().await;
    w.indexer.set_faults(down());
    w.advance(60);
    w.step().await;
    assert_eq!(
        w.searches(id),
        [SearchRow::done(
            "show",
            w.now(),
            3,
            Some("no indexer answered")
        )]
    );
}

#[tokio::test]
async fn a_search_the_server_stopped_in_the_middle_of_is_run_again_and_grabs_nothing_twice() {
    let (mut w, _) = many_seasons().await;
    w.step().await;
    let first = w.live_titles().await;
    list_the_last_season(&w);
    // A new watcher knows nothing of what the last one asked.
    w.watch = Watch::new(w.app.clone()).stepped();
    for _ in 0..2 {
        w.advance(60);
        w.step().await;
    }
    let titles = w.live_titles().await;
    assert_eq!(titles.len(), 3, "{titles:?}");
    assert_eq!(titles[0], first[0]);
    assert_eq!(w.downloaded().len(), 3);
    assert_eq!(w.queued().await, 0);
}

/// `count` releases of the episode, the newest first, all newer than a release that
/// [`release`] makes. They are 1080p, named for `group` and a number.
fn newer(count: i64, season: u32, number: u32, group: &str, nzb: &[u8]) -> Vec<Release> {
    (0..count)
        .map(|n| {
            let title = format!("The.Office.S{season:02}E{number:02}.1080p.WEB.h264-{group}{n:03}");
            let mut newer = release(&title, Some(TVDB), season, number, nzb.to_vec());
            newer.item.posted = Some(1_800_000_000 - n * 60);
            newer
        })
        .collect()
}

#[tokio::test]
async fn an_old_release_behind_a_full_page_of_newer_ones_is_found_on_a_later_page() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    // A show that takes 720p only, and an indexer that lists 110 newer releases of 1080p first.
    let old = "The.Office.S01E01.720p.HDTV.x264-OLD";
    let mut releases = newer(110, 1, 1, "NEW", &w.nzb(1));
    releases.push(release(old, Some(TVDB), 1, 1, w.nzb(0)));
    w.indexer.set_releases(releases);
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R720),
            Monitor::All,
        )
        .await;

    w.step().await;

    assert_eq!(w.live_titles().await, [old]);
    assert!(matches!(w.state(id, 1, 1).await, EpisodeState::Grabbed(_)));
    assert_eq!(
        episode_searches(&w).len(),
        2,
        "the search read a second page, as the first did not have it"
    );
}

#[tokio::test]
async fn a_season_search_reads_on_while_an_episode_it_wants_is_not_on_the_pages_read() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 30 * DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - 20 * DAY))
            .episode(1, 3, "Health Care", Some(w.now() - 10 * DAY)),
    ]);
    // 110 newer releases of the second and third episodes, then the only one of the first.
    let mut releases = newer(55, 1, 2, "TWO", &w.nzb(1));
    releases.extend(newer(55, 1, 3, "THREE", &w.nzb(2)));
    releases.push(release(E1, Some(TVDB), 1, 1, w.nzb(0)));
    w.indexer.set_releases(releases);
    let id = w.add_all(OFFICE).await;

    w.step().await;

    for number in 1..=3 {
        assert!(
            matches!(w.state(id, 1, number).await, EpisodeState::Grabbed(_)),
            "episode {number}"
        );
    }
    assert!(w.live_titles().await.contains(&E1.to_owned()));
    assert_eq!(
        season_searches(&w).len(),
        2,
        "one search of the season, which read two pages"
    );
}

#[tokio::test]
async fn a_running_season_is_one_search_and_its_episodes_are_not_asked_for_one_by_one() {
    let mut w = World::start(spec()).await;
    let mut show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
    for number in 1..=24 {
        show = show.episode(1, number, format!("Episode {number}"), Some(w.now() - DAY));
    }
    // One episode that has not aired keeps a pack from being taken.
    show = show.episode(1, 25, "To come", Some(w.now() + DAY));
    w.tvmaze.set_shows(vec![show]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
        release(E3, Some(TVDB), 1, 3, w.nzb(2)),
    ]);
    w.add_all(OFFICE).await;

    w.step().await;

    let mut titles = w.live_titles().await;
    titles.sort();
    assert_eq!(titles, [E1, E2, E3]);
    assert_eq!(
        season_searches(&w).iter().map(asked).collect::<Vec<_>>(),
        [(
            "tvsearch".to_owned(),
            Some(TVDB.to_string()),
            Some("1".to_owned()),
            None
        )],
        "one request for the 24 episodes the season wants, not one for each"
    );
    assert_eq!(w.queued().await, 0);
}

#[tokio::test]
async fn a_season_search_cut_at_its_last_page_asks_for_each_episode_it_still_wants() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 30 * DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - 20 * DAY))
            .episode(1, 3, "Health Care", Some(w.now() - 10 * DAY)),
    ]);
    // More newer releases of an episode that is had than five pages hold, then the first's.
    let mut releases = newer(505, 1, 3, "HAD", &w.nzb(2));
    releases.push(release(E1, Some(TVDB), 1, 1, w.nzb(0)));
    w.indexer.set_releases(releases);
    let id = w.add_all(OFFICE).await;
    w.have(id, 1, 3).await;

    w.step().await;

    assert_eq!(w.live_titles().await, [E1]);
    assert_eq!(w.state(id, 1, 2).await, EpisodeState::Wanted);
    let seasons: Vec<_> = season_searches(&w)
        .into_iter()
        .filter(|seen| seen.param("ep").is_none())
        .collect();
    assert_eq!(seasons.len(), 5, "the season search stops at five pages");
    let mut episodes: Vec<String> = episode_searches(&w)
        .iter()
        .map(|seen| seen.param("ep").unwrap())
        .collect();
    episodes.sort();
    assert_eq!(
        episodes,
        ["1", "2"],
        "then each episode it still wanted is asked for once"
    );
    let now = w.now();
    assert_eq!(
        w.searches(id),
        [SearchRow::done("show", now, 1, None),],
        "one search with one result, whatever it had to ask"
    );
}

#[tokio::test]
async fn a_daily_show_whose_season_search_is_cut_asks_for_no_episode_one_by_one() {
    let mut w = World::start(spec()).await;
    let mut show = FakeShow::new(OFFICE, "The Daily Show", Some("1996-07-22")).tvdb(TVDB);
    for number in 1..=30 {
        let aired = w.now() - (31 - i64::from(number)) * DAY;
        show = show.episode(2024, number, format!("Guest {number}"), Some(aired));
    }
    w.tvmaze.set_shows(vec![show]);
    // More releases of the season than five pages hold, every one named by the day it aired, as
    // a talk show's are: no release of them is ever taken.
    let releases = (0..505_i64)
        .map(|n| {
            let (month, day) = (n % 12 + 1, n % 28 + 1);
            let title =
                format!("The.Daily.Show.2024.{month:02}.{day:02}.Guest.1080p.WEB.h264-D{n:03}");
            let mut dated = Release::new(
                &title,
                &title,
                1_800_000_000 - n * 60,
                1_500_000_000,
                w.nzb(0),
            );
            dated.item.ids.tvdb = Some(TVDB);
            dated.item.attrs = vec![("season".to_owned(), "S2024".to_owned())];
            dated
        })
        .collect();
    w.indexer.set_releases(releases);
    let id = w.add_all(OFFICE).await;

    w.step().await;

    let pages = season_searches(&w)
        .iter()
        .filter(|seen| seen.param("ep").is_none())
        .count();
    assert_eq!(pages, 5, "the season search reads five pages");
    assert_eq!(
        episode_searches(&w).len(),
        0,
        "a search of each episode would find only more dated releases"
    );
    assert_eq!(
        w.queued().await,
        0,
        "no search of an episode waits for the next step"
    );
    let now = w.now();
    assert_eq!(
        w.searches(id),
        [SearchRow::done("show", now, 0, Some("nothing found")),]
    );
    assert!(w.live_titles().await.is_empty());
}

#[tokio::test]
async fn a_special_is_listed_and_never_searched_for_or_grabbed_as_an_episode_numbered_zero() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 30 * DAY))
            .special(1, "Christmas Party", Some(w.now() - 20 * DAY))
            .special(1, "Blooper Reel", Some(w.now() - 10 * DAY)),
    ]);
    // Releases that name a special by a number zero, which the feed lists.
    w.indexer.set_releases(vec![
        release(
            "The.Office.S00E00.Christmas.Party.1080p.WEB.h264-FUSE",
            Some(TVDB),
            0,
            0,
            w.nzb(1),
        ),
        release(
            "The.Office.S01E00.Christmas.Party.1080p.WEB.h264-FUSE",
            Some(TVDB),
            1,
            0,
            w.nzb(2),
        ),
        release(
            "The.Office.S00E01.Blooper.Reel.1080p.WEB.h264-FUSE",
            Some(TVDB),
            0,
            1,
            w.nzb(3),
        ),
    ]);
    let id = w.add_all(OFFICE).await;

    w.step().await;

    let detail = w.app.series().detail(id).await.unwrap().unwrap();
    let specials: Vec<(u16, &str, EpisodeState)> = detail
        .specials
        .iter()
        .map(|special| {
            (
                special.season,
                special.title.as_str(),
                special.state.clone(),
            )
        })
        .collect();
    assert_eq!(
        specials,
        [
            (1, "Christmas Party", EpisodeState::Unmonitored),
            (1, "Blooper Reel", EpisodeState::Unmonitored),
        ],
        "both specials are listed in the season TVmaze gives them, and neither is wanted"
    );
    assert!(
        feeds(&w) > 0,
        "the feed listed the releases of the specials"
    );
    assert!(w.live_titles().await.is_empty(), "and none was grabbed");
    assert_eq!(
        season_searches(&w).iter().map(asked).collect::<Vec<_>>(),
        [(
            "tvsearch".to_owned(),
            Some(TVDB.to_string()),
            Some("1".to_owned()),
            Some("1".to_owned())
        )],
        "the one numbered episode is all that is asked for"
    );
}

#[tokio::test]
async fn a_new_episode_in_a_show_that_tvmaze_changed_is_searched_for_when_the_show_is_read_again() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(now - 10 * DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
    ]);
    let id = w.add_all(OFFICE).await;
    w.have(id, 1, 1).await;
    w.step().await;
    assert!(w.live_grabs().await.is_empty(), "the only episode is had");

    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(now - 10 * DAY))
            .episode(1, 2, "Diversity Day", Some(now + 3_600)),
    ]);
    w.advance(13 * 3_600);
    w.step().await;

    assert_eq!(
        w.live_titles().await,
        [E2],
        "the episode TVmaze added came with a search of the show"
    );
    assert!(matches!(w.state(id, 1, 2).await, EpisodeState::Grabbed(_)));
}

#[tokio::test]
async fn a_release_that_cannot_be_had_is_left_out_and_the_next_best_is_grabbed_in_the_same_step() {
    use fusenet_testserver::Takedown;
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    let best = "The.Office.S01E01.1080p.BluRay.x264-FUSE";
    let next = "The.Office.S01E01.720p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        release(best, Some(TVDB), 1, 1, w.nzb(0)),
        release(next, Some(TVDB), 1, 1, w.nzb(1)),
    ]);
    w.indexer.set_faults(IndexerFaults {
        takedowns: [(best.to_owned(), Takedown::NotFound)].into(),
        ..IndexerFaults::default()
    });
    let id = w.add_all(OFFICE).await;
    w.step().await;

    assert_eq!(w.live_titles().await, [next]);
    assert!(
        w.blocks(id).is_empty(),
        "a release that could not be had is not blocked: the indexer may have it again"
    );
}

/// An indexer whose releases are all gone costs a search ten of its grabs, not one for each release
/// it lists.
#[tokio::test]
async fn a_search_asks_an_indexer_for_at_most_ten_releases_it_does_not_have() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    let gone: Vec<String> = (0..30)
        .map(|n| format!("The.Office.S01E01.1080p.WEB.h264.{n:02}-FUSE"))
        .collect();
    let listed = gone
        .iter()
        .map(|title| release(title, Some(TVDB), 1, 1, w.nzb(0)))
        .collect();
    w.indexer.set_releases(listed);
    w.indexer.set_faults(IndexerFaults {
        takedowns: (gone.iter())
            .map(|title| (title.clone(), Takedown::NotFound))
            .collect(),
        ..IndexerFaults::default()
    });
    w.add_all(OFFICE).await;
    w.step().await;
    // The search, and then the feed.
    assert_eq!(w.downloaded().len(), 20);
}

/// The releases of the first episode that are gone are more than a step asks for, and the search of the
/// season goes on to what is behind them, and to the second season.
#[tokio::test]
async fn a_search_of_a_show_goes_on_behind_releases_that_are_gone() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 900 * DAY))
            .episode(2, 1, "The Dundies", Some(w.now() - 500 * DAY)),
    ]);
    let gone: Vec<String> = (0..15)
        .map(|n| format!("The.Office.S01E01.1080p.WEB.h264.{n:02}-FUSE"))
        .collect();
    let (first, second) = (
        "The.Office.S01E01.720p.HDTV.x264-FUSE",
        "The.Office.S02E01.1080p.WEB.h264-FUSE",
    );
    let mut listed: Vec<Release> = (gone.iter().map(String::as_str).chain([first]))
        .map(|title| release(title, Some(TVDB), 1, 1, w.nzb(0)))
        .collect();
    listed.push(release(second, Some(TVDB), 2, 1, w.nzb(1)));
    // What the feed lists.
    for n in 0..200 {
        let title = format!("Another.Show.S01E{n:03}.1080p.WEB.h264-FUSE");
        let mut newer = release(&title, Some(1), 1, n, w.nzb(1));
        newer.item.posted = Some(1_700_000_100 + i64::from(n));
        listed.push(newer);
    }
    w.indexer.set_releases(listed);
    w.indexer.set_faults(IndexerFaults {
        takedowns: (gone.iter())
            .map(|title| (title.clone(), Takedown::NotFound))
            .collect(),
        ..IndexerFaults::default()
    });
    let id = w.add_all(OFFICE).await;
    w.step().await;
    assert_eq!(w.downloaded(), gone[..10]);
    w.advance(60);
    w.step().await;
    assert_eq!(w.downloaded().len(), 17, "none is asked for twice");
    let mut fetched = w.live_titles().await;
    fetched.sort();
    assert_eq!(fetched, [first, second]);
    let searches = w.searches(id);
    assert_eq!(searches.len(), 1, "{searches:?}");
    assert_eq!((searches[0].grabbed, &searches[0].note), (Some(2), &None));
}

#[tokio::test]
async fn a_release_the_add_path_discards_as_a_duplicate_is_blocked_and_never_fetched_again() {
    use crate::common::{new_job, nzo};
    let mut w = World::start(Spec {
        downloads: "no_dupes = \"discard\"\n",
        ..spec()
    })
    .await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let staged = w.store.stage(w.nzb(0)).await.unwrap();
    let mut mine = new_job(nzo(1), staged);
    mine.name = E1.to_owned();
    mine.target.output_dir = w.places.path().join("complete").join("tv");
    mine.target.folder = E1.to_owned();
    w.store.add_job(mine).await.unwrap();
    w.dispatcher.wake();
    w.completed(&nzo(1)).await;
    let id = w.add_all(OFFICE).await;

    w.step().await;
    assert!(
        w.live_grabs().await.is_empty(),
        "the add path discarded it: the same release completed before"
    );
    let grabs = |w: &World| -> i64 {
        w.sql(|conn| {
            conn.query_row("SELECT COUNT(*) FROM grab", [], |row| row.get(0))
                .unwrap()
        })
    };
    assert_eq!((w.downloaded().len(), grabs(&w)), (1, 1));
    for _ in 0..4 {
        w.advance(8 * 3_600);
        w.step().await;
    }
    assert_eq!(
        (w.downloaded().len(), grabs(&w)),
        (1, 1),
        "the NZB the add path refused is neither taken again from the indexer nor from the copy kept for a day"
    );
    assert_eq!(
        w.blocks(id)
            .iter()
            .map(|(title, _)| title.as_str())
            .collect::<Vec<_>>(),
        [E1]
    );
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
}

#[tokio::test]
async fn a_search_that_ran_keeps_what_it_grabbed_and_why_it_grabbed_nothing_for_a_week() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(E2, Some(TVDB), 1, 2, w.nzb(1)),
    ]);
    let id = w.add_all(OFFICE).await;
    let started = w.now();
    w.step().await;

    let mut titles = w.live_titles().await;
    titles.sort();
    assert_eq!(titles, [E1, E2]);
    assert_eq!(w.queued().await, 0, "nothing waits");
    assert_eq!(
        w.searches(id),
        [SearchRow::done("show", started, 2, None),],
        "the search that ran is kept with what it came to"
    );

    let e1 = w.episode(id, 1, 1).await.id;
    let asked = SearchRow::done(
        &format!("episode {}", e1.get()),
        started + 60,
        0,
        Some("nothing wanted"),
    );
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(id, e1))
        .await
        .unwrap();
    w.advance(60);
    w.step().await;
    assert_eq!(
        w.searches(id).last(),
        Some(&asked),
        "the episode has its grab, so the search wants nothing"
    );

    // A week and a second on, the search that finishes next takes the week's results with it.
    w.advance(7 * DAY + 1);
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(id, e1))
        .await
        .unwrap();
    w.step().await;
    let kept = w.searches(id);
    assert!(
        kept.iter()
            .all(|row| row.finished.is_some_and(|at| at > started + 60)),
        "{kept:?}"
    );
    assert!(
        kept.contains(&SearchRow::done(
            &asked.scope,
            w.now(),
            0,
            Some("nothing wanted")
        )),
        "{kept:?}"
    );
}

const HOUR: i64 = 3_600;

#[tokio::test]
async fn what_became_of_the_last_search_can_be_asked_of_an_episode_a_season_and_a_show() {
    let mut w = World::start(spec()).await;
    w.dispatcher.pause_all(None).await.unwrap();
    w.tvmaze.set_shows(vec![two_seasons(w.now())]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::Future).await;
    let nothing = |at| {
        Some(LastSearch {
            at,
            result: SearchResult {
                grabbed: 0,
                note: Some(SearchNote::NothingFound),
            },
        })
    };
    let silent = |at| {
        Some(LastSearch {
            at,
            result: SearchResult {
                grabbed: 0,
                note: Some(SearchNote::NoIndexerAnswered),
            },
        })
    };
    let grabbed = |at| {
        Some(LastSearch {
            at,
            result: SearchResult {
                grabbed: 1,
                note: None,
            },
        })
    };
    let ask = |w: &World, target| {
        let series = w.app.series().clone();
        async move { series.ask_search(target).await.unwrap() }
    };
    let detail = |w: &World| {
        let series = w.app.series().clone();
        async move { series.detail(id).await.unwrap().unwrap() }
    };
    let of_season_one = |detail: &ShowDetail| -> Vec<Option<LastSearch>> {
        detail.episodes[..3].iter().map(|e| e.search).collect()
    };
    let fresh = detail(&w).await;
    assert_eq!((fresh.search, fresh.season_searches.len()), (None, 0));
    assert_eq!(of_season_one(&fresh), [None, None, None]);

    // The season: one episode of three is there.
    ask(&w, SeriesTarget::Season(id, 1)).await;
    let first = w.clock.now();
    w.step().await;
    let shown = detail(&w).await;
    assert_eq!(shown.season_searches[&1], grabbed(first).unwrap());
    assert!(!shown.season_searches.contains_key(&2));
    assert_eq!(shown.search, None, "the show was not searched for");
    assert_eq!(
        of_season_one(&shown),
        [grabbed(first), nothing(first), nothing(first)],
        "an episode was looked for by the search of its season"
    );

    // The second episode by itself, while the indexer is down.
    w.advance(HOUR);
    w.indexer.set_faults(down());
    let second = w.episode(id, 1, 2).await.id;
    ask(&w, SeriesTarget::Episode(id, second)).await;
    let later = w.clock.now();
    w.step().await;
    let shown = detail(&w).await;
    assert_eq!(
        of_season_one(&shown),
        [grabbed(first), silent(later), nothing(first)]
    );
    assert_eq!(shown.season_searches[&1], grabbed(first).unwrap());

    // An indexer answers again: the last search is the one it answered.
    w.indexer.set_faults(IndexerFaults::default());
    w.advance(HOUR);
    ask(&w, SeriesTarget::Episode(id, second)).await;
    let last = w.clock.now();
    w.step().await;
    assert_eq!(w.episode(id, 1, 2).await.search, nothing(last));

    // Wanted says the same of the episodes it lists. The show wants nothing yet.
    ask(&w, SeriesTarget::Show(id)).await;
    w.step().await;
    assert_eq!(
        detail(&w).await.search.map(|search| search.result.note),
        Some(Some(SearchNote::NothingWanted))
    );
    w.app
        .series()
        .set_monitored(SeriesTarget::Season(id, 1), true)
        .await
        .unwrap();
    let found = w.app.series().wanted(10, 0).await.unwrap();
    assert_eq!((found.shows.len(), found.episodes), (1, 2));
    let of_the_wanted: Vec<_> = found.shows[0]
        .episodes
        .iter()
        .filter(|episode| episode.state == EpisodeState::Wanted)
        .map(|episode| episode.search)
        .collect();
    assert_eq!(of_the_wanted, [nothing(last), nothing(first)]);
}

#[tokio::test]
async fn an_episode_the_feed_missed_is_searched_for_an_hour_after_it_airs() {
    let mut w = World::start(spec()).await;
    let airs = w.now() + 2 * DAY;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 10 * DAY))
            .episode(1, 2, "Diversity Day", Some(airs)),
    ]);
    // The feed's newest hundred are another show's, posted after the episode's release.
    let mut releases: Vec<Release> = (1..=100)
        .map(|number| {
            let title = format!("Other.Show.S01E{number:02}.1080p.WEB.h264-FUSE");
            let mut other = release(&title, Some(1), 1, number, w.nzb(4));
            other.item.posted = Some(1_800_000_000 - i64::from(number));
            other
        })
        .collect();
    releases.push(release(E2, Some(TVDB), 1, 2, w.nzb(1)));
    w.indexer.set_releases(releases);
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::Future).await;

    w.advance(airs + HOUR / 2 - w.now());
    w.step().await;
    assert!(
        w.live_grabs().await.is_empty(),
        "the feed's newest hundred do not have it"
    );
    assert!(episode_searches(&w).is_empty(), "and nothing searched yet");
    assert_eq!(w.state(id, 1, 2).await, EpisodeState::Wanted);

    w.advance(HOUR / 2);
    w.step().await;
    assert_eq!(w.live_titles().await, [E2]);
    assert_eq!(
        episode_searches(&w).iter().map(asked).collect::<Vec<_>>(),
        [(
            "tvsearch".to_owned(),
            Some(TVDB.to_string()),
            Some("1".to_owned()),
            Some("2".to_owned())
        )]
    );
    assert_eq!(w.searched(id, 1, 2).await, Some(airs + HOUR));
}

#[tokio::test]
async fn a_wanted_episode_is_searched_an_hour_a_day_a_week_and_a_month_after_it_airs_then_monthly()
{
    let mut w = World::start(spec()).await;
    let airs = w.now() + DAY;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(airs)),
    ]);
    w.indexer.set_releases(Vec::new());
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::Future).await;

    let mut seen = Vec::new();
    for after in [
        HOUR - 1,
        HOUR,
        DAY - 1,
        DAY,
        7 * DAY - 1,
        7 * DAY,
        30 * DAY - 1,
        30 * DAY,
        60 * DAY - 1,
        60 * DAY,
        90 * DAY,
    ] {
        w.advance(airs + after - w.now());
        w.step().await;
        seen.push((after, episode_searches(&w).len()));
    }
    assert_eq!(
        seen,
        [
            (HOUR - 1, 0),
            (HOUR, 1),
            (DAY - 1, 1),
            (DAY, 2),
            (7 * DAY - 1, 2),
            (7 * DAY, 3),
            (30 * DAY - 1, 3),
            (30 * DAY, 4),
            (60 * DAY - 1, 4),
            (60 * DAY, 5),
            (90 * DAY, 6),
        ]
    );
    assert_eq!(w.searched(id, 1, 1).await, Some(airs + 90 * DAY));
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
}

#[tokio::test]
async fn a_search_marks_the_episodes_it_asked_for_and_they_are_asked_for_again_a_month_later() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 300 * DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - 290 * DAY)),
    ]);
    w.indexer.set_releases(Vec::new());
    let id = w.add_all(OFFICE).await;
    let added = w.now();

    w.step().await;
    assert_eq!(season_searches(&w).len(), 1);
    assert_eq!(w.searched(id, 1, 1).await, Some(added));
    assert_eq!(w.searched(id, 1, 2).await, Some(added));

    w.advance(30 * DAY - 1);
    w.step().await;
    assert_eq!(season_searches(&w).len(), 1, "not before a month");

    w.advance(1);
    w.step().await;
    let season = (
        "tvsearch".to_owned(),
        Some(TVDB.to_string()),
        Some("1".to_owned()),
        None,
    );
    assert_eq!(
        season_searches(&w).iter().map(asked).collect::<Vec<_>>(),
        [season.clone(), season],
        "the two episodes due at once are one search of their season"
    );
    assert_eq!(w.searched(id, 1, 1).await, Some(added + 30 * DAY));
}

/// What was said is kept while the trouble is met, and a week after: a disk that goes away again a
/// month later is news.
#[tokio::test]
async fn a_library_that_goes_away_is_said_once_and_again_when_it_goes_away_weeks_later() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB),
    ]);
    w.indexer.set_releases(Vec::new());
    w.add_all(OFFICE).await;
    let away = |w: &World| std::fs::remove_dir_all(&w.library).unwrap();
    away(&w);
    for _ in 0..20 {
        w.step().await;
        w.advance(DAY);
    }
    assert_eq!(w.store.recent_warnings(50).await.unwrap().len(), 1);
    std::fs::create_dir(&w.library).unwrap();
    for _ in 0..8 {
        w.step().await;
        w.advance(DAY);
    }
    away(&w);
    w.step().await;
    let warnings = w.store.recent_warnings(50).await.unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert_eq!(warnings[0].text, warnings[1].text);
}

#[tokio::test]
async fn a_cached_second_page_still_yields_the_wanted_episode() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    let old = "The.Office.S01E01.720p.HDTV.x264-OLD";
    let mut listed = newer(100, 1, 1, "NEW", &w.nzb(1));
    listed.push(release(old, Some(TVDB), 1, 1, w.nzb(0)));
    w.indexer.set_releases(listed);
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R2160),
            Monitor::All,
        )
        .await;
    w.step().await;
    assert!(w.live_titles().await.is_empty());
    assert_eq!(episode_searches(&w).len(), 2);

    let series = w.app.series();
    series
        .set_wish(
            id,
            Wish {
                resolution: ResolutionFilter::Only(Resolution::R720),
                upgrade: false,
            },
        )
        .await
        .unwrap();
    let pilot = w.episode(id, 1, 1).await.id;
    series
        .ask_search(SeriesTarget::Episode(id, pilot))
        .await
        .unwrap();
    w.step().await;
    assert_eq!(w.live_titles().await, [old]);
    assert_eq!(
        episode_searches(&w).len(),
        2,
        "both pages were in the cache"
    );
}

#[tokio::test]
async fn a_delayed_episode_is_searched_again_when_it_ages_in_even_in_the_first_hour() {
    use fusenet_server::domain::Timestamp;
    use fusenet_tv::formats::Rules;
    let mut w = World::start(spec()).await;
    let now = w.now();
    let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .tvdb(TVDB)
        .episode(1, 1, "Pilot", Some(now - 10));
    w.tvmaze.set_shows(vec![show]);
    let mut post = release(E1, Some(TVDB), 1, 1, w.nzb(0));
    post.item.posted = Some(now);
    w.indexer.set_releases(vec![post]);
    let rules = Rules::read(14, 10, 0, 0, 0, "require 1080p").unwrap();
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Any.with_rules(rules),
            Monitor::All,
        )
        .await;
    w.step().await;
    assert!(w.downloaded().is_empty());
    let note = w
        .app
        .series()
        .detail(id)
        .await
        .unwrap()
        .unwrap()
        .search
        .unwrap()
        .result
        .note
        .unwrap();
    assert_eq!(note.as_str(), "waiting for minimum age");
    assert_eq!(note.said(), Some("Waiting for minimum age"));
    for (after, count) in [(599, 0), (600, 1), (600, 0)] {
        assert_eq!(
            w.store
                .queue_due_series_searches(Timestamp::from_secs(now + after), 1)
                .await
                .unwrap(),
            count
        );
    }
    w.advance(600);
    w.step().await;
    assert_eq!(w.downloaded(), [E1]);
}
