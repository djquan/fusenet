//! Daily shows and anime, from TVmaze to the library: the numbering TVmaze's answer is guessed to
//! mean, what the indexers are asked, which release is taken for which episode, how the files of a
//! batch are told apart, and what a person's choice of another numbering changes. Everything is
//! real, as in `series_watch.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_watch_kit::{DAY, Spec, World};

use fusenet_server::domain::{EpisodeState, Monitor, SeriesId, SeriesTarget};
use fusenet_server::series::EpisodeView;
use fusenet_testserver::{FakeShow, Release};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::{AirDate, Scheme};

const DESK: u32 = 501;
const DESK_TVDB: u32 = 71_256;
const KITCHEN: u32 = 502;
const KITCHEN_TVDB: u32 = 424_536;

const VIDEOS: [&str; 4] = ["one.mkv", "two.mkv", "three.mkv", "four.mkv"];

pub(crate) fn spec() -> Spec {
    Spec::new(&VIDEOS.map(|name| (name, 10_000)))
}

/// A release that was posted now, with only the ids an indexer is sure to give, which are none.
pub(crate) fn posted(w: &World, title: &str, file: usize) -> Release {
    Release::new(title, title, w.now(), 1_500_000_000, w.nzb(file))
}

/// The same in the category of anime.
pub(crate) fn anime(w: &World, title: &str, file: usize) -> Release {
    let mut release = posted(w, title, file);
    release.item.categories = vec![5000, 5070];
    release
}

fn day_of(secs: i64) -> AirDate {
    AirDate::of_unix(secs).unwrap()
}

fn dotted(day: AirDate) -> String {
    day.to_string().replace('-', ".")
}

fn desk_title(day: AirDate) -> String {
    format!("Late.Desk.{}.Guest.Name.1080p.WEB.h264-FUSE", dotted(day))
}

/// The evening in America on which the episode aired `ago` days ago does: a day in New York, and
/// the next one in UTC. Gives the day and the moment.
fn evening(now: i64, ago: i64) -> (AirDate, i64) {
    let midnight = day_of(now - ago * DAY).unix();
    (day_of(midnight), midnight + DAY + 3 * 3_600)
}

/// A talk show of three evenings in a row, the last of them two days ago.
fn late_desk(now: i64) -> FakeShow {
    let mut show = FakeShow::new(DESK, "Late Desk", Some("1996-07-22"))
        .tvdb(DESK_TVDB)
        .kind("Talk Show");
    for (number, ago) in [(47, 4), (48, 3), (49, 2)] {
        let (day, aired) = evening(now, ago);
        show = show
            .episode(29, number, format!("Guest {number}"), Some(aired))
            .on(day.to_string());
    }
    show
}

/// An anime whose first season has two episodes and whose second has two, all aired.
fn star_kitchen(now: i64) -> FakeShow {
    FakeShow::new(KITCHEN, "Star Kitchen", Some("2023-01-07"))
        .tvdb(KITCHEN_TVDB)
        .kind("Animation")
        .genres(&["Comedy", "Anime"])
        .episode(1, 1, "Rice", Some(now - 400 * DAY))
        .episode(1, 2, "Soup", Some(now - 393 * DAY))
        .episode(2, 1, "Fish", Some(now - 9 * DAY))
        .episode(2, 2, "Tea", Some(now - 2 * DAY))
}

/// What the indexer was asked, without the feed: its function and what says which episodes.
pub(crate) fn asked(w: &World) -> Vec<String> {
    w.tv_searches()
        .iter()
        .filter(|seen| seen.param("season").is_some() || seen.param("q").is_some())
        .map(|seen| {
            let mut said = seen.param("t").unwrap();
            for name in ["cat", "q", "tvdbid", "season", "ep"] {
                if let Some(value) = seen.param(name) {
                    said.push_str(&format!(" {name}={value}"));
                }
            }
            said
        })
        .collect()
}

async fn numbering(w: &World, id: SeriesId) -> Scheme {
    w.store.series(id).await.unwrap().unwrap().numbering
}

pub(crate) async fn search(w: &World, id: SeriesId, season: u16, number: u16) {
    let episode = w.episode(id, season, number).await.id;
    let target = SeriesTarget::Episode(id, episode);
    w.app.series().ask_search(target).await.unwrap();
}

/// Waits for the jobs of the grabs that are live, and imports them.
pub(crate) async fn import(w: &mut World) {
    for grab in w.live_grabs().await {
        w.completed(&grab.nzo_id).await;
    }
    w.step().await;
}

pub(crate) async fn have(w: &World, id: SeriesId, season: u16, number: u16) -> bool {
    matches!(w.state(id, season, number).await, EpisodeState::Have(_))
}

#[tokio::test]
async fn a_daily_show_is_found_by_its_day_filed_by_its_number_and_shown_as_any_other() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    w.tvmaze.set_shows(vec![late_desk(now)]);
    let id = w.add(DESK, ResolutionFilter::Any, Monitor::None).await;
    assert_eq!(
        numbering(&w, id).await,
        Scheme::Daily,
        "as TVmaze's type says"
    );
    let (day, aired) = evening(now, 3);
    let release = posted(&w, &desk_title(day), 0).aired_on(day.year(), day.month(), day.day());
    let next_day = desk_title(day_of(aired));
    let mut neighbour = posted(&w, &next_day, 1);
    neighbour.item.ids.tvdb = Some(DESK_TVDB);
    let mut tagged = release;
    tagged.item.ids.tvdb = Some(DESK_TVDB);
    w.indexer.set_releases(vec![tagged, neighbour]);

    search(&w, id, 29, 48).await;
    w.step().await;
    assert_eq!(
        asked(&w),
        [format!(
            "tvsearch cat=5000 tvdbid={DESK_TVDB} season={} ep={:02}/{:02}",
            day.year(),
            day.month(),
            day.day()
        )],
        "the day found it, so nothing else is asked"
    );
    assert_eq!(
        w.live_titles().await,
        [desk_title(day)],
        "the day in America, and not the day it was in UTC"
    );
    import(&mut w).await;
    assert_eq!(
        w.library_files(),
        ["Late Desk (1996)/Season 29/Late Desk (1996) - S29E48 - Guest 48 [1080p WEB-DL].mkv"]
    );
    assert!(have(&w, id, 29, 48).await);
    assert!(!have(&w, id, 29, 49).await);
}

#[tokio::test]
async fn the_feed_gives_a_daily_show_each_of_its_days() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    w.tvmaze.set_shows(vec![late_desk(now)]);
    let id = w.add_all(DESK).await;
    let days = [4, 3, 2].map(|ago| evening(now, ago).0);
    let mut listed: Vec<Release> = (0..)
        .zip(days)
        .map(|(file, day)| posted(&w, &desk_title(day), file))
        .collect();
    // A day with no episode, a part of a day, and another show on the same day.
    listed.push(posted(&w, &desk_title(evening(now, 6).0), 3));
    let part = desk_title(days[0]).replace("Guest.Name", "Part.1");
    listed.push(posted(&w, &part.replace("1080p", "2160p"), 3));
    listed.push(posted(&w, &desk_title(days[0]).replace("Late", "Early"), 3));
    w.indexer.set_releases(listed);
    w.step().await;
    let mut titles = w.live_titles().await;
    titles.sort();
    assert_eq!(titles, days.map(desk_title));
    import(&mut w).await;
    for number in [47, 48, 49] {
        assert!(have(&w, id, 29, number).await, "{number}");
    }
}

#[tokio::test]
async fn two_episodes_of_one_day_are_not_taken_from_a_name_that_has_only_the_day() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    let (day, aired) = evening(now, 2);
    let special = late_desk(now)
        .episode(29, 50, "The Late Show", Some(aired + 3_600))
        .on(day.to_string());
    w.tvmaze.set_shows(vec![special]);
    let id = w.add_all(DESK).await;
    let by_number = "Late.Desk.S29E50.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        posted(&w, &desk_title(day), 0),
        posted(&w, by_number, 1),
    ]);
    w.step().await;
    assert_eq!(w.live_titles().await, [by_number]);
    import(&mut w).await;
    assert!(have(&w, id, 29, 50).await);
    assert!(!have(&w, id, 29, 49).await);
}

/// A talk show of a night a week is released by season and number, and its day finds nothing.
#[tokio::test]
async fn a_daily_show_whose_releases_have_seasons_is_found_by_them() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![late_desk(w.now())]);
    let id = w.add(DESK, ResolutionFilter::Any, Monitor::None).await;
    let title = "Late.Desk.S29E48.1080p.WEB.h264-FUSE";
    let mut release = posted(&w, title, 0);
    release.item.ids.tvdb = Some(DESK_TVDB);
    release.item.attrs = vec![
        ("season".to_owned(), "S29".to_owned()),
        ("episode".to_owned(), "E48".to_owned()),
    ];
    w.indexer.set_releases(vec![release]);
    search(&w, id, 29, 48).await;
    w.step().await;
    let asked = asked(&w);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[1].ends_with("season=29 ep=48"), "{asked:?}");
    assert_eq!(w.live_titles().await, [title]);
}

#[tokio::test]
async fn an_anime_is_found_by_its_count_and_filed_in_its_season() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add(KITCHEN, ResolutionFilter::Any, Monitor::None).await;
    assert_eq!(
        numbering(&w, id).await,
        Scheme::Absolute,
        "as TVmaze's genres say"
    );
    let title = "[SubsFuse] Star Kitchen - 03 (1080p) [ABCD1234]";
    w.indexer.set_releases(vec![
        anime(&w, title, 0),
        anime(&w, "[SubsFuse] Star Kitchen OVA - 03 (2160p)", 1),
        anime(&w, "[SubsFuse] Star Kitchen - 03.5 (2160p)", 1),
        anime(&w, "[SubsFuse] Moon Kitchen - 03 (2160p)", 1),
    ]);
    search(&w, id, 2, 1).await;
    w.step().await;
    assert_eq!(asked(&w), ["search cat=5070 q=Star Kitchen 03"]);
    assert_eq!(w.live_titles().await, [title]);
    import(&mut w).await;
    assert_eq!(
        w.library_files(),
        ["Star Kitchen (2023)/Season 02/Star Kitchen (2023) - S02E01 - Fish [1080p].mkv"]
    );
    assert!(have(&w, id, 2, 1).await);
    search(&w, id, 2, 2).await;
    w.step().await;
    assert_eq!(
        asked(&w)[1..],
        [
            "search cat=5070 q=Star Kitchen 04".to_owned(),
            format!("tvsearch cat=5000 tvdbid={KITCHEN_TVDB} season=2 ep=2"),
        ],
        "nothing has 04, so it is asked for by season and number too"
    );
}

#[tokio::test]
async fn the_feed_gives_an_anime_its_episodes_by_the_count_and_by_the_season() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add_all(KITCHEN).await;
    let titles = [
        "[SubsFuse] Star Kitchen - 01 (1080p)",
        "Star.Kitchen.S01E02.1080p.WEB.h264-FUSE",
        "[SubsFuse] Star Kitchen S2 - 01 (1080p)",
        "[SubsFuse] Star Kitchen 2nd Season - 04 (1080p)",
    ];
    let listed = (0..)
        .zip(titles)
        .map(|(file, title)| posted(&w, title, file));
    w.indexer.set_releases(listed.collect());
    w.step().await;
    let mut live = w.live_titles().await;
    live.sort();
    let mut expected = titles.map(str::to_owned);
    expected.sort();
    assert_eq!(live, expected);
    import(&mut w).await;
    for (season, number) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
        assert!(have(&w, id, season, number).await, "S{season}E{number}");
    }
}

/// The files of the job are named by the count, and are of two seasons.
#[tokio::test]
async fn a_batch_of_an_anime_is_filed_episode_by_episode() {
    let mut w = World::start(Spec::new(&[
        ("[SubsFuse] Star Kitchen - 01 [1080p].mkv", 10_000),
        ("[SubsFuse] Star Kitchen - 02 [1080p].mkv", 11_000),
        ("[SubsFuse] Star Kitchen - 03v2 [1080p].mkv", 12_000),
        ("[SubsFuse] Star Kitchen - 04 [1080p].mkv", 13_000),
        ("[SubsFuse] Star Kitchen OVA - 01 [1080p].mkv", 90_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add_all(KITCHEN).await;
    let title = "[SubsFuse] Star Kitchen (01-04) [1080p][Batch]";
    let batch = Release::new(title, title, w.now(), 1_500_000_000, w.nzb_all());
    w.indexer.set_releases(vec![batch]);
    w.step().await;
    assert_eq!(w.live_titles().await, [title]);
    import(&mut w).await;
    let files = [
        ("Season 01", "S01E01 - Rice", 0),
        ("Season 01", "S01E02 - Soup", 1),
        ("Season 02", "S02E01 - Fish", 2),
        ("Season 02", "S02E02 - Tea", 3),
    ]
    .map(|(season, name, file)| {
        let path = format!("Star Kitchen (2023)/{season}/Star Kitchen (2023) - {name} [1080p].mkv");
        (path, file)
    });
    assert_eq!(w.library_files(), files.clone().map(|(path, _)| path));
    for (path, file) in files {
        assert_eq!(
            std::fs::read(w.library.join(&path)).unwrap(),
            w.video(file),
            "{path}"
        );
    }
    assert!(have(&w, id, 2, 2).await);
    assert_eq!(w.incoming_files().len(), 1, "the OVA stays with the job");
}

/// What a person chooses outlives every later answer of TVmaze, and moves no file.
#[tokio::test]
async fn a_persons_numbering_outlives_a_refresh_and_changes_nothing_that_is_here() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add_all(KITCHEN).await;
    let first = "[SubsFuse] Star Kitchen - 01 (1080p)";
    w.indexer.set_releases(vec![posted(&w, first, 0)]);
    w.step().await;
    import(&mut w).await;
    let files = w.library_files();
    let before = w.episode(id, 1, 1).await;
    assert!(have(&w, id, 1, 1).await);

    let series = w.app.series().clone();
    series.set_numbering(id, Scheme::Seasons).await.unwrap();
    let count = "[SubsFuse] Star Kitchen - 02 (1080p)";
    // Season 2 has an episode 2 of these days, and a new `- 02` could be of it.
    let mut old = posted(&w, count, 1);
    old.item.posted = Some(w.now() - 300 * DAY);
    let seasonal = "Star.Kitchen.S02E01.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![old, posted(&w, seasonal, 2)]);
    w.advance(DAY);
    w.step().await;
    series.refresh(id).await.unwrap();
    assert_eq!(
        numbering(&w, id).await,
        Scheme::Seasons,
        "TVmaze says it is an anime still"
    );
    assert_eq!(
        w.live_titles().await,
        [seasonal],
        "`- 02` is no episode of a show with seasons"
    );
    assert_eq!(w.library_files(), files);
    let uncounted = EpisodeView {
        absolute: None,
        ..before.clone()
    };
    assert_eq!(w.episode(id, 1, 1).await, uncounted);

    series.set_numbering(id, Scheme::Absolute).await.unwrap();
    w.advance(DAY);
    w.step().await;
    assert!(w.live_titles().await.contains(&count.to_owned()));
    assert_eq!(w.episode(id, 1, 1).await, before);
    let gone = SeriesId::new(9_999);
    assert!(series.set_numbering(gone, Scheme::Daily).await.is_err());
}

/// A release is imported by the numbering it was chosen by.
#[tokio::test]
async fn a_batch_that_is_fetched_while_the_numbering_changes_is_filed_as_it_was_chosen() {
    let mut w = World::start(Spec::new(&[
        ("[SubsFuse] Star Kitchen - 03 [1080p].mkv", 10_000),
        ("[SubsFuse] Star Kitchen - 04 [1080p].mkv", 11_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add_all(KITCHEN).await;
    let title = "[SubsFuse] Star Kitchen - 03-04 [1080p]";
    let batch = Release::new(title, title, w.now(), 1_500_000_000, w.nzb_all());
    w.indexer.set_releases(vec![batch]);
    w.step().await;
    assert_eq!(w.live_titles().await, [title]);
    let series = w.app.series().clone();
    series.set_numbering(id, Scheme::Daily).await.unwrap();
    import(&mut w).await;
    assert!(have(&w, id, 2, 1).await && have(&w, id, 2, 2).await);
    assert_eq!(w.blocks(id), []);
}

/// An episode TVmaze takes back keeps its file and leaves the count, and one it adds moves it.
#[tokio::test]
async fn the_count_follows_what_tvmaze_lists() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    let mistaken = star_kitchen(now).episode(1, 3, "Salad", Some(now - 386 * DAY));
    w.tvmaze.set_shows(vec![mistaken]);
    let id = w.add(KITCHEN, ResolutionFilter::Any, Monitor::None).await;
    w.have(id, 1, 3).await;
    let absolute = async |season, number| {
        let hunt = w.app.series().hunt(id).await.unwrap();
        hunt.wants.numbers.absolute_of((season, number))
    };
    assert_eq!(absolute(2, 1).await, Some(4), "Salad is the third");

    w.tvmaze.set_shows(vec![star_kitchen(now)]);
    w.app.series().refresh(id).await.unwrap();
    assert_eq!(absolute(2, 1).await, Some(3), "TVmaze took Salad back");
    let detail = w.app.series().detail(id).await.unwrap().unwrap();
    let special: Vec<_> = (detail.specials.iter())
        .map(|special| (special.title.as_str(), &special.state))
        .collect();
    assert!(
        matches!(special.as_slice(), [("Salad", EpisodeState::Have(_))]),
        "its file is still the show's: {special:?}"
    );

    let title = "[SubsFuse] Star Kitchen - 03 (1080p)";
    w.indexer.set_releases(vec![anime(&w, title, 0)]);
    search(&w, id, 2, 1).await;
    w.step().await;
    let grabs = w.live_grabs().await;
    assert_eq!(grabs[0].episodes, [w.episode(id, 2, 1).await.id]);
}

/// A show numbered by seasons keeps such an episode where it is, as before, until it is counted.
#[tokio::test]
async fn an_episode_tvmaze_took_back_leaves_the_count_when_a_show_becomes_an_anime() {
    let mut w = World::start(spec()).await;
    let now = w.now();
    let plain = |show: FakeShow| show.genres(&[]);
    let mistaken = plain(star_kitchen(now)).episode(1, 3, "Salad", Some(now - 386 * DAY));
    w.tvmaze.set_shows(vec![mistaken]);
    let id = w.add(KITCHEN, ResolutionFilter::Any, Monitor::None).await;
    assert_eq!(numbering(&w, id).await, Scheme::Seasons);
    w.have(id, 1, 3).await;
    w.tvmaze.set_shows(vec![plain(star_kitchen(now))]);
    w.app.series().refresh(id).await.unwrap();
    assert!(have(&w, id, 1, 3).await, "it stays for its file");

    w.app
        .series()
        .set_numbering(id, Scheme::Absolute)
        .await
        .unwrap();
    w.step().await;
    let hunt = w.app.series().hunt(id).await.unwrap();
    assert_eq!(hunt.wants.numbers.absolute_of((2, 1)), Some(3));
}

/// A database from before this was asked has no numbering, and the next read of TVmaze gives it one.
#[tokio::test]
async fn a_show_from_before_is_numbered_at_its_next_refresh() {
    let mut w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![late_desk(w.now())]);
    let id = w.add(DESK, ResolutionFilter::Any, Monitor::None).await;
    w.sql(|conn| {
        conn.execute("UPDATE series SET numbering = NULL, refreshed = NULL", [])
            .unwrap()
    });
    assert_eq!(numbering(&w, id).await, Scheme::Seasons, "until it is read");
    w.step().await;
    assert_eq!(numbering(&w, id).await, Scheme::Daily);
}

#[tokio::test]
async fn a_scene_pack_is_asked_for_and_its_videos_are_filed_by_tvmaze_number() {
    scene_pack(false).await;
}

#[tokio::test]
async fn a_scene_pack_keeps_its_episode_order_when_retried_after_a_correction() {
    scene_pack(true).await;
}

async fn scene_pack(retry: bool) {
    use crate::series_watch_kit::pack;
    use fusenet_server::store::SceneSaved;
    let mut w = World::start(Spec::new(&[
        ("Star.Kitchen.S03E02.mkv", 20_000),
        ("Star.Kitchen.S03E01.mkv", 10_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add(KITCHEN, ResolutionFilter::Any, Monitor::None).await;
    w.app
        .series()
        .set_numbering(id, Scheme::Seasons)
        .await
        .unwrap();
    if retry {
        w.lose(0);
    }
    let scene = "S03E01-02 = S02E01".parse().unwrap();
    assert_eq!(
        w.store.set_series_scene(id, scene).await.unwrap(),
        SceneSaved::Saved
    );
    let title = "Star.Kitchen.S03.1080p.WEB-DL-FUSE";
    w.indexer
        .set_releases(vec![pack(title, Some(KITCHEN_TVDB), 3, w.nzb_all())]);
    let picked = w.app.series().pick(id, title, None).await.unwrap().unwrap();
    assert_eq!(
        picked.episodes,
        [w.episode(id, 2, 1).await.id, w.episode(id, 2, 2).await.id,]
    );
    w.app
        .series()
        .ask_search(SeriesTarget::Season(id, 2))
        .await
        .unwrap();
    w.step().await;
    assert_eq!(
        asked(&w),
        [format!("tvsearch cat=5000 tvdbid={KITCHEN_TVDB} season=3")]
    );
    assert_eq!(w.live_titles().await, [title]);
    if retry {
        use fusenet_server::retry::{Retried, Retrier};
        let old = w.live_grabs().await.remove(0).nzo_id;
        w.failed(&old).await;
        w.step().await;
        let swapped = "S03E01 = S02E02\nS03E02 = S02E01".parse().unwrap();
        assert_eq!(
            w.store.set_series_scene(id, swapped).await.unwrap(),
            SceneSaved::Saved
        );
        w.news.set_faults(Default::default());
        let retried = Retrier::new(
            w.app.store(),
            w.app.live().engine(),
            w.app.adder().grabber(),
            w.app.dispatcher(),
        )
        .retry(&old, None)
        .await
        .unwrap();
        assert!(matches!(retried, Retried::Download(_)));
    }
    import(&mut w).await;
    assert_eq!(
        w.library_files(),
        [
            "Star Kitchen (2023)/Season 02/Star Kitchen (2023) - S02E01 - Fish [1080p WEB-DL].mkv",
            "Star Kitchen (2023)/Season 02/Star Kitchen (2023) - S02E02 - Tea [1080p WEB-DL].mkv",
        ]
    );
    for (path, index) in w.library_files().iter().zip([1, 0]) {
        assert_eq!(std::fs::read(w.library.join(path)).unwrap(), w.video(index));
    }
}

#[tokio::test]
async fn a_split_season_reaches_the_fifth_source_even_when_the_first_four_are_empty() {
    let mut w = World::start(spec()).await;
    let mut show = FakeShow::new(KITCHEN, "Star Kitchen", Some("2023-01-07")).tvdb(KITCHEN_TVDB);
    for n in 1..=5 {
        show = show.episode(1, n, "Dish", Some(w.now() - 9 * DAY));
    }
    w.tvmaze.set_shows(vec![show]);
    let id = w.add(KITCHEN, ResolutionFilter::Any, Monitor::None).await;
    let scene = "S02E01=S01E01\nS03E01=S01E02\nS04E01=S01E03\nS05E01=S01E04\nS06E01=S01E05"
        .parse()
        .unwrap();
    assert_eq!(
        w.store.set_series_scene(id, scene).await.unwrap(),
        fusenet_server::store::SceneSaved::Saved
    );
    w.app
        .series()
        .ask_search(SeriesTarget::Season(id, 1))
        .await
        .unwrap();
    w.step().await;
    w.step().await;
    assert!(
        asked(&w).iter().any(|q| q.contains("season=6")),
        "{:?}",
        asked(&w)
    );
}

#[tokio::test]
async fn a_manual_grab_skips_a_double_episode_that_would_span_two_folders() {
    let w = World::start(spec()).await;
    w.tvmaze.set_shows(vec![star_kitchen(w.now())]);
    let id = w.add(KITCHEN, ResolutionFilter::Any, Monitor::None).await;
    w.app
        .series()
        .set_numbering(id, Scheme::Seasons)
        .await
        .unwrap();
    let scene = "S01E02 = S02E01".parse().unwrap();
    assert_eq!(
        w.store.set_series_scene(id, scene).await.unwrap(),
        fusenet_server::store::SceneSaved::Saved
    );
    let title = "Star.Kitchen.S01E01-E02.1080p.WEB-DL-FUSE";
    assert!(
        w.app
            .series()
            .pick(id, title, None)
            .await
            .unwrap()
            .is_none()
    );
}
