//! What the Series pages and the watcher read of a show, on a real store and a real fake TVmaze:
//! the list with its counts, the detail with the state of each episode, what a show wants and how
//! the choice reads it, and the buttons: monitoring, searching, removing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit;

use fusenet_server::domain::{
    BlockReason, EpisodeId, EpisodeState, Monitor, SeriesId, SeriesTarget,
};
use fusenet_server::series::SeriesError;
use fusenet_server::store::{SearchScope, Settlement};
use fusenet_testserver::FakeShow;
use fusenet_tv::Resolution;
use fusenet_tv::choose::{Offer, ResolutionFilter, SeasonFacts, choose};
use futures_util::FutureExt;
use series_kit::{DAY, OFFICE, Rig, at, episode, file, grab, how, import, office, quality};

async fn rig() -> Rig {
    let rig = Rig::start(Vec::new()).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    rig
}

/// The same with an indexer in the settings, which nothing here asks: `on` or not.
async fn rig_with_indexer(on: bool) -> Rig {
    let indexer = format!(
        "\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"http://127.0.0.1:9\"\n\
         api_key = \"0123456789abcdef0123456789abcdef\"\nallow_private = true\nenabled = {on}\n"
    );
    let rig = Rig::with_settings(Vec::new(), &indexer).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    rig
}

#[tokio::test]
async fn a_search_asked_for_with_no_indexer_on_is_refused_and_queues_nothing() {
    for rig in [rig().await, rig_with_indexer(false).await] {
        let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
        let error = rig
            .series
            .ask_search(SeriesTarget::Show(id))
            .await
            .unwrap_err();
        assert!(matches!(error, SeriesError::NoIndexer), "{error:?}");
        assert_eq!(error.to_string(), "No indexer is on.");
        assert!(rig.series.wake().notified().now_or_never().is_none());
        assert_eq!(rig.rows("series_search"), 0);
    }
}

fn states(detail: &fusenet_server::series::ShowDetail) -> Vec<(u16, u16, EpisodeState)> {
    detail
        .episodes
        .iter()
        .map(|e| (e.season, e.number, e.state.clone()))
        .collect()
}

#[tokio::test]
async fn the_list_has_each_show_with_the_counts_of_its_episodes_and_the_next_air_date() {
    let rig = rig().await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![
        office(now),
        FakeShow::new(5, "a quiet show", None).episode(1, 1, "Only", Some(now - DAY)),
    ]);
    let id = rig.add_all(OFFICE).await;
    let quiet = rig.series.add(5, how(Monitor::None)).await.unwrap();

    let list = rig.series.list().await.unwrap();
    assert_eq!(
        list.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
        ["a quiet show", "The Office"],
        "by title, in any case"
    );
    let office = &list[1];
    assert_eq!(office.id, id);
    assert_eq!(office.tvmaze, OFFICE);
    assert_eq!(office.year, Some(2005));
    assert_eq!(office.network.as_deref(), Some("NBC"));
    assert_eq!(office.status, "Ended");
    assert!(office.monitored);
    assert_eq!((office.had, office.aired), (0, 3));
    assert_eq!(office.next_air, Some(at(now + 10 * DAY)));
    assert_eq!(list[0].id, quiet);
    assert_eq!(
        (list[0].had, list[0].aired, list[0].next_air),
        (0, 1, None),
        "an episode nobody monitors aired all the same"
    );
    assert!(
        list[0].monitored,
        "a show added to monitor no episode is watched: an episode monitored later is wanted"
    );

    // One episode arrives, one is unmonitored, and ten days pass.
    let first = episode(&rig, id, 1, 1).await;
    let job = grab(&rig, id, &[first.id], "The.Office.S01E01.1080p.WEB-DL-GRP").await;
    assert!(import(&rig, &job, &[first.id]).await);
    rig.series
        .set_monitored(
            SeriesTarget::Episode(id, episode(&rig, id, 1, 2).await.id),
            false,
        )
        .await
        .unwrap();
    let list = rig.series.list().await.unwrap();
    assert_eq!((list[1].had, list[1].aired), (1, 3));
    rig.clock.advance(11 * DAY);
    let list = rig.series.list().await.unwrap();
    assert_eq!(
        (list[1].had, list[1].aired, list[1].next_air),
        (1, 4, None),
        "the episode with no date is not next"
    );
}

#[tokio::test]
async fn the_detail_gives_the_state_of_each_episode_now() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let wanted = |rows: &[(u16, u16, EpisodeState)]| {
        rows.iter()
            .map(|(season, number, state)| {
                (*season, *number, matches!(state, EpisodeState::Wanted))
            })
            .collect::<Vec<_>>()
    };
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(
        states(&detail),
        [
            (1, 1, EpisodeState::Wanted),
            (1, 2, EpisodeState::Wanted),
            (1, 3, EpisodeState::Wanted),
            (2, 1, EpisodeState::Unaired),
            (2, 2, EpisodeState::Unaired),
        ]
    );

    let (e1, e2, e3) = (
        episode(&rig, id, 1, 1).await,
        episode(&rig, id, 1, 2).await,
        episode(&rig, id, 1, 3).await,
    );
    rig.series
        .set_monitored(SeriesTarget::Episode(id, e3.id), false)
        .await
        .unwrap();
    let live = grab(&rig, id, &[e2.id], "The.Office.S01E02.720p.HDTV-GRP").await;
    let done = grab(&rig, id, &[e1.id], "The.Office.S01E01.1080p.WEB-DL-GRP").await;
    assert!(import(&rig, &done, &[e1.id]).await);

    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(
        states(&detail)[..3],
        [
            (1, 1, EpisodeState::Have(quality())),
            (1, 2, EpisodeState::Grabbed(live.clone())),
            (1, 3, EpisodeState::Unmonitored),
        ]
    );
    assert_eq!(
        wanted(&states(&detail)),
        [
            (1, 1, false),
            (1, 2, false),
            (1, 3, false),
            (2, 1, false),
            (2, 2, false)
        ]
    );
    assert!(
        detail
            .episodes
            .iter()
            .filter(|e| e.season == 2)
            .all(|e| e.monitored)
    );

    // The job ends: the grab is settled with no file and the episode is wanted again.
    rig.store
        .settle_series_grab(&live, rig.clock.now(), Default::default())
        .await
        .unwrap();
    assert_eq!(episode(&rig, id, 1, 2).await.state, EpisodeState::Wanted);

    // Ten days later the second season has begun.
    rig.clock.advance(11 * DAY);
    assert_eq!(episode(&rig, id, 2, 1).await.state, EpisodeState::Wanted);
    assert_eq!(episode(&rig, id, 2, 2).await.state, EpisodeState::Unaired);
}

/// The Office of the kit has a special TVmaze gives no number, in season 1, that aired five days
/// ago: it is listed, with what it is, and never wanted, whatever is monitored.
#[tokio::test]
async fn a_special_with_no_number_is_listed_and_never_wanted() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let special = |detail: &fusenet_server::series::ShowDetail| {
        detail
            .specials
            .iter()
            .find(|e| e.title == "Behind the Scenes")
            .cloned()
            .expect("the special is listed")
    };
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(special(&detail).state, EpisodeState::Unmonitored);
    rig.series
        .set_monitored(SeriesTarget::Episode(id, special(&detail).id), true)
        .await
        .unwrap();
    rig.series
        .set_monitored(SeriesTarget::Season(id, 1), true)
        .await
        .unwrap();
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(special(&detail).state, EpisodeState::Unmonitored);
    let hunt = rig.series.hunt(id).await.unwrap();
    assert_eq!(
        hunt.wants.episodes.iter().copied().collect::<Vec<_>>(),
        [(1, 1), (1, 2), (1, 3)]
    );
    assert_eq!(
        hunt.wants.seasons[&1],
        SeasonFacts {
            monitored: 3,
            aired: true
        },
        "a season pack is chosen by its numbered episodes"
    );
    let list = rig.series.list().await.unwrap();
    assert_eq!((list[0].had, list[0].aired), (0, 3));
}

#[tokio::test]
async fn a_show_that_is_not_watched_has_no_detail_and_no_wants() {
    let rig = rig().await;
    let gone = SeriesId::new(99);
    assert!(rig.series.detail(gone).await.unwrap().is_none());
    assert!(matches!(
        rig.series.hunt(gone).await,
        Err(SeriesError::NotFound)
    ));
}

#[tokio::test]
async fn what_a_show_wants_leaves_out_what_it_has_what_is_being_fetched_and_what_is_not_wanted() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let wants = rig.series.hunt(id).await.unwrap().wants;
    assert_eq!(
        wants.episodes.iter().copied().collect::<Vec<_>>(),
        [(1, 1), (1, 2), (1, 3)]
    );
    assert_eq!(
        wants.seasons[&1],
        SeasonFacts {
            monitored: 3,
            aired: true
        }
    );
    assert_eq!(
        wants.seasons[&2],
        SeasonFacts {
            monitored: 2,
            aired: false
        },
        "one airs in ten days and one has no date"
    );

    let e1 = episode(&rig, id, 1, 1).await;
    let e2 = episode(&rig, id, 1, 2).await;
    let e3 = episode(&rig, id, 1, 3).await;
    let done = grab(&rig, id, &[e1.id], "a").await;
    import(&rig, &done, &[e1.id]).await;
    grab(&rig, id, &[e2.id], "b").await;
    rig.series
        .set_monitored(SeriesTarget::Episode(id, e3.id), false)
        .await
        .unwrap();
    let wants = rig.series.hunt(id).await.unwrap().wants;
    assert!(wants.episodes.is_empty());
    assert_eq!(
        wants.seasons[&1],
        SeasonFacts {
            monitored: 2,
            aired: true
        },
        "the one that has a file and the one being fetched are monitored still"
    );

    rig.clock.advance(11 * DAY);
    let wants = rig.series.hunt(id).await.unwrap().wants;
    assert_eq!(wants.episodes.iter().copied().collect::<Vec<_>>(), [(2, 1)]);
    assert!(!wants.seasons[&2].aired, "the undated one has not");
}

#[tokio::test]
async fn the_choice_reads_the_show_by_the_key_of_its_title_its_ids_and_its_resolution() {
    let rig = rig().await;
    let id = rig
        .series
        .add(
            OFFICE,
            fusenet_server::domain::AddHow {
                wish: fusenet_tv::upgrade::Wish {
                    resolution: ResolutionFilter::Only(Resolution::R720),
                    upgrade: false,
                },
                monitor: Monitor::None,
            },
        )
        .await
        .unwrap();
    let shown = rig.series.hunt(id).await.unwrap().show;
    assert_eq!(shown.keys, ["theoffice"]);
    assert_eq!(shown.tvdb, Some(73244));
    assert_eq!(shown.tvmaze, Some(OFFICE));
    assert_eq!(
        shown.wish.resolution,
        ResolutionFilter::Only(Resolution::R720)
    );
    assert!(!shown.wish.upgrade);
}

/// What TVmaze says of the show's network names its country, and a release that adds a country
/// to the show's title is this show only when it names that one.
#[tokio::test]
async fn the_choice_reads_the_show_with_its_year_and_the_country_of_its_network() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let hunt = rig.series.hunt(id).await.unwrap();
    assert_eq!(hunt.show.year, Some(2005));
    assert_eq!(hunt.show.country.as_deref(), Some("US"));
    let offer = |title: &str| Offer {
        indexer: 1,
        priority: 25,
        guid: title.to_owned(),
        title: title.to_owned(),
        size: 1_000_000_000,
        posted: None,
        tvdb: None,
        tvmaze: None,
        tmdb: None,
        imdb: None,
        blocked: false,
    };
    let offers = [
        offer("The.Office.UK.S01E01.1080p.WEB-DL-GRP"),
        offer("The.Office.US.S01E02.1080p.WEB-DL-GRP"),
        offer("The.Office.2005.S01E03.1080p.WEB-DL-GRP"),
        offer("The.Office.2001.S01E03.720p.WEB-DL-GRP"),
    ];
    let picked: Vec<&str> = choose(&hunt.show, &hunt.wants, &offers, 1_700_000_000)
        .iter()
        .map(|pick| offers[pick.offer].title.as_str())
        .collect();
    assert_eq!(
        picked,
        [
            "The.Office.US.S01E02.1080p.WEB-DL-GRP",
            "The.Office.2005.S01E03.1080p.WEB-DL-GRP"
        ]
    );

    // The British one, on the BBC: its country is GB, which a release calls UK.
    let now = rig.now();
    rig.tvmaze.set_shows(vec![
        FakeShow::new(527, "The Office", Some("2001-07-09"))
            .network("BBC Two")
            .country(Some("GB"))
            .episode(1, 1, "Downsize", Some(now - DAY)),
    ]);
    let uk = rig.add_all(527).await;
    let hunt = rig.series.hunt(uk).await.unwrap();
    assert_eq!(hunt.show.country.as_deref(), Some("GB"));
    let offers = [
        offer("The.Office.US.S01E01.1080p.WEB-DL-GRP"),
        offer("The.Office.UK.S01E01.720p.WEB-DL-GRP"),
    ];
    let picked: Vec<&str> = choose(&hunt.show, &hunt.wants, &offers, 1_700_000_000)
        .iter()
        .map(|pick| offers[pick.offer].title.as_str())
        .collect();
    assert_eq!(picked, ["The.Office.UK.S01E01.720p.WEB-DL-GRP"]);
}

#[tokio::test]
async fn a_hunt_has_what_the_watcher_needs_of_a_show_in_one_read() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let e3 = episode(&rig, id, 1, 3).await;
    let job = grab(&rig, id, &[e3.id], "The.Office.S01E03.720p.HDTV-BAD").await;
    rig.store
        .settle_series_grab(
            &job,
            rig.clock.now(),
            Settlement {
                files: Vec::new(),
                block: Some(BlockReason::Failed(None)),
                ..Settlement::default()
            },
        )
        .await
        .unwrap();

    let hunt = rig.series.hunt(id).await.unwrap();
    assert_eq!(hunt.id, id);
    assert_eq!(hunt.title, "The Office");
    assert_eq!(hunt.folder, "The Office (2005)");
    assert_eq!(
        hunt.wants.episodes.iter().copied().collect::<Vec<_>>(),
        [(1, 1), (1, 2), (1, 3)],
        "the failed one is wanted again"
    );
    assert_eq!(hunt.episodes.len(), 5);
    assert_eq!(hunt.episodes[&(1, 3)], e3.id);
    assert_eq!(hunt.episodes[&(2, 2)], episode(&rig, id, 2, 2).await.id);
    assert_eq!(
        hunt.blocked,
        ["The.Office.S01E03.720p.HDTV-BAD".to_owned()].into()
    );
    assert!(matches!(
        rig.series.hunt(SeriesId::new(99)).await,
        Err(SeriesError::NotFound)
    ));
}

#[tokio::test]
async fn the_library_is_the_folder_of_the_series_category() {
    let rig = Rig::with_settings(
        Vec::new(),
        "category = \"Shows\"\n\n[[category]]\nname = \"shows\"\ndir = \"tv/shows\"\n",
    )
    .await;
    let complete = rig.live.snapshot().dirs.complete.clone();
    let library = rig.series.library();
    assert_eq!(
        library.root(),
        complete.join("tv/shows"),
        "found in any case"
    );
    assert_eq!(library.incoming(), complete.join("tv/shows/.fusenet"));
    assert!(
        library.is_there(&rig.store).await.unwrap(),
        "below complete_dir, it is made when needed"
    );
}

#[tokio::test]
async fn a_library_at_a_full_path_is_there_only_while_it_is_a_folder() {
    let media = crate::common::TempDir::new("series-media");
    let tv = media.path().join("tv");
    let rig = Rig::with_settings(
        Vec::new(),
        &format!(
            "\n[[category]]\nname = \"series\"\ndir = \"{}\"\n",
            tv.display()
        ),
    )
    .await;
    assert_eq!(rig.series.library().root(), tv);
    assert_eq!(rig.series.library().incoming(), tv.join(".fusenet"));
    assert!(
        !rig.series.library().is_there(&rig.store).await.unwrap(),
        "a disk that is not mounted"
    );
    std::fs::write(&tv, b"a file").unwrap();
    assert!(
        !rig.series.library().is_there(&rig.store).await.unwrap(),
        "a file is no folder"
    );
    std::fs::remove_file(&tv).unwrap();
    std::fs::create_dir(&tv).unwrap();
    assert!(rig.series.library().is_there(&rig.store).await.unwrap());
}

// ---------------------------------------------------------------------------------------------
// The buttons

#[tokio::test]
async fn monitoring_a_show_a_season_or_an_episode_follows_the_target() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    let monitored = || async {
        let detail = rig.series.detail(id).await.unwrap().unwrap();
        detail
            .episodes
            .iter()
            .map(|e| e.monitored)
            .collect::<Vec<_>>()
    };
    rig.series
        .set_monitored(SeriesTarget::Season(id, 2), false)
        .await
        .unwrap();
    assert_eq!(monitored().await, [true, true, true, false, false]);
    rig.series
        .set_monitored(
            SeriesTarget::Episode(id, episode(&rig, id, 2, 1).await.id),
            true,
        )
        .await
        .unwrap();
    assert_eq!(monitored().await, [true, true, true, true, false]);
    rig.series
        .set_monitored(SeriesTarget::Show(id), false)
        .await
        .unwrap();
    assert_eq!(
        monitored().await,
        [true, true, true, true, false],
        "the show's toggle leaves each episode's own"
    );
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert!(!detail.show.monitored);
    assert_eq!(
        detail.episodes[0].state,
        EpisodeState::Unmonitored,
        "no episode of a show that is not watched is wanted"
    );
    assert!(rig.series.hunt(id).await.unwrap().wants.episodes.is_empty());
    assert_eq!(
        rig.series.list().await.unwrap()[0].aired,
        3,
        "a show that is not watched has aired as much as it did"
    );
    rig.series
        .set_monitored(SeriesTarget::Show(id), true)
        .await
        .unwrap();
    assert_eq!(monitored().await, [true, true, true, true, false]);
    assert!(rig.series.detail(id).await.unwrap().unwrap().show.monitored);
    assert_eq!(
        rig.series
            .hunt(id)
            .await
            .unwrap()
            .wants
            .episodes
            .into_iter()
            .collect::<Vec<_>>(),
        [(1, 1), (1, 2), (1, 3)]
    );
}

/// The reviewer's case: a show added for its future episodes, turned off and on again.
#[tokio::test]
async fn a_show_added_for_its_future_episodes_wants_none_that_aired_after_it_is_turned_off_and_on()
{
    let rig = rig().await;
    let id = rig.series.add(OFFICE, how(Monitor::Future)).await.unwrap();
    for on in [false, true] {
        rig.series
            .set_monitored(SeriesTarget::Show(id), on)
            .await
            .unwrap();
    }
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(
        detail
            .episodes
            .iter()
            .map(|e| (e.monitored, e.state.clone()))
            .collect::<Vec<_>>(),
        [
            (false, EpisodeState::Unmonitored),
            (false, EpisodeState::Unmonitored),
            (false, EpisodeState::Unmonitored),
            (true, EpisodeState::Unaired),
            (true, EpisodeState::Unaired),
        ]
    );
    assert!(rig.series.hunt(id).await.unwrap().wants.episodes.is_empty());
    rig.clock.advance(11 * DAY);
    assert_eq!(episode(&rig, id, 2, 1).await.state, EpisodeState::Wanted);
}

#[tokio::test]
async fn monitoring_what_is_not_there_is_not_found() {
    let rig = rig().await;
    let id = rig.add_all(OFFICE).await;
    for target in [
        SeriesTarget::Show(SeriesId::new(99)),
        SeriesTarget::Season(id, 9),
        SeriesTarget::Season(SeriesId::new(99), 1),
        SeriesTarget::Episode(id, EpisodeId::new(9_999)),
    ] {
        assert!(
            matches!(
                rig.series.set_monitored(target, true).await,
                Err(SeriesError::NotFound)
            ),
            "{target:?}"
        );
    }
}

#[tokio::test]
async fn asking_for_a_search_queues_a_row_and_wakes_the_watcher_once_for_the_same_ask() {
    let rig = rig_with_indexer(true).await;
    let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    let wake = rig.series.wake();
    assert!(wake.notified().now_or_never().is_none());
    let pilot = episode(&rig, id, 1, 1).await;

    rig.series.ask_search(SeriesTarget::Show(id)).await.unwrap();
    assert!(
        wake.notified().now_or_never().is_some(),
        "the watcher is woken"
    );
    rig.series.ask_search(SeriesTarget::Show(id)).await.unwrap();
    assert!(
        wake.notified().now_or_never().is_some(),
        "asked again, it is woken again, and the search is the one row"
    );
    rig.series
        .ask_search(SeriesTarget::Season(id, 1))
        .await
        .unwrap();
    rig.series
        .ask_search(SeriesTarget::Episode(id, pilot.id))
        .await
        .unwrap();

    let waiting = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(
        waiting
            .iter()
            .map(|s| (s.series, s.scope))
            .collect::<Vec<_>>(),
        [
            (id, SearchScope::Show),
            (id, SearchScope::Season(1)),
            (id, SearchScope::Episode(pilot.id)),
        ]
    );
    assert!(waiting.iter().all(|s| s.asked == rig.clock.now()));
}

#[tokio::test]
async fn asking_for_a_search_of_what_is_not_there_is_not_found_and_wakes_nobody() {
    let rig = rig_with_indexer(true).await;
    let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    for target in [
        SeriesTarget::Show(SeriesId::new(99)),
        SeriesTarget::Season(id, 9),
        SeriesTarget::Episode(id, EpisodeId::new(9_999)),
    ] {
        assert!(
            matches!(
                rig.series.ask_search(target).await,
                Err(SeriesError::NotFound)
            ),
            "{target:?}"
        );
    }
    assert!(rig.series.wake().notified().now_or_never().is_none());
    assert_eq!(rig.rows("series_search"), 0);
}

#[tokio::test]
async fn removing_a_show_leaves_nothing_of_it_in_any_table_and_not_its_files() {
    let rig = rig_with_indexer(true).await;
    let id = rig.add_all(OFFICE).await;
    let e1 = episode(&rig, id, 1, 1).await;
    let e2 = episode(&rig, id, 1, 2).await;
    let job = grab(&rig, id, &[e1.id, e2.id], "The.Office.S01.1080p").await;
    rig.store
        .settle_series_grab(
            &job,
            rig.clock.now(),
            fusenet_server::store::Settlement {
                files: vec![(e1.id, file(e1.id))],
                block: Some(BlockReason::NoVideo("S01E02".to_owned())),
                ..fusenet_server::store::Settlement::default()
            },
        )
        .await
        .unwrap();
    grab(&rig, id, &[episode(&rig, id, 1, 3).await.id], "live").await;
    rig.series
        .ask_search(SeriesTarget::Season(id, 1))
        .await
        .unwrap();
    // The file the import placed.
    let placed = rig
        .library
        .path()
        .join("The Office (2005)/Season 01/pilot.mkv");
    std::fs::create_dir_all(placed.parent().unwrap()).unwrap();
    std::fs::write(&placed, b"video").unwrap();

    for table in [
        "series",
        "episode",
        "series_grab",
        "series_grab_episode",
        "series_block",
        "series_search",
    ] {
        assert!(rig.rows(table) > 0, "{table} holds rows before");
    }
    rig.series.remove(id).await.unwrap();
    for table in [
        "series",
        "episode",
        "series_grab",
        "series_grab_episode",
        "series_block",
        "series_search",
    ] {
        assert_eq!(rig.rows(table), 0, "{table}");
    }
    assert!(rig.series.detail(id).await.unwrap().is_none());
    assert!(rig.series.list().await.unwrap().is_empty());
    assert_eq!(std::fs::read(&placed).unwrap(), b"video", "the files stay");
    assert!(matches!(
        rig.series.remove(id).await,
        Err(SeriesError::NotFound)
    ));

    // The show can be added again, as a new one.
    let again = rig.add_all(OFFICE).await;
    assert!(again.get() > id.get());
}
