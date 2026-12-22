//! What Home and the calendar read of a real store: what arrived, what comes, what is wanted, and
//! which days are in the feed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::{self, TempDir};
use crate::series_kit::{any, at, show};

use fusenet_server::domain::Monitor;
use fusenet_server::store::{Airs, CalendarMovie, NewSeries, Store, Week};
use fusenet_tv::AirDate;
use rusqlite::Connection;

const DAY: i64 = 86_400;
/// 2024-01-15T00:00:00Z, and half past midnight on it is now.
const TODAY: i64 = 1_705_276_800;
const NOW: i64 = TODAY + 1_800;

struct Rig {
    dir: TempDir,
    store: Store,
}

impl Rig {
    fn new() -> Self {
        let dir = TempDir::new("arrivals");
        let store = Store::open(common::lock(dir.path())).unwrap();
        Self { dir, store }
    }

    /// A show with an episode at each of these moments, all monitored: episode `n` of season 1 has
    /// TVmaze's id `id * 10 + n` and the title `Episode n`.
    async fn show(&self, id: u32, name: &str, moments: &[i64]) {
        let titles: Vec<String> = (1..=moments.len())
            .map(|n| format!("Episode {n}"))
            .collect();
        let episodes: Vec<_> = (1..)
            .zip(moments)
            .map(|(n, at)| {
                let title = titles[usize::from(n) - 1].as_str();
                (id * 10 + u32::from(n), 1, n, title, Some(*at))
            })
            .collect();
        self.store
            .add_series(NewSeries {
                show: show(id, name, None, &episodes),
                folder: name.to_owned(),
                on_disk: None,
                wish: any(),
                monitor: Monitor::All,
                now: at(1_000),
            })
            .await
            .unwrap();
    }

    fn sql(&self, statement: &str) {
        Connection::open(self.dir.path().join("fusenet.db"))
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    fn movie(&self, tmdb: u32, title: &str, columns: &str, values: &str) {
        self.sql(&format!(
            "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, {columns}) \
             VALUES ({tmdb}, '{title}', 2024, 'Released', '{title}', 'any', 1, 1000, {values})"
        ));
    }

    async fn week(&self) -> Week {
        self.store
            .week(at(NOW), at(NOW - 7 * DAY), at(NOW + 7 * DAY))
            .await
            .unwrap()
    }
}

fn day(text: &str) -> AirDate {
    AirDate::parse_iso(text).unwrap()
}

#[tokio::test]
async fn what_arrived_is_the_first_file_of_an_episode_the_newest_first() {
    let rig = Rig::new();
    rig.show(1, "Harbor Lights", &[1, 2, 3, 4, 5]).await;
    let file = |number: u32, first: &str, last: i64| {
        rig.sql(&format!(
            "UPDATE episode SET file = 'x{number}', file_first = {first}, file_at = {last} WHERE number = {number}"
        ));
    };
    file(1, &(NOW - 2 * DAY).to_string(), NOW - 2 * DAY);
    file(2, &(NOW - 60).to_string(), NOW - 60);
    // A better file of an episode that has been here for a month is no arrival.
    file(3, &(NOW - 30 * DAY).to_string(), NOW - 60);
    // One from before fusenet kept the first time has only the last.
    file(4, "NULL", NOW - DAY);
    file(5, &(NOW - 8 * DAY).to_string(), NOW - 8 * DAY);
    let week = rig.week().await;
    let arrived: Vec<_> = week
        .arrived
        .iter()
        .map(|row| (row.episode.number, NOW - row.at.secs()))
        .collect();
    assert_eq!(arrived, [(2, 60), (4, DAY), (1, 2 * DAY)]);
    assert_eq!(week.arrived[0].episode.show, "Harbor Lights");
}

#[tokio::test]
async fn what_comes_is_what_airs_after_now_and_within_the_days_asked_for() {
    let rig = Rig::new();
    let ahead = [0, 1, DAY, 7 * DAY, 7 * DAY + 1].map(|secs| NOW + secs);
    rig.show(1, "Harbor Lights", &ahead).await;
    rig.show(2, "Unwatched", &[NOW + DAY]).await;
    rig.sql("UPDATE series SET monitored = 0 WHERE title = 'Unwatched'");
    let numbers =
        |week: &Week| -> Vec<u16> { week.coming.iter().map(|row| row.episode.number).collect() };
    assert_eq!(numbers(&rig.week().await), [2, 3, 4]);
    rig.sql("UPDATE episode SET monitored = 0 WHERE number = 3");
    assert_eq!(numbers(&rig.week().await), [2, 4]);
    // One that has a day and no time says its day.
    rig.sql("UPDATE episode SET timed = 0, airdate = '2024-01-16' WHERE number = 4");
    let week = rig.week().await;
    assert_eq!(week.coming[0].airs, Airs::At(at(NOW + 1)));
    assert_eq!(week.coming[1].airs, Airs::On(day("2024-01-16")));
}

/// A day with no time is told of as coming until it is over, also in the Americas, where it goes on after
/// the moment that TVmaze or TMDB has for it.
#[tokio::test]
async fn a_day_with_no_time_goes_on_coming_until_it_is_over() {
    let rig = Rig::new();
    rig.show(1, "Harbor Lights", &[NOW - 17 * 3_600, NOW - 19 * 3_600])
        .await;
    rig.movie(1, "Out today", "digital", &(NOW - 29 * 3_600).to_string());
    rig.movie(
        2,
        "Out yesterday",
        "digital",
        &(NOW - 31 * 3_600).to_string(),
    );
    let upcoming = || async {
        let upcoming = rig.store.upcoming_episodes(at(NOW), at(NOW + DAY)).await;
        upcoming
            .unwrap()
            .iter()
            .map(|row| row.number)
            .collect::<Vec<_>>()
    };
    let week = rig.week().await;
    assert_eq!(week.coming.len(), 0, "an episode with a time has aired");
    let days: Vec<_> = week
        .coming_movies
        .iter()
        .map(|movie| movie.title.as_str())
        .collect();
    assert_eq!(days, ["Out today"]);
    rig.sql("UPDATE episode SET timed = 0, airdate = '2024-01-14'");
    let coming: Vec<_> = rig
        .week()
        .await
        .coming
        .iter()
        .map(|row| row.episode.number)
        .collect();
    assert_eq!((coming, upcoming().await), (vec![1], vec![1]));
    rig.sql("UPDATE episode SET file = 'x'");
    assert_eq!(
        (rig.week().await.coming.len(), upcoming().await.len()),
        (0, 0)
    );
}

#[tokio::test]
async fn a_movie_arrives_comes_and_is_wanted_as_its_dates_and_its_file_say() {
    let rig = Rig::new();
    let on = |days: i64| (TODAY + days * DAY).to_string();
    rig.movie(
        1,
        "Here",
        "file, file_quality, file_first, file_at",
        &format!("'x', '1080p WEB-DL', {0}, {0}", NOW - 60),
    );
    rig.movie(2, "Soon in cinemas", "cinemas", &on(3));
    rig.movie(
        3,
        "Soon at home",
        "cinemas, digital, physical",
        &format!("{}, {}, {}", on(-50), on(30), on(5)),
    );
    rig.movie(4, "Later", "digital", &on(9));
    rig.movie(5, "Out", "digital", &on(-3));
    rig.movie(6, "Out for ninety days", "cinemas", &on(-90));
    rig.movie(7, "Coming down", "digital", &on(-3));
    rig.sql(
        "INSERT INTO movie_grab (nzo_id, movie, indexer, guid, title, quality, grabbed) \
         SELECT 'job', id, 1, 'g', 't', 'q', 1 FROM movie WHERE tmdb = 7",
    );
    rig.movie(8, "Not wanted", "digital", &on(-3));
    rig.sql("UPDATE movie SET monitored = 0 WHERE tmdb = 8");
    let week = rig.week().await;
    let titles: Vec<&str> = week
        .coming_movies
        .iter()
        .map(|movie| movie.title.as_str())
        .collect();
    assert_eq!(titles, ["Soon in cinemas", "Soon at home"]);
    assert_eq!(week.wanted_movies, 2);
    let [here] = week.arrived_movies.as_slice() else {
        panic!("{:?}", week.arrived_movies);
    };
    assert_eq!((here.title.as_str(), here.year), ("Here", Some(2024)));
    assert_eq!(here.quality.unwrap().to_string(), "1080p WEB-DL");
}

#[tokio::test]
async fn the_calendar_has_whole_days_from_the_first_to_the_last() {
    let rig = Rig::new();
    let first = day("2023-12-16").unix();
    let last = day("2025-01-14").unix();
    rig.show(
        1,
        "Harbor Lights",
        &[first - 1, first, last + DAY - 1, last + DAY],
    )
    .await;
    // An episode with no time is in or out by its day, whatever moment TVmaze gives it.
    rig.show(2, "Streamed", &[first + 3_600, first - 3_600])
        .await;
    rig.sql(
        "UPDATE episode SET timed = 0, airdate = CASE number WHEN 1 THEN '2023-12-15' ELSE '2023-12-16' END \
         WHERE series = (SELECT id FROM series WHERE title = 'Streamed')",
    );
    let (episodes, _) = rig
        .store
        .calendar(day("2023-12-16"), day("2025-01-14"))
        .await
        .unwrap();
    let mut ids: Vec<u32> = episodes.iter().map(|row| row.tvmaze).collect();
    ids.sort_unstable();
    assert_eq!(ids, [12, 13, 22]);
    assert_eq!(episodes[0].read, at(1_000), "when the show was read");
}

#[tokio::test]
async fn the_calendar_has_the_monitored_movies_that_are_here_too() {
    let rig = Rig::new();
    rig.movie(
        1,
        "Here",
        "file, digital, refreshed",
        &format!("'x', {TODAY}, 5000"),
    );
    rig.movie(2, "Left", "digital", &TODAY.to_string());
    rig.sql("UPDATE movie SET monitored = 0 WHERE tmdb = 2");
    let (_, movies) = rig
        .store
        .calendar(day("2023-12-16"), day("2025-01-14"))
        .await
        .unwrap();
    let read: Vec<(u32, i64)> = movies
        .iter()
        .map(|CalendarMovie { tmdb, read, .. }| (*tmdb, read.secs()))
        .collect();
    assert_eq!(read, [(1, 5_000)]);
}

/// TVmaze may list 20,000 episodes of one show, and whoever has the link may ask for the feed.
#[tokio::test]
async fn the_calendar_has_at_most_the_first_twenty_thousand_episodes() {
    let rig = Rig::new();
    rig.show(1, "Harbor Lights", &[NOW]).await;
    rig.sql(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 20005) \
         INSERT INTO episode (series, tvmaze, season, number, title, aired, monitored) \
         SELECT 1, 100000 + i, 1 + i / 1000, i % 1000, 'E', {NOW} + i, 1 FROM n"
    ));
    let (from, to) = (day("2024-01-01"), day("2024-12-31"));
    let (episodes, _) = rig.store.calendar(from, to).await.unwrap();
    assert_eq!(episodes.len(), 20_000);
    let last = episodes.last().unwrap().airs;
    assert_eq!(last, Airs::At(at(NOW + 20_000)), "the soonest are kept");
}
