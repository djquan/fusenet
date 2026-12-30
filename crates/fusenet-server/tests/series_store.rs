//! The tables of watched series on a real store: what is written in one commit, what a refresh
//! does to the episodes it finds, the grabs and how they end, the blocks, and the queue of
//! searches. The shows are values of `fusenet-tv`'s reader, with no TVmaze in between.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::series_kit;

use std::path::PathBuf;

use common::TempDir;
use fusenet_server::domain::{
    Asker, BlockReason, EpisodeId, FailKind, Monitor, ReleaseLink, SearchId, SeriesId,
    SeriesTarget, counts_as_aired,
};
use fusenet_server::store::{
    EpisodeFile, JobRelease, LibraryGrab, NewSeries, NewSeriesGrab, OnDisk, Refreshed, SearchScope,
    SeriesAdded, SeriesPick, Settlement, Store,
};
use fusenet_tv::Scheme;
use fusenet_tv::tvmaze::Show;
use series_kit::{any, at, file, nzo, quality, show};

struct Rig {
    dir: TempDir,
    store: Store,
}

fn rig() -> Rig {
    let dir = TempDir::new("series-store");
    let store = Store::open(common::lock(dir.path())).unwrap();
    Rig { dir, store }
}

impl Rig {
    async fn add(&self, show: Show, monitor: Monitor) -> SeriesId {
        let folder = format!("{} (2020)", show.name);
        match self
            .store
            .add_series(NewSeries {
                show,
                folder,
                on_disk: None,
                wish: any(),
                monitor,
                now: at(1_000),
            })
            .await
            .unwrap()
        {
            SeriesAdded::Created(id) => id,
            other => panic!("{other:?}"),
        }
    }

    async fn episodes(&self, id: SeriesId) -> Vec<(u16, u16, String, bool, EpisodeId)> {
        self.store
            .series_episodes(id)
            .await
            .unwrap()
            .unwrap()
            .episodes
            .into_iter()
            .map(|e| (e.season, e.number, e.title, e.monitored, e.id))
            .collect()
    }

    fn sql<T>(&self, read: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        read(&rusqlite::Connection::open(self.dir.path().join("fusenet.db")).unwrap())
    }

    fn count(&self, table: &str) -> i64 {
        self.sql(|conn| {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        })
    }
}

/// Three episodes, with TVmaze's ids `id * 10 + 1` to `+ 3`, which are 11 to 13 for show 1.
fn three(id: u32, name: &str) -> Show {
    show(
        id,
        name,
        Some((2020, 1, 1)),
        &[
            (id * 10 + 1, 1, 1, "One", Some(100)),
            (id * 10 + 2, 1, 2, "Two", Some(200)),
            (id * 10 + 3, 1, 3, "Three", Some(5_000)),
        ],
    )
}

// ---------------------------------------------------------------------------------------------
// Adding

#[tokio::test]
async fn a_show_is_stored_with_its_episodes_and_the_monitor_it_was_added_with() {
    let rig = rig();
    for (monitor, expected) in [
        (Monitor::All, [true, true, true]),
        (Monitor::Future, [false, false, true]),
        (Monitor::None, [false, false, false]),
    ] {
        let id = rig
            .add(three(rig_id(&monitor), "Show"), monitor.clone())
            .await;
        // Now is 1,000, and the third episode airs at 5,000.
        let monitored: Vec<bool> = rig.episodes(id).await.iter().map(|e| e.3).collect();
        assert_eq!(monitored, expected, "{monitor:?}");
        let row = rig.store.series(id).await.unwrap().unwrap();
        assert!(row.monitored, "{monitor:?}: the show is watched");
        assert_eq!(row.monitor_new, monitor != Monitor::None, "{monitor:?}");
        assert_eq!(row.refreshed, Some(at(1_000)), "it was just read");
        assert_eq!(row.added, at(1_000));
    }
}

fn rig_id(monitor: &Monitor) -> u32 {
    match monitor {
        Monitor::All => 1,
        Monitor::Future => 2,
        Monitor::None => 3,
        Monitor::Seasons(_) => 4,
    }
}

#[tokio::test]
async fn an_episode_with_no_date_is_future_and_one_that_airs_this_second_is_not() {
    let rig = rig();
    let id = rig
        .add(
            show(
                1,
                "Show",
                None,
                &[
                    (11, 1, 1, "Now", Some(1_000)),
                    (12, 1, 2, "Later", Some(1_001)),
                    (13, 1, 3, "Undated", None),
                ],
            ),
            Monitor::Future,
        )
        .await;
    let monitored: Vec<bool> = rig.episodes(id).await.iter().map(|e| e.3).collect();
    assert_eq!(monitored, [false, true, true]);
}

#[tokio::test]
async fn a_show_is_stored_once() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let again = rig
        .store
        .add_series(NewSeries {
            show: three(1, "Show Again"),
            folder: "Show Again".to_owned(),
            on_disk: None,
            wish: any(),
            monitor: Monitor::None,
            now: at(2_000),
        })
        .await
        .unwrap();
    assert_eq!(again, SeriesAdded::Existing(id));
    assert_eq!(rig.count("series"), 1);
    assert_eq!(rig.count("episode"), 3);
    assert_eq!(
        rig.store.series(id).await.unwrap().unwrap().title,
        "Show",
        "nothing was written"
    );
    assert_eq!(
        rig.store
            .series_by_tvmaze(1)
            .await
            .unwrap()
            .map(|row| row.id),
        Some(id)
    );
    assert_eq!(rig.store.series_by_tvmaze(2).await.unwrap(), None);
}

#[tokio::test]
async fn adding_all_queues_one_search_of_the_whole_show_and_the_other_monitors_none() {
    let rig = rig();
    let all = rig.add(three(1, "All"), Monitor::All).await;
    rig.add(three(2, "Future"), Monitor::Future).await;
    rig.add(three(3, "None"), Monitor::None).await;
    let searches = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(searches.len(), 1);
    assert_eq!(searches[0].series, all);
    assert_eq!(searches[0].scope, SearchScope::Show);
    assert_eq!(searches[0].asked, at(1_000));
}

#[tokio::test]
async fn a_show_whose_folder_is_taken_in_any_case_gets_its_tvmaze_id_in_brackets() {
    let rig = rig();
    let first = rig.add(three(1, "Same"), Monitor::None).await;
    let second = rig
        .store
        .add_series(NewSeries {
            show: three(2, "Same"),
            folder: "SAME (2020)".to_owned(),
            on_disk: None,
            wish: any(),
            monitor: Monitor::None,
            now: at(1_000),
        })
        .await
        .unwrap();
    let SeriesAdded::Created(second) = second else {
        panic!("{second:?}")
    };
    let folder = |id| rig.store.series(id);
    assert_eq!(folder(first).await.unwrap().unwrap().folder, "Same (2020)");
    assert_eq!(
        folder(second).await.unwrap().unwrap().folder,
        "SAME (2020) [2]"
    );
}

#[tokio::test]
async fn a_show_whose_files_were_looked_for_in_another_folder_than_it_gets_is_not_stored() {
    let rig = rig();
    rig.add(three(1, "Same"), Monitor::None).await;
    let add = |folder: &str| {
        let store = rig.store.clone();
        let on_disk = OnDisk {
            folder: folder.to_owned(),
            files: [((1, 2), file(EpisodeId::new(7)))].into(),
        };
        async move {
            store
                .add_series(NewSeries {
                    show: three(2, "Same"),
                    folder: "same (2020)".to_owned(),
                    on_disk: Some(on_disk),
                    wish: any(),
                    monitor: Monitor::All,
                    now: at(1_000),
                })
                .await
                .unwrap()
        }
    };
    let elsewhere = add("same (2020)").await;
    let SeriesAdded::Elsewhere(folder) = elsewhere else {
        panic!("{elsewhere:?}");
    };
    assert_eq!(folder, "same (2020) [2]");
    assert_eq!(rig.count("series"), 1);
    assert_eq!(rig.count("series_search"), 0);

    let SeriesAdded::Created(id) = add(&folder).await else {
        panic!("not stored");
    };
    let rows = rig.store.series_episodes(id).await.unwrap().unwrap();
    assert_eq!(rows.series.folder, folder);
    assert_eq!(
        rows.episodes
            .iter()
            .map(|e| e.file.clone())
            .collect::<Vec<_>>(),
        [None, Some(file(EpisodeId::new(7))), None]
    );
}

#[tokio::test]
async fn a_show_that_ends_in_the_middle_of_its_write_leaves_nothing() {
    let rig = rig();
    // Two episodes of one show share a season and number, which the reader never lets through.
    let broken = show(
        1,
        "Broken",
        None,
        &[(11, 1, 1, "One", None), (12, 1, 1, "Also one", None)],
    );
    let result = rig
        .store
        .add_series(NewSeries {
            show: broken,
            folder: "Broken".to_owned(),
            on_disk: None,
            wish: any(),
            monitor: Monitor::All,
            now: at(1),
        })
        .await;
    assert!(result.is_err());
    assert_eq!(rig.count("series"), 0);
    assert_eq!(rig.count("episode"), 0);
    assert_eq!(rig.count("series_search"), 0);
}

#[tokio::test]
async fn an_id_is_not_given_again_after_its_show_is_removed() {
    let rig = rig();
    let first = rig.add(three(1, "First"), Monitor::None).await;
    let episodes = rig.episodes(first).await;
    assert!(rig.store.remove_series(first).await.unwrap());
    let second = rig.add(three(2, "Second"), Monitor::None).await;
    assert!(second.get() > first.get());
    let after = rig.episodes(second).await;
    assert!(after[0].4.get() > episodes[2].4.get());
}

// ---------------------------------------------------------------------------------------------
// Refreshing

#[tokio::test]
async fn a_refresh_that_changes_nothing_says_so() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let refreshed = rig
        .store
        .refresh_series(id, three(1, "Show"), at(9_000))
        .await
        .unwrap();
    assert_eq!(refreshed, Some(Refreshed::default()));
    assert_eq!(
        rig.store.series(id).await.unwrap().unwrap().refreshed,
        Some(at(9_000)),
        "it was read"
    );
    assert_eq!(
        rig.store
            .refresh_series(SeriesId::new(99), three(1, "Show"), at(9_000))
            .await
            .unwrap(),
        None,
        "no such show"
    );
}

#[tokio::test]
async fn a_refresh_adds_the_new_episodes_with_the_monitor_of_the_show() {
    let rig = rig();
    for (tvmaze, monitor, expected) in [
        (1, Monitor::All, true),
        (2, Monitor::Future, true),
        (3, Monitor::None, false),
    ] {
        let id = rig.add(three(tvmaze, "Show"), monitor.clone()).await;
        let mut grown = three(tvmaze, "Show");
        grown.episodes.extend(
            show(
                tvmaze,
                "Show",
                None,
                &[
                    (tvmaze * 10 + 4, 1, 4, "Four", Some(50)),
                    (tvmaze * 10 + 5, 2, 1, "Next", None),
                ],
            )
            .episodes,
        );
        let refreshed = rig
            .store
            .refresh_series(id, grown, at(2_000))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            refreshed,
            Refreshed {
                added: 2,
                changed: 0,
                removed: 0
            },
            "{monitor:?}"
        );
        let episodes = rig.episodes(id).await;
        assert_eq!(episodes.len(), 5, "{monitor:?}");
        assert_eq!(episodes[3].2, "Four");
        assert_eq!(
            (episodes[3].3, episodes[4].3),
            (expected, expected),
            "a new episode takes the show's flag, aired or not: {monitor:?}"
        );
    }
}

#[tokio::test]
async fn a_refresh_takes_a_changed_title_and_air_date_and_the_shows_new_facts() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let mut changed = show(
        1,
        "Show: Renamed",
        Some((2021, 5, 5)),
        &[
            (11, 1, 1, "One, extended", Some(100)),
            (12, 1, 2, "Two", Some(300)),
            (13, 1, 3, "Three", Some(5_000)),
        ],
    );
    changed.status = Some("Ended".to_owned());
    changed.network = Some("HBO".to_owned());
    changed.tvdb = Some(77);
    changed.imdb = Some("tt1".to_owned());
    let refreshed = rig
        .store
        .refresh_series(id, changed, at(2_000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshed,
        Refreshed {
            added: 0,
            changed: 2,
            removed: 0
        }
    );
    let rows = rig.store.series_episodes(id).await.unwrap().unwrap();
    assert_eq!(rows.episodes[0].title, "One, extended");
    assert_eq!(rows.episodes[1].aired, Some(at(300)));
    let row = rows.series;
    assert_eq!(row.title, "Show: Renamed");
    assert_eq!(row.year, Some(2021));
    assert_eq!(row.status, "Ended");
    assert_eq!(row.network.as_deref(), Some("HBO"));
    assert_eq!((row.tvdb, row.imdb.as_deref()), (Some(77), Some("tt1")));
    assert_eq!(row.folder, "Show (2020)", "the folder is never renamed");
}

#[tokio::test]
async fn a_refresh_drops_what_tvmaze_dropped_unless_it_has_a_file() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let episodes = rig.episodes(id).await;
    let (one, two) = (episodes[0].4, episodes[1].4);
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &[one, two]))
        .await
        .unwrap();
    rig.store
        .settle_series_grab(
            &job,
            at(1_500),
            Settlement {
                files: vec![(one, file(one))],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    rig.store
        .queue_series_search(SeriesTarget::Episode(id, two), at(1_600), Asker::Watcher)
        .await
        .unwrap();

    let only_three = show(
        1,
        "Show",
        Some((2020, 1, 1)),
        &[(13, 1, 3, "Three", Some(5_000))],
    );
    let refreshed = rig
        .store
        .refresh_series(id, only_three, at(2_000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshed,
        Refreshed {
            added: 0,
            changed: 0,
            removed: 1
        }
    );
    let kept: Vec<(u16, u16)> = rig.episodes(id).await.iter().map(|e| (e.0, e.1)).collect();
    assert_eq!(kept, [(1, 1), (1, 3)], "the one with a file stays");
    let grab = rig.store.series_grab(&job).await.unwrap().unwrap();
    assert_eq!(grab.episodes, [one], "the dropped episode left the grab");
    let waiting = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(
        waiting.iter().map(|s| s.scope).collect::<Vec<_>>(),
        [SearchScope::Show],
        "the search for the dropped episode went with it"
    );
}

#[tokio::test]
async fn an_episode_tvmaze_gives_a_new_id_keeps_its_row_and_its_file() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let first = rig.episodes(id).await[0].4;
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &[first]))
        .await
        .unwrap();
    rig.store
        .settle_series_grab(
            &job,
            at(1_500),
            Settlement {
                files: vec![(first, file(first))],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    let merged = show(
        1,
        "Show",
        Some((2020, 1, 1)),
        &[
            (911, 1, 1, "One", Some(100)),
            (12, 1, 2, "Two", Some(200)),
            (13, 1, 3, "Three", Some(5_000)),
        ],
    );
    let refreshed = rig
        .store
        .refresh_series(id, merged, at(2_000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshed,
        Refreshed {
            added: 0,
            changed: 1,
            removed: 0
        }
    );
    let rows = rig.store.series_episodes(id).await.unwrap().unwrap();
    assert_eq!(rows.episodes.len(), 3);
    assert_eq!(rows.episodes[0].id, first, "the same row");
    assert_eq!(rows.episodes[0].tvmaze, 911);
    assert_eq!(rows.episodes[0].file, Some(file(first)));
}

#[tokio::test]
async fn episodes_that_swap_numbers_are_written_without_a_clash() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let before = rig.episodes(id).await;
    let swapped = show(
        1,
        "Show",
        Some((2020, 1, 1)),
        &[
            (11, 1, 2, "One", Some(100)),
            (12, 1, 1, "Two", Some(200)),
            (13, 1, 3, "Three", Some(5_000)),
        ],
    );
    let refreshed = rig
        .store
        .refresh_series(id, swapped, at(2_000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshed,
        Refreshed {
            added: 0,
            changed: 2,
            removed: 0
        }
    );
    let after = rig.episodes(id).await;
    assert_eq!(
        after
            .iter()
            .map(|e| (e.0, e.1, e.2.as_str()))
            .collect::<Vec<_>>(),
        [(1, 1, "Two"), (1, 2, "One"), (1, 3, "Three")]
    );
    assert_eq!(
        after[0].4, before[1].4,
        "each row is the episode TVmaze means"
    );
}

#[tokio::test]
async fn an_episode_that_moves_into_the_place_of_a_dropped_one_with_a_file_takes_it() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let second = rig.episodes(id).await[1].4;
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &[second]))
        .await
        .unwrap();
    rig.store
        .settle_series_grab(
            &job,
            at(1_500),
            Settlement {
                files: vec![(second, file(second))],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    // TVmaze drops episode 2, which has a file, and gives its number to episode 3.
    let moved = show(
        1,
        "Show",
        Some((2020, 1, 1)),
        &[
            (11, 1, 1, "One", Some(100)),
            (13, 1, 2, "Three", Some(5_000)),
        ],
    );
    let refreshed = rig
        .store
        .refresh_series(id, moved, at(2_000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshed,
        Refreshed {
            added: 0,
            changed: 1,
            removed: 1
        }
    );
    let after = rig.episodes(id).await;
    assert_eq!(
        after
            .iter()
            .map(|e| (e.0, e.1, e.2.as_str()))
            .collect::<Vec<_>>(),
        [(1, 1, "One"), (1, 2, "Three")]
    );
}

#[tokio::test]
async fn the_shows_due_for_a_read_are_the_least_recently_read_first() {
    let rig = rig();
    let mut ids = Vec::new();
    for (tvmaze, now) in [(1, 300), (2, 100), (3, 200)] {
        let id = match rig
            .store
            .add_series(NewSeries {
                show: three(tvmaze, &format!("Show {tvmaze}")),
                folder: format!("Show {tvmaze}"),
                on_disk: None,
                wish: any(),
                monitor: Monitor::None,
                now: at(now),
            })
            .await
            .unwrap()
        {
            SeriesAdded::Created(id) => id,
            SeriesAdded::Existing(id) => id,
            other => panic!("{other:?}"),
        };
        ids.push(id);
    }
    let due = |by: i64| {
        let store = rig.store.clone();
        async move { store.series_read_by(at(by), at(1_000)).await.unwrap() }
    };
    assert_eq!(due(99).await, Vec::<SeriesId>::new());
    assert_eq!(due(100).await, [ids[1]], "read at that second is due");
    assert_eq!(due(199).await, [ids[1]]);
    assert_eq!(due(1_000).await, [ids[1], ids[2], ids[0]]);
}

// ---------------------------------------------------------------------------------------------
// Monitoring, counts

#[tokio::test]
async fn monitoring_follows_the_target_and_names_nothing_that_is_not_there() {
    let rig = rig();
    let id = rig
        .add(
            show(
                1,
                "Show",
                None,
                &[
                    (11, 1, 1, "A", Some(1)),
                    (12, 1, 2, "B", Some(1)),
                    (13, 2, 1, "C", Some(1)),
                ],
            ),
            Monitor::All,
        )
        .await;
    let monitored = || async {
        rig.episodes(id)
            .await
            .iter()
            .map(|e| e.3)
            .collect::<Vec<_>>()
    };
    let episodes = rig.episodes(id).await;
    let set = |target, on| {
        let store = rig.store.clone();
        async move { store.set_series_monitored(target, on).await.unwrap() }
    };

    assert!(set(SeriesTarget::Season(id, 1), false).await);
    assert_eq!(monitored().await, [false, false, true]);
    assert!(set(SeriesTarget::Episode(id, episodes[0].4), true).await);
    assert_eq!(monitored().await, [true, false, true]);
    assert!(set(SeriesTarget::Show(id), false).await);
    assert_eq!(
        monitored().await,
        [true, false, true],
        "the show's flag is its own"
    );
    let show = rig.store.series(id).await.unwrap().unwrap();
    assert!(!show.monitored);
    assert!(show.monitor_new, "the rule for new episodes stays");
    assert!(set(SeriesTarget::Show(id), true).await);
    assert_eq!(monitored().await, [true, false, true]);
    assert!(rig.store.series(id).await.unwrap().unwrap().monitored);

    assert!(!set(SeriesTarget::Show(SeriesId::new(99)), true).await);
    assert!(!set(SeriesTarget::Season(id, 9), true).await);
    assert!(!set(SeriesTarget::Season(SeriesId::new(99), 1), true).await);
    assert!(!set(SeriesTarget::Episode(id, EpisodeId::new(9_999)), true).await);

    let other = rig.add(three(2, "Other"), Monitor::None).await;
    let others = rig.episodes(other).await[0].4;
    assert!(
        !set(SeriesTarget::Episode(id, others), true).await,
        "an episode of another show is not this show's"
    );
    assert!(!rig.episodes(other).await[0].3);
}

#[tokio::test]
async fn the_counts_of_a_show_are_those_of_its_episodes_at_the_time_asked() {
    let rig = rig();
    let id = rig
        .add(
            show(
                1,
                "Show",
                None,
                &[
                    (11, 1, 1, "had", Some(100)),
                    (12, 1, 2, "wanted", Some(100)),
                    (13, 1, 3, "unmonitored", Some(100)),
                    (14, 1, 4, "soon", Some(500)),
                    (15, 1, 5, "later", Some(900)),
                    (16, 1, 6, "undated", None),
                    (17, 1, 7, "had early", Some(2_000)),
                ],
            ),
            Monitor::All,
        )
        .await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    for unmonitored in [ids[2], ids[6]] {
        rig.store
            .set_series_monitored(SeriesTarget::Episode(id, unmonitored), false)
            .await
            .unwrap();
    }
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &[ids[0], ids[6]]))
        .await
        .unwrap();
    rig.store
        .settle_series_grab(
            &job,
            at(1_500),
            Settlement {
                files: vec![(ids[0], file(ids[0])), (ids[6], file(ids[6]))],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();

    let counts = rig.store.series_counts(at(600)).await.unwrap();
    assert_eq!(counts.len(), 1);
    // Aired by 600: 1 (has a file), 2, 3, which is not monitored, and 4; the file of the last,
    // which has not aired, counts as aired too.
    assert_eq!(
        (counts[0].had, counts[0].aired, counts[0].next_air),
        (2, 5, Some(at(900)))
    );
    let counts = rig.store.series_counts(at(5_000)).await.unwrap();
    assert_eq!(
        (counts[0].had, counts[0].aired, counts[0].next_air),
        (2, 6, None)
    );

    // The list counts in SQL by the rule the show's page counts by.
    let rows = rig.store.series_episodes(id).await.unwrap().unwrap();
    for now in [0, 99, 100, 499, 500, 600, 900, 1_999, 2_000, 5_000] {
        let by_rule = rows
            .episodes
            .iter()
            .filter(|e| counts_as_aired(e.aired, true, e.file.is_some(), at(now)))
            .count();
        let listed = rig.store.series_counts(at(now)).await.unwrap()[0].aired;
        assert_eq!(usize::try_from(listed).unwrap(), by_rule, "at {now}");
    }

    // A show that is not watched has aired as much as it did.
    rig.store
        .set_series_monitored(SeriesTarget::Show(id), false)
        .await
        .unwrap();
    let counts = rig.store.series_counts(at(600)).await.unwrap();
    assert_eq!((counts[0].had, counts[0].aired), (2, 5));
}

#[tokio::test]
async fn an_episode_with_a_live_grab_is_not_among_the_wanted_until_the_grab_is_settled() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let wanted = || async {
        let found = rig.store.wanted_shows(at(10_000), 100, 0).await.unwrap();
        (found.shows, found.episodes)
    };
    assert_eq!(wanted().await, (vec![id], 3));

    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &[ids[0], ids[1]]))
        .await
        .unwrap();
    assert_eq!(
        wanted().await,
        (vec![id], 1),
        "what is coming is not missing"
    );

    rig.store
        .settle_series_grab(
            &job,
            at(10_000),
            Settlement {
                files: vec![(ids[0], file(ids[0]))],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(wanted().await, (vec![id], 2));

    let rest = nzo();
    rig.store
        .record_series_grab(&rest, grab(id, &[ids[1], ids[2]]))
        .await
        .unwrap();
    assert_eq!(
        wanted().await,
        (vec![], 0),
        "a show whose every episode is coming wants nothing"
    );
}

#[tokio::test]
async fn a_show_read_for_what_it_misses_has_those_episodes_as_the_whole_show_has_them() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let (here, blocked) = (nzo(), nzo());
    for (job, episode) in [(&here, ids[0]), (&blocked, ids[1])] {
        let grab = grab(id, &[episode]);
        rig.store.record_series_grab(job, grab).await.unwrap();
    }
    let filed = Settlement {
        files: vec![(ids[0], file(ids[0]))],
        ..Settlement::default()
    };
    let failed = Settlement {
        block: Some(BlockReason::Removed),
        ..Settlement::default()
    };
    for (job, end) in [(&here, filed), (&blocked, failed)] {
        assert!(
            rig.store
                .settle_series_grab(job, at(900), end)
                .await
                .unwrap()
        );
    }

    let whole = rig.store.series_episodes(id).await.unwrap().unwrap();
    let missing = || async {
        rig.store
            .series_missing(id, at(1_000))
            .await
            .unwrap()
            .unwrap()
    };
    let read = missing().await;
    assert_eq!(read.episodes, whole.episodes[1..2], "the third is to air");
    assert_eq!(read.series, whole.series);
    assert_eq!(read.search, whole.search);
    assert_eq!(read.settled.len(), 1);
    assert_eq!(read.settled.get(&ids[1]), whole.settled.get(&ids[1]));

    // The number of an episode over all the seasons is its place among every one of them.
    rig.store
        .set_series_numbering(id, Scheme::Absolute)
        .await
        .unwrap();
    assert_eq!(missing().await.episodes, whole.episodes);
    assert_eq!(
        rig.store
            .series_missing(SeriesId::new(99), at(1))
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn the_shows_that_want_episodes_are_by_the_newest_they_want_a_page_at_a_time() {
    let rig = rig();
    let mut ids = Vec::new();
    for (tvmaze, name, last) in [(1, "Old", 100), (2, "New", 300), (3, "Between", 200)] {
        let base = tvmaze * 100;
        let episodes = [
            (base + 1, 1, 1, "A", Some(1)),
            (base + 2, 1, 2, "B", Some(last)),
            (base + 3, 1, 3, "C", Some(9_000)),
        ];
        ids.push(
            rig.add(show(tvmaze, name, None, &episodes), Monitor::All)
                .await,
        );
    }
    rig.add(three(4, "Unwatched"), Monitor::None).await;
    let page = |limit, offset| {
        let store = rig.store.clone();
        async move { store.wanted_shows(at(500), limit, offset).await.unwrap() }
    };
    let all = page(10, 0).await;
    assert_eq!(all.shows, [ids[1], ids[2], ids[0]]);
    assert_eq!(
        (all.shows_in_all, all.episodes),
        (3, 6),
        "none that is to air"
    );
    let second = page(2, 2).await;
    assert_eq!(second.shows, [ids[0]]);
    assert_eq!((second.shows_in_all, second.episodes), (3, 6));
}

#[tokio::test]
async fn the_list_of_shows_is_by_title_in_any_case() {
    let rig = rig();
    for (tvmaze, name) in [(1, "beta"), (2, "Alpha"), (3, "Gamma"), (4, "alpha two")] {
        rig.add(three(tvmaze, name), Monitor::None).await;
    }
    let titles: Vec<String> = rig
        .store
        .series_counts(at(0))
        .await
        .unwrap()
        .into_iter()
        .map(|counts| counts.series.title)
        .collect();
    assert_eq!(titles, ["Alpha", "alpha two", "beta", "Gamma"]);
}

// ---------------------------------------------------------------------------------------------
// Grabs

fn grab(series: SeriesId, episodes: &[EpisodeId]) -> NewSeriesGrab {
    NewSeriesGrab {
        indexer: 7,
        guid: "guid-1".to_owned(),
        title: "Show.S01E01E02.1080p.WEB-DL-GRP".to_owned(),
        pick: pick(series, episodes),
    }
}

/// What a show grabs a release for.
fn no_video(episodes: &str) -> BlockReason {
    BlockReason::NoVideo(episodes.to_owned())
}

fn pick(series: SeriesId, episodes: &[EpisodeId]) -> SeriesPick {
    SeriesPick {
        scene: Default::default(),
        series,
        quality: quality(),
        revision: 1,
        episodes: episodes.to_vec(),
        grabbed: at(1_100),
    }
}

#[tokio::test]
async fn the_job_of_a_shows_grab_and_the_grab_are_written_in_one_commit() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let first = rig.episodes(id).await[0].4;
    let add = |job: fusenet_server::domain::NzoId, pick: SeriesPick| async {
        let staged = rig.store.stage(b"an nzb".to_vec()).await.unwrap();
        rig.store
            .add_library_job(
                common::new_job(job, staged),
                JobRelease {
                    link: ReleaseLink {
                        id: None,
                        indexer: "Fake".to_owned(),
                        title: "Show.S01E01.1080p.WEB-DL-GRP".to_owned(),
                    },
                    once_of: Vec::new(),
                },
                LibraryGrab::Series(NewSeriesGrab {
                    indexer: 7,
                    guid: "guid-1".to_owned(),
                    title: "Show.S01E01.1080p.WEB-DL-GRP".to_owned(),
                    pick,
                }),
            )
            .await
    };

    let job = nzo();
    add(job.clone(), pick(id, &[first])).await.unwrap();
    assert!(rig.store.job(&job).await.unwrap().is_some());
    let grab = rig.store.series_grab(&job).await.unwrap().unwrap();
    assert_eq!((grab.series, grab.episodes), (id, vec![first]));
    assert_eq!(grab.title, "Show.S01E01.1080p.WEB-DL-GRP");
    assert!(grab.settled.is_none());

    // A search can have selected a release before a manual confirmation.
    // Hold the pending row through the real enqueue and check the savepoint.
    let another = rig.episodes(id).await[1].4;
    rig.sql(|conn| {
        conn.execute(
            "INSERT INTO manual_import(nzo_id,videos,pending)
         VALUES(?1,'[]',json_object('request',json_object('target',?2)))",
            rusqlite::params![job.as_str(), format!("episode-{}", another.get())],
        )
        .unwrap()
    });
    let reserved = nzo();
    assert!(matches!(
        add(reserved.clone(), pick(id, &[another])).await,
        Err(fusenet_server::store::StoreError::ImportPending)
    ));

    // A grab that cannot be recorded leaves no job behind: one of an episode that is not stored,
    // and one of a show that was removed while the release was fetched.
    let unstored = nzo();
    assert!(
        add(unstored.clone(), pick(id, &[EpisodeId::new(9_999)]))
            .await
            .is_err()
    );
    let removed = nzo();
    assert!(
        add(removed.clone(), pick(SeriesId::new(9_999), &[]))
            .await
            .is_err()
    );
    for job in [unstored, removed, reserved] {
        assert!(rig.store.job(&job).await.unwrap().is_none(), "{job}");
        assert!(
            rig.store.series_grab(&job).await.unwrap().is_none(),
            "{job}"
        );
    }
    assert_eq!((rig.count("job"), rig.count("series_grab")), (1, 1));
}

#[tokio::test]
async fn a_manual_import_holds_the_source_and_destination_movies_only_while_pending() {
    use fusenet_server::domain::MovieId;
    use fusenet_server::store::StoreError;
    let rig = rig();
    let id = nzo();
    let staged = rig.store.stage(b"an nzb".to_vec()).await.unwrap();
    rig.store
        .add_job(common::new_job(id.clone(), staged))
        .await
        .unwrap();
    rig.sql(|conn| {
        conn.execute_batch(
            "INSERT INTO movie(id,tmdb,title,status,folder,resolution,monitored,added)
              VALUES(1,603,'Film','Released','Film','1080p',1,1),
                    (2,604,'Other','Released','Other','1080p',1,1),
                    (3,605,'Free','Released','Free','1080p',1,1);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO movie_grab(nzo_id,movie,indexer,guid,title,quality,grabbed)
            VALUES(?1,1,1,'guid','Release','1080p',1)",
            [id.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO manual_import(nzo_id,videos,pending)
            VALUES(?1,'[]',json_object('request',json_object('target','movie-2')))",
            [id.as_str()],
        )
        .unwrap();
    });
    for movie in [1, 2] {
        assert!(matches!(
            rig.store.remove_movie(MovieId::new(movie)).await,
            Err(StoreError::ImportPending)
        ));
    }
    assert!(rig.store.remove_movie(MovieId::new(3)).await.unwrap());
    rig.sql(|conn| {
        conn.execute("UPDATE manual_import SET pending=NULL", [])
            .unwrap()
    });
    for movie in [1, 2] {
        assert!(rig.store.remove_movie(MovieId::new(movie)).await.unwrap());
    }
    assert_eq!(rig.count("manual_import"), 0);
}

/// A job of the Queue or of History leads to the show that grabbed it, at its first episode.
#[tokio::test]
async fn the_show_of_a_job_is_the_one_whose_grab_it_is_at_the_first_episode_of_the_grab() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let (pack, settled, by_hand) = (nzo(), nzo(), nzo());
    for (job, episodes) in [(&pack, &ids[1..]), (&settled, &ids[..1])] {
        rig.store
            .record_series_grab(job, grab(id, episodes))
            .await
            .unwrap();
    }
    rig.store
        .settle_series_grab(&settled, at(1_500), Settlement::default())
        .await
        .unwrap();
    let found = rig
        .store
        .series_of_jobs(vec![pack.clone(), settled.clone(), by_hand.clone()])
        .await
        .unwrap();
    let first = |episode| (id, "Show".to_owned(), episode);
    assert_eq!(found.get(&pack), Some(&first(ids[1])));
    assert_eq!(
        found.get(&settled),
        Some(&first(ids[0])),
        "one that ended is the show's still"
    );
    assert_eq!(found.get(&by_hand), None);

    rig.store.remove_series(id).await.unwrap();
    let none = rig.store.series_of_jobs(vec![pack]).await.unwrap();
    assert!(none.is_empty(), "a show that is removed has no page");
}

#[tokio::test]
async fn a_grab_is_live_with_its_episodes_until_it_is_settled_once() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let (older, newer) = (nzo(), nzo());
    let mut second = grab(id, &[ids[2]]);
    second.pick.grabbed = at(1_200);
    rig.store.record_series_grab(&newer, second).await.unwrap();
    rig.store
        .record_series_grab(&older, grab(id, &[ids[1], ids[0], ids[0]]))
        .await
        .unwrap();

    let live = rig.store.live_series_grabs().await.unwrap();
    assert_eq!(
        live.iter().map(|g| g.nzo_id.clone()).collect::<Vec<_>>(),
        [older.clone(), newer.clone()],
        "the oldest first"
    );
    assert_eq!(live[0].episodes, [ids[0], ids[1]], "once each, by id");
    assert_eq!(live[0].indexer, 7);
    assert_eq!(live[0].guid, "guid-1");
    assert_eq!(live[0].quality, quality());
    assert_eq!(live[0].series, id);
    assert_eq!(live[0].settled, None);
    let held = rig.store.series_episodes(id).await.unwrap().unwrap().grabs;
    assert_eq!(held.len(), 3);
    assert_eq!(held[&ids[2]], newer);

    assert!(
        rig.store
            .settle_series_grab(
                &older,
                at(1_500),
                Settlement {
                    files: vec![(ids[0], file(ids[0])), (ids[1], file(ids[1]))],
                    block: None,
                    ..Settlement::default()
                },
            )
            .await
            .unwrap()
    );
    let settled = rig.store.series_grab(&older).await.unwrap().unwrap();
    assert_eq!(settled.settled, Some(at(1_500)));
    let live_now: Vec<_> = rig
        .store
        .live_series_grabs()
        .await
        .unwrap()
        .into_iter()
        .map(|g| g.nzo_id)
        .collect();
    assert_eq!(live_now, std::slice::from_ref(&newer));
    let rows = rig.store.series_episodes(id).await.unwrap().unwrap();
    assert_eq!(rows.episodes[0].file, Some(file(ids[0])));
    assert_eq!(rows.grabs.len(), 1, "a settled grab holds nothing");

    // A step that runs again after a crash finds nothing to settle and changes nothing.
    assert!(
        !rig.store
            .settle_series_grab(
                &older,
                at(9_999),
                Settlement {
                    files: vec![(ids[2], file(ids[2]))],
                    block: Some(BlockReason::Removed),
                    ..Settlement::default()
                },
            )
            .await
            .unwrap()
    );
    assert_eq!(
        rig.store
            .series_grab(&older)
            .await
            .unwrap()
            .unwrap()
            .settled,
        Some(at(1_500))
    );
    assert_eq!(
        rig.store
            .series_episodes(id)
            .await
            .unwrap()
            .unwrap()
            .episodes[2]
            .file,
        None
    );
    assert!(
        rig.store
            .blocked_series_titles(id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !rig.store
            .settle_series_grab(&nzo(), at(1), Settlement::default())
            .await
            .unwrap(),
        "a job no grab has"
    );
    assert_eq!(rig.store.series_grab(&nzo()).await.unwrap(), None);
}

#[tokio::test]
async fn a_grab_whose_job_is_in_the_queue_again_is_not_settled() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let first = rig.episodes(id).await[0].4;
    let job = nzo();
    let staged = rig.store.stage(b"an nzb".to_vec()).await.unwrap();
    rig.store
        .add_library_job(
            common::new_job(job.clone(), staged),
            JobRelease {
                link: ReleaseLink {
                    id: None,
                    indexer: "Fake".to_owned(),
                    title: "Show.S01E01.1080p.WEB-DL-GRP".to_owned(),
                },
                once_of: Vec::new(),
            },
            LibraryGrab::Series(grab(id, &[first])),
        )
        .await
        .unwrap();
    // A watcher that read the job as failed, and settles after a retry put it back in the queue
    // under the same id, as Retry of a failed script does.
    assert!(
        !rig.store
            .settle_series_grab(
                &job,
                at(1_500),
                Settlement {
                    files: Vec::new(),
                    block: Some(BlockReason::Failed(Some(FailKind::Script))),
                    ..Settlement::default()
                },
            )
            .await
            .unwrap()
    );
    let grab = rig.store.series_grab(&job).await.unwrap().unwrap();
    assert_eq!(grab.settled, None, "the grab is still live");
    assert!(
        rig.store
            .blocked_series_titles(id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_grab_of_an_episode_that_is_not_stored_is_not_recorded_at_all() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let job = nzo();
    let result = rig
        .store
        .record_series_grab(&job, grab(id, &[ids[0], EpisodeId::new(9_999)]))
        .await;
    assert!(result.is_err());
    assert_eq!(rig.store.series_grab(&job).await.unwrap(), None);
    assert_eq!(rig.count("series_grab"), 0);
    assert_eq!(rig.count("series_grab_episode"), 0);
}

#[tokio::test]
async fn a_settlement_that_blocks_blocks_the_title_and_searches_for_the_episodes_without_a_file() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();

    // A job that failed: no file, the title is blocked, both episodes are looked for again.
    let failed = nzo();
    rig.store
        .record_series_grab(&failed, grab(id, &[ids[0], ids[1]]))
        .await
        .unwrap();
    assert!(
        rig.store
            .settle_series_grab(
                &failed,
                at(2_000),
                Settlement {
                    files: Vec::new(),
                    block: Some(BlockReason::Failed(Some(FailKind::Incomplete))),
                    ..Settlement::default()
                },
            )
            .await
            .unwrap()
    );
    assert_eq!(
        rig.store.blocked_series_titles(id).await.unwrap(),
        ["Show.S01E01E02.1080p.WEB-DL-GRP".to_owned()].into()
    );
    let searches = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(
        searches.iter().map(|s| s.scope).collect::<Vec<_>>(),
        [SearchScope::Episode(ids[0]), SearchScope::Episode(ids[1])]
    );
    assert!(
        searches
            .iter()
            .all(|s| s.series == id && s.asked == at(2_000))
    );

    // A job that imported one of its two episodes: the other is looked for again.
    let partial = nzo();
    let mut part = grab(id, &[ids[1], ids[2]]);
    part.title = "Other.S01E02E03.720p".to_owned();
    rig.store.record_series_grab(&partial, part).await.unwrap();
    rig.store
        .settle_series_grab(
            &partial,
            at(2_100),
            Settlement {
                files: vec![(ids[2], file(ids[2]))],
                block: Some(no_video("S01E02")),
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    let blocked = rig.store.blocked_series_titles(id).await.unwrap();
    assert_eq!(blocked.len(), 2);
    assert!(blocked.contains("Other.S01E02E03.720p"));
    let searches = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(
        searches.len(),
        2,
        "the search for the second episode waits already; the third has its file"
    );
}

#[tokio::test]
async fn a_title_blocked_again_is_one_row_with_the_last_reason() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    rig.store
        .block_series_title(id, "Bad.Release", "first", at(10))
        .await
        .unwrap();
    rig.store
        .block_series_title(id, "Bad.Release", "second", at(20))
        .await
        .unwrap();
    assert_eq!(rig.count("series_block"), 1);
    let (reason, blocked): (String, i64) = rig.sql(|conn| {
        conn.query_row("SELECT reason, blocked FROM series_block", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap()
    });
    assert_eq!((reason.as_str(), blocked), ("second", 20));
    assert!(
        rig.store
            .blocked_series_titles(SeriesId::new(99))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_titles_no_show_may_grab_again_are_those_grabbed_since_a_time_and_every_unsettled_one()
{
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let episodes = rig.episodes(id).await;
    let (old, recent, live) = (nzo(), nzo(), nzo());
    for (job, title, episode, grabbed, settle) in [
        (&old, "Old.S01E01.720p-A", episodes[0].4, 100, true),
        (&recent, "Recent.S01E02.720p-B", episodes[1].4, 900, true),
        (&live, "Live.S01E03.720p-C", episodes[2].4, 50, false),
    ] {
        let mut new = grab(id, &[episode]);
        new.title = title.to_owned();
        new.pick.grabbed = at(grabbed);
        rig.store.record_series_grab(job, new).await.unwrap();
        if settle {
            rig.store
                .settle_series_grab(job, at(1_000), Settlement::default())
                .await
                .unwrap();
        }
    }
    let since = |secs| {
        let store = rig.store.clone();
        async move {
            let mut titles: Vec<String> = store
                .series_grab_titles(at(secs), None)
                .await
                .unwrap()
                .into_iter()
                .collect();
            titles.sort();
            titles
        }
    };
    assert_eq!(
        since(0).await,
        [
            "Live.S01E03.720p-C",
            "Old.S01E01.720p-A",
            "Recent.S01E02.720p-B"
        ]
    );
    assert_eq!(
        since(500).await,
        ["Live.S01E03.720p-C", "Recent.S01E02.720p-B"],
        "an old grab that is settled is let go, one that is not is kept"
    );
    assert_eq!(since(5_000).await, ["Live.S01E03.720p-C"]);

    let other = rig.add(three(2, "Other"), Monitor::All).await;
    for (show, titles) in [
        (id, vec!["Live.S01E03.720p-C"]),
        (other, vec!["Live.S01E03.720p-C", "Recent.S01E02.720p-B"]),
    ] {
        let mut left: Vec<String> = rig
            .store
            .series_grab_titles(at(500), Some(show))
            .await
            .unwrap()
            .into_iter()
            .collect();
        left.sort();
        assert_eq!(
            left, titles,
            "a show may have its own settled grabs again, and no other's"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The queue of searches

#[tokio::test]
async fn a_search_that_waits_is_asked_once_and_stays_until_it_is_finished() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let ask = |target, now| {
        let store = rig.store.clone();
        async move {
            store
                .queue_series_search(target, at(now), Asker::Watcher)
                .await
                .unwrap()
                .is_some()
        }
    };
    assert!(ask(SeriesTarget::Show(id), 10).await);
    assert!(ask(SeriesTarget::Show(id), 20).await);
    assert!(ask(SeriesTarget::Season(id, 1), 30).await);
    assert!(ask(SeriesTarget::Season(id, 1), 40).await);
    assert!(ask(SeriesTarget::Episode(id, ids[1]), 50).await);
    assert!(ask(SeriesTarget::Episode(id, ids[1]), 60).await);
    assert!(ask(SeriesTarget::Episode(id, ids[0]), 70).await);

    let waiting = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(
        waiting
            .iter()
            .map(|s| (s.scope, s.asked))
            .collect::<Vec<_>>(),
        [
            (SearchScope::Show, at(10)),
            (SearchScope::Season(1), at(30)),
            (SearchScope::Episode(ids[1]), at(50)),
            (SearchScope::Episode(ids[0]), at(70)),
        ],
        "the first ask keeps its time"
    );
    assert_eq!(rig.store.queued_series_searches(2).await.unwrap().len(), 2);
    assert!(
        rig.store
            .queued_series_searches(0)
            .await
            .unwrap()
            .is_empty(),
        "a limit of none"
    );

    let finish = |id, now| {
        let store = rig.store.clone();
        async move {
            store
                .finish_series_search(id, at(now), 1, None)
                .await
                .unwrap()
        }
    };
    assert!(finish(waiting[0].id, 75).await);
    assert!(!finish(waiting[0].id, 76).await, "a search finishes once");
    assert!(!finish(SearchId::new(9_999), 77).await);
    assert_eq!(rig.store.queued_series_searches(10).await.unwrap().len(), 3);
    assert_eq!(
        rig.sql(|conn| conn
            .query_row(
                "SELECT finished, grabbed, note FROM series_search WHERE id = ?1",
                [waiting[0].id.get()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            )
            .unwrap()),
        (75_i64, 1_i64, None::<String>),
        "the row keeps what the search came to"
    );
    assert!(
        ask(SeriesTarget::Show(id), 80).await,
        "a search that ran can be asked again"
    );
    assert_eq!(rig.store.queued_series_searches(10).await.unwrap().len(), 4);
}

#[tokio::test]
async fn a_persons_search_is_before_the_watchers_and_takes_over_the_one_that_waits() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let ask = |target, now, asker| {
        let store = rig.store.clone();
        async move {
            assert!(
                store
                    .queue_series_search(target, at(now), asker)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
    };
    let waiting = || async {
        let searches = rig.store.queued_series_searches(10).await.unwrap();
        searches
            .iter()
            .map(|s| (s.scope, s.asked, s.asker))
            .collect::<Vec<_>>()
    };
    let (first, second) = (
        SeriesTarget::Episode(id, ids[0]),
        SeriesTarget::Episode(id, ids[1]),
    );
    ask(SeriesTarget::Show(id), 10, Asker::Watcher).await;
    ask(first, 20, Asker::Watcher).await;
    ask(second, 30, Asker::Person).await;
    assert_eq!(
        waiting().await,
        [
            (SearchScope::Episode(ids[1]), at(30), Asker::Person),
            (SearchScope::Show, at(10), Asker::Watcher),
            (SearchScope::Episode(ids[0]), at(20), Asker::Watcher),
        ]
    );

    ask(first, 40, Asker::Person).await;
    ask(second, 50, Asker::Watcher).await;
    assert_eq!(
        waiting().await,
        [
            (SearchScope::Episode(ids[0]), at(20), Asker::Person),
            (SearchScope::Episode(ids[1]), at(30), Asker::Person),
            (SearchScope::Show, at(10), Asker::Watcher),
        ],
        "asked for by a person it is a person's, and the watcher's ask does not take it back"
    );
}

#[tokio::test]
async fn the_searches_due_are_queued_longest_due_first_one_for_each_season_and_never_twice() {
    let rig = rig();
    // Aired at 100, 200 and 5,000: due first at 3,700, 3,800 and 8,600.
    let alpha = rig.add(three(1, "Alpha"), Monitor::All).await;
    // Aired at 150: due first at 3,750.
    let beta = rig
        .add(
            show(2, "Beta", None, &[(21, 2, 1, "One", Some(150))]),
            Monitor::All,
        )
        .await;
    let a: Vec<EpisodeId> = rig.episodes(alpha).await.iter().map(|e| e.4).collect();
    let b = rig.episodes(beta).await[0].4;
    let waiting = |rig: &Rig| {
        let store = rig.store.clone();
        async move {
            store
                .queued_series_searches(10)
                .await
                .unwrap()
                .into_iter()
                .map(|search| (search.series, search.scope))
                .collect::<Vec<_>>()
        }
    };
    let finish_all = |rig: &Rig, now| {
        let store = rig.store.clone();
        async move {
            for search in store.queued_series_searches(10).await.unwrap() {
                store
                    .finish_series_search(search.id, at(now), 0, None)
                    .await
                    .unwrap();
            }
        }
    };
    let due = |rig: &Rig, now, limit| {
        let store = rig.store.clone();
        async move {
            store
                .queue_due_series_searches(at(now), limit)
                .await
                .unwrap()
        }
    };
    assert_eq!(
        due(&rig, 10_000, 10).await,
        0,
        "the searches of the whole shows wait, and name every episode"
    );
    finish_all(&rig, 9_000).await;

    assert_eq!(due(&rig, 3_699, 10).await, 0, "nothing is due yet");
    assert_eq!(due(&rig, 10_000, 1).await, 1);
    assert_eq!(
        waiting(&rig).await,
        [(alpha, SearchScope::Season(1))],
        "the season due longest, which has three episodes due"
    );
    assert_eq!(due(&rig, 10_000, 10).await, 1);
    assert_eq!(due(&rig, 10_000, 10).await, 0, "each waits already");
    assert_eq!(
        waiting(&rig).await,
        [
            (alpha, SearchScope::Season(1)),
            (beta, SearchScope::Episode(b))
        ]
    );
    finish_all(&rig, 10_000).await;

    // The first episode was searched for at 10,000, which puts it at a day after it aired.
    rig.store
        .mark_series_searched(vec![a[0]], at(10_000))
        .await
        .unwrap();
    assert_eq!(due(&rig, 10_000, 10).await, 2);
    assert_eq!(
        waiting(&rig).await,
        [
            (beta, SearchScope::Episode(b)),
            (alpha, SearchScope::Season(1))
        ],
        "the one due at 3,750 before the season due at 3,800"
    );
    finish_all(&rig, 10_000).await;
    rig.store
        .mark_series_searched(vec![a[1], a[2], b], at(10_000))
        .await
        .unwrap();
    assert_eq!(due(&rig, 86_499, 10).await, 0);
    assert_eq!(due(&rig, 86_500, 10).await, 1);
    assert_eq!(
        waiting(&rig).await,
        [(alpha, SearchScope::Episode(a[0]))],
        "a day after it aired"
    );
    finish_all(&rig, 86_500).await;

    // Nothing is due of an episode with a file, a live grab, or no monitor, or of a show that
    // is not watched.
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(alpha, &[a[0]]))
        .await
        .unwrap();
    rig.store
        .settle_series_grab(
            &job,
            at(86_500),
            Settlement {
                files: vec![(a[0], file(a[0]))],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    rig.store
        .record_series_grab(&nzo(), grab(alpha, &[a[1]]))
        .await
        .unwrap();
    rig.store
        .set_series_monitored(SeriesTarget::Episode(alpha, a[2]), false)
        .await
        .unwrap();
    rig.store
        .set_series_monitored(SeriesTarget::Show(beta), false)
        .await
        .unwrap();
    assert_eq!(due(&rig, 100_000_000, 10).await, 0);
}

#[tokio::test]
async fn an_episode_is_held_while_five_of_its_grabs_were_blocked_in_the_week_before() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    let end = |episodes: Vec<EpisodeId>, settled, block: Option<BlockReason>| {
        let store = rig.store.clone();
        async move {
            let job = nzo();
            store
                .record_series_grab(&job, grab(id, &episodes))
                .await
                .unwrap();
            store
                .settle_series_grab(
                    &job,
                    at(settled),
                    Settlement {
                        files: Vec::new(),
                        block,
                        ..Settlement::default()
                    },
                )
                .await
                .unwrap();
        }
    };
    let held = |now| {
        let store = rig.store.clone();
        async move {
            let mut held: Vec<EpisodeId> = store
                .held_series_episodes(id, at(now))
                .await
                .unwrap()
                .into_iter()
                .collect();
            held.sort();
            held
        }
    };
    const WEEK: i64 = 7 * 86_400;
    // The first episode: four blocks of its own and a fifth of a grab of two episodes.
    for settled in [10_000, 20_000, 30_000, 40_000] {
        end(vec![ids[0]], settled, Some(no_video("S01E01"))).await;
    }
    assert!(held(40_000).await.is_empty(), "four are not enough");
    end(vec![ids[0], ids[1]], 50_000, Some(BlockReason::Removed)).await;
    assert_eq!(held(50_000).await, [ids[0]]);
    assert_eq!(held(10_000 + WEEK - 1).await, [ids[0]]);
    assert!(
        held(10_000 + WEEK).await.is_empty(),
        "the first block is a week old"
    );
    // A grab that was imported is no block.
    end(vec![ids[1]], 60_000, None).await;
    for settled in [61_000, 62_000, 63_000] {
        end(vec![ids[1]], settled, Some(BlockReason::Failed(None))).await;
    }
    assert_eq!(held(63_000).await, [ids[0]], "the second has four blocks");
    assert!(
        held(63_000).await.iter().all(|episode| *episode != ids[2]),
        "and the third none"
    );
    assert!(
        rig.store
            .held_series_episodes(SeriesId::new(99), at(63_000))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_settlement_does_not_search_for_an_episode_its_block_holds() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    for settled in 1..=5 {
        let job = nzo();
        rig.store
            .record_series_grab(&job, grab(id, &[ids[0], ids[1]]))
            .await
            .unwrap();
        rig.store
            .settle_series_grab(
                &job,
                at(10_000 + settled),
                Settlement {
                    files: Vec::new(),
                    block: Some(no_video("S01E01")),
                    ..Settlement::default()
                },
            )
            .await
            .unwrap();
        let waiting: Vec<SearchScope> = rig
            .store
            .queued_series_searches(10)
            .await
            .unwrap()
            .into_iter()
            .map(|search| search.scope)
            .collect();
        if settled < 5 {
            assert_eq!(
                waiting,
                [SearchScope::Episode(ids[0]), SearchScope::Episode(ids[1])],
                "block {settled}"
            );
        } else {
            assert!(
                waiting.is_empty(),
                "the fifth block holds both: {waiting:?}"
            );
        }
        for search in rig.store.queued_series_searches(10).await.unwrap() {
            rig.store
                .finish_series_search(search.id, at(10_000 + settled), 0, None)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn a_search_of_nothing_that_is_there_is_not_queued() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::None).await;
    let other = rig.add(three(2, "Other"), Monitor::None).await;
    let others = rig.episodes(other).await[0].4;
    for target in [
        SeriesTarget::Show(SeriesId::new(99)),
        SeriesTarget::Season(id, 2),
        SeriesTarget::Season(SeriesId::new(99), 1),
        SeriesTarget::Episode(id, EpisodeId::new(9_999)),
        SeriesTarget::Episode(id, others),
    ] {
        assert!(
            !rig.store
                .queue_series_search(target, at(1), Asker::Person)
                .await
                .unwrap()
                .is_some(),
            "{target:?}"
        );
    }
    assert_eq!(rig.count("series_search"), 0);
}

// ---------------------------------------------------------------------------------------------
// Removing

#[tokio::test]
async fn removing_a_show_takes_every_row_that_belongs_to_it_and_no_other() {
    let rig = rig();
    let gone = rig.add(three(1, "Gone"), Monitor::All).await;
    let kept = rig.add(three(2, "Kept"), Monitor::All).await;
    for id in [gone, kept] {
        let ids: Vec<EpisodeId> = rig.episodes(id).await.iter().map(|e| e.4).collect();
        let job = nzo();
        rig.store
            .record_series_grab(&job, grab(id, &[ids[0], ids[1]]))
            .await
            .unwrap();
        rig.store
            .settle_series_grab(
                &job,
                at(1_500),
                Settlement {
                    files: vec![(ids[0], file(ids[0]))],
                    block: Some(no_video("S01E02")),
                    ..Settlement::default()
                },
            )
            .await
            .unwrap();
        rig.store
            .record_series_grab(
                &nzo(),
                NewSeriesGrab {
                    title: "live".to_owned(),
                    ..grab(id, &[ids[2]])
                },
            )
            .await
            .unwrap();
        rig.store
            .queue_series_search(SeriesTarget::Season(id, 1), at(2_000), Asker::Watcher)
            .await
            .unwrap();
    }
    let tables = [
        "series",
        "episode",
        "series_grab",
        "series_grab_episode",
        "series_block",
        "series_search",
    ];
    let before: Vec<i64> = tables.iter().map(|t| rig.count(t)).collect();
    assert_eq!(before, [2, 6, 4, 6, 2, 6], "two of each, and the searches");

    assert!(rig.store.remove_series(gone).await.unwrap());
    let after: Vec<i64> = tables.iter().map(|t| rig.count(t)).collect();
    assert_eq!(after, [1, 3, 2, 3, 1, 3], "half of each is left");
    assert!(rig.store.series(gone).await.unwrap().is_none());
    assert!(rig.store.series_episodes(gone).await.unwrap().is_none());
    assert!(rig.store.series(kept).await.unwrap().is_some());

    assert!(
        !rig.store.remove_series(gone).await.unwrap(),
        "already gone"
    );
    assert!(rig.store.remove_series(kept).await.unwrap());
    for table in tables {
        assert_eq!(rig.count(table), 0, "{table}");
    }
}

/// The path of an episode's file is stored as text and read back as the path.
#[tokio::test]
async fn an_episodes_file_is_stored_and_read_back_whole() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let first = rig.episodes(id).await[0].4;
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &[first]))
        .await
        .unwrap();
    let placed = EpisodeFile {
        path: PathBuf::from("Show (2020)/Season 01/Show (2020) - S01E01 - One [1080p WEB-DL].mkv"),
        size: u64::try_from(i64::MAX).unwrap(),
        quality: quality(),
    };
    rig.store
        .settle_series_grab(
            &job,
            at(1_500),
            Settlement {
                files: vec![(first, placed.clone())],
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    let rows = rig.store.series_episodes(id).await.unwrap().unwrap();
    assert_eq!(rows.episodes[0].file, Some(placed));

    let too_big = nzo();
    rig.store
        .record_series_grab(&too_big, grab(id, &[rig.episodes(id).await[1].4]))
        .await
        .unwrap();
    let refused = rig
        .store
        .settle_series_grab(
            &too_big,
            at(1_600),
            Settlement {
                files: vec![(
                    first,
                    EpisodeFile {
                        size: u64::MAX,
                        ..file(first)
                    },
                )],
                block: None,
                ..Settlement::default()
            },
        )
        .await;
    assert!(refused.is_err(), "a size SQLite cannot hold");
    assert!(
        rig.store
            .live_series_grabs()
            .await
            .unwrap()
            .iter()
            .any(|g| g.nzo_id == too_big),
        "it stays live: nothing was written"
    );
}

/// What the store keeps of a file beside its path, size and quality.
fn kept(rig: &Rig, episode: EpisodeId) -> (Option<String>, Option<i64>, Option<i64>, Option<i64>) {
    rig.sql(|db| {
        db.query_row(
            "SELECT file_release, file_first, file_at, replace_asked FROM episode WHERE id = ?1",
            [episode.get()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
    })
}

#[tokio::test]
async fn a_file_remembers_its_release_and_when_the_first_one_came_and_is_news_once() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let one = rig.episodes(id).await[0].4;
    let settle = async |release: &str, now: i64| {
        let job = nzo();
        let grab = NewSeriesGrab {
            title: release.to_owned(),
            ..grab(id, &[one])
        };
        rig.store.record_series_grab(&job, grab).await.unwrap();
        let settlement = Settlement {
            files: vec![(one, file(one))],
            block: None,
            ..Settlement::default()
        };
        let settled = rig.store.settle_series_grab(&job, at(now), settlement);
        assert!(settled.await.unwrap());
        rig.store.notice_topics().await.unwrap().len()
    };
    assert_eq!(settle("First", 100).await, 1, "an episode that had no file");
    assert_eq!(
        kept(&rig, one),
        (Some("First".into()), Some(100), Some(100), None)
    );
    let waiting = &rig.store.notice_topics().await.unwrap()[0].waiting;
    let ids = waiting.iter().map(|event| event.id).collect();
    assert!(
        rig.store
            .route_notices(ids, None, Vec::new(), at(110))
            .await
            .unwrap()
    );
    assert_eq!(settle("Better", 200).await, 0, "a better file is no news");
    assert_eq!(
        kept(&rig, one),
        (Some("Better".into()), Some(100), Some(200), None),
        "the window counts from the first"
    );
    rig.sql(|db| {
        db.execute("UPDATE episode SET replace_asked = 250", [])
            .unwrap();
    });
    assert_eq!(settle("Asked", 300).await, 1, "what a person asked for is");
    assert_eq!(
        kept(&rig, one),
        (Some("Asked".into()), Some(100), Some(300), None)
    );
}

/// The review's phone was told of a bad episode five times a week for as long as it had bad releases:
/// each block that grew a week old let one more be tried, which held the episode again.
#[tokio::test]
async fn an_episode_that_goes_on_failing_is_told_of_once_and_again_when_it_was_free_meanwhile() {
    const WEEK: i64 = 7 * 86_400;
    let rig = rig();
    let id = rig.add(three(526, "The Office"), Monitor::None).await;
    let pilot = rig.episodes(id).await[0].4;
    let told = |rig: &Rig| -> i64 {
        rig.sql(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM notice_event WHERE topic LIKE 'failed%'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        })
    };
    let fail = async |settled: i64| {
        let nzo_id = nzo();
        let new = grab(id, &[pilot]);
        rig.store.record_series_grab(&nzo_id, new).await.unwrap();
        let settlement = Settlement {
            block: Some(BlockReason::Failed(Some(FailKind::Incomplete))),
            ..Settlement::default()
        };
        let done = rig
            .store
            .settle_series_grab(&nzo_id, at(settled), settlement);
        assert!(done.await.unwrap());
    };
    // Four at one moment, and the fifth with them.
    for _ in 0..4 {
        fail(10_000).await;
    }
    assert_eq!(told(&rig), 0);
    fail(10_000).await;
    assert_eq!(told(&rig), 1, "the watcher gives it up now");
    // For two months each week lets five more be tried, one after the other.
    let mut now = 10_000;
    for _ in 0..8 {
        now += WEEK + 3_601;
        for minute in 0..5 {
            fail(now + minute * 900).await;
        }
    }
    let after = told(&rig);
    assert_eq!(
        after, 9,
        "a hold that ended, all of its blocks being old, begins again"
    );
    // One block at a time grows old: the hold never ends.
    let mut oldest = Vec::from_iter((0..5).map(|minute| now + minute * 900));
    for _ in 0..30 {
        let next = oldest.remove(0) + WEEK;
        fail(next).await;
        oldest.push(next);
    }
    assert_eq!(told(&rig), after, "and is told of once");
}

#[tokio::test]
async fn a_zero_weekly_replacement_limit_holds_only_the_failed_episodes_for_seven_days() {
    let rig = rig();
    let id = rig.add(three(1, "Show"), Monitor::All).await;
    let ids: Vec<_> = rig.episodes(id).await.iter().map(|e| e.4).collect();
    rig.store.set_meta(fusenet_server::store::MetaKey::Automation,
        r#"{"period":"month","quota":"","windows":[],"providers":{},"backup":"","replacements":0}"#).await.unwrap();
    let initial = rig.store.queued_series_searches(10).await.unwrap();
    assert_eq!(initial.len(), 1);
    rig.store
        .finish_series_search(initial[0].id, at(9_999), 1, None)
        .await
        .unwrap();
    let job = nzo();
    rig.store
        .record_series_grab(&job, grab(id, &ids[..2]))
        .await
        .unwrap();
    rig.store
        .settle_series_grab(
            &job,
            at(10_000),
            Settlement {
                block: Some(no_video("S01E01")),
                ..Settlement::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        rig.store
            .held_series_episodes(id, at(10_000))
            .await
            .unwrap(),
        ids[..2].iter().copied().collect()
    );
    assert!(
        rig.store
            .queued_series_searches(10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        rig.store
            .held_series_episodes(id, at(10_000 + 7 * 86400))
            .await
            .unwrap()
            .is_empty()
    );
}
