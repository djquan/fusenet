//! Looking a show up and adding it, against a real fake TVmaze: what is stored, what a monitor
//! choice means, and what is refused or fails without leaving a trace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::outbound_support;
use crate::series_kit;

use fusenet_config::Settings;
use fusenet_server::domain::{AddHow, EpisodeState, Monitor, SeriesId};
use fusenet_server::series::{SeriesError, TvmazeError};
use fusenet_server::store::SearchScope;
use fusenet_testserver::{FakeShow, HttpFaults};
use fusenet_tv::Resolution;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;
use futures_util::FutureExt;
use outbound_support::{Answer, MIB, Origin};
use series_kit::{DAY, OFFICE, Rig, how, office};

/// The shows of the fake: the office twice, as TVmaze has it.
fn shows(now: i64) -> Vec<FakeShow> {
    vec![
        office(now),
        FakeShow::new(527, "The Office (UK)", Some("2001-07-09"))
            .network("BBC Two")
            .episode(1, 1, "Downsize", Some(now - DAY)),
        FakeShow::new(900, "Another Show", None),
    ]
}

async fn rig() -> Rig {
    let now = fusenet_server::indexers::Clock::manual().now().secs();
    Rig::start(shows(now)).await
}

#[tokio::test]
async fn a_search_gives_the_shows_tvmaze_finds_and_a_blank_one_asks_nothing() {
    let rig = rig().await;
    let hits = rig.series.lookup("  the office ").await.unwrap();
    assert_eq!(
        hits.iter()
            .map(|hit| hit.show.name.as_str())
            .collect::<Vec<_>>(),
        ["The Office", "The Office (UK)"],
        "best first"
    );
    assert_eq!(hits[0].show.id, OFFICE);
    assert_eq!(hits[0].show.network.as_deref(), Some("NBC"));
    assert!(
        hits[0].show.episodes.is_empty(),
        "a search lists no episodes"
    );
    assert_eq!(rig.tvmaze.requests(), ["/search/shows?q=the+office"]);

    assert!(rig.series.lookup("").await.unwrap().is_empty());
    assert!(rig.series.lookup("  \t").await.unwrap().is_empty());
    assert!(rig.series.lookup("no such show").await.unwrap().is_empty());
    assert_eq!(
        rig.tvmaze.requests().len(),
        2,
        "the blank searches asked nothing"
    );
}

#[tokio::test]
async fn what_is_typed_in_a_search_reaches_tvmaze_as_one_value() {
    let rig = rig().await;
    rig.series
        .lookup("Marvel's Agents & Co=x?y#z")
        .await
        .unwrap();
    assert_eq!(
        rig.tvmaze.requests(),
        ["/search/shows?q=Marvel%27s+Agents+%26+Co%3Dx%3Fy%23z"]
    );
}

#[tokio::test]
async fn adding_a_show_stores_it_with_its_episodes_and_a_folder_of_its_name_and_year() {
    let rig = rig().await;
    let id = rig
        .series
        .add(
            OFFICE,
            AddHow {
                wish: Wish {
                    resolution: ResolutionFilter::Only(Resolution::R1080),
                    upgrade: true,
                },
                monitor: Monitor::All,
            },
        )
        .await
        .unwrap();
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    let show = &detail.show;
    assert_eq!(show.tvmaze, OFFICE);
    assert_eq!(show.title, "The Office");
    assert_eq!(show.year, Some(2005));
    assert_eq!(show.network.as_deref(), Some("NBC"));
    assert_eq!(show.status, "Ended");
    assert_eq!(show.tvdb, Some(73244));
    assert_eq!(show.folder, "The Office (2005)");
    assert_eq!(show.resolution, ResolutionFilter::Only(Resolution::R1080));
    assert!(
        show.upgrade,
        "a lower one will do until then, as it was added"
    );
    assert!(show.monitored);
    assert_eq!(show.added, rig.clock.now());
    assert_eq!(show.refreshed, Some(rig.clock.now()));

    let episodes: Vec<(u16, u16, &str)> = detail
        .episodes
        .iter()
        .map(|e| (e.season, e.number, e.title.as_str()))
        .collect();
    assert_eq!(
        episodes,
        [
            (1, 1, "Pilot"),
            (1, 2, "Diversity Day"),
            (1, 3, "Health Care"),
            (2, 1, "The Dundies"),
            (2, 2, "Sexual Harassment"),
        ]
    );
    let specials: Vec<(u16, &str)> = detail
        .specials
        .iter()
        .map(|e| (e.season, e.title.as_str()))
        .collect();
    assert_eq!(
        specials,
        [(1, "Behind the Scenes")],
        "the special has no number, in the season TVmaze gives it"
    );
    assert_eq!(
        rig.tvmaze.requests(),
        [
            format!("/shows/{OFFICE}?embed=cast"),
            format!("/shows/{OFFICE}/episodes?specials=1"),
            format!("/shows/{OFFICE}/akas")
        ],
        "the show, its episodes with the specials, which TVmaze embeds in no show, and its titles"
    );
    assert_eq!(rig.rows("episode"), 6);
    assert_eq!(
        rig.sql(|db| db
            .query_row(
                "SELECT count(*) FROM episode WHERE number IS NULL",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap()),
        1
    );
}

#[tokio::test]
async fn a_show_added_for_future_episodes_monitors_those_that_have_not_aired() {
    let rig = rig().await;
    let id = rig.series.add(OFFICE, how(Monitor::Future)).await.unwrap();
    let states = |_: ()| async {
        rig.series
            .detail(id)
            .await
            .unwrap()
            .unwrap()
            .episodes
            .into_iter()
            .map(|e| (e.season, e.number, e.monitored, e.state))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        states(()).await,
        [
            (1, 1, false, EpisodeState::Unmonitored),
            (1, 2, false, EpisodeState::Unmonitored),
            (1, 3, false, EpisodeState::Unmonitored),
            (2, 1, true, EpisodeState::Unaired),
            (2, 2, true, EpisodeState::Unaired),
        ],
        "the episode that airs in ten days and the one with no date are monitored"
    );
    assert!(rig.series.detail(id).await.unwrap().unwrap().show.monitored);
    assert!(
        rig.store
            .queued_series_searches(10)
            .await
            .unwrap()
            .is_empty(),
        "nothing that has aired is wanted"
    );
    assert!(
        rig.series.wake().notified().now_or_never().is_none(),
        "so the watcher is not woken"
    );

    // Ten days later the one that was in the future has aired, and is wanted.
    rig.clock.advance(11 * DAY);
    let after = states(()).await;
    assert_eq!(after[3].3, EpisodeState::Wanted);
    assert_eq!(after[4].3, EpisodeState::Unaired);
}

#[tokio::test]
async fn a_show_added_with_no_monitor_wants_nothing_and_its_new_episodes_stay_unmonitored() {
    let rig = rig().await;
    let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert!(detail.show.monitored, "the show is watched");
    assert!(!detail.show.monitor_new);
    assert!(detail.episodes.iter().all(|e| !e.monitored));
    assert!(
        rig.store
            .queued_series_searches(10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(rig.series.hunt(id).await.unwrap().wants.episodes.is_empty());
}

#[tokio::test]
async fn a_show_added_to_monitor_all_queues_a_search_of_the_whole_show_and_wakes_the_watcher() {
    let rig = rig().await;
    let wake = rig.series.wake();
    assert!(wake.notified().now_or_never().is_none(), "nothing yet");
    let id = rig.add_all(OFFICE).await;
    let searches = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(searches.len(), 1);
    assert_eq!(
        (searches[0].series, searches[0].scope, searches[0].asked),
        (id, SearchScope::Show, rig.clock.now())
    );
    assert!(
        wake.notified().now_or_never().is_some(),
        "the permit was waiting for the watcher"
    );
    assert!(wake.notified().now_or_never().is_none(), "and is spent");
}

#[tokio::test]
async fn a_show_that_is_watched_is_refused_and_tvmaze_is_not_asked_again() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let asked = rig.tvmaze.requests().len();
    for again in [how(Monitor::All), how(Monitor::None)] {
        match rig.series.add(OFFICE, again).await {
            Err(SeriesError::Already(have)) => assert_eq!(have, id),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(rig.tvmaze.requests().len(), asked);
    assert_eq!(rig.rows("series"), 1);
    assert_eq!(rig.rows("series_search"), 1, "one search of the whole show");
}

#[tokio::test]
async fn a_show_is_added_with_nothing_set_first_and_its_library_is_the_new_categorys_folder() {
    let rig = rig().await;
    let complete = rig.live.snapshot().dirs.complete.clone();
    rig.add_all(OFFICE).await;
    let library = rig.series.library();
    assert_eq!(library.root(), complete.join("series"));
    assert_eq!(library.incoming(), complete.join("series/.fusenet"));
    assert!(
        library.is_there(&rig.store).await.unwrap(),
        "a folder below complete_dir is made when needed"
    );
}

fn rig_now() -> i64 {
    fusenet_server::indexers::Clock::manual().now().secs()
}

#[tokio::test]
async fn the_category_of_the_series_is_made_on_the_first_add_and_only_then() {
    let rig = rig().await;
    let named = |settings: &Settings| {
        settings
            .categories
            .iter()
            .filter(|c| c.name == "series")
            .map(|c| (c.dir.clone(), c.newznab.clone()))
            .collect::<Vec<_>>()
    };
    assert!(named(&rig.live.snapshot().settings).is_empty());
    rig.add_all(OFFICE).await;
    let expected = vec![("series".into(), Vec::new())];
    assert_eq!(named(&rig.on_disk()), expected, "written to the file");
    assert_eq!(named(&rig.live.snapshot().settings), expected, "and live");

    let file = std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap();
    rig.add_all(527).await;
    assert_eq!(
        std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap(),
        file,
        "a second show leaves the file alone"
    );
}

#[tokio::test]
async fn a_category_the_file_has_already_in_any_case_is_not_made_again() {
    let now = rig_now();
    let rig = Rig::with_settings(
        shows(now),
        "\n[[category]]\nname = \"Series\"\ndir = \"tv\"\n",
    )
    .await;
    rig.add_all(OFFICE).await;
    let categories = rig.on_disk().categories;
    assert_eq!(categories.len(), 1);
    assert_eq!(categories[0].name, "Series");
}

#[tokio::test]
async fn the_category_is_the_one_the_settings_name() {
    let now = rig_now();
    let rig = Rig::with_settings(shows(now), "").await;
    rig.writer
        .edit(|document| {
            document["series"]["category"] = fusenet_config::toml_edit::value("Shows");
        })
        .await
        .unwrap();
    rig.add_all(OFFICE).await;
    let names: Vec<String> = rig
        .on_disk()
        .categories
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["Shows"]);
}

#[tokio::test]
async fn two_shows_that_make_one_folder_get_two() {
    let now = rig_now();
    let rig = Rig::start(vec![
        FakeShow::new(600, "Same Name", Some("2020-01-01")).episode(1, 1, "A", Some(now)),
        FakeShow::new(601, "Same Name", Some("2020-06-01")).episode(1, 1, "B", Some(now)),
        FakeShow::new(602, "Undated", None),
    ])
    .await;
    let first = rig.add_all(600).await;
    let second = rig.add_all(601).await;
    let third = rig.add_all(602).await;
    let folder = |id: SeriesId| {
        let series = rig.series.clone();
        async move { series.detail(id).await.unwrap().unwrap().show.folder }
    };
    assert_eq!(folder(first).await, "Same Name (2020)");
    assert_eq!(folder(second).await, "Same Name (2020) [601]");
    assert_eq!(folder(third).await, "Undated");
}

// ---------------------------------------------------------------------------------------------
// When TVmaze does not answer

#[tokio::test]
async fn a_show_tvmaze_does_not_know_is_not_found_and_nothing_is_stored() {
    let rig = rig().await;
    assert!(matches!(
        rig.series.add(31_337, how(Monitor::All)).await,
        Err(SeriesError::Tvmaze(TvmazeError::NotFound))
    ));
    assert_eq!(rig.rows("series"), 0);
    assert!(
        rig.live.snapshot().settings.categories.is_empty(),
        "and no category made"
    );
}

#[tokio::test]
async fn a_tvmaze_that_says_too_many_gives_rate_limited_and_nothing_is_stored() {
    let rig = rig().await;
    rig.tvmaze.set_faults(HttpFaults {
        too_many: 1,
        ..HttpFaults::default()
    });
    assert!(matches!(
        rig.series.add(OFFICE, how(Monitor::All)).await,
        Err(SeriesError::Tvmaze(TvmazeError::RateLimited))
    ));
    assert!(matches!(
        rig.series.lookup("office").await.map(|hits| hits.len()),
        Ok(2)
    ));
    assert_eq!(rig.rows("series"), 0);
    assert_eq!(rig.rows("episode"), 0);
    assert_eq!(rig.rows("series_search"), 0);
    // The one 429 was the first call; the second works, and so does the add when it is asked
    // again.
    rig.add_all(OFFICE).await;
    assert_eq!(rig.rows("series"), 1);
}

#[tokio::test]
async fn a_tvmaze_that_fails_gives_its_status_and_a_search_the_same() {
    let rig = rig().await;
    rig.tvmaze.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    assert!(matches!(
        rig.series.add(OFFICE, how(Monitor::All)).await,
        Err(SeriesError::Tvmaze(TvmazeError::Status(500)))
    ));
    assert!(matches!(
        rig.series.lookup("office").await,
        Err(SeriesError::Tvmaze(TvmazeError::Status(500)))
    ));
    assert_eq!(rig.rows("series"), 0);
}

#[tokio::test]
async fn a_tvmaze_nothing_listens_at_is_unreachable() {
    let rig = Rig::with_tvmaze_down().await;
    let added = rig.series.add(OFFICE, how(Monitor::All)).await;
    assert!(
        matches!(
            &added,
            Err(SeriesError::Tvmaze(TvmazeError::Unreachable(_)))
        ),
        "{added:?}"
    );
    let looked = rig.series.lookup("office").await;
    assert!(
        matches!(
            &looked,
            Err(SeriesError::Tvmaze(TvmazeError::Unreachable(_)))
        ),
        "{looked:?}"
    );
    assert_eq!(rig.rows("series"), 0);
}

/// Points `[series] metadata_url` at `url`, as an operator editing the file would.
async fn point_at(rig: &Rig, url: &str) {
    let url = url.to_owned();
    rig.writer
        .edit(move |document| {
            document["series"]["metadata_url"] = fusenet_config::toml_edit::value(url);
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn an_answer_that_is_not_what_tvmaze_sends_is_malformed_and_a_new_url_is_used_at_once() {
    let rig = rig().await;
    let origin = Origin::start(|seen| match seen.path() {
        "/search/shows" => Answer::ok("{\"not\": \"a list\"}"),
        _ => Answer::ok("[1, 2"),
    });
    point_at(&rig, &origin.url("")).await;
    let looked = rig.series.lookup("office").await;
    assert!(
        matches!(&looked, Err(SeriesError::Tvmaze(TvmazeError::Malformed(_)))),
        "{looked:?}"
    );
    let added = rig.series.add(OFFICE, how(Monitor::All)).await;
    assert!(
        matches!(&added, Err(SeriesError::Tvmaze(TvmazeError::Malformed(_)))),
        "{added:?}"
    );
    assert_eq!(rig.rows("series"), 0);
    assert_eq!(
        origin
            .seen()
            .iter()
            .map(|s| s.target.as_str())
            .collect::<Vec<_>>(),
        ["/search/shows?q=office", "/shows/526?embed=cast"]
    );
    assert!(
        rig.tvmaze.requests().is_empty(),
        "the calls went where the settings said"
    );

    point_at(&rig, &rig.tvmaze.url()).await;
    rig.add_all(OFFICE).await;
    assert_eq!(origin.seen().len(), 2, "and now they go to the other");
}

#[tokio::test]
async fn an_answer_over_the_cap_is_not_read() {
    let rig = rig().await;
    let origin = Origin::start(|_| Answer::ok(vec![b' '; 8 * MIB + 1]));
    point_at(&rig, &origin.url("")).await;
    let looked = rig.series.lookup("office").await;
    assert!(
        matches!(
            &looked,
            Err(SeriesError::Tvmaze(TvmazeError::Unreachable(
                fusenet_server::outbound::Error::TooLarge { .. }
            )))
        ),
        "{looked:?}"
    );
}

#[tokio::test]
async fn tvmaze_follows_a_redirect_as_its_lookups_do() {
    let rig = rig().await;
    let to = rig.tvmaze.url();
    let origin = Origin::start(move |seen| Answer::redirect(301, &format!("{to}{}", seen.target)));
    point_at(&rig, &origin.url("")).await;
    let id = rig.add_all(OFFICE).await;
    assert_eq!(
        rig.series.detail(id).await.unwrap().unwrap().show.title,
        "The Office"
    );
    assert_eq!(
        origin.seen().len(),
        3,
        "the show, its episodes and its titles"
    );
}

#[test]
fn a_failure_is_said_in_the_sentences_the_ui_has_for_an_indexer_that_fails_so() {
    let said = |error: TvmazeError| error.plain().to_string();
    assert_eq!(
        said(TvmazeError::RateLimited),
        "TVmaze answered with an error (HTTP 429)."
    );
    assert_eq!(
        said(TvmazeError::NotFound),
        "TVmaze answered with an error (HTTP 404)."
    );
    assert_eq!(
        said(TvmazeError::Status(503)),
        "TVmaze answered with an error (HTTP 503)."
    );
    assert_eq!(
        said(TvmazeError::Malformed(
            fusenet_tv::tvmaze::read_show(b"[").unwrap_err()
        )),
        "TVmaze sent an answer that cannot be read."
    );
    assert_eq!(
        said(TvmazeError::Unreachable(
            fusenet_server::outbound::Error::TimedOut {
                after: std::time::Duration::from_secs(15)
            }
        )),
        "No answer in 15 s."
    );
}
