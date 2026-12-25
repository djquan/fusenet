//! The TVmaze reader, held to captured answers (`fixtures/tv/`) and to hostile ones.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::AirDate;
use fusenet_tv::tvmaze::{
    Episode, MAX_BYTES, MAX_EPISODES, MAX_HITS, MAX_TITLE_BYTES, MAX_TITLES, ReadError, Show,
    read_episodes, read_search, read_show, read_titles,
};
use std::collections::BTreeMap;

fn fixture(case: &str, file: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../fixtures/tv/{case}/{file}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn show(case: &str) -> Show {
    read_show(&fixture(case, "show.json")).unwrap()
}

fn date(year: u16, month: u8, day: u8) -> AirDate {
    AirDate::new(year, month, day).unwrap()
}

fn episode(id: u32, season: u16, number: u16, name: &str, aired: Option<i64>) -> Episode {
    Episode {
        id,
        season,
        number: Some(number),
        name: name.to_owned(),
        aired,
        airdate: None,
        timed: false,
    }
}

/// The episode without the day it airs, which has a test of its own.
fn undated(of: &Episode) -> Episode {
    Episode {
        airdate: None,
        timed: false,
        ..of.clone()
    }
}

fn per_season(show: &Show) -> Vec<(u16, usize)> {
    let mut counts = BTreeMap::new();
    for e in &show.episodes {
        *counts.entry(e.season).or_insert(0) += 1;
    }
    counts.into_iter().collect()
}

#[test]
fn a_search_is_its_hits_in_the_order_tvmaze_ranks_them() {
    let hits = read_search(&fixture("search-the-office", "search.json")).unwrap();
    let names: Vec<&str> = hits.iter().map(|h| h.show.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "The Office",
            "The Office",
            "The Office",
            "The Office",
            "The Office",
            "The Office Movers",
            "The Office PL",
            "The Naked Office",
            "The Office: Blackmail",
            "The Singing Office",
        ]
    );
    let ids: Vec<u32> = hits.iter().map(|h| h.show.id).collect();
    assert_eq!(ids[..4], [526, 1292, 69044, 57168]);

    let first = &hits[0];
    assert!((first.score - 1.175_535_6).abs() < 1e-6, "{}", first.score);
    assert_eq!(
        first.show.url.as_deref(),
        Some("https://www.tvmaze.com/shows/526/the-office")
    );
    assert_eq!(first.show.premiered, Some(date(2005, 3, 24)));
    assert_eq!(first.show.status.as_deref(), Some("Ended"));
    assert_eq!(first.show.network.as_deref(), Some("NBC"));
    assert_eq!(first.show.tvdb, Some(73244));
    assert_eq!(first.show.imdb.as_deref(), Some("tt0386676"));
    assert!(first.show.episodes.is_empty());

    assert_eq!(hits[1].show.network.as_deref(), Some("BBC Two"));
    assert_eq!(hits[1].show.tvdb, Some(78107));
    assert_eq!(
        hits[2].show.network.as_deref(),
        Some("Prime Video"),
        "a web channel"
    );
    assert_eq!(hits[2].show.premiered, Some(date(2024, 10, 18)));
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));
}

#[test]
fn a_search_hit_may_lack_the_ids_a_show_usually_has() {
    let hits = read_search(&fixture("search-the-office", "search.json")).unwrap();
    let blackmail = hits.iter().find(|h| h.show.id == 49531).unwrap();
    assert_eq!(blackmail.show.tvdb, None);
    assert_eq!(blackmail.show.imdb.as_deref(), Some("tt1494540"));
    let singing = hits.last().unwrap();
    assert_eq!(singing.show.name, "The Singing Office");
    assert_eq!(singing.show.tvdb, None);
    assert_eq!(singing.show.network.as_deref(), Some("TLC"));
}

#[test]
fn a_search_that_finds_nothing_is_an_empty_list() {
    assert!(
        read_search(&fixture("search-no-hits", "search.json"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_ended_show_on_a_network_with_every_episode() {
    let show = show("show-the-office");
    assert_eq!(show.id, 526);
    assert_eq!(show.name, "The Office");
    assert_eq!(
        show.url.as_deref(),
        Some("https://www.tvmaze.com/shows/526/the-office")
    );
    assert_eq!(show.premiered, Some(date(2005, 3, 24)));
    assert_eq!(show.status.as_deref(), Some("Ended"));
    assert_eq!(show.network.as_deref(), Some("NBC"));
    assert_eq!(show.tvdb, Some(73244));
    assert_eq!(show.imdb.as_deref(), Some("tt0386676"));
    assert_eq!(show.episodes.len(), 202);
    assert_eq!(
        per_season(&show),
        [
            (1, 6),
            (2, 22),
            (3, 25),
            (4, 19),
            (5, 28),
            (6, 26),
            (7, 27),
            (8, 24),
            (9, 25)
        ]
    );
    assert_eq!(
        undated(&show.episodes[0]),
        episode(47640, 1, 1, "Pilot", Some(1_111_717_800))
    );
    assert_eq!(
        undated(&show.episodes[201]),
        episode(711_203, 9, 25, "Finale (2)", Some(1_368_754_200))
    );
    assert!(show.episodes.iter().all(|e| e.aired.is_some()));
    let mut seen: Vec<(u16, Option<u16>)> =
        show.episodes.iter().map(|e| (e.season, e.number)).collect();
    let in_document_order = seen.clone();
    seen.sort_unstable();
    assert_eq!(
        seen, in_document_order,
        "TVmaze lists episodes by season and number"
    );
}

#[test]
fn a_show_with_four_seasons_of_three() {
    let show = show("show-sherlock");
    assert_eq!((show.id, show.name.as_str()), (335, "Sherlock"));
    assert_eq!(show.network.as_deref(), Some("BBC One"));
    assert_eq!(show.tvdb, Some(176_941));
    assert_eq!(show.imdb.as_deref(), Some("tt1475582"));
    assert_eq!(per_season(&show), [(1, 3), (2, 3), (3, 3), (4, 3)]);
    assert_eq!(
        undated(&show.episodes[0]),
        episode(32178, 1, 1, "A Study in Pink", Some(1_280_088_000))
    );
    assert_eq!(
        undated(&show.episodes[11]),
        episode(1_004_191, 4, 3, "The Final Problem", Some(1_484_514_000))
    );
}

/// Sherlock has one special that counts (The Abominable Bride, a film between seasons 3 and 4)
/// and five that do not (a pilot that never aired, making-of films): TVmaze gives none of them a
/// number, and calls the first `significant_special` and the others `insignificant_special`.
#[test]
fn a_significant_special_is_kept_with_no_number_and_the_others_are_left_out() {
    let plain = show("show-sherlock");
    let with_specials = fixture("show-sherlock-specials", "episodes.json");
    let episodes: serde_json::Value = serde_json::from_slice(&with_specials).unwrap();
    let all = episodes.as_array().unwrap();
    assert_eq!(all.len(), 18);
    assert_eq!(all.iter().filter(|e| e["number"].is_null()).count(), 6);

    let read = read_episodes(&with_specials).unwrap();
    assert_eq!(read.len(), 13);
    let names: Vec<&str> = read.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"The Abominable Bride"), "{names:?}");
    let bride = read
        .iter()
        .find(|e| e.name == "The Abominable Bride")
        .unwrap();
    assert_eq!(
        (bride.id, bride.season, bride.number, bride.aired),
        (401_163, 4, None, Some(1_451_682_000))
    );
    for left_out in [
        "Unaired Pilot",
        "Unlocking Sherlock",
        "Sherlock Uncovered",
        "Many Happy Returns",
    ] {
        assert!(!names.contains(&left_out), "{left_out}");
    }
    let numbered: Vec<&Episode> = read
        .iter()
        .filter(|e| e.name != "The Abominable Bride")
        .collect();
    assert_eq!(
        numbered,
        plain.episodes.iter().collect::<Vec<_>>(),
        "the numbered episodes are the same"
    );
}

#[test]
fn an_episode_with_no_number_is_kept_only_when_tvmaze_calls_it_a_significant_special() {
    let shown = episode_json(
        r#"{"id":1,"season":2,"number":null,"type":"significant_special","name":"kept"},
           {"id":2,"season":2,"number":null,"type":"significant_special","name":"also kept"},
           {"id":3,"season":2,"number":null,"type":"insignificant_special"},
           {"id":4,"season":2,"number":null,"type":"regular"},
           {"id":5,"season":2,"type":"significant_special","name":"no number at all"},
           {"id":6,"season":null,"number":null,"type":"significant_special"},
           {"id":1,"season":2,"number":null,"type":"significant_special","name":"same id"}"#,
    );
    let names: Vec<(u32, Option<u16>, &str)> = shown
        .episodes
        .iter()
        .map(|e| (e.id, e.number, e.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            (1, None, "kept"),
            (2, None, "also kept"),
            (5, None, "no number at all")
        ],
        "two specials with no number share a season, and an id is still kept once"
    );
}

#[test]
fn a_running_show_on_a_web_channel_has_that_channel_for_its_network() {
    let show = show("show-severance");
    assert_eq!((show.id, show.name.as_str()), (44933, "Severance"));
    assert_eq!(show.status.as_deref(), Some("Running"));
    assert_eq!(show.network.as_deref(), Some("Apple TV"));
    assert_eq!(show.premiered, Some(date(2022, 2, 18)));
    assert_eq!(show.tvdb, Some(371_980));
    assert_eq!(show.imdb.as_deref(), Some("tt11280740"));
    assert_eq!(per_season(&show), [(1, 9), (2, 10)]);
    assert_eq!(
        undated(&show.episodes[0]),
        episode(2_238_231, 1, 1, "Good News About Hell", Some(1_645_185_600))
    );
    assert_eq!(
        undated(&show.episodes[18]),
        episode(2_939_710, 2, 10, "Cold Harbor", Some(1_742_558_400))
    );
}

#[test]
fn a_network_that_has_a_country_is_read_by_its_name() {
    let show = show("show-the-last-of-us");
    assert_eq!(show.network.as_deref(), Some("HBO"));
    assert_eq!(show.episodes.len(), 16);
    assert_eq!(
        undated(&show.episodes[0]),
        episode(
            2_423_934,
            1,
            1,
            "When You're Lost in the Darkness",
            Some(1_673_834_400)
        )
    );
    assert_eq!(per_season(&show), [(1, 9), (2, 7)]);
}

#[test]
fn an_episode_with_no_air_stamp_has_no_air_time_and_the_rest_keep_theirs() {
    let show = show("show-chez-dean");
    assert_eq!(show.status.as_deref(), Some("To Be Determined"));
    assert_eq!(show.network.as_deref(), Some("Play"));
    assert_eq!(show.premiered, Some(date(2026, 10, 6)));
    assert_eq!((show.tvdb, show.imdb.as_deref()), (None, None));
    assert_eq!(show.episodes.len(), 20);
    assert_eq!(
        undated(&show.episodes[0]),
        episode(3_848_658, 1, 1, "Aflevering 1", Some(1_791_280_800))
    );
    assert_eq!(
        undated(&show.episodes[19]),
        episode(3_848_676, 1, 20, "Aflevering 20", None)
    );
    assert_eq!(
        show.episodes.iter().filter(|e| e.aired.is_none()).count(),
        1
    );
}

#[test]
fn a_show_in_development_has_no_premiere_no_id_and_no_episodes() {
    let show = show("show-in-development");
    assert_eq!(
        (show.id, show.name.as_str()),
        (66058, "Stranger Things: Tokyo")
    );
    assert_eq!(show.status.as_deref(), Some("In Development"));
    assert_eq!(show.premiered, None);
    assert_eq!(show.network.as_deref(), Some("Netflix"));
    assert_eq!((show.tvdb, show.imdb), (None, None));
    assert!(show.episodes.is_empty());
}

#[test]
fn the_answer_for_a_show_that_does_not_exist_is_an_error_not_a_show() {
    let body = fixture("show-not-found", "show.json");
    assert!(matches!(read_show(&body), Err(ReadError::Json(_))));
    assert!(matches!(read_search(&body), Err(ReadError::Json(_))));
}

#[test]
fn a_show_and_a_search_of_the_wrong_kind_are_errors() {
    let search = fixture("search-the-office", "search.json");
    assert!(matches!(read_show(&search), Err(ReadError::Json(_))));
    let show = fixture("show-sherlock", "show.json");
    assert!(matches!(read_search(&show), Err(ReadError::Json(_))));
}

fn read(json: &str) -> Show {
    read_show(json.as_bytes()).unwrap()
}

#[test]
fn a_show_needs_only_an_id_and_a_name() {
    let show = read(r#"{"id": 7, "name": "X"}"#);
    assert_eq!(
        show,
        Show {
            details: Default::default(),
            id: 7,
            name: "X".to_owned(),
            url: None,
            premiered: None,
            status: None,
            network: None,
            country: None,
            tvdb: None,
            imdb: None,
            numbering: fusenet_tv::Scheme::Seasons,
            episodes: Vec::new(),
            titles: None,
        }
    );
    for missing in [
        r#"{"name": "X"}"#,
        r#"{"id": 7}"#,
        "{}",
        r#"{"id": null, "name": "X"}"#,
    ] {
        assert!(
            matches!(read_show(missing.as_bytes()), Err(ReadError::Json(_))),
            "{missing}"
        );
    }
}

#[test]
fn what_the_show_does_not_have_is_none() {
    for json in [
        r#"{"id":1,"name":"X","network":null,"webChannel":null,"externals":null,"_embedded":null}"#,
        r#"{"id":1,"name":"X","externals":{},"_embedded":{}}"#,
        r#"{"id":1,"name":"X","externals":{"thetvdb":null,"imdb":null},"_embedded":{"episodes":null}}"#,
        r#"{"id":1,"name":"X","network":{"id":3},"webChannel":{"name":null}}"#,
    ] {
        let show = read(json);
        assert_eq!(
            (show.network, show.tvdb, show.imdb),
            (None, None, None),
            "{json}"
        );
        assert!(show.episodes.is_empty());
    }
}

#[test]
fn a_network_is_preferred_to_a_web_channel_and_a_web_channel_stands_in() {
    let both =
        read(r#"{"id":1,"name":"X","network":{"name":"NBC"},"webChannel":{"name":"Peacock"}}"#);
    assert_eq!(both.network.as_deref(), Some("NBC"));
    let web = read(r#"{"id":1,"name":"X","network":null,"webChannel":{"name":"Peacock"}}"#);
    assert_eq!(web.network.as_deref(), Some("Peacock"));
    let empty =
        read(r#"{"id":1,"name":"X","network":{"name":""},"webChannel":{"name":"Peacock"}}"#);
    assert_eq!(empty.network.as_deref(), Some("Peacock"));
}

#[test]
fn a_show_has_the_country_of_its_network_else_of_its_web_channel() {
    for (case, country) in [
        ("show-the-office", Some("US")),
        ("show-the-last-of-us", Some("US")),
        ("show-sherlock", Some("GB")),
        ("show-chez-dean", Some("BE")),
        ("show-severance", None),
        ("show-in-development", None),
    ] {
        assert_eq!(show(case).country.as_deref(), country, "{case}");
    }
}

#[test]
fn a_country_is_two_letters_of_the_network_or_else_of_the_web_channel() {
    for (json, country) in [
        (
            r#""network":{"name":"BBC","country":{"code":"GB"}},"webChannel":{"name":"W","country":{"code":"US"}}"#,
            Some("GB"),
        ),
        (
            r#""network":{"name":"BBC","country":null},"webChannel":{"name":"W","country":{"code":"US"}}"#,
            Some("US"),
        ),
        (
            r#""network":{"name":"BBC","country":{"code":null}},"webChannel":null"#,
            None,
        ),
        (
            r#""network":{"name":"BBC","country":{"code":"gb"}}"#,
            Some("GB"),
        ),
        (r#""network":{"name":"BBC","country":{"code":"GBR"}}"#, None),
        (r#""network":{"name":"BBC","country":{"code":""}}"#, None),
        (r#""network":{"name":"BBC","country":{"code":"G1"}}"#, None),
        (r#""network":{"name":"BBC","country":{"code":"É"}}"#, None),
        (r#""network":{"name":"BBC"}"#, None),
    ] {
        let shown = read(&format!(r#"{{"id":1,"name":"X",{json}}}"#));
        assert_eq!(shown.country.as_deref(), country, "{json}");
    }
}

#[test]
fn fields_it_does_not_know_are_ignored() {
    let show = read(
        r#"{"id":1,"name":"X","genres":["Drama"],"rating":{"average":8.5},"image":null,
            "_links":{"self":{"href":"x"}},"extra":{"deep":[1,2,{"a":null}]},
            "_embedded":{"cast":[],"episodes":[
              {"id":10,"season":1,"number":1,"name":"A","airstamp":"2020-01-02T00:00:00+00:00",
               "runtime":30,"rating":{"average":null},"summary":"<p>x</p>","type":"regular"}]}}"#,
    );
    assert_eq!(
        show.episodes.iter().map(undated).collect::<Vec<_>>(),
        [episode(10, 1, 1, "A", Some(1_577_923_200))]
    );
}

#[test]
fn a_premiere_that_is_not_a_date_is_none() {
    for premiered in [
        "null",
        r#""""#,
        r#""2005""#,
        r#""2005-3-24""#,
        r#""2005-02-30""#,
        r#""soon""#,
    ] {
        let show = read(&format!(r#"{{"id":1,"name":"X","premiered":{premiered}}}"#));
        assert_eq!(show.premiered, None, "{premiered}");
    }
}

#[test]
fn an_id_that_is_too_big_for_a_u32_is_none_and_not_an_error() {
    let show = read(r#"{"id":1,"name":"X","externals":{"thetvdb":99999999999,"imdb":"tt1"}}"#);
    assert_eq!(show.tvdb, None);
    assert_eq!(show.imdb.as_deref(), Some("tt1"));
}

#[test]
fn a_tvdb_id_of_0_is_none() {
    let show = read(r#"{"id":1,"name":"X","externals":{"thetvdb":0,"imdb":"tt1"}}"#);
    assert_eq!(show.tvdb, None);
    let hits =
        read_search(br#"[{"score":1,"show":{"id":1,"name":"X","externals":{"thetvdb":0}}}]"#)
            .unwrap();
    assert_eq!(hits[0].show.tvdb, None);
}

fn episode_json(fields: &str) -> Show {
    read(&format!(
        r#"{{"id":1,"name":"X","_embedded":{{"episodes":[{fields}]}}}}"#
    ))
}

#[test]
fn an_air_stamp_is_read_with_its_offset() {
    let utc =
        episode_json(r#"{"id":1,"season":1,"number":1,"airstamp":"2020-01-02T00:00:00+00:00"}"#);
    assert_eq!(utc.episodes[0].aired, Some(1_577_923_200));
    let west =
        episode_json(r#"{"id":1,"season":1,"number":1,"airstamp":"2020-01-02T03:04:05-05:00"}"#);
    assert_eq!(west.episodes[0].aired, Some(1_577_952_245));
    let east =
        episode_json(r#"{"id":1,"season":1,"number":1,"airstamp":"2024-02-29T12:00:00+05:30"}"#);
    assert_eq!(east.episodes[0].aired, Some(1_709_188_200));
}

#[test]
fn without_an_air_stamp_the_air_date_is_the_start_of_its_day_in_utc() {
    for fields in [
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-01-02","airstamp":null}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-01-02","airstamp":""}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-01-02"}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-01-02","airstamp":"tomorrow"}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-01-02","airstamp":"2020-01-02T00:00:00"}"#,
    ] {
        assert_eq!(
            episode_json(fields).episodes[0].aired,
            Some(1_577_923_200),
            "{fields}"
        );
    }
}

#[test]
fn an_air_stamp_wins_over_an_air_date_and_neither_gives_none() {
    let both = episode_json(
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-01-02","airstamp":"2020-01-03T00:00:00+00:00"}"#,
    );
    assert_eq!(both.episodes[0].aired, Some(1_577_923_200 + 86_400));
    for fields in [
        r#"{"id":1,"season":1,"number":1}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":"","airstamp":null}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":null,"airstamp":null}"#,
        r#"{"id":1,"season":1,"number":1,"airdate":"2020-13-45","airstamp":"nope"}"#,
    ] {
        assert_eq!(episode_json(fields).episodes[0].aired, None, "{fields}");
    }
}

#[test]
fn an_episode_with_no_number_or_no_season_or_one_that_does_not_fit_is_left_out() {
    let shown = episode_json(
        r#"{"id":1,"season":1,"number":null},
           {"id":2,"season":1},
           {"id":3,"season":null,"number":1},
           {"id":4,"number":1},
           {"id":5,"season":70000,"number":1},
           {"id":6,"season":1,"number":70000},
           {"id":7,"season":-1,"number":1},
           {"id":8,"season":1,"number":-1},
           {"id":9,"season":1,"number":2,"name":"kept"}"#,
    );
    assert_eq!(
        shown.episodes.iter().map(undated).collect::<Vec<_>>(),
        [episode(9, 1, 2, "kept", None)]
    );
}

#[test]
fn season_zero_and_episode_zero_are_kept() {
    let shown = episode_json(
        r#"{"id":1,"season":0,"number":1},{"id":2,"season":1,"number":0},{"id":3,"season":65535,"number":65535}"#,
    );
    let numbers: Vec<(u16, Option<u16>)> = shown
        .episodes
        .iter()
        .map(|e| (e.season, e.number))
        .collect();
    assert_eq!(numbers, [(0, Some(1)), (1, Some(0)), (65535, Some(65535))]);
}

#[test]
fn an_episode_with_no_name_has_an_empty_one() {
    let shown = episode_json(
        r#"{"id":1,"season":1,"number":1,"name":null},{"id":2,"season":1,"number":2}"#,
    );
    assert_eq!(shown.episodes[0].name, "");
    assert_eq!(shown.episodes[1].name, "");
}

#[test]
fn an_episode_that_repeats_an_id_or_a_season_and_number_is_kept_once() {
    let shown = episode_json(
        r#"{"id":1,"season":1,"number":1,"name":"first"},
           {"id":1,"season":1,"number":2,"name":"same id"},
           {"id":2,"season":1,"number":1,"name":"same number"},
           {"id":3,"season":1,"number":3,"name":"third"}"#,
    );
    assert_eq!(
        shown.episodes.iter().map(undated).collect::<Vec<_>>(),
        [
            episode(1, 1, 1, "first", None),
            episode(3, 1, 3, "third", None)
        ]
    );
}

#[test]
fn an_episode_without_an_id_is_an_error() {
    let json = r#"{"id":1,"name":"X","_embedded":{"episodes":[{"season":1,"number":1}]}}"#;
    assert!(matches!(
        read_show(json.as_bytes()),
        Err(ReadError::Json(_))
    ));
}

#[test]
fn a_hit_needs_a_show_and_may_lack_a_score() {
    let hits =
        read_search(br#"[{"show":{"id":1,"name":"X"}},{"score":2.5,"show":{"id":2,"name":"Y"}}]"#)
            .unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[0].score.abs() < f64::EPSILON);
    assert!((hits[1].score - 2.5).abs() < f64::EPSILON);
    for bad in [
        r#"[{"score":1.0}]"#,
        r#"[{"score":1.0,"show":null}]"#,
        r#"[{"score":"high","show":{"id":1,"name":"X"}}]"#,
        r#"[1]"#,
        r#"{"score":1.0,"show":{"id":1,"name":"X"}}"#,
    ] {
        assert!(
            matches!(read_search(bad.as_bytes()), Err(ReadError::Json(_))),
            "{bad}"
        );
    }
}

#[test]
fn text_that_is_not_json_is_an_error() {
    for bytes in [
        &b""[..],
        b"   ",
        b"null",
        b"[",
        b"{",
        b"{\"id\":1,\"name\":\"X\"",
        b"<html><body>Bad gateway</body></html>",
        b"\xef\xbb\xbf{\"id\":1,\"name\":\"X\"}",
        b"\xff\xfe\x00\x01",
        b"{\"id\":1,\"name\":\"X\"} trailing",
    ] {
        assert!(
            matches!(read_show(bytes), Err(ReadError::Json(_))),
            "{bytes:?}"
        );
        assert!(
            matches!(read_search(bytes), Err(ReadError::Json(_))),
            "{bytes:?}"
        );
    }
}

#[test]
fn deep_nesting_is_answered_and_is_not_a_stack_overflow() {
    let deep = "[".repeat(200_000);
    assert!(matches!(
        read_search(deep.as_bytes()),
        Err(ReadError::Json(_))
    ));
    let in_a_known_field = format!(r#"{{"id":1,"name":"X","status":{}}}"#, "[".repeat(100_000));
    assert!(matches!(
        read_show(in_a_known_field.as_bytes()),
        Err(ReadError::Json(_))
    ));
    let in_an_unknown_field = format!(
        r#"{{"id":1,"name":"X","extra":{}{}}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    assert_eq!(read(&in_an_unknown_field).id, 1);
}

#[test]
fn an_answer_over_the_byte_limit_is_refused_unread() {
    let padded = |len: usize| {
        let mut bytes = br#"{"id":1,"name":"X"}"#.to_vec();
        bytes.resize(len, b' ');
        bytes
    };
    assert_eq!(read_show(&padded(MAX_BYTES)).unwrap().id, 1);
    for err in [
        read_show(&padded(MAX_BYTES + 1)).unwrap_err(),
        read_search(&vec![b' '; MAX_BYTES + 1]).unwrap_err(),
    ] {
        assert!(
            matches!(err, ReadError::TooLarge { len, limit } if len == MAX_BYTES + 1 && limit == MAX_BYTES),
            "{err}"
        );
    }
}

fn show_of_episodes(count: usize) -> String {
    let episodes: Vec<String> = (1..=count)
        .map(|n| format!(r#"{{"id":{n},"season":1,"number":{n}}}"#))
        .collect();
    format!(
        r#"{{"id":1,"name":"X","_embedded":{{"episodes":[{}]}}}}"#,
        episodes.join(",")
    )
}

#[test]
fn a_show_lists_at_most_the_episode_limit() {
    assert_eq!(MAX_EPISODES, 20_000);
    assert_eq!(
        read(&show_of_episodes(MAX_EPISODES)).episodes.len(),
        MAX_EPISODES
    );
    let err = read_show(show_of_episodes(MAX_EPISODES + 1).as_bytes()).unwrap_err();
    assert!(
        matches!(err, ReadError::TooMany { what: "episodes", limit } if limit == MAX_EPISODES),
        "{err}"
    );
}

/// Days of Our Lives, the longest show on TVmaze in 2026: 10,307 episodes, each with the fields
/// TVmaze writes for one of them (no summary and no image, as most of its episodes have).
#[test]
fn a_show_as_long_as_days_of_our_lives_is_read_whole() {
    let episodes: Vec<String> = (1..=10_307_u32)
        .map(|n| {
            format!(
                r#"{{"id":{id},"url":"https://www.tvmaze.com/episodes/{id}/days-of-our-lives-{season}x{n}-episode-{n}","name":"Episode {n}","season":{season},"number":{n},"type":"regular","airdate":"1990-01-01","airtime":"13:00","airstamp":"1990-01-01T18:00:00+00:00","runtime":60,"rating":{{"average":null}},"image":null,"summary":null,"_links":{{"self":{{"href":"https://api.tvmaze.com/episodes/{id}"}},"show":{{"href":"https://api.tvmaze.com/shows/1180","name":"Days of Our Lives"}}}}}}"#,
                id = 100_000 + n,
                season = n / 250 + 1,
            )
        })
        .collect();
    let json = format!(
        r#"{{"id":1180,"name":"Days of Our Lives","_embedded":{{"episodes":[{}]}}}}"#,
        episodes.join(",")
    );
    assert!(json.len() < MAX_BYTES, "{} bytes", json.len());
    assert_eq!(read(&json).episodes.len(), 10_307);
}

#[test]
fn the_episode_limit_counts_what_is_listed_and_not_what_is_kept() {
    let specials = vec![r#"{"id":1,"season":1,"number":null}"#; MAX_EPISODES + 1].join(",");
    let json = format!(r#"{{"id":1,"name":"X","_embedded":{{"episodes":[{specials}]}}}}"#);
    assert!(matches!(
        read_show(json.as_bytes()),
        Err(ReadError::TooMany {
            what: "episodes",
            ..
        })
    ));
}

#[test]
fn a_flood_of_tiny_episodes_ends_at_the_limit() {
    let flood = vec![r#"{"id":1}"#; (MAX_BYTES - 100) / 9].join(",");
    let json = format!(r#"{{"id":1,"name":"X","_embedded":{{"episodes":[{flood}]}}}}"#);
    assert!(json.len() < MAX_BYTES);
    assert!(matches!(
        read_show(json.as_bytes()),
        Err(ReadError::TooMany {
            what: "episodes",
            ..
        })
    ));
}

#[test]
fn an_episode_list_is_held_to_the_limits_of_a_show() {
    let list = |count: usize| {
        let episodes: Vec<String> = (1..=count)
            .map(|n| format!(r#"{{"id":{n},"season":1,"number":{n}}}"#))
            .collect();
        format!("[{}]", episodes.join(","))
    };
    assert_eq!(
        read_episodes(list(MAX_EPISODES).as_bytes()).unwrap().len(),
        MAX_EPISODES
    );
    assert!(matches!(
        read_episodes(list(MAX_EPISODES + 1).as_bytes()),
        Err(ReadError::TooMany {
            what: "episodes",
            limit: MAX_EPISODES
        })
    ));
    let specials = vec![r#"{"id":1,"season":1,"number":null}"#; MAX_EPISODES + 1].join(",");
    assert!(
        matches!(
            read_episodes(format!("[{specials}]").as_bytes()),
            Err(ReadError::TooMany { .. })
        ),
        "the specials count, kept or not"
    );
    let mut padded = b"[]".to_vec();
    padded.resize(MAX_BYTES + 1, b' ');
    assert!(matches!(
        read_episodes(&padded),
        Err(ReadError::TooLarge { .. })
    ));
    padded.truncate(MAX_BYTES);
    assert_eq!(read_episodes(&padded).unwrap(), []);
}

#[test]
fn an_episode_list_that_is_not_a_list_of_episodes_is_refused() {
    for bytes in [
        &fixture("show-sherlock", "show.json")[..],
        br#"{"id":1,"name":"X"}"#,
        br#"[{"season":1,"number":1}]"#,
        b"[1, 2",
        b"",
    ] {
        assert!(
            matches!(read_episodes(bytes), Err(ReadError::Json(_))),
            "{:?}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(40)])
        );
    }
}

#[test]
fn a_search_lists_at_most_the_hit_limit() {
    let hits = |count: usize| {
        let one = r#"{"score":1,"show":{"id":1,"name":"X"}}"#;
        format!("[{}]", vec![one; count].join(","))
    };
    assert_eq!(MAX_HITS, 1_000);
    assert_eq!(
        read_search(hits(MAX_HITS).as_bytes()).unwrap().len(),
        MAX_HITS
    );
    let err = read_search(hits(MAX_HITS + 1).as_bytes()).unwrap_err();
    assert!(
        matches!(err, ReadError::TooMany { what: "hits", limit } if limit == MAX_HITS),
        "{err}"
    );
}

#[test]
fn a_search_reads_no_episodes_whatever_its_hits_embed() {
    // TVmaze's search embeds none. A hostile one whose every hit embeds the most a show may have
    // was read at twelve times its size.
    let episodes: Vec<String> = (1..=3)
        .map(|n| format!(r#"{{"id":{n},"season":1,"number":{n}}}"#))
        .collect();
    let body = format!(
        r#"[{{"score":1,"show":{{"id":1,"name":"X","_embedded":{{"episodes":[{}]}}}}}}]"#,
        episodes.join(",")
    );
    let hits = read_search(body.as_bytes()).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].show.episodes, []);
}

#[test]
fn the_errors_say_what_went_wrong() {
    let too_large = read_show(&vec![b' '; MAX_BYTES + 1])
        .unwrap_err()
        .to_string();
    assert!(
        too_large.contains(&(MAX_BYTES + 1).to_string()),
        "{too_large}"
    );
    let too_many = read_show(show_of_episodes(MAX_EPISODES + 1).as_bytes())
        .unwrap_err()
        .to_string();
    assert!(
        too_many.contains("episodes") && too_many.contains("20000"),
        "{too_many}"
    );
    let json = read_show(b"{").unwrap_err().to_string();
    assert!(json.contains("TVmaze"), "{json}");
}

/// TVmaze's texts go on pages, in log lines, messages and a calendar, each show's on every page that
/// lists it, so no answer may put 8 MB or a second line in one.
#[test]
fn a_hostile_text_is_one_line_and_short() {
    let long = "é".repeat(1_000);
    let hostile = serde_json::json!({
        "id": 1,
        "name": format!(" a\nb\u{0}{long}"),
        "url": format!("https://x/{long}"),
        "status": format!("Running\r\n{long}"),
        "network": { "name": format!("N\u{1b}[31m{long}") },
        "externals": { "imdb": "tt1\"><b>" },
        "_embedded": { "episodes": [
            { "id": 1, "season": 1, "number": 1, "name": format!("one\ntwo{long}") },
        ] },
    });
    let show = read(&hostile.to_string());
    assert!(show.name.starts_with("a b é"), "{}", show.name);
    assert!(show.episodes[0].name.starts_with("one twoé"));
    assert_eq!(show.url, None, "a part of an address goes nowhere");
    let texts = [
        Some(&show.name),
        show.status.as_ref(),
        show.network.as_ref(),
        Some(&show.episodes[0].name),
    ];
    for text in texts.map(Option::unwrap) {
        assert!(!text.contains(char::is_control), "{text:?}");
        assert!((499..=500).contains(&text.len()), "{} bytes", text.len());
    }
    assert_eq!(show.imdb, None);

    let hits = serde_json::json!([{ "score": 1, "show": hostile }]).to_string();
    assert_eq!(
        read_search(hits.as_bytes()).unwrap()[0].show.name,
        show.name
    );
    assert_eq!(
        titles(br#"[{"name":" a\nb "},{"name":"\n"}]"#),
        [titled("a b", None)]
    );
}

#[test]
fn text_in_any_script_is_kept_as_sent() {
    let show = read(
        r#"{"id":1,"name":"Страшна сила 😀","_embedded":{"episodes":[{"id":1,"season":1,"number":1,"name":"Café"}]}}"#,
    );
    assert_eq!(show.name, "Страшна сила \u{1F600}");
    assert_eq!(show.episodes[0].name, "Café");
}

/// An evening in America is the next day in UTC, and TVmaze gives a show that is streamed a moment
/// of the day but no time.
#[test]
fn an_episode_has_the_day_it_airs_where_it_airs_and_whether_its_time_is_known() {
    let office = show("show-the-office");
    let pilot = &office.episodes[0];
    assert_eq!(pilot.aired, Some(1_111_717_800), "2005-03-25 02:30 in UTC");
    assert_eq!(
        (pilot.airdate, pilot.timed),
        (Some(date(2005, 3, 24)), true)
    );
    let severance = show("show-severance");
    let first = &severance.episodes[0];
    assert_eq!(
        (first.airdate, first.timed),
        (Some(date(2022, 2, 18)), false)
    );
    let listed = read_episodes(
        br#"[{"id":1,"season":1,"number":1,"airdate":"2024-01-15","airtime":"20:00","airstamp":null},
             {"id":2,"season":1,"number":2,"airdate":"","airtime":"","airstamp":null},
             {"id":3,"season":1,"number":3,"airdate":"2024-02-30","airtime":"20:00","airstamp":"2024-03-01T01:00:00+00:00"}]"#,
    )
    .unwrap();
    let days: Vec<_> = listed.iter().map(|e| (e.airdate, e.timed)).collect();
    assert_eq!(
        days,
        [
            (Some(date(2024, 1, 15)), false),
            (None, false),
            (None, true)
        ],
        "a time needs the moment too, and a day that is none is none"
    );
}

#[test]
fn how_a_show_is_numbered_is_told_by_its_genres_its_type_and_its_days() {
    use fusenet_tv::Scheme;
    for (case, expected) in [
        ("show-the-daily-show", Scheme::Daily),
        ("show-jeopardy", Scheme::Daily),
        ("show-frieren", Scheme::Absolute),
        ("show-one-piece", Scheme::Absolute),
        ("show-the-office", Scheme::Seasons),
        ("show-severance", Scheme::Seasons),
    ] {
        assert_eq!(show(case).numbering, expected, "{case}");
    }
    let of = |rest: &str| {
        let json = format!(r#"{{"id":1,"name":"Show"{rest}}}"#);
        read_show(json.as_bytes()).unwrap().numbering
    };
    assert_eq!(of(""), Scheme::Seasons);
    assert_eq!(
        of(r#","type":null,"genres":null,"schedule":null"#),
        Scheme::Seasons
    );
    assert_eq!(of(r#","type":"News""#), Scheme::Daily);
    assert_eq!(of(r#","schedule":{"days":["a","b","c"]}"#), Scheme::Seasons);
    assert_eq!(
        of(r#","schedule":{"days":["a","b","c","d"]}"#),
        Scheme::Daily
    );
    assert_eq!(
        of(r#","type":"Talk Show","genres":["Anime"]"#),
        Scheme::Absolute
    );
}

/// The titles of an answer, each with its country.
fn titles(bytes: &[u8]) -> Vec<(String, Option<String>)> {
    let read = read_titles(bytes).unwrap();
    read.into_iter().map(|of| (of.name, of.country)).collect()
}

fn titled(name: &str, country: Option<&str>) -> (String, Option<String>) {
    (name.to_owned(), country.map(str::to_owned))
}

#[test]
fn the_other_titles_of_a_show_are_read_with_the_country_of_each() {
    assert_eq!(
        titles(&fixture("titles-frieren", "akas.json")),
        [
            titled("Sousou no Frieren", Some("JP")),
            titled("Фрірен, що проводжає в останню путь", Some("UA")),
            titled("Frieren: Nach dem Ende der Reise", Some("DE")),
        ]
    );
    let thrones = titles(&fixture("titles-game-of-thrones", "akas.json"));
    assert_eq!(thrones.len(), 18);
    assert!(
        thrones.contains(&titled("GoT", None)),
        "the show's own country is none"
    );
}

#[test]
fn an_answer_of_titles_is_read_as_far_as_it_makes_sense() {
    assert_eq!(titles(b"[]"), []);
    let odd = format!(
        r#"[{{"name":null}},{{"name":"  "}},{{}},{{"name":"{}"}},{{"name":" Kept ","country":{{"code":"x"}}}},
           {{"name":"Too","country":null,"more":[1]}}]"#,
        "x".repeat(MAX_TITLE_BYTES + 1)
    );
    assert_eq!(
        titles(odd.as_bytes()),
        [titled("Kept", None), titled("Too", None)]
    );
    let many: Vec<String> = (0..MAX_TITLES + 5)
        .map(|n| format!(r#"{{"name":"T{n}"}}"#))
        .collect();
    let kept = titles(format!("[{}]", many.join(",")).as_bytes());
    assert_eq!(kept.len(), MAX_TITLES, "the first ones, and no error");
    assert_eq!(kept[0].0, "T0");
    for wrong in [
        "{}",
        "",
        "[1]",
        r#"{"name":"Not Found","status":404}"#,
        r#"[{"name":7}]"#,
    ] {
        assert!(
            matches!(read_titles(wrong.as_bytes()), Err(ReadError::Json(_))),
            "{wrong}"
        );
    }
    let long = vec![b' '; MAX_BYTES + 1];
    assert!(matches!(
        read_titles(&long),
        Err(ReadError::TooLarge { .. })
    ));
}
