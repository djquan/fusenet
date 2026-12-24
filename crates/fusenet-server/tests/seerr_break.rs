//! What a refresh from TVmaze makes of a show that Seerr asked for by its seasons.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit;

use fusenet_server::domain::{Monitor, SeasonsAsked, SeriesId, SeriesTarget};
use fusenet_server::series::Request;
use fusenet_testserver::FakeShow;
use series_kit::{DAY, OFFICE, Rig, episode, how, office};

const TVDB: u32 = 73_244;

async fn ask_for(rig: &Rig, tvdb: u32, seasons: &[u16], new_seasons: bool) -> SeriesId {
    let request = Request {
        tvdb,
        wish: how(Monitor::None).wish,
        numbering: None,
        seasons: SeasonsAsked {
            seasons: seasons.iter().copied().collect(),
            new_seasons,
            search: false,
        },
    };
    rig.series.request(request).await.unwrap().0
}

async fn read_again(rig: &Rig, id: SeriesId, show: FakeShow) {
    rig.tvmaze.set_shows(vec![show]);
    rig.series.refresh(id).await.unwrap();
}

/// An anime and a daily show go by the same rule.
#[tokio::test]
async fn an_anime_and_a_daily_show_follow_the_season_asked_for() {
    for kind in ["Animation", "Talk Show"] {
        let rig = Rig::start(Vec::new()).await;
        let now = rig.now();
        let show = || {
            FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
                .tvdb(TVDB)
                .kind(kind)
                .country(Some("JP"))
                .genres(&["Anime"])
                .episode(2024, 1, "One", Some(now - 400 * DAY))
                .episode(2025, 1, "Two", Some(now - 30 * DAY))
        };
        rig.tvmaze.set_shows(vec![show()]);
        let id = ask_for(&rig, TVDB, &[2025], false).await;
        let more = show()
            .episode(2024, 2, "Late", Some(now - 390 * DAY))
            .episode(2025, 2, "Three", Some(now - DAY))
            .episode(2026, 1, "Four", Some(now + DAY));
        read_again(&rig, id, more).await;
        let on = [
            episode(&rig, id, 2024, 2).await.monitored,
            episode(&rig, id, 2025, 2).await.monitored,
            episode(&rig, id, 2026, 1).await.monitored,
        ];
        assert_eq!(on, [false, true, false], "{kind}");
    }
}

/// A season is announced, then filled one episode at a time, with a later one before an earlier.
#[tokio::test]
async fn a_season_filled_a_few_at_a_time_is_had_whole() {
    for (seasons, new, on) in [(&[2][..], false, false), (&[2], true, true)] {
        let rig = Rig::start(Vec::new()).await;
        let now = rig.now();
        rig.tvmaze.set_shows(vec![office(now)]);
        let id = ask_for(&rig, TVDB, seasons, new).await;
        let mut show = office(now);
        for (season, number) in [(2, 5), (2, 3), (3, 2), (3, 1), (3, 3), (4, 1), (2, 4)] {
            show = show.episode(
                season,
                number,
                format!("S{season}E{number}"),
                Some(now + DAY),
            );
            read_again(&rig, id, show.clone()).await;
            let got = episode(&rig, id, season as u16, number as u16)
                .await
                .monitored;
            assert_eq!(got, season == 2 || on, "S{season}E{number} {new}");
        }
    }
}

/// The old version read `monitor_new` for each new episode, and a show from before 022 still does.
#[tokio::test]
async fn a_show_from_before_takes_new_episodes_as_it_did() {
    for (monitor, expected) in [
        (Monitor::All, true),
        (Monitor::Future, true),
        (Monitor::None, false),
    ] {
        let rig = Rig::start(Vec::new()).await;
        let now = rig.now();
        rig.tvmaze.set_shows(vec![office(now)]);
        let id = rig.series.add(OFFICE, how(monitor)).await.unwrap();
        // Off by hand: new episodes come all the same.
        rig.series
            .set_monitored(SeriesTarget::Season(id, 2), false)
            .await
            .unwrap();
        let more = office(now)
            .episode(1, 4, "The Alliance", Some(now - DAY))
            .episode(2, 3, "Grief Counseling", Some(now + 20 * DAY))
            .episode(3, 1, "Gay Witch Hunt", None);
        read_again(&rig, id, more).await;
        for (season, number) in [(1, 4), (2, 3), (3, 1)] {
            assert_eq!(episode(&rig, id, season, number).await.monitored, expected);
        }
    }
}
