//! Keeping a watched show current against a real fake TVmaze: what a refresh adds, changes and
//! drops, that a refused or failed read changes nothing, and when the watcher's call
//! `refresh_due` reads which shows, on a clock the test moves.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit;

use fusenet_server::domain::{EpisodeState, Monitor, SeriesId, SeriesTarget};
use fusenet_server::series::{REFRESH_EVERY_SECS, REFRESH_PER_CALL, SeriesError, TvmazeError};
use fusenet_server::store::Refreshed;
use fusenet_testserver::{FakeShow, HttpFaults};
use series_kit::{DAY, OFFICE, Rig, at, episode, grab, how, import, office};

const HOUR: i64 = 3_600;

/// The office as `office` has it, and one episode more: season 2, number 3, three days ago.
fn office_with_one_more(now: i64) -> FakeShow {
    office(now).episode(2, 3, "Grief Counseling", Some(now - 3 * DAY))
}

fn counts(added: u32, changed: u32, removed: u32) -> Refreshed {
    Refreshed {
        added,
        changed,
        removed,
    }
}

#[tokio::test]
async fn a_refresh_that_finds_the_same_show_changes_nothing_and_says_it_was_read() {
    let rig = Rig::start(Vec::new()).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    let id = rig.add_all(OFFICE).await;
    let before = rig.series.detail(id).await.unwrap().unwrap();
    rig.clock.advance(HOUR);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(0, 0, 0));
    let after = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(after.episodes, before.episodes);
    assert_eq!(after.show.refreshed, Some(rig.clock.now()));
    assert_ne!(after.show.refreshed, before.show.refreshed);
}

/// TVmaze answers for a while that the show has no episode. What a person chose for each outlives it.
#[tokio::test]
async fn an_answer_with_no_episode_changes_nothing_of_a_show_that_has_some() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.add_all(OFFICE).await;
    let season = SeriesTarget::Season(id, 1);
    rig.series.set_monitored(season, false).await.unwrap();
    let before = rig.series.detail(id).await.unwrap().unwrap();
    let empty = FakeShow::new(OFFICE, "Somewhere", None);
    rig.tvmaze.set_shows(vec![empty]);
    rig.clock.advance(HOUR);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(0, 0, 0));
    let after = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(after.episodes, before.episodes);
    assert_eq!(after.specials, before.specials);
    assert_eq!(after.show.title, "The Office");
    assert_eq!(
        after.show.refreshed,
        Some(rig.clock.now()),
        "it is asked again as ever"
    );

    // A show that had none is as TVmaze says.
    let coming = FakeShow::new(OFFICE + 1, "To Come", None);
    rig.tvmaze.set_shows(vec![coming.clone()]);
    let id = rig.add_all(OFFICE + 1).await;
    rig.tvmaze.set_shows(vec![coming.status("Ended")]);
    rig.series.refresh(id).await.unwrap();
    let show = rig.series.detail(id).await.unwrap().unwrap().show;
    assert_eq!(show.status, "Ended");
}

#[tokio::test]
async fn a_refresh_adds_the_new_episode_monitored_when_the_show_is() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let all = rig.add_all(OFFICE).await;
    rig.tvmaze.set_shows(vec![office_with_one_more(now)]);
    assert_eq!(rig.series.refresh(all).await.unwrap(), counts(1, 0, 0));
    let new = episode(&rig, all, 2, 3).await;
    assert_eq!(new.title, "Grief Counseling");
    assert!(new.monitored);
    assert_eq!(new.state, EpisodeState::Wanted, "it aired three days ago");
    assert_eq!(
        rig.series.hunt(all).await.unwrap().wants.episodes.len(),
        4,
        "three of the first season, and this one"
    );
}

#[tokio::test]
async fn a_refresh_adds_the_new_episode_monitored_while_the_show_is_not_watched() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let all = rig.add_all(OFFICE).await;
    rig.series
        .set_monitored(SeriesTarget::Show(all), false)
        .await
        .unwrap();
    rig.tvmaze.set_shows(vec![office_with_one_more(now)]);
    rig.series.refresh(all).await.unwrap();
    let new = episode(&rig, all, 2, 3).await;
    assert!(new.monitored, "the show takes new episodes as it was added");
    assert_eq!(
        new.state,
        EpisodeState::Unmonitored,
        "the show is not watched"
    );
    rig.series
        .set_monitored(SeriesTarget::Show(all), true)
        .await
        .unwrap();
    assert_eq!(episode(&rig, all, 2, 3).await.state, EpisodeState::Wanted);
}

#[tokio::test]
async fn a_refresh_adds_the_new_episode_unmonitored_when_the_show_was_added_to_monitor_none() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let none = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.tvmaze.set_shows(vec![office_with_one_more(now)]);
    assert_eq!(rig.series.refresh(none).await.unwrap(), counts(1, 0, 0));
    let new = episode(&rig, none, 2, 3).await;
    assert!(!new.monitored);
    assert_eq!(new.state, EpisodeState::Unmonitored);

    // The show's toggle watches the show, and does not change which new episodes it takes.
    for on in [false, true] {
        rig.series
            .set_monitored(SeriesTarget::Show(none), on)
            .await
            .unwrap();
    }
    rig.tvmaze.set_shows(vec![office_with_one_more(now).episode(
        2,
        4,
        "Initiation",
        Some(now - DAY),
    )]);
    rig.series.refresh(none).await.unwrap();
    assert!(!episode(&rig, none, 2, 4).await.monitored);

    // An episode monitored by hand is wanted: the show is watched.
    let new = episode(&rig, none, 2, 4).await;
    rig.series
        .set_monitored(SeriesTarget::Episode(none, new.id), true)
        .await
        .unwrap();
    assert_eq!(episode(&rig, none, 2, 4).await.state, EpisodeState::Wanted);
}

#[tokio::test]
async fn a_refresh_takes_a_changed_title_and_air_date_and_keeps_the_folder() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.add_all(OFFICE).await;
    rig.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office (US)", Some("2005-03-24"))
            .network("NBC")
            .country(None)
            .status("Ended")
            .episode(1, 1, "Pilot (extended)", Some(now - 30 * DAY))
            .episode(1, 2, "Diversity Day", Some(now - 19 * DAY))
            .episode(1, 3, "Health Care", Some(now - 10 * DAY))
            .special(1, "Behind the Scenes", Some(now - 5 * DAY))
            .episode(2, 1, "The Dundies", Some(now + 10 * DAY))
            .episode(2, 2, "Sexual Harassment", None),
    ]);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(0, 2, 0));
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(detail.show.title, "The Office (US)");
    assert_eq!(detail.show.folder, "The Office (2005)");
    assert_eq!(
        detail.show.tvdb,
        Some(73_244),
        "TVmaze no longer says, and Seerr knows the show by it"
    );
    assert_eq!(detail.show.country, None, "nor where NBC is");
    let first = &detail.episodes;
    assert_eq!(first[0].title, "Pilot (extended)");
    assert_eq!(first[1].aired, Some(at(now - 19 * DAY)));
}

#[tokio::test]
async fn a_refresh_adds_a_new_special_with_no_number_and_drops_one_tvmaze_dropped() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.add_all(OFFICE).await;
    rig.tvmaze
        .set_shows(vec![office(now).special(2, "Gag Reel", Some(now - DAY))]);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(1, 0, 0));
    let titles = |detail: &fusenet_server::series::ShowDetail| -> Vec<(u16, String)> {
        detail
            .specials
            .iter()
            .map(|e| (e.season, e.title.clone()))
            .collect()
    };
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(
        titles(&detail),
        [
            (1, "Behind the Scenes".to_owned()),
            (2, "Gag Reel".to_owned())
        ],
        "by air date"
    );
    assert_eq!(detail.episodes.len(), 5);

    rig.tvmaze.set_shows(vec![office(now)]);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(0, 0, 1));
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    assert_eq!(titles(&detail), [(1, "Behind the Scenes".to_owned())]);
}

#[tokio::test]
async fn a_refresh_drops_an_episode_tvmaze_dropped_and_keeps_one_that_has_a_file() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.add_all(OFFICE).await;
    let early = episode(&rig, id, 2, 1).await;
    let job = grab(&rig, id, &[early.id], "The.Office.S02E01.1080p.WEB-DL-GRP").await;
    assert!(import(&rig, &job, &[early.id]).await);

    // TVmaze drops the two episodes of the second season, as it lists the rest as before.
    rig.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .episode(1, 1, "Pilot", Some(now - 30 * DAY))
            .episode(1, 2, "Diversity Day", Some(now - 20 * DAY))
            .episode(1, 3, "Health Care", Some(now - 10 * DAY))
            .special(1, "Behind the Scenes", Some(now - 5 * DAY)),
    ]);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(0, 0, 1));
    let detail = rig.series.detail(id).await.unwrap().unwrap();
    let left: Vec<(u16, u16)> = detail
        .episodes
        .iter()
        .map(|e| (e.season, e.number))
        .collect();
    assert_eq!(
        left,
        [(1, 1), (1, 2), (1, 3), (2, 1)],
        "the second episode of the second season went, and the first has a file"
    );
    assert!(matches!(
        episode(&rig, id, 2, 1).await.state,
        EpisodeState::Have(_)
    ));
}

#[tokio::test]
async fn a_refresh_that_tvmaze_refuses_changes_nothing() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.add_all(OFFICE).await;
    let before = rig.series.detail(id).await.unwrap().unwrap();
    rig.tvmaze.set_shows(vec![office_with_one_more(now)]);
    rig.clock.advance(HOUR);

    rig.tvmaze.set_faults(HttpFaults {
        too_many: 1,
        ..HttpFaults::default()
    });
    assert!(matches!(
        rig.series.refresh(id).await,
        Err(SeriesError::Tvmaze(TvmazeError::RateLimited))
    ));
    assert_eq!(rig.series.detail(id).await.unwrap().unwrap(), before);

    rig.tvmaze.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    assert!(matches!(
        rig.series.refresh(id).await,
        Err(SeriesError::Tvmaze(TvmazeError::Status(500)))
    ));
    assert_eq!(rig.series.detail(id).await.unwrap().unwrap(), before);

    rig.tvmaze.set_faults(HttpFaults::default());
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(1, 0, 0));
}

#[tokio::test]
async fn a_show_that_is_gone_from_tvmaze_or_from_the_store_is_not_found() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.add_all(OFFICE).await;
    rig.tvmaze.set_shows(Vec::new());
    assert!(matches!(
        rig.series.refresh(id).await,
        Err(SeriesError::Tvmaze(TvmazeError::NotFound))
    ));
    assert!(matches!(
        rig.series.refresh(SeriesId::new(99)).await,
        Err(SeriesError::NotFound)
    ));
    assert_eq!(
        rig.rows("episode"),
        6,
        "nothing was dropped for it, the special with no number among them"
    );
}

#[tokio::test]
async fn episodes_that_swap_numbers_are_taken_as_they_are() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    let show = |first: (u32, &str), second: (u32, &str)| {
        FakeShow::new(700, "Swapped", None)
            .episode(1, first.0, first.1, Some(now - DAY))
            .episode(1, second.0, second.1, Some(now - DAY))
    };
    rig.tvmaze.set_shows(vec![show((1, "A"), (2, "B"))]);
    let id = rig.add_all(700).await;
    rig.tvmaze.set_shows(vec![show((2, "A"), (1, "B"))]);
    assert_eq!(rig.series.refresh(id).await.unwrap(), counts(0, 2, 0));
    assert_eq!(episode(&rig, id, 1, 1).await.title, "B");
    assert_eq!(episode(&rig, id, 1, 2).await.title, "A");
}

// ---------------------------------------------------------------------------------------------
// refresh_due

/// `count` shows with TVmaze's ids 800 and up, one episode each, added an hour apart.
async fn watched(rig: &Rig, count: u32) -> Vec<SeriesId> {
    let now = rig.now();
    rig.tvmaze.set_shows(
        (0..count)
            .map(|n| {
                FakeShow::new(800 + n, format!("Show {n}"), None).episode(
                    1,
                    1,
                    "Pilot",
                    Some(now - DAY),
                )
            })
            .collect(),
    );
    let mut ids = Vec::new();
    for n in 0..count {
        ids.push(rig.series.add(800 + n, how(Monitor::None)).await.unwrap());
        rig.clock.advance(HOUR);
    }
    ids
}

#[tokio::test]
async fn the_shows_read_twelve_hours_ago_or_more_are_read_again_and_no_others() {
    let rig = Rig::start(Vec::new()).await;
    let ids = watched(&rig, 1).await;
    let asked = rig.tvmaze.requests().len();
    // The show was read one hour (the step of `watched`) before the clock stands.
    let read_at = rig.now() - HOUR;

    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert!(report.refreshed.is_empty() && report.failed.is_empty());
    rig.clock.advance(REFRESH_EVERY_SECS - HOUR - 1);
    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert!(
        report.refreshed.is_empty(),
        "one second short of twelve hours"
    );
    assert_eq!(
        rig.tvmaze.requests().len(),
        asked,
        "and TVmaze was not asked"
    );

    rig.clock.advance(1);
    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(report.refreshed, [(ids[0], counts(0, 0, 0))]);
    assert!(report.failed.is_empty());
    assert_eq!(
        rig.tvmaze.requests().len(),
        asked + 3,
        "the show, its episodes and its other titles"
    );
    assert_eq!(
        rig.series
            .detail(ids[0])
            .await
            .unwrap()
            .unwrap()
            .show
            .refreshed,
        Some(rig.clock.now())
    );
    assert_eq!(
        read_at + REFRESH_EVERY_SECS,
        rig.now(),
        "exactly twelve hours"
    );

    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert!(report.refreshed.is_empty(), "it was just read");
    assert_eq!(rig.tvmaze.requests().len(), asked + 3);
}

#[tokio::test]
async fn one_call_reads_at_most_three_shows_the_least_recently_read_first() {
    let rig = Rig::start(Vec::new()).await;
    let ids = watched(&rig, 5).await;
    rig.clock.advance(REFRESH_EVERY_SECS);
    let asked = rig.tvmaze.requests().len();

    let first = rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(REFRESH_PER_CALL, 3);
    assert_eq!(
        first
            .refreshed
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        ids[..3],
        "in the order they were read last"
    );
    assert_eq!(
        rig.tvmaze.requests().len(),
        asked + 9,
        "three calls a show: two steps in a row stay under TVmaze's 20 calls in 10 seconds"
    );

    let second = rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(
        second
            .refreshed
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        ids[3..]
    );
    let third = rig.series.refresh_due(rig.clock.now()).await;
    assert!(third.refreshed.is_empty());
}

#[tokio::test]
async fn a_failure_that_says_tvmaze_is_down_stops_the_call_and_the_show_waits_fifteen_minutes() {
    let rig = Rig::start(Vec::new()).await;
    let ids = watched(&rig, 3).await;
    rig.clock.advance(REFRESH_EVERY_SECS);
    let asked = rig.tvmaze.requests().len();

    rig.tvmaze.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert!(report.refreshed.is_empty());
    assert_eq!(report.failed.len(), 1, "the call stopped at the first");
    assert_eq!(report.failed[0].0, ids[0]);
    assert!(matches!(
        report.failed[0].1,
        SeriesError::Tvmaze(TvmazeError::Status(500))
    ));
    assert_eq!(rig.tvmaze.requests().len(), asked + 1);

    // TVmaze is back. The show that failed is left alone for fifteen minutes; the others are read.
    rig.tvmaze.set_faults(HttpFaults::default());
    rig.clock.advance(14 * 60);
    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(
        report
            .refreshed
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        ids[1..]
    );
    rig.clock.advance(60);
    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(
        report
            .refreshed
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        ids[..1],
        "after fifteen minutes it is read"
    );
}

#[tokio::test]
async fn a_show_tvmaze_no_longer_knows_does_not_stop_the_others_from_being_read() {
    let rig = Rig::start(Vec::new()).await;
    let ids = watched(&rig, 3).await;
    let now = rig.now();
    rig.tvmaze.set_shows(
        [800, 802]
            .into_iter()
            .map(|id| {
                FakeShow::new(id, format!("Show {id}"), None).episode(
                    1,
                    1,
                    "Pilot",
                    Some(now - DAY),
                )
            })
            .collect(),
    );
    rig.clock.advance(REFRESH_EVERY_SECS);
    let report = rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(
        report
            .refreshed
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [ids[0], ids[2]]
    );
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, ids[1]);
    assert!(matches!(
        report.failed[0].1,
        SeriesError::Tvmaze(TvmazeError::NotFound)
    ));
}
