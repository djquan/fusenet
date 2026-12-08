//! The request model: what clients send, the errors an indexer answers, and what is written
//! back out.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_newznab::{ApiError, Episode, Function, Ids, MAX_CATEGORIES, Request, Season, code};

fn parse(query: &str) -> Result<Request, ApiError> {
    Request::from_pairs(
        query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
            .map(|(name, value)| (name, value.replace('+', " "))),
    )
}

fn pairs(request: &Request) -> Vec<String> {
    request
        .to_pairs()
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect()
}

#[test]
fn sonarrs_rss_request_is_a_tvsearch_with_categories_and_no_text() {
    let request = parse("t=tvsearch&cat=5000,5040&extended=1&apikey=K&offset=0&limit=100").unwrap();
    assert_eq!(request.function, Function::TvSearch);
    assert_eq!(request.categories, [5000, 5040]);
    assert!(request.extended);
    assert_eq!(request.offset, Some(0));
    assert_eq!(request.limit, Some(100));
    assert_eq!(request.query, None);
    assert!(request.ids.is_empty());
    assert_eq!(request.season, None);
    assert_eq!(request.apikey.as_ref().unwrap().expose(), "K");
}

#[test]
fn sonarrs_id_search_carries_every_id_and_the_season_and_episode() {
    let request = parse(
        "t=tvsearch&tvdbid=81189&imdbid=0903747&rid=18164&tvmazeid=82&tmdbid=1396&season=1&ep=2&cat=5030",
    )
    .unwrap();
    assert_eq!(
        request.ids,
        Ids {
            imdb: Some(903_747),
            tmdb: Some(1396),
            tvdb: Some(81189),
            tvmaze: Some(82),
            tvrage: Some(18164),
            trakt: None,
            douban: None,
        }
    );
    assert_eq!(request.season, Some(Season(1)));
    assert_eq!(request.episode, Some(Episode::Number(2)));
}

#[test]
fn a_daily_show_asks_for_its_year_and_its_air_date() {
    let request = parse("t=tvsearch&q=Daily+Show&season=2021&ep=12/25").unwrap();
    assert_eq!(request.season, Some(Season(2021)));
    assert_eq!(request.episode, Some(Episode::Daily { month: 12, day: 25 }));
    let request = parse("t=tvsearch&season=2021&ep=1/5").unwrap();
    assert_eq!(request.episode, Some(Episode::Daily { month: 1, day: 5 }));
}

#[test]
fn season_zero_is_read_from_0_and_00_and_always_written_00() {
    assert_eq!(
        parse("t=tvsearch&season=0").unwrap().season,
        Some(Season(0))
    );
    assert_eq!(
        parse("t=tvsearch&season=00").unwrap().season,
        Some(Season(0))
    );
    assert_eq!(Season(0).to_string(), "00");
    assert_eq!(Season(1).to_string(), "1");
    assert_eq!(Season(2021).to_string(), "2021");
    let mut request = Request::new(Function::TvSearch);
    request.season = Some(Season(0));
    request.episode = Some(Episode::Number(0));
    assert_eq!(pairs(&request), ["t=tvsearch", "season=00", "ep=0"]);
}

#[test]
fn an_episode_is_written_the_way_it_was_read() {
    assert_eq!(Episode::Number(7).to_string(), "7");
    assert_eq!(Episode::Daily { month: 1, day: 5 }.to_string(), "01/05");
    assert_eq!(
        Episode::parse("01/05"),
        Some(Episode::Daily { month: 1, day: 5 })
    );
    for bad in [
        "", "x", "1/", "/1", "13/01", "0/5", "5/0", "5/32", "1/2/3", "-1", "+1", "1.5",
    ] {
        assert_eq!(Episode::parse(bad), None, "{bad}");
    }
}

#[test]
fn imdb_ids_are_read_with_or_without_tt_and_written_with_seven_digits() {
    for text in ["0903747", "903747", "tt0903747", "tt903747"] {
        let request = parse(&format!("t=movie&imdbid={text}")).unwrap();
        assert_eq!(request.ids.imdb, Some(903_747), "{text}");
    }
    let request = parse("t=movie&imdbid=tt0000042").unwrap();
    assert_eq!(pairs(&request), ["t=movie", "imdbid=0000042"]);
    let request = parse("t=movie&imdbid=12345678").unwrap();
    assert_eq!(pairs(&request), ["t=movie", "imdbid=12345678"]);
}

#[test]
fn a_request_that_is_read_and_written_is_the_same_request() {
    let query = "t=tvsearch&q=Show+Name&cat=5000,5040&imdbid=0903747&tmdbid=1396&tvdbid=81189&rid=18164&tvmazeid=82&traktid=5&doubanid=6&season=00&ep=12/25&year=2015&genre=drama&artist=a&album=b&label=c&track=d&author=e&title=f&publisher=g&minage=1&maxage=2&minsize=3&maxsize=4&offset=5&limit=6&extended=1";
    let request = parse(query).unwrap();
    let written = pairs(&request);
    let reread = parse(&written.join("&")).unwrap();
    assert_eq!(
        reread,
        Request {
            apikey: None,
            ..request.clone()
        }
    );
    assert_eq!(pairs(&reread), written);
    assert_eq!(written.len(), 28);
    assert_eq!(written[0], "t=tvsearch");
}

#[test]
fn what_is_written_has_a_fixed_order_and_never_the_key() {
    let mut request = Request::new(Function::Movie);
    request.limit = Some(100);
    request.query = Some("Heat".to_owned());
    request.apikey = Some(fusenet_newznab::ApiKey::new("TOPSECRET"));
    request.categories = vec![2000, 2040];
    request.ids.tmdb = Some(949);
    assert_eq!(
        pairs(&request),
        [
            "t=movie",
            "q=Heat",
            "cat=2000,2040",
            "tmdbid=949",
            "limit=100"
        ]
    );
    assert!(!format!("{:?}", pairs(&request)).contains("TOPSECRET"));
}

#[test]
fn the_debug_output_of_a_request_hides_the_key() {
    let request = parse("t=search&q=x&apikey=TOPSECRET").unwrap();
    assert_eq!(request.apikey.as_ref().unwrap().expose(), "TOPSECRET");
    let shown = format!("{request:?}");
    assert!(!shown.contains("TOPSECRET"), "{shown}");
    assert!(shown.contains("<redacted>"), "{shown}");
    let shown = format!("{:#?}", Some(request));
    assert!(!shown.contains("TOPSECRET"), "{shown}");
}

#[test]
fn every_function_is_read_in_any_case_and_written_in_lower_case() {
    for (name, function) in [
        ("caps", Function::Caps),
        ("search", Function::Search),
        ("tvsearch", Function::TvSearch),
        ("movie", Function::Movie),
        ("music", Function::Music),
        ("book", Function::Book),
    ] {
        assert_eq!(parse(&format!("t={name}")).unwrap().function, function);
        assert_eq!(
            parse(&format!("T={}", name.to_uppercase()))
                .unwrap()
                .function,
            function
        );
        assert_eq!(function.as_str(), name);
        assert_eq!(Function::from_param(name), Some(function));
    }
    assert_eq!(Function::ALL.len(), 6);
}

#[test]
fn a_missing_function_is_error_200_and_an_unknown_one_is_202() {
    let error = parse("q=x").unwrap_err();
    assert_eq!(
        error,
        ApiError::new(code::MISSING_PARAMETER, "Missing parameter (t)")
    );
    let error = parse("t=").unwrap_err();
    assert_eq!(error.code, 200);
    let error = parse("t=details&id=1").unwrap_err();
    assert_eq!(
        error,
        ApiError::new(code::NO_SUCH_FUNCTION, "No such function (details)")
    );
}

#[test]
fn a_parameter_that_cannot_be_read_is_error_201_and_names_itself() {
    for (query, name) in [
        ("t=tvsearch&tvdbid=abc", "tvdbid"),
        ("t=tvsearch&tvdbid=-1", "tvdbid"),
        ("t=tvsearch&tvdbid=1.5", "tvdbid"),
        ("t=tvsearch&tvdbid=99999999999", "tvdbid"),
        ("t=tvsearch&tvmazeid=x", "tvmazeid"),
        ("t=tvsearch&rid=x", "rid"),
        ("t=movie&imdbid=ttabc", "imdbid"),
        ("t=movie&imdbid=t0903747", "imdbid"),
        ("t=movie&tmdbid=x", "tmdbid"),
        ("t=movie&traktid=x", "traktid"),
        ("t=movie&doubanid=x", "doubanid"),
        ("t=tvsearch&season=one", "season"),
        ("t=tvsearch&season=-1", "season"),
        ("t=tvsearch&ep=13/1", "ep"),
        ("t=tvsearch&ep=abc", "ep"),
        ("t=movie&year=20x5", "year"),
        ("t=movie&year=70000", "year"),
        ("t=search&limit=abc", "limit"),
        ("t=search&limit=-5", "limit"),
        ("t=search&offset=1e3", "offset"),
        ("t=search&minage=x", "minage"),
        ("t=search&maxage=x", "maxage"),
        ("t=search&minsize=x", "minsize"),
        ("t=search&maxsize=-1", "maxsize"),
        ("t=search&cat=5000,x", "cat"),
        ("t=search&cat=5000,-5", "cat"),
    ] {
        let error = parse(query).unwrap_err();
        assert_eq!(
            error,
            ApiError::new(
                code::INCORRECT_PARAMETER,
                format!("Incorrect parameter ({name})")
            ),
            "{query}"
        );
    }
}

#[test]
fn names_match_in_any_case_the_last_value_wins_and_empty_means_absent() {
    let request = parse("T=search&Q=first&q=second&LIMIT=5&limit=&offset=&cat=").unwrap();
    assert_eq!(request.query.as_deref(), Some("second"));
    assert_eq!(request.limit, None, "the last limit is empty");
    assert_eq!(request.offset, None);
    assert!(request.categories.is_empty());
    let request = parse("t=search&q=&q=kept").unwrap();
    assert_eq!(request.query.as_deref(), Some("kept"));
    let request = parse("t=search&q=gone&q=").unwrap();
    assert_eq!(request.query, None);
}

#[test]
fn unknown_names_are_ignored_and_values_are_trimmed() {
    let request = parse("t=search&o=json&del=1&sort=cat&attrs=size&q=+x+&future=1").unwrap();
    assert_eq!(request.query.as_deref(), Some("x"));
}

#[test]
fn a_category_list_keeps_its_order_drops_repeats_and_skips_blanks() {
    let request = parse("t=search&cat=5040, 5000,,5040,2000,").unwrap();
    assert_eq!(request.categories, [5040, 5000, 2000]);
}

#[test]
fn a_category_list_is_bounded() {
    let many = (0..=MAX_CATEGORIES as u32)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let error = parse(&format!("t=search&cat={many}")).unwrap_err();
    assert_eq!(error.code, code::INCORRECT_PARAMETER);
    let just_enough = (0..MAX_CATEGORIES as u32)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let request = parse(&format!("t=search&cat={just_enough}")).unwrap();
    assert_eq!(request.categories.len(), MAX_CATEGORIES);
}

#[test]
fn a_huge_limit_is_a_number_and_nothing_is_reserved_for_it() {
    let request =
        parse("t=search&limit=4294967295&offset=4294967295&maxsize=18446744073709551615").unwrap();
    assert_eq!(request.limit, Some(u32::MAX));
    assert_eq!(request.offset, Some(u32::MAX));
    assert_eq!(request.max_size, Some(u64::MAX));
}

#[test]
fn extended_is_on_for_1_and_true_only() {
    assert!(parse("t=search&extended=1").unwrap().extended);
    assert!(parse("t=search&extended=true").unwrap().extended);
    assert!(!parse("t=search&extended=0").unwrap().extended);
    assert!(!parse("t=search&extended=").unwrap().extended);
    assert!(!parse("t=search").unwrap().extended);
}

#[test]
fn book_and_music_parameters_are_read() {
    let request = parse("t=book&author=Some+Author&title=Some+Title&publisher=Some+House").unwrap();
    assert_eq!(request.author.as_deref(), Some("Some Author"));
    assert_eq!(request.title.as_deref(), Some("Some Title"));
    assert_eq!(request.publisher.as_deref(), Some("Some House"));
    let request = parse("t=music&artist=A&album=B&label=C&track=D&year=1999&genre=jazz").unwrap();
    assert_eq!(request.artist.as_deref(), Some("A"));
    assert_eq!(request.album.as_deref(), Some("B"));
    assert_eq!(request.label.as_deref(), Some("C"));
    assert_eq!(request.track.as_deref(), Some("D"));
    assert_eq!(request.year, Some(1999));
    assert_eq!(request.genre.as_deref(), Some("jazz"));
}

#[test]
fn pairs_may_be_owned_or_borrowed() {
    let owned = vec![("t".to_owned(), "caps".to_owned())];
    assert_eq!(Request::from_pairs(owned).unwrap().function, Function::Caps);
    let borrowed = [("t", "movie")];
    assert_eq!(
        Request::from_pairs(borrowed).unwrap().function,
        Function::Movie
    );
}

#[test]
fn the_error_helpers_use_the_text_clients_match() {
    assert_eq!(
        ApiError::incorrect_credentials().to_string(),
        "indexer error 100: Incorrect user credentials"
    );
    assert_eq!(ApiError::no_such_item(), ApiError::new(300, "No such item"));
    assert_eq!(
        ApiError::request_limit(),
        ApiError::new(500, "Request limit reached")
    );
    assert_eq!(
        ApiError::function_not_available("music"),
        ApiError::new(203, "Function not available (music)")
    );
    assert!(ApiError::incorrect_credentials().is_auth());
    assert!(ApiError::new(199, "").is_auth());
    assert!(ApiError::new(102, "").is_auth());
    assert!(!ApiError::new(200, "").is_auth());
    assert!(!ApiError::new(99, "").is_auth());
    assert!(ApiError::request_limit().is_limit());
    assert!(ApiError::new(900, "API REQUEST LIMIT REACHED for today").is_limit());
    assert!(ApiError::new(429, "slow down").is_limit());
    assert!(!ApiError::new(500, "Internal error").is_limit());
    assert!(ApiError::no_such_item().is_no_such_item());
    assert!(!ApiError::new(301, "").is_no_such_item());
}
