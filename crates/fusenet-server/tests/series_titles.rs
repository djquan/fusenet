//! The other titles of a show, from TVmaze and a person to the releases that have them: what is kept
//! over a refresh, what the indexers are asked, and which show a title is of when two could have it.
//! Everything is real, as in `series_watch.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit::{self, DAY, Rig, how};
use crate::series_numbering::{anime, asked, have, import, posted, search, spec};
use crate::series_watch_kit::{SearchRow, World};

use fusenet_server::domain::{Monitor, SeriesId, TitleSource};
use fusenet_server::series::{REFRESH_EVERY_SECS, SeriesError, Standing};
use fusenet_testserver::{FakeShow, HttpFaults, Release};
use fusenet_tv::choose::ResolutionFilter;

const FRIEREN: u32 = 699;
const FRIEREN_TVDB: u32 = 424_536;
const OTHER: u32 = 801;
const OTHER_TVDB: u32 = 900_100;

const JAPANESE: &str = "Sousou no Frieren";
const GERMAN: &str = "Frieren: Nach dem Ende der Reise";

/// The anime with no title but its own.
fn plain(now: i64) -> FakeShow {
    FakeShow::new(FRIEREN, "Frieren: Beyond Journey's End", Some("2023-09-29"))
        .tvdb(FRIEREN_TVDB)
        .country(Some("JP"))
        .network("NTV")
        .genres(&["Anime"])
        .episode(1, 1, "Journey", Some(now - 40 * DAY))
        .episode(1, 2, "Magic", Some(now - 33 * DAY))
        .episode(2, 1, "Return", Some(now - 9 * DAY))
}

/// With what TVmaze lists for it.
fn frieren(now: i64) -> FakeShow {
    plain(now)
        .title(JAPANESE, Some("JP"))
        .title("Фрірен, що проводжає в останню путь", Some("UA"))
        .title(GERMAN, Some("DE"))
        .title("SnF", None)
        .title("Sousou no Frieren 2nd Season", Some("JP"))
}

/// A drama by seasons.
fn drama(now: i64, name: &str) -> FakeShow {
    FakeShow::new(OTHER, name, Some("2020-01-06"))
        .tvdb(OTHER_TVDB)
        .episode(1, 1, "One", Some(now - 9 * DAY))
        .episode(1, 2, "Two", Some(now - 2 * DAY))
}

/// The titles the page of the show lists.
async fn listed(series: &fusenet_server::series::Series, id: SeriesId) -> Vec<String> {
    let titles = series.titles(id).await.unwrap().into_iter();
    titles.map(|title| title.title).collect()
}

fn titles_fail(rig: &Rig, fail: bool) {
    rig.tvmaze.set_faults(HttpFaults {
        error: fail,
        only: "/akas",
        ..HttpFaults::default()
    });
}

// ---------------------------------------------------------------------------------------------
// Where they come from and how long they stay

#[tokio::test]
async fn a_show_is_added_with_the_titles_tvmaze_lists_and_each_says_when_it_counts() {
    let rig = Rig::start(vec![]).await;
    rig.tvmaze.set_shows(vec![frieren(rig.now())]);
    let id = rig.series.add(FRIEREN, how(Monitor::None)).await.unwrap();
    let titles = rig.series.titles(id).await.unwrap();
    let read: Vec<_> = titles
        .iter()
        .map(|title| (title.title.as_str(), title.standing))
        .collect();
    assert_eq!(
        read,
        [
            (JAPANESE, Standing::Alone),
            ("Фрірен, що проводжає в останню путь", Standing::Alone),
            (GERMAN, Standing::Alone),
            ("SnF", Standing::WithId),
            ("Sousou no Frieren 2nd Season", Standing::Never),
        ]
    );
    assert!(
        titles
            .iter()
            .all(|title| title.source == TitleSource::Tvmaze)
    );
    let hunt = rig.series.hunt(id).await.unwrap();
    assert_eq!(hunt.other_titles, [JAPANESE], "what an indexer is asked by");
    assert_eq!(
        rig.series
            .titles(SeriesId::new(99))
            .await
            .unwrap_err()
            .to_string(),
        SeriesError::NotFound.to_string()
    );
}

#[tokio::test]
async fn an_add_does_not_need_the_titles_and_they_are_read_a_quarter_of_an_hour_later() {
    let rig = Rig::start(vec![]).await;
    rig.tvmaze.set_shows(vec![frieren(rig.now())]);
    titles_fail(&rig, true);
    let id = rig.series.add(FRIEREN, how(Monitor::None)).await.unwrap();
    assert_eq!(listed(&rig.series, id).await, [""; 0]);
    let asked = rig.tvmaze.requests().len();
    assert_eq!(asked, 3);

    rig.clock.advance(14 * 60);
    assert!(
        rig.series
            .refresh_due(rig.clock.now())
            .await
            .refreshed
            .is_empty()
    );
    rig.clock.advance(60);
    assert_eq!(
        rig.series
            .refresh_due(rig.clock.now())
            .await
            .refreshed
            .len(),
        1
    );
    assert_eq!(
        rig.tvmaze.requests().len(),
        asked + 3,
        "and they fail again"
    );
    assert!(
        rig.series
            .refresh_due(rig.clock.now())
            .await
            .refreshed
            .is_empty()
    );

    titles_fail(&rig, false);
    rig.clock.advance(15 * 60);
    rig.series.refresh_due(rig.clock.now()).await;
    assert_eq!(listed(&rig.series, id).await.len(), 5);
    rig.clock.advance(15 * 60);
    assert!(
        rig.series
            .refresh_due(rig.clock.now())
            .await
            .refreshed
            .is_empty(),
        "until the next one is due"
    );

    // A refresh that does not get them keeps those there are.
    titles_fail(&rig, true);
    rig.series.refresh(id).await.unwrap();
    assert_eq!(listed(&rig.series, id).await.len(), 5);
    // And the wait for a show that is removed ends.
    rig.series.remove(id).await.unwrap();
    rig.clock.advance(15 * 60);
    assert_eq!(
        rig.series.refresh_due(rig.clock.now()).await.failed.len(),
        1
    );
    rig.clock.advance(15 * 60);
    assert!(
        rig.series
            .refresh_due(rig.clock.now())
            .await
            .failed
            .is_empty()
    );
}

#[tokio::test]
async fn a_refresh_follows_tvmaze_and_leaves_what_a_person_added_or_took_away() {
    let rig = Rig::start(vec![]).await;
    let now = rig.now();
    rig.tvmaze.set_shows(vec![
        plain(now)
            .title(JAPANESE, Some("JP"))
            .title(GERMAN, Some("DE")),
    ]);
    let id = rig.series.add(FRIEREN, how(Monitor::None)).await.unwrap();
    let series = &rig.series;
    series
        .add_title(id, "  Frieren   the Slayer ")
        .await
        .unwrap();
    series
        .add_title(id, "Frieren at the Funeral")
        .await
        .unwrap();
    // One that TVmaze lists too, written in another way, is the person's from then on.
    series.add_title(id, "sousou.no.FRIEREN").await.unwrap();
    // The show's own is there already.
    series
        .add_title(id, "Frieren Beyond Journeys End")
        .await
        .unwrap();
    assert_eq!(
        listed(series, id).await,
        [
            "sousou.no.FRIEREN",
            GERMAN,
            "Frieren the Slayer",
            "Frieren at the Funeral"
        ]
    );
    let titles = series.titles(id).await.unwrap();
    let id_of = |title: &str| titles.iter().find(|of| of.title == title).unwrap().id;
    series.remove_title(id, id_of(GERMAN)).await.unwrap();
    series
        .remove_title(id, id_of("Frieren at the Funeral"))
        .await
        .unwrap();

    // TVmaze lists every one of them now but the Japanese one, and a new one.
    rig.tvmaze.set_shows(vec![
        plain(now)
            .title(GERMAN, Some("DE"))
            .title("Frieren at the Funeral", Some("GB"))
            .title("Frieren Remembers", None),
    ]);
    series.refresh(id).await.unwrap();
    let kept = [
        "sousou.no.FRIEREN",
        "Frieren the Slayer",
        "Frieren Remembers",
    ];
    assert_eq!(listed(series, id).await, kept);
    series.refresh(id).await.unwrap();
    assert_eq!(listed(series, id).await, kept);
    // What a person takes back is there again, and what TVmaze drops is gone.
    series.add_title(id, GERMAN).await.unwrap();
    rig.tvmaze.set_shows(vec![plain(now)]);
    series.refresh(id).await.unwrap();
    assert_eq!(
        listed(series, id).await,
        ["sousou.no.FRIEREN", GERMAN, "Frieren the Slayer"]
    );

    for wrong in ["", "  ", "?!", &"x".repeat(400)] {
        assert!(
            matches!(
                series.add_title(id, wrong).await,
                Err(SeriesError::NotATitle)
            ),
            "{wrong:?}"
        );
    }
    let nobody = SeriesId::new(99);
    assert!(matches!(
        series.add_title(nobody, GERMAN).await,
        Err(SeriesError::NotFound)
    ));
    assert!(matches!(
        series.remove_title(nobody, id_of(GERMAN)).await,
        Err(SeriesError::NotFound)
    ));
    series.remove(id).await.unwrap();
    assert_eq!(rig.rows("series_title"), 0);
}

/// A show from before this version has none until it is read as it always is, and what it has is not
/// fetched again because of them.
#[tokio::test]
async fn a_show_that_is_here_gets_its_titles_at_its_next_refresh_and_nothing_it_has_is_fetched_again()
 {
    let mut w = World::start(spec()).await;
    let now = w.now();
    w.tvmaze.set_shows(vec![plain(now)]);
    let id = w.add(FRIEREN, ResolutionFilter::Any, Monitor::All).await;
    for (season, number) in [(1, 1), (1, 2), (2, 1)] {
        w.have(id, season, number).await;
    }
    w.step().await;
    let searches: Vec<SearchRow> = w.searches(id);
    w.tvmaze.set_shows(vec![frieren(now)]);
    w.indexer.set_releases(vec![
        anime(&w, "[Fuse] Sousou no Frieren - 01 (2160p)", 0),
        anime(&w, "[Fuse] Sousou no Frieren - 03v2 (2160p)", 0),
    ]);
    w.advance(REFRESH_EVERY_SECS);
    let read = w.tvmaze.requests().len();
    w.step().await;
    assert_eq!(w.tvmaze.requests().len(), read + 3);
    assert_eq!(listed(w.app.series(), id).await.len(), 5);
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.live_titles().await, [""; 0]);
    assert_eq!(w.searches(id), searches, "and nothing is searched for");
}

// ---------------------------------------------------------------------------------------------
// What they find, and what that costs an indexer

#[tokio::test]
async fn an_anime_is_found_by_its_japanese_title_after_its_own_found_nothing() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![frieren(w.now())]);
    let id = w.add(FRIEREN, ResolutionFilter::Any, Monitor::None).await;
    let title = "[SubsFuse] Sousou no Frieren - 03 (1080p) [ABCD1234]";
    w.indexer.set_releases(vec![
        anime(&w, title, 0),
        anime(
            &w,
            "[SubsFuse] Sousou no Frieren 2nd Season - 03 (2160p)",
            1,
        ),
        anime(&w, "[SubsFuse] SnF - 03 (2160p)", 1),
    ]);
    search(&w, id, 2, 1).await;
    w.step().await;
    assert_eq!(
        asked(&w),
        [
            "search cat=5070 q=Frieren Beyond Journeys End 03",
            "search cat=5070 q=Sousou no Frieren 03",
        ]
    );
    assert_eq!(w.live_titles().await, [title]);
    import(&mut w).await;
    assert!(have(&w, id, 2, 1).await);
    assert_eq!(
        w.library_files(),
        [
            "Frieren: Beyond Journey's End (2023)/Season 02/Frieren: Beyond Journey's End (2023) - S02E01 - Return [1080p].mkv"
        ],
        "it is filed under its own title"
    );
}

/// The show whose releases have its own title costs the one request it did, and one that is in none
/// of them one more for its other title.
#[tokio::test]
async fn a_search_asks_by_another_title_only_when_the_ones_before_found_nothing() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![frieren(w.now())]);
    let id = w.add(FRIEREN, ResolutionFilter::Any, Monitor::None).await;
    let own = "[SubsFuse] Frieren Beyond Journeys End - 03 (1080p)";
    w.indexer.set_releases(vec![anime(&w, own, 0)]);
    search(&w, id, 2, 1).await;
    w.step().await;
    assert_eq!(asked(&w).len(), 1);
    assert_eq!(w.live_titles().await, [own]);

    search(&w, id, 1, 1).await;
    w.step().await;
    assert_eq!(
        asked(&w)[1..],
        [
            "search cat=5070 q=Frieren Beyond Journeys End 01".to_owned(),
            "search cat=5070 q=Sousou no Frieren 01".to_owned(),
            format!("tvsearch cat=5000 tvdbid={FRIEREN_TVDB} season=1 ep=1"),
        ]
    );
}

#[tokio::test]
async fn the_feed_gives_a_show_of_any_numbering_the_releases_that_have_another_title() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    let day = "2024-01-15";
    let desk = FakeShow::new(OTHER, "Late Desk", Some("1996-07-22"))
        .kind("Talk Show")
        .title("The Desk with Someone", None)
        .episode(1, 1, "Guest", Some(now - 2 * DAY))
        .on(day);
    let harbour = FakeShow::new(OTHER + 1, "Harbour", Some("2020-01-06"))
        .title("Port of Calls", None)
        .episode(1, 1, "One", Some(now - 2 * DAY));
    w.tvmaze.set_shows(vec![frieren(now), desk, harbour]);
    let mut ids = Vec::new();
    for tvmaze in [FRIEREN, OTHER, OTHER + 1] {
        ids.push(w.add_all(tvmaze).await);
    }
    let releases = [
        "[Fuse] Sousou no Frieren - 03 (1080p)",
        "The.Desk.with.Someone.2024.01.15.1080p.WEB.h264-FUSE",
        "Port.of.Calls.S01E01.1080p.WEB.h264-FUSE",
    ];
    w.indexer.set_releases(
        (0..)
            .zip(releases)
            .map(|(file, title)| posted(&w, title, file))
            .collect(),
    );
    w.step().await;
    let mut titles = w.live_titles().await;
    titles.sort();
    let mut expected = releases;
    expected.sort_unstable();
    assert_eq!(titles, expected);
    import(&mut w).await;
    for (id, season) in [(ids[0], 2), (ids[1], 1), (ids[2], 1)] {
        assert!(have(&w, id, season, 1).await);
    }
}

#[tokio::test]
async fn replace_takes_a_release_under_another_title() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![frieren(w.now())]);
    let id = w.add(FRIEREN, ResolutionFilter::Any, Monitor::None).await;
    let first = "[Fuse] Frieren Beyond Journeys End - 03 (1080p)";
    w.indexer.set_releases(vec![anime(&w, first, 0)]);
    search(&w, id, 2, 1).await;
    w.step().await;
    import(&mut w).await;
    let another = "[Other] Sousou no Frieren - 03 (1080p)";
    w.indexer
        .set_releases(vec![anime(&w, first, 0), anime(&w, another, 1)]);
    w.advance(11 * 60);
    let episode = w.episode(id, 2, 1).await.id;
    w.app.series().replace(id, episode).await.unwrap();
    w.step().await;
    assert_eq!(w.live_titles().await, [another]);
}

#[tokio::test]
async fn a_title_a_person_adds_is_asked_by_first_and_one_they_remove_finds_nothing() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![frieren(w.now())]);
    let id = w.add(FRIEREN, ResolutionFilter::Any, Monitor::None).await;
    let series = w.app.series().clone();
    let japanese = series.titles(id).await.unwrap()[0].id;
    series.remove_title(id, japanese).await.unwrap();
    series.add_title(id, "Funeral Frieren").await.unwrap();
    w.indexer.set_releases(vec![
        anime(&w, "[Fuse] Sousou no Frieren - 03 (2160p)", 1),
        anime(&w, "[Fuse] Funeral Frieren - 03 (1080p)", 0),
    ]);
    search(&w, id, 2, 1).await;
    w.step().await;
    assert_eq!(asked(&w)[1], "search cat=5070 q=Funeral Frieren 03");
    assert_eq!(
        w.live_titles().await,
        ["[Fuse] Funeral Frieren - 03 (1080p)"]
    );
}

// ---------------------------------------------------------------------------------------------
// The wrong show

fn with_id(mut release: Release, tvdb: u32) -> Release {
    release.item.ids.tvdb = Some(tvdb);
    release
}

/// Two watched shows that have a title in common: a release of it is neither's, from the feed and
/// from a search, until its id says whose it is or one of them has it no more.
#[tokio::test]
async fn a_title_that_two_watched_shows_have_is_neithers_without_an_id() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    let other = drama(now, "The Mage").title(JAPANESE, None);
    w.tvmaze.set_shows(vec![frieren(now), other]);
    let frieren = w.add_all(FRIEREN).await;
    let mage = w.add_all(OTHER).await;
    let seasonal = "Sousou.no.Frieren.S01E01.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        posted(&w, seasonal, 0),
        anime(&w, "[Fuse] Sousou no Frieren - 03 (1080p)", 1),
    ]);
    w.step().await;
    w.step().await;
    assert_eq!(w.live_titles().await, [""; 0]);
    let standing = |titles: Vec<fusenet_server::series::TitleView>| titles[0].standing;
    let series = w.app.series().clone();
    for id in [frieren, mage] {
        assert_eq!(standing(series.titles(id).await.unwrap()), Standing::WithId);
    }

    let tagged = with_id(posted(&w, seasonal, 0), OTHER_TVDB);
    w.indexer.set_releases(vec![tagged]);
    w.advance(20 * 60);
    w.step().await;
    let grabs = w.live_grabs().await;
    assert_eq!(
        grabs.iter().map(|grab| grab.series).collect::<Vec<_>>(),
        [mage]
    );

    // The person says that it is no title of the drama.
    let title = series.titles(mage).await.unwrap()[0].id;
    series.remove_title(mage, title).await.unwrap();
    w.indexer
        .set_releases(vec![anime(&w, "[Fuse] Sousou no Frieren - 03 (1080p)", 1)]);
    w.advance(20 * 60);
    w.step().await;
    let grabs = w.live_grabs().await;
    assert!(grabs.iter().any(|grab| grab.series == frieren), "{grabs:?}");
}

#[tokio::test]
async fn a_title_that_is_another_watched_shows_own_is_neithers_without_an_id_or_its_year() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    let anime_show = plain(now).title("The Mage Returns", None);
    w.tvmaze
        .set_shows(vec![anime_show, drama(now, "The Mage Returns")]);
    w.add_all(FRIEREN).await;
    let mage = w.add_all(OTHER).await;
    w.indexer.set_releases(vec![posted(
        &w,
        "The.Mage.Returns.S01E01.1080p.WEB.h264-FUSE",
        0,
    )]);
    w.step().await;
    assert_eq!(w.live_titles().await, [""; 0]);
    w.indexer.set_releases(vec![posted(
        &w,
        "The.Mage.Returns.2020.S01E01.1080p.WEB.h264-FUSE",
        0,
    )]);
    w.advance(20 * 60);
    w.step().await;
    let grabs = w.live_grabs().await;
    assert_eq!(
        grabs.iter().map(|grab| grab.series).collect::<Vec<_>>(),
        [mage],
        "the year is the drama's"
    );
}

#[tokio::test]
async fn a_short_title_is_the_shows_only_with_its_id_and_the_title_of_a_season_never() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![frieren(w.now())]);
    w.add_all(FRIEREN).await;
    let season = "[Fuse] Sousou no Frieren 2nd Season - 02 (1080p)";
    w.indexer.set_releases(vec![
        posted(&w, "SnF.S01E01.1080p.WEB.h264-FUSE", 0),
        anime(&w, "[Fuse] SnF - 02 (1080p)", 0),
        with_id(anime(&w, season, 1), FRIEREN_TVDB),
    ]);
    w.step().await;
    assert_eq!(w.live_titles().await, [""; 0]);
    let short = "[Fuse] SnF - 03 (1080p)";
    w.indexer
        .set_releases(vec![with_id(anime(&w, short, 0), FRIEREN_TVDB)]);
    w.advance(20 * 60);
    w.step().await;
    assert_eq!(w.live_titles().await, [short]);
}

#[tokio::test]
async fn titles_are_kept_by_the_store_one_of_a_key_however_they_are_written() {
    let rig = Rig::start(vec![]).await;
    let mut show = series_kit::show(1, "Harbour", None, &[]);
    let title = |name: &str| fusenet_tv::tvmaze::OtherTitle {
        name: name.to_owned(),
        country: None,
    };
    show.titles = Some(vec![
        title("Port"),
        title("PORT!"),
        title("harbour"),
        title("?"),
        title("Порт"),
    ]);
    let new = fusenet_server::store::NewSeries {
        folder: "Harbour".to_owned(),
        show,
        on_disk: None,
        wish: series_kit::any(),
        monitor: Monitor::None,
        now: rig.clock.now(),
    };
    rig.store.add_series(new).await.unwrap();
    let named = rig.store.named_shows().await.unwrap();
    let titles: Vec<_> = named[0]
        .others
        .iter()
        .map(|title| title.title.as_str())
        .collect();
    assert_eq!(titles, ["Port", "Порт"]);
}
