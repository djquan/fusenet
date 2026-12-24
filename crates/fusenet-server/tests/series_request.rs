//! A show that is asked for by its seasons, on the service and a real fake TVmaze: which episodes that
//! TVmaze adds later are monitored, and what the store counts of each season.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit;

use fusenet_server::domain::{Monitor, SeasonsAsked, SeriesId, SeriesTarget};
use fusenet_server::series::{Request, SeriesError};
use fusenet_testserver::FakeShow;
use series_kit::{DAY, OFFICE, Rig, episode, how, office};

const TVDB: u32 = 73_244;

fn asked(seasons: &[u16], new_seasons: bool) -> SeasonsAsked {
    SeasonsAsked {
        seasons: seasons.iter().copied().collect(),
        new_seasons,
        search: false,
    }
}

async fn request(rig: &Rig, seasons: &[u16], new_seasons: bool) -> SeriesId {
    let request = Request {
        tvdb: TVDB,
        wish: how(Monitor::None).wish,
        numbering: None,
        seasons: asked(seasons, new_seasons),
    };
    rig.series.request(request).await.unwrap().0
}

/// The office with an episode more in each of its seasons, and a third season.
fn more(now: i64) -> FakeShow {
    office(now)
        .episode(1, 4, "The Alliance", Some(now - DAY))
        .episode(2, 3, "Grief Counseling", Some(now + 20 * DAY))
        .episode(3, 1, "Gay Witch Hunt", Some(now + 90 * DAY))
}

async fn monitored(rig: &Rig, id: SeriesId) -> [bool; 3] {
    let mut on = [false; 3];
    for (at, (season, number)) in [(1, 4), (2, 3), (3, 1)].into_iter().enumerate() {
        on[at] = episode(rig, id, season, number).await.monitored;
    }
    on
}

/// Without this a season that is asked for while it airs is had by half: TVmaze lists its episodes as
/// they are announced.
#[tokio::test]
async fn a_new_episode_goes_as_its_season_does_and_a_new_season_as_it_was_asked() {
    for (seasons, new_seasons, expected) in [
        (&[2][..], false, [false, true, false]),
        (&[2], true, [false, true, true]),
        (&[1], true, [true, false, true]),
    ] {
        let rig = Rig::start(Vec::new()).await;
        rig.tvmaze.set_shows(vec![office(rig.now())]);
        let id = request(&rig, seasons, new_seasons).await;
        rig.tvmaze.set_shows(vec![more(rig.now())]);
        rig.series.refresh(id).await.unwrap();
        assert_eq!(
            monitored(&rig, id).await,
            expected,
            "{seasons:?} {new_seasons}"
        );
    }
}

#[tokio::test]
async fn a_season_asked_for_of_a_show_a_person_added_brings_its_new_episodes() {
    for (monitor, expected) in [
        (Monitor::None, [false, true, false]),
        (Monitor::Future, [true, true, true]),
    ] {
        let rig = Rig::start(Vec::new()).await;
        rig.tvmaze.set_shows(vec![office(rig.now())]);
        let id = rig.series.add(OFFICE, how(monitor.clone())).await.unwrap();
        assert_eq!(request(&rig, &[2], true).await, id);
        rig.tvmaze.set_shows(vec![more(rig.now())]);
        rig.series.refresh(id).await.unwrap();
        assert_eq!(monitored(&rig, id).await, expected, "{monitor:?}");
    }
}

#[tokio::test]
async fn a_show_with_none_of_the_seasons_is_not_changed() {
    let rig = Rig::start(Vec::new()).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    let id = request(&rig, &[1], false).await;
    rig.series
        .set_monitored(SeriesTarget::Show(id), false)
        .await
        .unwrap();
    let refused = rig.series.ask_seasons(id, asked(&[7], false)).await;
    assert!(matches!(&refused, Err(SeriesError::NoSuchSeason(has)) if has == &[1, 2]));
    let said = refused.unwrap_err().to_string();
    assert!(said.ends_with("it has seasons 1 to 2."), "{said}");
    let show = rig.series.detail(id).await.unwrap().unwrap().show;
    assert!(!show.monitored);
}

#[tokio::test]
async fn a_season_counts_its_numbered_episodes_and_a_file_of_two_once() {
    let rig = Rig::start(Vec::new()).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    let id = request(&rig, &[1], false).await;
    rig.sql(|conn| {
        conn.execute(
            "UPDATE episode SET file = 'a.mkv', file_size = 1000, file_quality = '1080p WEB-DL' \
             WHERE season = 1 AND number IN (1, 2)",
            [],
        )
        .unwrap()
    });
    let show = rig.series.seasons(id).await.unwrap().unwrap();
    let counts: Vec<_> = show
        .seasons
        .iter()
        .map(|of| {
            (
                of.season,
                of.episodes,
                of.had,
                of.expected,
                of.monitored,
                of.bytes,
            )
        })
        .collect();
    assert_eq!(counts, [(1, 3, 2, 3, true, 1000), (2, 2, 0, 0, false, 0)]);
}

/// The number Seerr knows the show by stays when TVmaze leaves it out for a while.
#[tokio::test]
async fn the_thetvdb_id_stays_when_tvmaze_forgets_it() {
    let rig = Rig::start(Vec::new()).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    let id = request(&rig, &[1], false).await;
    let without = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).episode(
        1,
        1,
        "Pilot",
        Some(rig.now() - 30 * DAY),
    );
    rig.tvmaze.set_shows(vec![without]);
    rig.series.refresh(id).await.unwrap();
    let show = rig.series.detail(id).await.unwrap().unwrap().show;
    assert_eq!(show.tvdb, Some(TVDB));
}
