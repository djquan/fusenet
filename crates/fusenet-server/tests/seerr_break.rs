//! What a refresh from TVmaze makes of a show that Seerr asked for by its seasons.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit;

use fusenet_server::domain::{Monitor, SeasonsAsked, SeriesId, SeriesTarget};
use fusenet_server::series::{Request, SeriesError};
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

/// TVmaze gives the number of one show to another that is asked for by it.
#[tokio::test]
async fn a_number_that_moved_to_another_show_finds_that_one() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    let bare = |id, name: &str| {
        FakeShow::new(id, name, Some("2005-03-24")).episode(1, 1, "Pilot", Some(now - 30 * DAY))
    };
    rig.tvmaze
        .set_shows(vec![bare(OFFICE, "The Office").tvdb(TVDB)]);
    let old = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.tvmaze.set_shows(vec![
        bare(OFFICE, "The Office"),
        bare(901, "The Office UK").tvdb(TVDB),
    ]);
    rig.series.refresh(old).await.unwrap();
    let asked = ask_for(&rig, TVDB, &[1], false).await;
    let show = rig.series.detail(asked).await.unwrap().unwrap().show;
    assert_eq!(show.title, "The Office UK");
    assert!(!episode(&rig, old, 1, 1).await.monitored);
}

/// Both are watched, so two shows have one number.
#[tokio::test]
async fn of_two_shows_with_one_number_the_one_tvmaze_gives_it_to_is_found() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    let bare = |id, name: &str| {
        FakeShow::new(id, name, Some("2005-03-24")).episode(1, 1, "Pilot", Some(now - 30 * DAY))
    };
    rig.tvmaze
        .set_shows(vec![bare(OFFICE, "The Office").tvdb(TVDB)]);
    let old = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.tvmaze.set_shows(vec![
        bare(OFFICE, "The Office"),
        bare(901, "The Office UK").tvdb(TVDB),
    ]);
    rig.series.refresh(old).await.unwrap();
    let new = rig.series.add(901, how(Monitor::None)).await.unwrap();
    assert_eq!(ask_for(&rig, TVDB, &[1], false).await, new);
}

/// Seerr says "Monitor New Seasons: None", and the person who followed the show had stopped it.
#[tokio::test]
async fn a_stopped_show_comes_back_without_the_seasons_that_start_later() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.series.add(OFFICE, how(Monitor::All)).await.unwrap();
    rig.series
        .set_monitored(SeriesTarget::Show(id), false)
        .await
        .unwrap();
    ask_for(&rig, TVDB, &[1], false).await;
    let more = office(now).episode(3, 1, "Gay Witch Hunt", Some(now + 90 * DAY));
    read_again(&rig, id, more).await;
    assert!(
        !episode(&rig, id, 3, 1).await.monitored,
        "season 1 was asked for, and no other"
    );
}

/// The show was added to follow nothing new, and one episode was picked by hand.
#[tokio::test]
async fn a_request_for_one_season_does_not_follow_another_a_person_picked_from() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    let picked = episode(&rig, id, 2, 2).await.id;
    rig.series
        .set_monitored(SeriesTarget::Episode(id, picked), true)
        .await
        .unwrap();
    ask_for(&rig, TVDB, &[1], false).await;
    let more = office(now).episode(2, 3, "Grief Counseling", Some(now + 20 * DAY));
    read_again(&rig, id, more).await;
    assert!(
        !episode(&rig, id, 2, 3).await.monitored,
        "nobody asked for season 2 or its new episodes"
    );
}

/// The placeholder of an announced season goes and comes back.
#[tokio::test]
async fn a_season_asked_for_that_tvmaze_drops_for_a_while_is_still_asked_for() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = ask_for(&rig, TVDB, &[2], false).await;
    let first = || {
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(now - 30 * DAY))
    };
    read_again(&rig, id, first()).await;
    read_again(
        &rig,
        id,
        first().episode(2, 1, "The Dundies", Some(now + 10 * DAY)),
    )
    .await;
    assert!(episode(&rig, id, 2, 1).await.monitored);
}

/// A version that let two shows have one number left them so.
#[tokio::test]
async fn of_two_shows_that_still_have_one_number_neither_is_touched() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    let bare = |id, name: &str| {
        FakeShow::new(id, name, Some("2005-03-24")).episode(1, 1, "Pilot", Some(now - 30 * DAY))
    };
    rig.tvmaze.set_shows(vec![
        bare(OFFICE, "The Office").tvdb(TVDB),
        bare(901, "The Office UK"),
    ]);
    for id in [OFFICE, 901] {
        rig.series.add(id, how(Monitor::None)).await.unwrap();
    }
    rig.sql(|db| {
        db.execute("UPDATE series SET tvdb = ?1", [TVDB]).unwrap();
    });
    let request = Request {
        tvdb: TVDB,
        wish: how(Monitor::None).wish,
        numbering: None,
        seasons: SeasonsAsked {
            seasons: [1].into(),
            new_seasons: true,
            search: false,
        },
    };
    let said = rig.series.request(request).await.unwrap_err().to_string();
    assert!(said.contains("The Office and The Office UK"), "{said}");
    assert_eq!(rig.rows("episode WHERE monitored = 1"), 0);
}

/// "None" was asked of a stopped show in the test above. With "All" it takes the later seasons, whole.
#[tokio::test]
async fn a_stopped_show_comes_back_with_the_seasons_that_start_later_when_they_are_asked_for() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.series
        .set_monitored(SeriesTarget::Show(id), false)
        .await
        .unwrap();
    ask_for(&rig, TVDB, &[1], true).await;
    let mut show = office(now);
    for (season, number, on) in [(3, 1, true), (3, 2, true), (2, 3, false)] {
        show = show.episode(season, number, "New", Some(now + 90 * DAY));
        read_again(&rig, id, show.clone()).await;
        let got = episode(&rig, id, season as u16, number as u16).await;
        assert_eq!(got.monitored, on, "S{season}E{number}");
    }
}

/// A person turned off a season that was asked for. TVmaze drops it and lists it again: it stays off.
#[tokio::test]
async fn a_season_a_person_turned_off_is_asked_for_no_more() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = ask_for(&rig, TVDB, &[1, 2], false).await;
    rig.series
        .set_monitored(SeriesTarget::Season(id, 2), false)
        .await
        .unwrap();
    let first = || {
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(now - 30 * DAY))
    };
    read_again(&rig, id, first()).await;
    read_again(&rig, id, first().episode(2, 1, "The Dundies", None)).await;
    assert!(!episode(&rig, id, 2, 1).await.monitored);
}

fn one_episode(now: i64, id: u32, name: &str) -> FakeShow {
    FakeShow::new(id, name, Some("2005-03-24")).episode(1, 1, "Pilot", Some(now - 30 * DAY))
}

/// TVmaze says no number of the show any more: it is asked who has it, and when it cannot be, nothing
/// is changed.
#[tokio::test]
async fn a_number_tvmaze_forgot_is_not_used_while_tvmaze_is_down() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze
        .set_shows(vec![one_episode(now, OFFICE, "Forgotten").tvdb(TVDB)]);
    let old = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.tvmaze
        .set_shows(vec![one_episode(now, OFFICE, "Forgotten")]);
    rig.series.refresh(old).await.unwrap();
    rig.tvmaze.set_faults(fusenet_testserver::HttpFaults {
        error: true,
        ..Default::default()
    });
    let said = rig.series.by_tvdb(TVDB).await.unwrap_err();
    assert!(matches!(said, SeriesError::Tvmaze(_)), "{said}");
    assert!(!episode(&rig, old, 1, 1).await.monitored);
    rig.tvmaze
        .set_faults(fusenet_testserver::HttpFaults::default());
    assert_eq!(
        ask_for(&rig, TVDB, &[1], false).await,
        old,
        "nobody else has it"
    );
}

/// The two entries of a show that TVmaze had twice were made one: the watched one is no more.
#[tokio::test]
async fn a_number_of_a_show_that_tvmaze_dropped_finds_the_one_that_has_it_now() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze
        .set_shows(vec![one_episode(now, OFFICE, "Dropped").tvdb(TVDB)]);
    let old = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.tvmaze
        .set_shows(vec![one_episode(now, 901, "Kept").tvdb(TVDB)]);
    rig.series.refresh(old).await.unwrap_err();
    let asked = ask_for(&rig, TVDB, &[1], false).await;
    let show = rig.series.detail(asked).await.unwrap().unwrap().show;
    assert_eq!(show.title, "Kept");
}

/// TVmaze emptied the entry of the watched show and gave its number to another.
#[tokio::test]
async fn a_number_of_a_show_that_tvmaze_emptied_finds_the_one_that_has_it_now() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze
        .set_shows(vec![one_episode(now, OFFICE, "Emptied").tvdb(TVDB)]);
    let old = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    rig.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "Emptied", Some("2005-03-24")),
        one_episode(now, 901, "Kept").tvdb(TVDB),
    ]);
    rig.series.refresh(old).await.unwrap();
    let asked = ask_for(&rig, TVDB, &[1], false).await;
    let show = rig.series.detail(asked).await.unwrap().unwrap().show;
    assert_eq!(show.title, "Kept");
}

/// The season is turned off by mistake and on again.
#[tokio::test]
async fn an_asked_season_turned_off_and_on_again_brings_its_new_episodes() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = ask_for(&rig, TVDB, &[2], false).await;
    for on in [false, true] {
        rig.series
            .set_monitored(SeriesTarget::Season(id, 2), on)
            .await
            .unwrap();
    }
    let more = office(now).episode(2, 3, "Grief Counseling", Some(now + 20 * DAY));
    read_again(&rig, id, more).await;
    assert!(episode(&rig, id, 2, 3).await.monitored);
}

/// The show follows every new episode, whatever else is off. A request takes nothing of that.
#[tokio::test]
async fn a_request_does_not_stop_the_new_episodes_of_a_show_that_takes_them_all() {
    for asked in [false, true] {
        let rig = Rig::start(Vec::new()).await;
        let now = rig.now();
        rig.tvmaze.set_shows(vec![office(now)]);
        let id = rig.series.add(OFFICE, how(Monitor::All)).await.unwrap();
        if asked {
            ask_for(&rig, TVDB, &[2], false).await;
        }
        let last = episode(&rig, id, 2, 2).await.id;
        rig.series
            .set_monitored(SeriesTarget::Episode(id, last), false)
            .await
            .unwrap();
        let more = office(now).episode(2, 3, "Grief Counseling", Some(now + 20 * DAY));
        read_again(&rig, id, more).await;
        assert!(episode(&rig, id, 2, 3).await.monitored, "asked: {asked}");
    }
}

/// TVmaze keeps the id of an episode that it moves (the fake gives ids by position in the list).
#[tokio::test]
async fn renumbered_episodes_keep_what_was_asked_and_their_season_brings_its_new_ones() {
    for (places, more, expected) in [
        // C and D swap.
        (
            [(1, 1), (1, 2), (2, 2), (2, 1)],
            (2, 3),
            "1x1A0 1x2B0 2x1D1 2x2C1 2x3New1",
        ),
        // C goes to season 1, which nobody asked for.
        (
            [(1, 1), (1, 2), (1, 3), (2, 1)],
            (1, 4),
            "1x1A0 1x2B0 1x3C1 1x4New0 2x1D1",
        ),
        // Season 2 is counted from 11.
        (
            [(1, 1), (1, 2), (2, 11), (2, 12)],
            (2, 13),
            "1x1A0 1x2B0 2x11C1 2x12D1 2x13New1",
        ),
        // B goes to the end of season 2, which was asked for.
        (
            [(1, 1), (2, 3), (2, 1), (2, 2)],
            (2, 4),
            "1x1A0 2x1C1 2x2D1 2x3B1 2x4New1",
        ),
    ] {
        let rig = Rig::start(Vec::new()).await;
        let now = rig.now();
        let show = |places: [(u32, u32); 4]| {
            let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
            let named = places.into_iter().zip(["A", "B", "C", "D"]);
            named.fold(show, |show, ((season, number), title)| {
                show.episode(season, number, title, Some(now - 30 * DAY))
            })
        };
        rig.tvmaze
            .set_shows(vec![show([(1, 1), (1, 2), (2, 1), (2, 2)])]);
        let id = ask_for(&rig, TVDB, &[2], false).await;
        read_again(&rig, id, show(places)).await;
        read_again(&rig, id, show(places).episode(more.0, more.1, "New", None)).await;
        let is: String = rig.sql(|db| {
            db.query_row(
                "SELECT group_concat(season || 'x' || number || title || monitored, ' ' \
                 ORDER BY season, number) FROM episode",
                [],
                |row| row.get(0),
            )
            .unwrap()
        });
        assert_eq!(is, expected);
    }
}

/// TVmaze starts a new season by moving the last episode of an earlier one, keeping its id.
#[tokio::test]
async fn a_later_season_can_start_with_a_renumbered_episode() {
    for (follow, special) in [(true, true), (true, false), (false, true), (false, false)] {
        let rig = Rig::start(Vec::new()).await;
        let show = || {
            FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
                .tvdb(TVDB)
                .episode(1, 1, "One", None)
                .episode(2, 1, "Two", None)
        };
        let before = if special {
            show().special(3, "Three", None)
        } else {
            show().episode(2, 2, "Three", None)
        };
        rig.tvmaze.set_shows(vec![before]);
        let id = ask_for(&rig, TVDB, &[1], follow).await;
        let later = show().episode(3, 1, "Three", None);
        read_again(&rig, id, later.clone()).await;
        let first = episode(&rig, id, 3, 1).await;
        read_again(&rig, id, later.episode(3, 2, "Four", None)).await;
        let second = episode(&rig, id, 3, 2).await;
        assert_eq!([first.monitored, second.monitored], [follow; 2]);
        assert!(!episode(&rig, id, 2, 1).await.monitored);
    }
}

/// By hand too, a whole season that is turned on is wanted, and single episodes say nothing of theirs.
#[tokio::test]
async fn a_season_a_person_turns_on_brings_its_new_episodes_and_a_picked_episode_does_not() {
    let rig = Rig::start(Vec::new()).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![office(now)]);
    let id = rig.series.add(OFFICE, how(Monitor::None)).await.unwrap();
    let picked = episode(&rig, id, 1, 3).await.id;
    for (target, on) in [
        (SeriesTarget::Episode(id, picked), true),
        (SeriesTarget::Season(id, 2), true),
    ] {
        rig.series.set_monitored(target, on).await.unwrap();
    }
    let last = episode(&rig, id, 2, 2).await.id;
    rig.series
        .set_monitored(SeriesTarget::Episode(id, last), false)
        .await
        .unwrap();
    let more = office(now)
        .episode(1, 4, "The Alliance", Some(now - DAY))
        .episode(2, 3, "Grief Counseling", Some(now + 20 * DAY));
    read_again(&rig, id, more).await;
    assert!(!episode(&rig, id, 1, 4).await.monitored);
    assert!(episode(&rig, id, 2, 3).await.monitored);
    assert!(!episode(&rig, id, 2, 2).await.monitored, "he turned it off");
}
