//! The fake TMDB, spoken to over a real socket: the names of TMDB's own answers, its key, its
//! refusals and its release dates.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod http;

use fusenet_testserver::{FakeMovie, HttpFaults, ReleaseKind, TmdbConfig, TmdbServer};
use http::{Reply, get};
use serde_json::{Value, json};

const KEY: &str = "0123456789abcdef0123456789abcdef";

fn movies() -> Vec<FakeMovie> {
    vec![
        FakeMovie::new(603, "The Matrix", Some("1999-03-31"))
            .imdb("tt0133093")
            .popularity(80.0)
            .release("US", ReleaseKind::Theatrical, "1999-03-31")
            .release("US", ReleaseKind::Physical, "1999-09-21")
            .release("GB", ReleaseKind::Theatrical, "1999-06-11"),
        FakeMovie::new(604, "The Matrix Reloaded", Some("2003-05-15")).popularity(90.0),
        FakeMovie::new(900, "Spirited Away", Some("2001-07-20")).original_title("千と千尋の神隠し"),
        FakeMovie::new(901, "Undated", None).status("Planned"),
    ]
}

async fn ask(server: &TmdbServer, path: &str) -> Reply {
    let joint = if path.contains('?') { '&' } else { '?' };
    get(server.addr(), &format!("{path}{joint}api_key={KEY}")).await
}

fn titles(page: &Value) -> Vec<&str> {
    let hits = page["results"].as_array().unwrap();
    hits.iter()
        .map(|hit| hit["title"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_search_finds_every_word_in_either_title_the_most_popular_first() {
    let server = TmdbServer::start(TmdbConfig::new(KEY, movies()))
        .await
        .unwrap();
    let page = ask(&server, "/3/search/movie?query=the%20matrix")
        .await
        .json();
    assert_eq!(titles(&page), ["The Matrix Reloaded", "The Matrix"]);
    assert_eq!(
        (&page["page"], &page["total_pages"], &page["total_results"]),
        (&json!(1), &json!(1), &json!(2))
    );
    assert_eq!(page["results"][1]["release_date"], "1999-03-31");
    let dated = ask(
        &server,
        "/3/search/movie?query=matrix&primary_release_year=1999",
    )
    .await;
    assert_eq!(titles(&dated.json()), ["The Matrix"]);
    let own = ask(&server, "/3/search/movie?query=%E5%8D%83%E3%81%A8%E5%8D%83%E5%B0%8B%E3%81%AE%E7%A5%9E%E9%9A%A0%E3%81%97").await;
    assert_eq!(titles(&own.json()), ["Spirited Away"]);
    let nothing = ask(&server, "/3/search/movie?query=").await;
    assert_eq!((nothing.status, titles(&nothing.json()).len()), (200, 0));
}

#[tokio::test]
async fn a_search_has_twenty_hits_a_page() {
    let many = (1..=45)
        .map(|id| FakeMovie::new(id, format!("Film {id}"), None))
        .collect();
    let server = TmdbServer::start(TmdbConfig::new(KEY, many)).await.unwrap();
    for (page, hits) in [(1, 20), (2, 20), (3, 5), (4, 0)] {
        let page = ask(&server, &format!("/3/search/movie?query=film&page={page}")).await;
        let page = page.json();
        assert_eq!(titles(&page).len(), hits);
        assert_eq!(page["total_pages"], 3);
    }
}

#[tokio::test]
async fn a_movie_has_its_dates_by_country_when_they_are_appended_and_by_themselves() {
    let server = TmdbServer::start(TmdbConfig::new(KEY, movies()))
        .await
        .unwrap();
    let plain = ask(&server, "/3/movie/603").await.json();
    assert_eq!(plain["title"], "The Matrix");
    assert_eq!(plain["imdb_id"], "tt0133093");
    assert_eq!(plain["status"], "Released");
    assert!(plain.get("release_dates").is_none());
    let whole = ask(
        &server,
        "/3/movie/603?append_to_response=credits,release_dates",
    )
    .await;
    let dates = whole.json()["release_dates"].clone();
    let us = &dates["results"][1];
    assert_eq!(us["iso_3166_1"], "US");
    let physical = &us["release_dates"][1];
    assert_eq!(physical["type"], 5);
    assert_eq!(physical["release_date"], "1999-09-21T00:00:00.000Z");
    let alone = ask(&server, "/3/movie/603/release_dates").await.json();
    assert_eq!(
        (&alone["id"], &alone["results"]),
        (&json!(603), &dates["results"])
    );
    let undated = ask(&server, "/3/movie/901").await.json();
    assert_eq!(undated["release_date"], "", "as TMDB writes no date");
}

#[tokio::test]
async fn a_wrong_key_and_an_unknown_movie_are_refused_in_tmdbs_words() {
    let server = TmdbServer::start(TmdbConfig::new(KEY, movies()))
        .await
        .unwrap();
    for path in [
        "/3/movie/603",
        "/3/movie/603?api_key=wrong",
        "/3/authentication",
    ] {
        let refused = get(server.addr(), path).await;
        assert_eq!(refused.status, 401, "{path}");
        assert_eq!(refused.json()["status_code"], 7);
    }
    assert_eq!(
        ask(&server, "/3/authentication").await.json()["success"],
        true
    );
    for path in [
        "/3/movie/1",
        "/3/movie/x",
        "/3/movie/603/images",
        "/4/movie/603",
    ] {
        let unknown = ask(&server, path).await;
        assert_eq!(
            (unknown.status, &unknown.json()["status_code"]),
            (404, &json!(34))
        );
    }
}

#[tokio::test]
async fn its_faults_are_tmdbs_and_its_movies_change_while_it_runs() {
    let server = TmdbServer::start(TmdbConfig::new(KEY, movies()))
        .await
        .unwrap();
    server.set_faults(HttpFaults {
        too_many: 1,
        ..HttpFaults::default()
    });
    let slow_down = ask(&server, "/3/movie/603").await;
    assert_eq!(
        (slow_down.status, &slow_down.json()["status_code"]),
        (429, &json!(25))
    );
    assert_eq!(ask(&server, "/3/movie/603").await.status, 200);
    server.set_movies(Vec::new());
    assert_eq!(ask(&server, "/3/movie/603").await.status, 404);
    assert_eq!(server.requests().len(), 3);
    server.shutdown().await;
}
