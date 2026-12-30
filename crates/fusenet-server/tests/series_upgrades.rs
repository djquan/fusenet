//! Upgrades and Replace, by the whole watcher on real parts: a better release replaces a file, and a
//! person asks for another in the place of a bad one. This is the feature that moves a person's
//! files, so each test reads the bytes of both files after: at every moment the old file or the new
//! one is whole in the library or in `.fusenet/replaced/`, and nothing that fusenet did not place
//! and record is moved or removed. `series_crash_points` has the crashes between the steps.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit::{DAY, OFFICE};
use crate::series_watch_kit::{Spec, World, files_below, pack, release};

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use fusenet_server::collect::{INCOMING, REPLACED};
use fusenet_server::domain::{EpisodeId, EpisodeState, Monitor, NzoId, SeriesId, SeriesTarget};
use fusenet_server::retry::{Retried, Retrier};
use fusenet_server::series::SeriesError;
use fusenet_testserver::{FakeShow, Faults, Release};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{Resolution, Source};

const TVDB: u32 = 73_244;

/// What the news server has, by the number a test names it by.
const FILES: [(&str, usize); 8] = [
    ("The.Office.S01E01.720p.mkv", 10_000),
    ("The.Office.S01E01.1080p.mkv", 20_000),
    ("The.Office.S01E01.1080p.PROPER.mkv", 21_000),
    ("The.Office.S01E01.1080p.REAL.PROPER.mkv", 22_000),
    ("The.Office.S01E02.720p.mkv", 11_000),
    ("The.Office.S01E02.1080p.mkv", 23_000),
    ("The.Office.S01E01E02.720p.mkv", 30_000),
    ("The.Office.S01E01.720p.other.mkv", 12_000),
];
const P720: usize = 0;
const P1080: usize = 1;
const PROPER: usize = 2;
const REAL_PROPER: usize = 3;
const SECOND_720: usize = 4;
const SECOND_1080: usize = 5;
const BOTH_720: usize = 6;
const OTHER_720: usize = 7;

const SEASON: &str = "The Office (2005)/Season 01";
const PILOT_720: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot [720p WEB-DL].mkv";
const PILOT_720_2: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot (2) [720p WEB-DL].mkv";
const PILOT_1080: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot [1080p WEB-DL].mkv";
const PILOT_1080_2: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot (2) [1080p WEB-DL].mkv";
const SECOND_AT_720: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E02 - Diversity Day [720p WEB-DL].mkv";
const SECOND_AT_1080: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E02 - Diversity Day [1080p WEB-DL].mkv";

fn title(file: usize) -> &'static str {
    match file {
        P720 => "The.Office.S01E01.720p.WEB.h264-FUSE",
        P1080 => "The.Office.S01E01.1080p.WEB.h264-FUSE",
        PROPER => "The.Office.S01E01.PROPER.1080p.WEB.h264-FUSE",
        REAL_PROPER => "The.Office.S01E01.REAL.PROPER.1080p.WEB.h264-FUSE",
        SECOND_720 => "The.Office.S01E02.720p.WEB.h264-FUSE",
        SECOND_1080 => "The.Office.S01E02.1080p.WEB.h264-FUSE",
        BOTH_720 => "The.Office.S01E01E02.720p.WEB.h264-FUSE",
        OTHER_720 => "The.Office.S01E01.720p.WEB.h264-OTHER",
        other => panic!("{other}"),
    }
}

fn listed(w: &World, file: usize) -> Release {
    let number = if [SECOND_720, SECOND_1080].contains(&file) {
        2
    } else {
        1
    };
    release(title(file), Some(TVDB), 1, number, w.nzb(file))
}

fn list(w: &World, files: &[usize]) {
    let releases = files.iter().map(|&file| listed(w, file)).collect();
    w.indexer.set_releases(releases);
}

/// A world whose show has `episodes` aired episodes, one to come, and nothing listed.
async fn world(episodes: u16) -> World {
    let w = World::start(Spec::new(&FILES)).await;
    let mut show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
    for (number, title) in [(1, "Pilot"), (2, "Diversity Day")] {
        if number <= episodes {
            show = show.episode(1, u32::from(number), title, Some(w.now() - DAY));
        }
    }
    w.tvmaze.set_shows(vec![show]);
    w
}

/// Reads the feed: the watcher does each fifteen minutes.
async fn feed(w: &mut World) {
    w.advance(15 * 60);
    w.step().await;
}

/// Waits for the jobs of the live grabs and lets the watcher import them.
async fn import(w: &mut World) {
    let live = w.live_grabs().await;
    assert!(!live.is_empty(), "something is being fetched");
    for grab in live {
        w.completed(&grab.nzo_id).await;
    }
    w.step().await;
    sound(w).await;
}

/// A world whose pilot is here in 720p, with 1080p wanted.
async fn with_720() -> (World, SeriesId) {
    let mut w = world(1).await;
    list(&w, &[P720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_720]);
    (w, id)
}

/// [`with_720`] with a 1080p release fetched and not imported yet.
async fn with_1080_fetched() -> (World, SeriesId, NzoId) {
    let (mut w, id) = with_720().await;
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    let grab = w.live_grabs().await.remove(0);
    assert_eq!(grab.title, title(P1080));
    w.completed(&grab.nzo_id).await;
    (w, id, grab.nzo_id)
}

/// The files that were replaced, each as `<n>/<name>` with its bytes.
fn replaced(w: &World) -> Vec<(String, Vec<u8>)> {
    let root = w.library.join(INCOMING).join(REPLACED);
    files_below(&root)
        .into_iter()
        .map(|path| (path.clone(), fs::read(root.join(path)).unwrap()))
        .collect()
}

fn name_of(path: &str) -> &str {
    Path::new(path).file_name().unwrap().to_str().unwrap()
}

/// What each episode with a file has: its path below the library and its size.
async fn recorded(w: &World, id: SeriesId) -> Vec<(u16, PathBuf, u64)> {
    let rows = w.store.series_episodes(id).await.unwrap().unwrap();
    rows.episodes
        .into_iter()
        .filter_map(|episode| {
            let file = episode.file?;
            Some((episode.number, file.path, file.size))
        })
        .collect()
}

/// Every file an episode has is whole in the library.
async fn sound(w: &World) {
    for show in w.app.series().list().await.unwrap() {
        for (number, path, size) in recorded(w, show.id).await {
            let there = fs::symlink_metadata(w.library.join(&path)).unwrap();
            assert!(
                there.is_file() && there.len() == size,
                "episode {number} has {}",
                path.display()
            );
        }
    }
}

fn library_bytes(w: &World, path: &str) -> Vec<u8> {
    fs::read(w.library.join(path)).unwrap()
}

async fn pilot(w: &World, id: SeriesId) -> EpisodeId {
    w.episode(id, 1, 1).await.id
}

fn rows(w: &World, table: &str) -> i64 {
    w.sql(|conn| {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    })
}

/// The events of an episode that is ready: how many were written.
fn told(w: &World) -> i64 {
    w.sql(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM notice_event WHERE topic LIKE 'show%' OR topic LIKE 'series%'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    })
}

// Upgrades.

#[tokio::test]
async fn undo_upgrade_restores_the_episode_once_and_closes_its_upgrade_window() {
    let (mut w, id, _) = with_1080_fetched().await;
    let episode = pilot(&w, id).await;
    w.step().await;
    let series = w.app.series();
    let undo = || series.undo_upgrade(id, episode, 1);
    assert!(
        !series
            .undo_upgrade(SeriesId::new(99), episode, 1)
            .await
            .unwrap()
    );
    assert!(
        !series
            .undo_upgrade(id, EpisodeId::new(99), 1)
            .await
            .unwrap()
    );
    assert!(!series.undo_upgrade(id, episode, 99).await.unwrap());
    assert_eq!(w.library_files(), [PILOT_1080]);
    let (a, b) = tokio::join!(undo(), undo());
    assert_ne!(a.unwrap(), b.unwrap(), "only one click takes effect");
    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert_eq!(
        replaced(&w),
        [(format!("2/{}", name_of(PILOT_1080)), w.video(P1080))]
    );
    assert_eq!(recorded(&w, id).await, [(1, PILOT_720.into(), 10_000)]);
    let row = w
        .store
        .series_episodes(id)
        .await
        .unwrap()
        .unwrap()
        .episodes
        .remove(0);
    assert_eq!(row.file.unwrap().quality.resolution, Resolution::R720);
    assert_eq!(row.age.first, None);
    assert!(row.age.placed);
    assert_eq!(row.age.revision, 1);
    assert_eq!(row.age.replace_asked, None);
    let release: String = w.sql(|c| {
        c.query_row(
            "SELECT file_release FROM episode WHERE id=?1",
            [episode.get()],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(release, title(P720));
    list(&w, &[P1080, PROPER]);
    feed(&mut w).await;
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.downloaded(), [title(P720), title(P1080)]);
    assert_eq!(w.library_files(), [PILOT_720]);
    w.advance(6 * DAY);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
}

#[tokio::test]
async fn undo_upgrade_refuses_an_occupied_name_a_linked_season_and_a_shared_current_file() {
    let (mut w, id, _) = with_1080_fetched().await;
    w.step().await;
    let episode = pilot(&w, id).await;
    let series = w.app.series();
    let undo = || series.undo_upgrade(id, episode, 1);
    let old = w.library.join(PILOT_720);
    fs::write(&old, w.video(P720)).unwrap();
    assert!(
        !undo().await.unwrap(),
        "a different file with the same bytes"
    );
    assert_eq!(fs::read(&old).unwrap(), w.video(P720));
    fs::remove_file(&old).unwrap();
    let season = w.library.join(SEASON);
    let away = w.library.join("Away");
    fs::rename(&season, &away).unwrap();
    symlink(&away, &season).unwrap();
    assert!(!undo().await.unwrap());
    assert!(!old.exists());
    fs::remove_file(&season).unwrap();
    fs::rename(&away, &season).unwrap();
    w.sql(|c| {
        c.execute(
            "INSERT INTO episode (series, tvmaze, season, number, title, monitored, file, file_size) \
             SELECT series, 999999, 1, 2, 'Other', 1, file, file_size FROM episode WHERE id=?1",
            [episode.get()],
        ).unwrap()
    });
    assert!(!undo().await.unwrap());
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

#[tokio::test]
async fn the_first_acceptable_release_is_taken_at_once_and_the_wanted_one_replaces_it() {
    let (mut w, id) = with_720().await;
    let news = told(&w);
    assert_eq!(news, 1, "the episode is ready");
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    let view = w.episode(id, 1, 1).await;
    assert!(
        matches!(view.state, EpisodeState::Have(quality) if quality.resolution == Resolution::R720),
        "it is had while a better one is fetched: {:?}",
        view.state
    );
    assert!(view.better.is_some());
    import(&mut w).await;

    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    let gone = format!("1/{}", name_of(PILOT_720));
    assert_eq!(replaced(&w), [(gone.clone(), w.video(P720))]);
    assert_eq!(
        w.incoming_files(),
        [format!("{REPLACED}/{gone}")],
        "the finished folder went"
    );
    assert_eq!(told(&w), news, "an upgrade is told to nobody");

    // It is kept a week, and nothing else is ever fetched.
    w.advance(7 * DAY - 1);
    w.step().await;
    assert_eq!(replaced(&w).len(), 1, "a week is not over");
    w.advance(1);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert!(!w.library.join(INCOMING).join(REPLACED).join("1").exists());
    assert_eq!(rows(&w, "replaced_file"), 0);
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    assert_eq!(w.downloaded(), [title(P720), title(P1080)]);
}

#[tokio::test]
async fn of_what_is_listed_the_wanted_resolution_is_taken_first_and_nothing_replaces_it() {
    let mut w = world(1).await;
    list(&w, &[P720, P1080]);
    w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    for _ in 0..20 {
        w.advance(DAY);
        w.step().await;
    }
    assert_eq!(w.downloaded(), [title(P1080)]);
    assert_eq!(w.library_files(), [PILOT_1080]);
}

/// The feed lists every release there is, for weeks: each step up is one grab, and there are few.
#[tokio::test]
async fn the_same_feed_read_for_weeks_replaces_a_file_step_by_step_and_never_back() {
    let (mut w, _) = with_720().await;
    for next in [P1080, PROPER, REAL_PROPER] {
        let so_far: Vec<usize> = (0..=next).collect();
        list(&w, &so_far);
        feed(&mut w).await;
        assert_eq!(w.live_titles().await, [title(next)]);
        import(&mut w).await;
    }
    assert_eq!(
        w.library_files(),
        [PILOT_1080],
        "the name the first 1080p had is free again"
    );
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(REAL_PROPER));
    let kept: Vec<Vec<u8>> = replaced(&w).into_iter().map(|(_, bytes)| bytes).collect();
    assert_eq!(kept, [w.video(P720), w.video(P1080), w.video(PROPER)]);
    list(&w, &[P720, P1080, PROPER, REAL_PROPER, OTHER_720]);
    for _ in 0..60 {
        w.advance(DAY / 2);
        w.step().await;
    }
    assert_eq!(w.downloaded().len(), 4);
}

#[tokio::test]
async fn a_proper_has_a_name_of_its_own_while_the_file_it_replaces_is_there() {
    let mut w = world(1).await;
    list(&w, &[P1080]);
    w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    list(&w, &[P1080, PROPER]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_1080_2]);
    assert_eq!(library_bytes(&w, PILOT_1080_2), w.video(PROPER));
    assert_eq!(
        replaced(&w),
        [(format!("1/{}", name_of(PILOT_1080)), w.video(P1080))]
    );
}

#[tokio::test]
async fn a_show_with_no_upgrades_and_a_file_whose_two_weeks_are_over_keep_what_they_have() {
    let (mut w, id) = with_720().await;
    let strict = |upgrade| Wish {
        resolution: ResolutionFilter::Only(Resolution::R1080),
        upgrade,
    };
    w.app.series().set_wish(id, strict(false)).await.unwrap();
    list(&w, &[P1080, PROPER]);
    for _ in 0..3 {
        feed(&mut w).await;
    }
    assert_eq!(w.downloaded(), [title(P720)], "no upgrades");

    w.app.series().set_wish(id, strict(true)).await.unwrap();
    w.advance(14 * DAY);
    feed(&mut w).await;
    assert_eq!(w.downloaded(), [title(P720)], "the window is over");
    assert_eq!(w.library_files(), [PILOT_720]);
}

/// The rows an update leaves of a show from before upgrades, and of one whose files were found in
/// the library when it was added.
#[tokio::test]
async fn a_show_from_before_downloads_nothing_by_itself_with_upgrades_turned_on() {
    let mut w = world(1).await;
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R1080),
            Monitor::Future,
        )
        .await;
    w.have(id, 1, 1).await;
    let pilot = pilot(&w, id).await;
    let series = w.app.series().clone();
    series
        .set_monitored(SeriesTarget::Show(id), true)
        .await
        .unwrap();
    series
        .set_monitored(SeriesTarget::Episode(id, pilot), true)
        .await
        .unwrap();
    w.sql(|conn| conn.execute("UPDATE episode SET file_first = NULL", []))
        .unwrap();
    series
        .set_wish(
            id,
            Wish {
                resolution: ResolutionFilter::Only(Resolution::R1080),
                upgrade: true,
            },
        )
        .await
        .unwrap();
    list(&w, &[P1080, PROPER]);
    for _ in 0..40 {
        w.advance(DAY);
        w.step().await;
    }
    assert!(
        w.indexer.requests().is_empty(),
        "no indexer is asked for anything"
    );
}

/// The feed missed it: a file below the wanted resolution is searched for a day and a week after it
/// came, and one that is as wanted never is.
#[tokio::test]
async fn a_better_file_is_searched_for_a_day_and_a_week_after_the_first() {
    let (mut w, id) = with_720().await;
    let first = w.now();
    list(&w, &[]);
    let searches = |w: &World| {
        w.tv_searches()
            .iter()
            .filter(|seen| seen.param("ep").is_some())
            .count()
    };
    let at_first = searches(&w);
    let mut when = Vec::new();
    for hour in 1..=24 * 20 {
        w.clock.advance(3_600);
        let before = searches(&w);
        w.step().await;
        if searches(&w) > before {
            when.push(hour / 24);
        }
    }
    assert_eq!(when, [1, 7], "from {first}, {at_first} before");
    assert!(
        w.searches(id)
            .iter()
            .all(|search| search.finished.is_some())
    );
}

#[tokio::test]
async fn an_unmonitored_episode_is_not_upgraded() {
    let (mut w, id) = with_720().await;
    let pilot = pilot(&w, id).await;
    let series = w.app.series().clone();
    for target in [SeriesTarget::Episode(id, pilot), SeriesTarget::Show(id)] {
        series.set_monitored(target, false).await.unwrap();
        list(&w, &[P1080]);
        feed(&mut w).await;
        assert_eq!(w.downloaded(), [title(P720)]);
        series.set_monitored(target, true).await.unwrap();
    }
    feed(&mut w).await;
    assert_eq!(w.live_titles().await, [title(P1080)]);
}

#[tokio::test]
async fn an_upgrade_that_fails_blocks_its_release_and_the_file_stays() {
    let (mut w, id) = with_720().await;
    w.lose(P1080);
    list(&w, &[P1080]);
    feed(&mut w).await;
    let grab = w.live_grabs().await.remove(0);
    w.failed(&grab.nzo_id).await;
    let asked = w.searches(id).len();
    w.step().await;

    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert_eq!(w.blocks(id).len(), 1);
    assert_eq!(w.searches(id).len(), asked, "nothing is searched for");
    assert!(replaced(&w).is_empty());
    w.news.set_faults(Faults::default());
    for _ in 0..5 {
        feed(&mut w).await;
    }
    assert_eq!(w.downloaded(), [title(P720), title(P1080)]);
}

/// A spammer posts better releases that hold no video. Five in a week and no more are fetched.
#[tokio::test]
async fn bad_upgrades_cost_an_indexer_five_grabs_a_week() {
    let files: Vec<(&'static str, usize)> = vec![
        ("The.Office.S01E01.720p.mkv", 10_000),
        ("a.nfo", 5_000),
        ("b.nfo", 5_001),
        ("c.nfo", 5_002),
        ("d.nfo", 5_003),
        ("e.nfo", 5_004),
        ("f.nfo", 5_005),
        ("g.nfo", 5_006),
    ];
    let mut w = World::start(Spec::new(&files)).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    list(&w, &[P720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    let bad: Vec<Release> = (1..files.len())
        .map(|file| {
            let title = format!("The.Office.S01E01.1080p.WEB.h264-BAD{file}");
            release(&title, Some(TVDB), 1, 1, w.nzb(file))
        })
        .collect();
    w.indexer.set_releases(bad);
    for _ in 0..12 {
        feed(&mut w).await;
        for grab in w.live_grabs().await {
            w.completed(&grab.nzo_id).await;
        }
    }
    assert_eq!(w.blocks(id).len(), 5);
    assert_eq!(w.downloaded().len(), 1 + 5);
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert!(replaced(&w).is_empty());
}

// Packs and files of two episodes.

#[tokio::test]
async fn a_season_pack_replaces_the_files_of_a_season_when_every_episode_gains() {
    let mut w = world(2).await;
    list(&w, &[P720, SECOND_1080]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    let season = "The.Office.S01.1080p.WEB.h264-FUSE";
    let both = || {
        vec![pack(
            season,
            Some(TVDB),
            1,
            w.nzb_files(&[P1080, SECOND_1080]),
        )]
    };
    w.indexer.set_releases(both());
    feed(&mut w).await;
    assert!(
        w.live_grabs().await.is_empty(),
        "the second episode has nothing to gain by the pack"
    );

    let mut w = world(2).await;
    list(&w, &[P720, SECOND_720]);
    let other = w.add_up_to(OFFICE, Resolution::R1080).await;
    assert_eq!(id, other);
    w.step().await;
    import(&mut w).await;
    w.indexer.set_releases(vec![pack(
        season,
        Some(TVDB),
        1,
        w.nzb_files(&[P1080, SECOND_1080]),
    )]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_1080, SECOND_AT_1080]);
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    assert_eq!(library_bytes(&w, SECOND_AT_1080), w.video(SECOND_1080));
    let kept: Vec<Vec<u8>> = replaced(&w).into_iter().map(|(_, bytes)| bytes).collect();
    assert_eq!(kept, [w.video(P720), w.video(SECOND_720)]);
}

/// The pack is grabbed when both gain. By the time it is here a person has put a file of their own
/// in the place of one.
#[tokio::test]
async fn a_pack_replaces_the_episodes_that_still_gain_and_leaves_a_persons_file() {
    let mut w = world(2).await;
    list(&w, &[P720, SECOND_720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    w.indexer.set_releases(vec![pack(
        "The.Office.S01.1080p.WEB.h264-FUSE",
        Some(TVDB),
        1,
        w.nzb_files(&[P1080, SECOND_1080]),
    )]);
    feed(&mut w).await;
    fs::write(w.library.join(SECOND_AT_720), b"my own").unwrap();
    import(&mut w).await;

    assert_eq!(w.library_files(), [PILOT_1080, SECOND_AT_720]);
    assert_eq!(library_bytes(&w, SECOND_AT_720), b"my own");
    assert_eq!(replaced(&w).len(), 1);
    assert!(w.blocks(id).is_empty());
    assert_eq!(rows(&w, "series_grab WHERE settled IS NULL"), 0);
}

#[tokio::test]
async fn a_file_of_two_episodes_goes_once_both_have_another() {
    let mut w = world(2).await;
    list(&w, &[BOTH_720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    let [both] = w.library_files().try_into().unwrap();
    assert!(both.contains("S01E01-E02"), "{both}");

    list(&w, &[P1080]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(
        w.library_files(),
        [PILOT_1080.to_owned(), both.clone()],
        "the second episode has it still"
    );
    assert_eq!(library_bytes(&w, &both), w.video(BOTH_720));
    assert!(replaced(&w).is_empty());

    list(&w, &[P1080, SECOND_1080]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_1080, SECOND_AT_1080]);
    assert_eq!(
        replaced(&w),
        [(format!("1/{}", name_of(&both)), w.video(BOTH_720))]
    );
    assert_eq!(recorded(&w, id).await.len(), 2);
}

// What a person does to the files meanwhile.

#[tokio::test]
async fn a_file_a_person_replaced_while_a_better_one_was_fetched_is_theirs_and_stays() {
    let (mut w, id, job) = with_1080_fetched().await;
    fs::write(w.library.join(PILOT_720), b"my own copy").unwrap();
    w.step().await;

    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), b"my own copy");
    assert!(replaced(&w).is_empty());
    assert!(w.blocks(id).is_empty(), "the release is not to blame");
    assert_eq!(w.grab_end(&job).0.as_deref(), Some("imported"));
    assert_eq!(
        recorded(&w, id).await,
        [(1, PathBuf::from(PILOT_720), 11)],
        "the episode has it as it is"
    );
    // It is never upgraded by itself from now on.
    list(&w, &[P1080, PROPER, REAL_PROPER]);
    for _ in 0..10 {
        w.advance(DAY);
        w.step().await;
    }
    assert_eq!(w.downloaded(), [title(P720), title(P1080)]);
    assert_eq!(library_bytes(&w, PILOT_720), b"my own copy");
}

#[tokio::test]
async fn a_file_a_person_deleted_or_renamed_is_not_missed_and_the_new_one_is_filed() {
    for renamed in [true, false] {
        let (mut w, id, _) = with_1080_fetched().await;
        let old = w.library.join(PILOT_720);
        let mine = w.library.join(SEASON).join("favourite.mkv");
        if renamed {
            fs::rename(&old, &mine).unwrap();
        } else {
            fs::remove_file(&old).unwrap();
        }
        w.step().await;
        sound(&w).await;

        assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
        assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_1080));
        assert!(replaced(&w).is_empty(), "there was nothing to move");
        assert_eq!(rows(&w, "replaced_file"), 0);
        if renamed {
            assert_eq!(fs::read(&mine).unwrap(), w.video(P720));
        }
    }
}

#[tokio::test]
async fn a_link_or_a_folder_in_the_place_of_the_file_is_never_touched() {
    let (mut w, id, _) = with_1080_fetched().await;
    let old = w.library.join(PILOT_720);
    let elsewhere = w.dir.path().join("elsewhere.mkv");
    fs::rename(&old, &elsewhere)
        .or_else(|_| fs::copy(&old, &elsewhere).and_then(|_| fs::remove_file(&old)))
        .unwrap();
    symlink(&elsewhere, &old).unwrap();
    w.step().await;
    assert_eq!(fs::read_link(&old).unwrap(), elsewhere);
    assert_eq!(fs::read(&elsewhere).unwrap(), w.video(P720));
    assert!(replaced(&w).is_empty());
    assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_720));

    let (mut w, _, _) = with_1080_fetched().await;
    let old = w.library.join(PILOT_720);
    fs::remove_file(&old).unwrap();
    fs::create_dir(&old).unwrap();
    fs::write(old.join("inside.txt"), b"mine").unwrap();
    w.step().await;
    assert_eq!(fs::read(old.join("inside.txt")).unwrap(), b"mine");
    assert!(replaced(&w).is_empty());
}

/// Somebody's own file has the name the new one would get, and the next one too.
#[tokio::test]
async fn files_of_a_person_at_the_names_the_new_one_would_get_are_passed_by() {
    let (mut w, id, _) = with_1080_fetched().await;
    fs::write(w.library.join(PILOT_1080), b"mine").unwrap();
    fs::write(w.library.join(PILOT_1080_2), vec![0; 20_000]).unwrap();
    w.step().await;
    sound(&w).await;

    assert_eq!(library_bytes(&w, PILOT_1080), b"mine");
    assert_eq!(
        library_bytes(&w, PILOT_1080_2),
        vec![0; 20_000],
        "a file of the same size that is another"
    );
    let third = PILOT_1080.replace("Pilot [", "Pilot (3) [");
    assert_eq!(library_bytes(&w, &third), w.video(P1080));
    assert_eq!(recorded(&w, id).await[0].1, Path::new(&third));
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

/// The season's folder cannot be written: the new file waits where it is, and the old one is had.
#[tokio::test]
async fn a_library_that_takes_no_file_keeps_the_old_one_and_the_import_is_made_later() {
    use std::os::unix::fs::PermissionsExt;
    let (mut w, id, job) = with_1080_fetched().await;
    let season = w.library.join(SEASON);
    fs::set_permissions(&season, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(season.join("probe"), b"").is_ok() {
        println!("SKIP: this user writes where nobody may");
        return;
    }
    w.step().await;
    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert_eq!(w.grab_end(&job).1, 1, "one import failed");
    assert!(replaced(&w).is_empty());

    fs::set_permissions(&season, fs::Permissions::from_mode(0o755)).unwrap();
    w.advance(60);
    w.step().await;
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(replaced(&w)[0].1, w.video(P720));
    assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_1080));
}

/// The disk of the library is not mounted, and its mount point is there and empty: nothing is written
/// below it, and the import is made once the disk is back.
#[tokio::test]
async fn an_upgrade_waits_while_the_disk_of_the_file_is_away() {
    let (mut w, id, job) = with_1080_fetched().await;
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    fs::create_dir(&w.library).unwrap();
    for _ in 0..3 {
        w.step().await;
        w.advance(DAY);
    }
    let on_the_mount_point = w.library_files();
    fs::remove_dir_all(&w.library).unwrap();
    fs::rename(&away, &w.library).unwrap();
    assert_eq!(on_the_mount_point, [""; 0]);
    assert_eq!(w.grab_end(&job).0, None, "it still waits");
    sound(&w).await;

    w.step().await;
    sound(&w).await;
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_1080));
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

/// The better release is fetched while the disk is away, so its job is on the mount point too. The
/// episode is never said to have a file that is not in its library.
#[tokio::test]
async fn an_upgrade_that_is_fetched_while_the_disk_is_away_is_not_filed_below_its_mount_point() {
    let (mut w, id) = with_720().await;
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    fs::create_dir(&w.library).unwrap();
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    for grab in w.live_grabs().await {
        w.completed(&grab.nzo_id).await;
        w.step().await;
    }
    assert_eq!(w.library_files(), [""; 0]);
    fs::remove_dir_all(&w.library).unwrap();
    fs::rename(&away, &w.library).unwrap();
    w.advance(DAY);
    w.step().await;
    sound(&w).await;
    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_720));
}

/// A show that has no file yet has none whose folder could be missed.
#[tokio::test]
async fn the_first_file_of_a_show_waits_while_the_library_is_an_empty_mount_point() {
    let (mut w, id) = with_720().await;
    w.app.series().remove(id).await.unwrap();
    let away = w.library.with_extension("away");
    fs::rename(&w.library, &away).unwrap();
    fs::create_dir(&w.library).unwrap();
    list(&w, &[P1080]);
    w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    assert!(w.live_grabs().await.is_empty(), "nothing is grabbed");
    assert_eq!(files_below(&w.library), [""; 0]);
    fs::remove_dir(&w.library).unwrap();
    fs::rename(&away, &w.library).unwrap();
}

/// The new file is in its place and the old one cannot leave: both are whole, it is said once, and
/// the next step that can moves it.
#[tokio::test]
async fn a_replaced_file_that_cannot_leave_stays_and_is_moved_once_it_can() {
    let (mut w, _, _) = with_1080_fetched().await;
    let kept = w.library.join(INCOMING).join(REPLACED);
    fs::remove_dir(&kept).unwrap();
    fs::write(&kept, b"a file where the folder goes").unwrap();
    for _ in 0..3 {
        w.step().await;
        w.advance(60);
    }
    assert_eq!(w.library_files(), [PILOT_1080, PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    let warnings = w.store.recent_warnings(10).await.unwrap();
    let said = warnings
        .iter()
        .filter(|warning| warning.text.contains("could not be moved"))
        .count();
    assert_eq!(said, 1, "{warnings:?}");

    fs::remove_file(&kept).unwrap();
    w.step().await;
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

/// Two grabs of one episode: a job that failed is retried from History after a better release was
/// filed. The worse one does not replace the better.
#[tokio::test]
async fn a_worse_release_that_arrives_after_a_better_one_replaces_nothing() {
    let mut w = world(1).await;
    w.lose(P720);
    list(&w, &[P720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    let failed = w.live_grabs().await.remove(0).nzo_id;
    w.failed(&failed).await;
    list(&w, &[P1080]);
    w.advance(11 * 60);
    w.step().await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_1080]);

    w.news.set_faults(Faults::default());
    let retried = Retrier::new(
        w.app.store(),
        w.app.live().engine(),
        w.app.adder().grabber(),
        w.app.dispatcher(),
    )
    .retry(&failed, None)
    .await
    .unwrap();
    let Retried::Download(job) = retried else {
        panic!("{retried:?}");
    };
    w.completed(&job).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_1080));
    assert!(replaced(&w).is_empty());
    assert_eq!(w.grab_end(&job).0.as_deref(), Some("imported"));
}

/// The clock of a machine that boots with none: it goes back years, and then on.
#[tokio::test]
async fn a_clock_that_jumps_loses_no_file_and_never_downloads_again() {
    let (mut w, _, _) = with_1080_fetched().await;
    w.step().await;
    assert_eq!(replaced(&w).len(), 1);
    w.advance(-3_000 * DAY);
    w.step().await;
    assert_eq!(replaced(&w).len(), 1, "a clock gone back removes nothing");
    w.advance(3_000 * DAY + 6 * DAY);
    w.step().await;
    assert_eq!(replaced(&w).len(), 1);
    w.advance(4_000 * DAY);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
    assert_eq!(w.downloaded(), [title(P720), title(P1080)]);
}

/// A person takes the old file back, by a move or a copy, as the week ends.
#[tokio::test]
async fn an_old_file_a_person_took_back_is_theirs_when_the_week_is_over() {
    for copied in [true, false] {
        let (mut w, _, _) = with_1080_fetched().await;
        w.step().await;
        let folder = w.library.join(INCOMING).join(REPLACED).join("1");
        let kept = folder.join(name_of(PILOT_720));
        let back = w.library.join(PILOT_720);
        if copied {
            fs::copy(&kept, &back).unwrap();
            fs::write(folder.join("note.txt"), b"mine").unwrap();
        } else {
            fs::rename(&kept, &back).unwrap();
        }
        w.advance(8 * DAY);
        w.step().await;
        w.step().await;
        assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
        assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
        assert!(!kept.exists());
        assert_eq!(
            folder.join("note.txt").exists(),
            copied,
            "what a person put beside it stays"
        );
        assert_eq!(rows(&w, "replaced_file"), 0);
    }
}

/// The show is removed while its old files wait out their week, and added again.
#[tokio::test]
async fn a_show_that_is_removed_leaves_its_replaced_files_to_their_week() {
    let (mut w, id, _) = with_1080_fetched().await;
    w.step().await;
    w.app.series().remove(id).await.unwrap();
    w.step().await;
    assert_eq!(replaced(&w).len(), 1);
    assert_eq!(w.library_files(), [PILOT_1080]);
    let again = w.add_up_to(OFFICE, Resolution::R1080).await;
    assert_eq!(recorded(&w, again).await[0].1, Path::new(PILOT_1080));
    w.advance(7 * DAY);
    w.step().await;
    assert!(replaced(&w).is_empty());
    assert_eq!(library_bytes(&w, PILOT_1080), w.video(P1080));
}

// Replace.

/// Presses Replace once the indexer client has forgotten what the first search was answered.
async fn press_replace(w: &World, id: SeriesId) -> Result<(), SeriesError> {
    w.advance(11 * 60);
    let pilot = pilot(w, id).await;
    w.app.series().replace(id, pilot).await
}

#[tokio::test]
async fn replace_takes_another_release_of_the_same_resolution_and_blocks_the_one_it_had() {
    let mut w = world(1).await;
    list(&w, &[P720]);
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R720),
            Monitor::All,
        )
        .await;
    w.step().await;
    import(&mut w).await;
    let news = told(&w);
    list(&w, &[P720, OTHER_720]);

    press_replace(&w, id).await.unwrap();
    press_replace(&w, id).await.unwrap();
    assert_eq!(
        w.blocks(id),
        [(title(P720).to_owned(), "replaced".to_owned())]
    );
    assert_eq!(w.queued().await, 1, "pressed twice is asked once");
    assert!(w.episode(id, 1, 1).await.replacing());
    assert_eq!(w.library_files(), [PILOT_720], "the file stays until then");

    w.step().await;
    assert_eq!(w.live_titles().await, [title(OTHER_720)]);
    assert!(matches!(
        press_replace(&w, id).await,
        Err(SeriesError::Fetching)
    ));
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_720_2]);
    assert_eq!(library_bytes(&w, PILOT_720_2), w.video(OTHER_720));
    assert_eq!(
        replaced(&w),
        [(format!("1/{}", name_of(PILOT_720)), w.video(P720))]
    );
    assert!(!w.episode(id, 1, 1).await.replacing());
    assert_eq!(told(&w), news + 1, "what a person asked for is told");

    // The next Replace does not bring the first one back.
    press_replace(&w, id).await.unwrap();
    w.step().await;
    assert!(w.live_grabs().await.is_empty());
    assert_eq!(w.blocks(id).len(), 2);
    assert_eq!(w.library_files(), [PILOT_720_2]);
}

#[tokio::test]
async fn a_replace_that_finds_nothing_stays_asked_and_is_served_by_the_feed_and_the_schedule() {
    let mut w = world(1).await;
    list(&w, &[P1080]);
    let id = w
        .add(
            OFFICE,
            ResolutionFilter::Only(Resolution::R1080),
            Monitor::All,
        )
        .await;
    w.step().await;
    import(&mut w).await;
    // Neither the show nor the episode is monitored: a person asked.
    let pilot = pilot(&w, id).await;
    let series = w.app.series().clone();
    for target in [SeriesTarget::Episode(id, pilot), SeriesTarget::Show(id)] {
        series.set_monitored(target, false).await.unwrap();
    }
    press_replace(&w, id).await.unwrap();
    w.step().await;
    assert!(w.live_grabs().await.is_empty());
    assert!(w.episode(id, 1, 1).await.replacing());
    let asked = w.searches(id).len();
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.searches(id).len(), asked + 1, "a day after it was asked");

    list(&w, &[P1080, P720, PROPER]);
    feed(&mut w).await;
    assert_eq!(w.live_titles().await, [title(PROPER)]);
    import(&mut w).await;
    assert_eq!(library_bytes(&w, PILOT_1080_2), w.video(PROPER));
    assert_eq!(replaced(&w)[0].1, w.video(P1080));
}

#[tokio::test]
async fn keep_calls_replace_off_and_undoes_what_it_wrote() {
    let (mut w, id) = with_720().await;
    let pilot = pilot(&w, id).await;
    press_replace(&w, id).await.unwrap();
    w.app.series().keep(id, pilot).await.unwrap();
    w.app.series().keep(id, pilot).await.unwrap();
    assert!(!w.episode(id, 1, 1).await.replacing());
    assert!(w.blocks(id).is_empty());
    assert_eq!(w.queued().await, 0);
    list(&w, &[OTHER_720]);
    feed(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(w.downloaded(), [title(P720)]);
    let nobody = w.app.series().keep(id, EpisodeId::new(9_999)).await;
    assert!(matches!(nobody, Err(SeriesError::NotFound)));
}

/// Kept while the release that was to replace it is fetched: it stays.
#[tokio::test]
async fn a_file_kept_while_another_is_fetched_stays() {
    let mut w = world(1).await;
    list(&w, &[P720]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    import(&mut w).await;
    list(&w, &[OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    let pilot = pilot(&w, id).await;
    w.app.series().keep(id, pilot).await.unwrap();
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert!(replaced(&w).is_empty());
}

/// A file of the person's own, that fusenet found or that took the place of its own: Replace moves
/// what is there now, and blames no release.
#[tokio::test]
async fn replace_moves_the_file_that_is_there_when_it_is_pressed() {
    let (mut w, id) = with_720().await;
    fs::write(w.library.join(PILOT_720), b"a broken copy").unwrap();
    press_replace(&w, id).await.unwrap();
    assert!(w.blocks(id).is_empty());
    list(&w, &[OTHER_720]);
    w.step().await;
    import(&mut w).await;
    assert_eq!(library_bytes(&w, PILOT_720_2), w.video(OTHER_720));
    assert_eq!(
        replaced(&w),
        [(
            format!("1/{}", name_of(PILOT_720)),
            b"a broken copy".to_vec()
        )]
    );
    // It is not upgraded by itself after: it began as the person's own.
    list(&w, &[P1080]);
    feed(&mut w).await;
    assert!(w.live_grabs().await.is_empty());
}

/// Pressed, and then the person puts a good file there themselves while the other is fetched.
#[tokio::test]
async fn a_file_put_there_after_replace_was_pressed_is_the_one_asked_for() {
    let (mut w, id) = with_720().await;
    list(&w, &[OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    let job = w.live_grabs().await.remove(0).nzo_id;
    w.completed(&job).await;
    fs::write(w.library.join(PILOT_720), b"a good copy of mine").unwrap();
    w.step().await;
    assert_eq!(library_bytes(&w, PILOT_720), b"a good copy of mine");
    assert_eq!(w.library_files(), [PILOT_720]);
    assert!(replaced(&w).is_empty());
    assert!(!w.episode(id, 1, 1).await.replacing());
}

#[tokio::test]
async fn replace_of_a_file_that_is_gone_or_a_link_brings_another_and_touches_no_link() {
    let (mut w, id) = with_720().await;
    fs::remove_file(w.library.join(PILOT_720)).unwrap();
    list(&w, &[P720, OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    import(&mut w).await;
    assert_eq!(library_bytes(&w, PILOT_720_2), w.video(OTHER_720));
    assert!(replaced(&w).is_empty());

    let (mut w, id) = with_720().await;
    let old = w.library.join(PILOT_720);
    fs::remove_file(&old).unwrap();
    symlink("/nowhere/at/all.mkv", &old).unwrap();
    list(&w, &[P720, OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    import(&mut w).await;
    assert_eq!(library_bytes(&w, PILOT_720_2), w.video(OTHER_720));
    assert_eq!(
        fs::read_link(&old).unwrap(),
        Path::new("/nowhere/at/all.mkv")
    );
    assert!(replaced(&w).is_empty());
}

#[tokio::test]
async fn a_failed_replacement_is_followed_by_the_next_and_the_file_stays_until_one_is_good() {
    let (mut w, id) = with_720().await;
    w.lose(OTHER_720);
    list(&w, &[OTHER_720]);
    press_replace(&w, id).await.unwrap();
    w.step().await;
    let job = w.live_grabs().await.remove(0).nzo_id;
    w.failed(&job).await;
    list(&w, &[OTHER_720, P1080]);
    w.advance(11 * 60);
    w.step().await;
    assert_eq!(library_bytes(&w, PILOT_720), w.video(P720));
    assert!(w.episode(id, 1, 1).await.replacing());
    assert_eq!(
        w.live_titles().await,
        [title(P1080)],
        "the failure searches again at once"
    );
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_1080]);
    assert_eq!(replaced(&w)[0].1, w.video(P720));
}

#[tokio::test]
async fn replace_is_refused_for_what_has_no_file_and_with_no_indexer_and_writes_nothing() {
    let w = world(1).await;
    let id = w.add_all(OFFICE).await;
    let pilot = pilot(&w, id).await;
    for episode in [pilot, EpisodeId::new(9_999)] {
        let refused = w.app.series().replace(id, episode).await;
        assert!(matches!(refused, Err(SeriesError::NotFound)));
    }
    let mut spec = Spec::new(&FILES);
    spec.indexer = false;
    let w = World::start(spec).await;
    let refused = w.app.series().replace(id, pilot).await;
    assert!(matches!(refused, Err(SeriesError::NoIndexer)));
}

/// Two releases of a film-like quality that no wish orders are the same file twice.
#[tokio::test]
async fn a_better_source_of_the_same_resolution_is_left_alone() {
    let mut w = world(1).await;
    list(&w, &[P1080]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    let remux = "The.Office.S01E01.1080p.BluRay.REMUX-FUSE";
    w.indexer
        .set_releases(vec![release(remux, Some(TVDB), 1, 1, w.nzb(PROPER))]);
    feed(&mut w).await;
    assert!(w.live_grabs().await.is_empty());
    let state = w.state(id, 1, 1).await;
    assert!(matches!(state, EpisodeState::Have(quality) if quality.source == Source::WebDl));
}

/// The old files cannot leave for a while, so three files of one quality are in the season's folder:
/// one that gave way, the episode's, and the one a crash left unsettled. The import that runs again
/// takes the last, and neither of the others for it.
#[tokio::test]
async fn an_import_that_runs_again_tells_the_new_file_from_those_that_gave_way() {
    let mut w = world(1).await;
    let named = |file: usize| format!("The.Office.S01E01.720p.WEB.h264-N{file}");
    let listed = |w: &World, file: usize| release(&named(file), Some(TVDB), 1, 1, w.nzb(file));
    w.indexer.set_releases(vec![listed(&w, 0)]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    import(&mut w).await;
    let bring = async |w: &mut World, file: usize| {
        w.indexer.set_releases(vec![listed(w, file)]);
        press_replace(w, id).await.unwrap();
        w.step().await;
        let grab = w.live_grabs().await.remove(0);
        assert_eq!(grab.title, named(file));
        let row = w.completed(&grab.nzo_id).await;
        w.folder_of(&row)
    };
    bring(&mut w, 1).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT_720_2]);

    // From here on nothing can leave: the second gives way to the third and stays.
    let kept = w.library.join(INCOMING).join(REPLACED);
    let aside = w.dir.path().join("aside");
    fs::rename(&kept, &aside)
        .unwrap_or_else(|_| fs::rename(&kept, kept.with_file_name("aside")).unwrap());
    fs::write(&kept, b"in the way").unwrap();
    bring(&mut w, 2).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT_720_2, PILOT_720]);
    assert_eq!(recorded(&w, id).await[0].1, Path::new(PILOT_720));

    // The fourth is placed, and the process dies before it is settled.
    let folder = bring(&mut w, 3).await;
    let [video] = files_below(&folder).try_into().unwrap();
    let third = PILOT_720.replace("Pilot [", "Pilot (3) [");
    let job = w.live_grabs().await.remove(0).nzo_id;
    w.claim(&job, &third, w.video(3).len()).await;
    fs::rename(folder.join(video), w.library.join(&third)).unwrap();
    w.step().await;
    assert_eq!(recorded(&w, id).await[0].1, Path::new(&third));
    assert_eq!(library_bytes(&w, &third), w.video(3));
    assert_eq!(library_bytes(&w, PILOT_720_2), w.video(1));
    assert_eq!(library_bytes(&w, PILOT_720), w.video(2));
    fs::remove_file(&kept).unwrap();
    w.step().await;
    assert_eq!(w.library_files(), [third]);
    let left: Vec<Vec<u8>> = replaced(&w).into_iter().map(|(_, bytes)| bytes).collect();
    assert_eq!(left, [w.video(1), w.video(2)]);
}

// A person's file that is there before the first one of fusenet's.

/// Puts a file of a person's in the library at `path`, and says its bytes.
fn put(w: &World, path: &str) -> Vec<u8> {
    let bytes = b"a person's own copy".to_vec();
    let at = w.library.join(path);
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    fs::write(at, &bytes).unwrap();
    bytes
}

/// The file stood where the first import of the episode was to put its own. It is the episode's, and
/// no better release ever takes its place by itself: a file that is not fusenet's is not moved.
#[tokio::test]
async fn a_persons_file_in_the_way_of_the_first_import_is_never_replaced_by_itself() {
    let mut w = world(1).await;
    list(&w, &[P720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    let theirs = put(&w, PILOT_720);
    import(&mut w).await;
    assert_eq!(
        recorded(&w, id).await,
        [(1, PathBuf::from(PILOT_720), theirs.len() as u64)],
        "the episode has it"
    );
    assert_eq!(told(&w), 1);
    for better in [P1080, PROPER, REAL_PROPER] {
        list(&w, &[P720, better]);
        feed(&mut w).await;
        assert_eq!(w.live_titles().await, [""; 0], "{}", title(better));
    }
    w.advance(DAY);
    w.step().await;
    assert_eq!(
        w.live_titles().await,
        [""; 0],
        "nor by a search of the schedule"
    );
    assert_eq!(w.library_files(), [PILOT_720]);
    assert_eq!(library_bytes(&w, PILOT_720), theirs);
    assert_eq!(replaced(&w), []);

    // The person may ask for another all the same, and theirs is kept for a week.
    press_replace(&w, id).await.unwrap();
    w.step().await;
    import(&mut w).await;
    let kept = replaced(&w);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].1, theirs);
}

/// The review's: a job that has no video at all took the only copy a person had for its import, by the
/// name alone, and a better release then had it removed a week later.
#[tokio::test]
async fn a_persons_file_is_not_taken_for_that_of_a_job_that_has_no_video() {
    let mut w = World::start(Spec::new(&[("readme.txt", 5_000), ("good.mkv", 20_000)])).await;
    let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).tvdb(TVDB);
    w.tvmaze
        .set_shows(vec![show.episode(1, 1, "Pilot", Some(w.now() - DAY))]);
    let listed = |title, nzb| vec![release(title, Some(TVDB), 1, 1, nzb)];
    w.indexer.set_releases(listed(title(P720), w.nzb(0)));
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    let path = format!("{SEASON}/The Office (2005) - S01E01 - Pilot.mkv");
    let theirs = put(&w, &path);
    import(&mut w).await;
    assert_eq!(recorded(&w, id).await.len(), 1, "the episode has it");
    w.indexer.set_releases(listed(title(P1080), w.nzb(1)));
    feed(&mut w).await;
    assert_eq!(w.live_titles().await, [""; 0]);
    w.advance(7 * DAY + 60);
    w.step().await;
    assert_eq!(w.library_files(), [path.as_str()]);
    assert_eq!(library_bytes(&w, &path), theirs);
}

/// A pack that has no video for an episode whose file a person put there takes nothing from it, be it
/// of the name and the quality that one of the pack would have.
#[tokio::test]
async fn a_persons_file_of_an_episode_a_pack_did_not_bring_is_never_replaced_by_itself() {
    let mut w = world(2).await;
    let season = "The.Office.S01.720p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![pack(season, Some(TVDB), 1, w.nzb(P720))]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    let theirs = put(&w, SECOND_AT_720);
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_720, SECOND_AT_720]);
    let files: Vec<_> = recorded(&w, id).await;
    assert_eq!(files.len(), 2, "each episode has its file: {files:?}");
    list(&w, &[SECOND_1080]);
    feed(&mut w).await;
    assert_eq!(w.live_titles().await, [""; 0]);
    assert_eq!(library_bytes(&w, SECOND_AT_720), theirs);
    // The one fusenet filed is upgraded as ever.
    list(&w, &[P1080]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(w.library_files(), [PILOT_1080, SECOND_AT_720]);
    assert_eq!(library_bytes(&w, SECOND_AT_720), theirs);
}

#[tokio::test]
async fn a_score_upgrade_of_an_episode_needs_a_known_release_and_strictly_more_points() {
    let mut w = world(1).await;
    list(&w, &[P1080]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    import(&mut w).await;
    let wish = Wish {
        resolution: "balanced|14|0|0|0|@12:0|+10 HEVC|x265\n+2 Atmos"
            .parse()
            .unwrap(),
        upgrade: true,
    };
    w.app.series().set_wish(id, wish).await.unwrap();
    let tags = |w: &World, label: &str, i| {
        release(
            &format!("The.Office.S01E01.1080p.WEB.{label}-FUSE"),
            Some(TVDB),
            1,
            1,
            w.nzb(i),
        )
    };
    w.indexer.set_releases(vec![tags(&w, "HEVC", PROPER)]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(replaced(&w)[0].1, w.video(P1080));
    assert_eq!(
        fs::read(w.library.join(&recorded(&w, id).await[0].1)).unwrap(),
        w.video(PROPER)
    );
    w.indexer.set_releases(vec![tags(&w, "x265", REAL_PROPER)]);
    feed(&mut w).await;
    assert!(w.live_grabs().await.is_empty(), "equal scores do not churn");
    w.indexer
        .set_releases(vec![tags(&w, "x265.Atmos", REAL_PROPER)]);
    feed(&mut w).await;
    import(&mut w).await;
    assert_eq!(replaced(&w).len(), 2);
    assert_eq!(
        fs::read(w.library.join(&recorded(&w, id).await[0].1)).unwrap(),
        w.video(REAL_PROPER)
    );
}

#[tokio::test]
async fn subtitles_follow_upgrade_undo_and_expiry_only_while_unchanged() {
    let mut w = world(1).await;
    list(&w, &[P720]);
    let id = w.add_up_to(OFFICE, Resolution::R1080).await;
    w.step().await;
    let fetched = w.live_grabs().await.remove(0);
    let folder = w.folder_of(&w.completed(&fetched.nzo_id).await);
    let old = Path::new(FILES[P720].0);
    fs::write(folder.join(old.with_extension("en.srt")), b"original").unwrap();
    fs::write(folder.join(old.with_extension("fr.srt")), b"initial").unwrap();
    w.step().await;
    let old = w.library.join(PILOT_720);
    let new = w.library.join(PILOT_1080);
    assert_eq!(fs::read(old.with_extension("en.srt")).unwrap(), b"original");
    fs::write(old.with_extension("fr.srt"), b"changed").unwrap();
    fs::write(old.with_extension("es.srt"), b"personal").unwrap();
    list(&w, &[P720, P1080]);
    feed(&mut w).await;
    let fetched = w.live_grabs().await.remove(0);
    let folder = w.folder_of(&w.completed(&fetched.nzo_id).await);
    let release = Path::new(FILES[P1080].0);
    fs::write(folder.join(release.with_extension("en.srt")), b"upgrade").unwrap();
    fs::write(folder.join(release.with_extension("de.ass")), b"German").unwrap();
    w.step().await;
    let retained = w.library.join(INCOMING).join(REPLACED);
    let kept = retained.join("1").join(name_of(PILOT_720));
    assert_eq!(
        fs::read(kept.with_extension("en.srt")).unwrap(),
        b"original"
    );
    assert!(!old.with_extension("en.srt").exists());
    assert_eq!(fs::read(old.with_extension("fr.srt")).unwrap(), b"changed");
    assert_eq!(fs::read(old.with_extension("es.srt")).unwrap(), b"personal");
    assert_eq!(fs::read(new.with_extension("en.srt")).unwrap(), b"upgrade");
    assert!(
        w.app
            .series()
            .undo_upgrade(id, pilot(&w, id).await, 1)
            .await
            .unwrap()
    );
    assert_eq!(fs::read(old.with_extension("en.srt")).unwrap(), b"original");
    let displaced = retained.join("2").join(name_of(PILOT_1080));
    assert_eq!(
        fs::read(displaced.with_extension("en.srt")).unwrap(),
        b"upgrade"
    );
    fs::write(displaced.with_extension("de.ass"), b"edited").unwrap();
    w.advance(7 * DAY);
    w.step().await;
    assert!(!displaced.exists());
    assert!(!displaced.with_extension("en.srt").exists());
    assert_eq!(
        fs::read(displaced.with_extension("de.ass")).unwrap(),
        b"edited"
    );
    assert_eq!(fs::read(old.with_extension("en.srt")).unwrap(), b"original");
}
