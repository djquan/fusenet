//! Reading TMDB's answers. The files are in TMDB's own shape (`fixtures/README.md`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::AirDate;
use fusenet_tv::tmdb::{
    MAX_BYTES, MAX_HITS, MAX_RELEASES, MAX_TITLE_BYTES, ReadError, imdb_number, read_movie,
    read_search,
};
use serde_json::{Value, json};

const SEARCH: &[u8] = include_bytes!("../../../fixtures/tmdb/search/search.json");
const MOVIE: &[u8] = include_bytes!("../../../fixtures/tmdb/movie/movie.json");

fn day(text: &str) -> Option<AirDate> {
    Some(AirDate::parse_iso(text).unwrap())
}

#[test]
fn a_search_is_its_hits_in_order_with_the_year_of_each() {
    let hits = read_search(SEARCH).unwrap();
    let read: Vec<(u32, &str, Option<u16>)> = hits
        .iter()
        .map(|hit| (hit.id, hit.title.as_str(), hit.year))
        .collect();
    assert_eq!(
        read,
        [
            (900_001, "Quiet Harbor", Some(2019)),
            (900_002, "Quiet Harbor", Some(1984)),
            (900_003, "Quiet Harbor: Low Tide", None),
        ]
    );
}

#[test]
fn a_movie_is_read_with_the_days_of_its_region() {
    let movie = read_movie(MOVIE, "US").unwrap();
    assert_eq!((movie.id, movie.title.as_str()), (900_001, "Quiet Harbor"));
    assert_eq!(movie.imdb.as_deref(), Some("tt9000001"));
    assert_eq!(movie.original.as_deref(), Some("Stiller Hafen"));
    assert_eq!((movie.year, movie.runtime), (Some(2019), Some(112)));
    assert_eq!(movie.status.as_deref(), Some("Released"));
    assert_eq!(
        movie.cinemas,
        day("2019-03-15"),
        "the first type 3, not the premiere"
    );
    assert_eq!(movie.digital, day("2019-06-04"));
    assert_eq!(movie.physical, day("2019-06-18"));

    let britain = read_movie(MOVIE, "gb").unwrap();
    assert_eq!(
        britain.cinemas,
        day("2019-04-05"),
        "a limited release, as there is no other"
    );
    assert_eq!(
        (britain.digital, britain.physical),
        (day("2019-08-01"), None),
        "TV"
    );

    let nowhere = read_movie(MOVIE, "JP").unwrap();
    assert_eq!(
        nowhere.cinemas,
        day("2019-02-10"),
        "its first release anywhere"
    );
    assert_eq!((nowhere.digital, nowhere.physical), (None, None));
}

fn movie(changes: Value) -> Result<fusenet_tv::tmdb::Movie, ReadError> {
    let mut document = json!({ "id": 7, "title": "Film", "original_title": "Film" });
    for (name, value) in changes.as_object().unwrap() {
        document[name] = value.clone();
    }
    read_movie(document.to_string().as_bytes(), "US")
}

#[test]
fn what_a_movie_lacks_is_nothing() {
    let bare = movie(json!({})).unwrap();
    assert_eq!((bare.year, bare.runtime, bare.status), (None, None, None));
    assert_eq!(
        (bare.cinemas, bare.digital, bare.physical),
        (None, None, None)
    );
    assert_eq!((bare.imdb, bare.original), (None, None));
    let nulls = json!({
        "release_date": "", "runtime": 0, "imdb_id": "", "status": null,
        "release_dates": { "results": [{ "iso_3166_1": "US", "release_dates": null }] },
    });
    let nulls = movie(nulls).unwrap();
    assert_eq!((nulls.year, nulls.runtime, nulls.imdb), (None, None, None));
}

#[test]
fn a_foreign_movie_has_its_own_title_though_it_is_the_same() {
    let original = |changes| movie(changes).unwrap().original;
    assert_eq!(original(json!({ "original_language": "en" })), None);
    assert_eq!(
        original(json!({ "original_language": "de" })).as_deref(),
        Some("Film")
    );
    let other = json!({ "original_language": "en", "original_title": "Movie" });
    assert_eq!(original(other).as_deref(), Some("Movie"));
}

#[test]
fn a_date_that_is_none_is_left_out_and_the_rest_is_read() {
    let dates = |list: Value| json!({ "release_dates": { "results": [{ "iso_3166_1": "US", "release_dates": list }] } });
    let read = movie(dates(json!([
        { "type": 4, "release_date": "soon" },
        { "type": 4, "release_date": "2024-02-30T00:00:00.000Z" },
        { "type": 4 },
        { "release_date": "2024-01-01T00:00:00.000Z" },
        { "type": 99, "release_date": "2024-01-01T00:00:00.000Z" },
        { "type": 4, "release_date": "2024-05-02T00:00:00.000Z" },
        { "type": 6, "release_date": "2024-05-01T00:00:00.000Z" },
    ])))
    .unwrap();
    assert_eq!(read.digital, day("2024-05-01"));
    assert_eq!((read.cinemas, read.physical), (None, None));
}

#[test]
fn a_hostile_text_is_one_line_and_short() {
    let long = "é".repeat(1_000);
    let read =
        movie(json!({ "title": format!(" a\nb\u{0}{long}"), "imdb_id": "tt1&x=2" })).unwrap();
    assert!(read.title.starts_with("a b é"), "{}", read.title);
    assert!(read.title.len() <= MAX_TITLE_BYTES);
    assert_eq!(read.imdb, None);
    assert!(matches!(
        movie(json!({ "title": " \n" })),
        Err(ReadError::Nameless)
    ));
    for id in [json!(0), json!(null), json!(4_294_967_296_u64)] {
        assert!(matches!(
            movie(json!({ "id": id })),
            Err(ReadError::Nameless)
        ));
    }
    let hits =
        json!({ "results": [{ "id": 0, "title": "x" }, { "id": 1 }, { "id": 2, "title": "y" }] });
    assert_eq!(read_search(hits.to_string().as_bytes()).unwrap().len(), 1);
}

#[test]
fn an_answer_that_is_too_large_or_not_tmdbs_is_refused() {
    let hits = |n: usize| {
        let hits: Vec<Value> = (1..=n)
            .map(|id| json!({ "id": id, "title": "x" }))
            .collect();
        read_search(json!({ "results": hits }).to_string().as_bytes())
    };
    assert_eq!(hits(MAX_HITS).unwrap().len(), MAX_HITS);
    assert!(matches!(
        hits(MAX_HITS + 1),
        Err(ReadError::TooMany { what: "hits", .. })
    ));
    let releases = |n: usize| {
        let date = json!({ "type": 4, "release_date": "2024-01-01" });
        let list = vec![date; n];
        movie(
            json!({ "release_dates": { "results": [{ "iso_3166_1": "US", "release_dates": list }] } }),
        )
    };
    assert!(releases(MAX_RELEASES).is_ok());
    assert!(matches!(
        releases(MAX_RELEASES + 1),
        Err(ReadError::TooMany { .. })
    ));
    let large = vec![b' '; MAX_BYTES + 1];
    assert!(matches!(
        read_search(&large),
        Err(ReadError::TooLarge { .. })
    ));
    assert!(matches!(
        read_movie(&large, "US"),
        Err(ReadError::TooLarge { .. })
    ));
    for wrong in [
        &b""[..],
        b"[]",
        b"{}",
        b"<html>",
        b"{\"results\":{}}",
        &b"[".repeat(100_000),
    ] {
        assert!(matches!(read_search(wrong), Err(ReadError::Json(_))));
    }
    assert!(matches!(read_movie(b"{}", "US"), Err(ReadError::Nameless)));
}

#[test]
fn an_imdb_id_is_tt_and_digits() {
    assert_eq!(imdb_number("tt0133093"), Some(133_093));
    for wrong in ["", "tt", "0133093", "tt0", "tt12x", "tt99999999999", "TT12"] {
        assert_eq!(imdb_number(wrong), None, "{wrong}");
    }
    // It is kept as it came, so no number of zeros makes a long one an id.
    let long = format!("tt{}133093", "0".repeat(1_000));
    assert_eq!(imdb_number(&long), None);
}
