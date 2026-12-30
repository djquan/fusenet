//! `server_day` through the store's public surface: a run's share is added to its server's row for
//! its day, never compared with what is there, and the sums the history header reads in SQL are the
//! sums the pure function makes of the rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::{Rng, TempDir};
use fusenet_server::domain::Timestamp;
use fusenet_server::domain::stats::{Calendar, DayCount, sums};
use fusenet_server::store::Store;

fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

fn count(server: &str, day: &str, bytes: u64, tried: u64, ok: u64) -> DayCount {
    DayCount {
        server: server.to_owned(),
        day: day.to_owned(),
        bytes,
        tried,
        ok,
        contribution: Default::default(),
    }
}

#[tokio::test]
async fn a_run_adds_to_the_row_of_its_server_and_day_and_never_replaces_it() {
    let dir = TempDir::new("server-day-add");
    let store = open(&dir);
    assert!(store.server_days().await.unwrap().is_empty());
    store
        .add_server_days(vec![count("news", "2026-12-05", 1_000, 10, 9)])
        .await
        .unwrap();
    store
        .add_server_days(vec![
            count("news", "2026-12-05", 250, 3, 3),
            count("backup", "2026-12-05", 40, 1, 0),
            count("news", "2026-12-06", 7, 1, 1),
        ])
        .await
        .unwrap();
    assert_eq!(
        store.server_days().await.unwrap(),
        [
            count("backup", "2026-12-05", 40, 1, 0),
            count("news", "2026-12-05", 1_250, 13, 12),
            count("news", "2026-12-06", 7, 1, 1),
        ],
        "oldest day first, then by server"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn sixty_four_tasks_adding_to_one_row_lose_no_update_and_the_sums_survive_a_restart() {
    let dir = TempDir::new("server-day-race");
    let store = open(&dir);
    let tasks: Vec<_> = (0..64)
        .map(|n| {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .add_server_days(vec![count("news", "2026-12-05", 1_000 + n, 2, 1)])
                    .await
                    .unwrap();
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    let expected = count("news", "2026-12-05", 64_000 + (0..64).sum::<u64>(), 128, 64);
    assert_eq!(
        store.server_days().await.unwrap(),
        std::slice::from_ref(&expected)
    );
    store.shutdown().await.unwrap();
    let again = open(&dir);
    assert_eq!(again.server_days().await.unwrap(), [expected]);
    again.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_empty_batch_and_a_count_of_nothing_change_nothing() {
    let dir = TempDir::new("server-day-empty");
    let store = open(&dir);
    store.add_server_days(Vec::new()).await.unwrap();
    assert!(store.server_days().await.unwrap().is_empty());
    store
        .add_server_days(vec![count("news", "2026-12-05", 5, 1, 1)])
        .await
        .unwrap();
    store
        .add_server_days(vec![count("news", "2026-12-05", 0, 0, 0)])
        .await
        .unwrap();
    assert_eq!(
        store.server_days().await.unwrap(),
        [count("news", "2026-12-05", 5, 1, 1)]
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_sums_the_database_makes_are_the_sums_of_the_rows_for_every_boundary() {
    let dir = TempDir::new("server-day-sums");
    let store = open(&dir);
    // Every day from 2026-11-01 to the middle of January, for two servers.
    let mut random = Rng::new(7);
    let first = fusenet_newznab::days_from_civil(2026, 11, 1);
    let mut rows = Vec::new();
    for day in 0..77 {
        let (year, month, date) = fusenet_newznab::civil_from_days(first + day);
        let text = format!("{year:04}-{month:02}-{date:02}");
        for server in ["news", "backup"] {
            rows.push(count(server, &text, random.between(1, 1_000_000), 3, 2));
        }
    }
    store.add_server_days(rows.clone()).await.unwrap();
    // 2026-12-05 is a Saturday: the week began on 2026-11-30, the month on 2026-12-01.
    for (offset, seconds) in [
        (0, 0),
        (0, 86_399),
        (1, 0),
        (2, 5),
        (-5, 43_200),
        (-4, 0),
        (-35, 1),
        (26, 1),
    ] {
        let now = Timestamp::from_secs(1_796_428_800 + offset * 86_400 + seconds);
        let calendar = Calendar::of(now);
        assert_eq!(
            store.server_sums(calendar.clone()).await.unwrap(),
            sums(&rows, &calendar),
            "{calendar:?}"
        );
    }
    let saturday = Calendar::of(Timestamp::from_secs(1_796_428_800 + 3_600));
    let by_hand = |from: &str, to: &str| -> u64 {
        rows.iter()
            .filter(|row| row.day.as_str() >= from && row.day.as_str() <= to)
            .map(|row| row.bytes)
            .sum()
    };
    let totals = store.server_sums(saturday).await.unwrap();
    assert_eq!(totals.day, by_hand("2026-12-05", "2026-12-05"));
    assert_eq!(totals.week, by_hand("2026-11-30", "2026-12-05"));
    assert_eq!(totals.month, by_hand("2026-12-01", "2026-12-05"));
    assert_eq!(
        totals.total,
        by_hand("2026-11-01", "2027-01-31"),
        "later days stay in the all-time total after the clock moves back"
    );
    store.shutdown().await.unwrap();
}
