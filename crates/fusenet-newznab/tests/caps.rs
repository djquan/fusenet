//! The caps reader and writer, held to the fixtures in `fixtures/newznab/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_newznab::{
    ApiError, Caps, CapsCategory, CapsSubcategory, Function, Limits, MAX_CAPS_BYTES, Problem,
    ProblemKind, ReadError, SearchCap, SearchEngine, SearchParam as P, read_caps, write_caps,
};
use support::fixture;

fn read(case: &str) -> Result<Caps, ReadError> {
    read_caps(&fixture(case, "caps.xml"))
}

fn cap(available: bool, params: &[P], engine: Option<SearchEngine>) -> SearchCap {
    SearchCap {
        available,
        params: params.to_vec(),
        engine,
    }
}

#[test]
fn a_full_caps_document_is_read_in_every_part() {
    let caps = read("caps-full").unwrap();
    assert_eq!(caps.server_title.as_deref(), Some("Example Indexer"));
    assert_eq!(
        caps.limits,
        Limits {
            max: 200,
            default: 50
        }
    );
    assert_eq!(
        caps.searching.search,
        cap(true, &[P::Q], Some(SearchEngine::Sphinx))
    );
    assert_eq!(
        caps.searching.tv,
        cap(
            true,
            &[
                P::Q,
                P::TvRageId,
                P::TvdbId,
                P::TvmazeId,
                P::ImdbId,
                P::TmdbId,
                P::Season,
                P::Ep
            ],
            Some(SearchEngine::Raw)
        )
    );
    assert_eq!(
        caps.searching.movie,
        cap(true, &[P::Q, P::ImdbId, P::TmdbId, P::Genre, P::Year], None)
    );
    assert_eq!(
        caps.searching.music,
        cap(
            true,
            &[P::Q, P::Album, P::Artist, P::Label, P::Year, P::Genre],
            None
        )
    );
    assert_eq!(
        caps.searching.book,
        cap(false, &[P::Q, P::Author, P::Title], None)
    );
    let categories: Vec<(u32, &str, Vec<u32>)> = caps
        .categories
        .iter()
        .map(|category| {
            (
                category.id,
                category.name.as_str(),
                category.subcategories.iter().map(|sub| sub.id).collect(),
            )
        })
        .collect();
    assert_eq!(
        categories,
        [
            (2000, "Movies", vec![2030, 2040]),
            (5000, "TV", vec![5030, 5040, 5070]),
            (100_123, "Anime Specials", vec![]),
        ]
    );
    assert_eq!(caps.categories[1].subcategories[1].name, "TV/HD");
    assert!(caps.problems.is_empty());
}

#[test]
fn what_a_function_supports_is_asked_of_the_caps() {
    let caps = read("caps-full").unwrap();
    assert!(caps.supports(Function::TvSearch, &P::TvdbId));
    assert!(caps.supports(Function::TvSearch, &P::Ep));
    assert!(!caps.supports(Function::TvSearch, &P::DoubanId));
    assert!(caps.supports(Function::Movie, &P::ImdbId));
    assert!(!caps.supports(Function::Movie, &P::Season));
    assert!(caps.supports(Function::Search, &P::Q));
    assert!(
        !caps.supports(Function::Book, &P::Q),
        "the function is not available"
    );
    assert!(!caps.supports(Function::Caps, &P::Q));
    assert!(caps.searching.get(Function::Caps).is_none());
    assert!(caps.searching.get(Function::Music).is_some());
}

#[test]
fn audio_search_stands_in_for_a_missing_music_search() {
    let caps = read("caps-audio-search-only").unwrap();
    assert_eq!(caps.server_title.as_deref(), Some("Old Indexer"));
    assert_eq!(
        caps.searching.music,
        cap(true, &[P::Q, P::Artist, P::Album], None)
    );
    assert_eq!(
        caps.limits,
        Limits {
            max: 100,
            default: 100
        },
        "no limits means 100 and 100"
    );
    assert!(caps.categories.is_empty());
}

#[test]
fn music_search_wins_over_audio_search_whatever_the_order() {
    let music_first = br#"<caps><searching>
        <music-search available="yes" supportedParams="q,artist"/>
        <audio-search available="yes" supportedParams="q,album"/></searching></caps>"#;
    let audio_first = br#"<caps><searching>
        <audio-search available="yes" supportedParams="q,album"/>
        <music-search available="yes" supportedParams="q,artist"/></searching></caps>"#;
    for doc in [&music_first[..], &audio_first[..]] {
        let caps = read_caps(doc).unwrap();
        assert_eq!(caps.searching.music, cap(true, &[P::Q, P::Artist], None));
    }
}

#[test]
fn the_smallest_caps_is_one_search_function() {
    let caps = read("caps-minimal").unwrap();
    assert_eq!(caps.server_title, None);
    assert_eq!(caps.limits, Limits::default());
    assert_eq!(caps.searching.search, cap(true, &[P::Q], None));
    assert_eq!(caps.searching.tv, SearchCap::default());
    assert!(!caps.searching.tv.available);
    assert!(caps.categories.is_empty());
}

#[test]
fn a_sloppy_caps_document_is_read_and_what_is_wrong_is_recorded() {
    let caps = read("caps-sloppy").unwrap();
    assert_eq!(
        caps.server_title.as_deref(),
        Some("Café & Bar Indexer – beta")
    );
    assert_eq!(
        caps.limits,
        Limits {
            max: 100,
            default: 25
        }
    );
    assert_eq!(
        caps.searching.search,
        cap(true, &[P::Q, P::Other("futureparam".to_owned())], None)
    );
    assert_eq!(caps.searching.tv, cap(false, &[P::Q, P::Season], None));
    assert_eq!(caps.searching.movie, cap(false, &[P::Q], None));
    assert_eq!(
        caps.categories,
        [CapsCategory {
            id: 5000,
            name: "TV & Radio".to_owned(),
            subcategories: vec![CapsSubcategory {
                id: 5040,
                name: "TV/HD".to_owned()
            }],
        }]
    );
    assert_eq!(
        caps.problems,
        [
            Problem {
                item: None,
                kind: ProblemKind::BadCategory
            },
            Problem {
                item: None,
                kind: ProblemKind::BadCategory
            },
        ]
    );
}

#[test]
fn a_dtd_cannot_declare_an_entity_and_its_references_stay_as_written() {
    let caps = read("caps-entity-bomb").unwrap();
    assert_eq!(caps.server_title.as_deref(), Some("&lol9;"));
    assert_eq!(caps.categories[0].name, "&lol9;&xxe;");
    assert_eq!(caps.searching.search, cap(true, &[P::Q], None));
}

#[test]
fn an_error_document_is_an_api_error_with_its_code_and_text() {
    assert_eq!(
        read("caps-error").unwrap_err(),
        ReadError::Api(ApiError::new(100, "Incorrect user credentials"))
    );
    let odd = br#"<error code="abc"/>"#;
    assert_eq!(
        read_caps(odd).unwrap_err(),
        ReadError::Api(ApiError::new(900, ""))
    );
}

#[test]
fn a_document_that_is_not_caps_is_refused_by_its_root() {
    let page = fixture("html-block-page", "page.html");
    assert_eq!(
        read_caps(&page).unwrap_err(),
        ReadError::WrongRoot {
            found: "html".to_owned(),
            expected: "caps"
        }
    );
    let rss = fixture("rss-typical", "feed.xml");
    assert_eq!(
        read_caps(&rss).unwrap_err(),
        ReadError::WrongRoot {
            found: "rss".to_owned(),
            expected: "caps"
        }
    );
}

#[test]
fn nothing_and_plain_text_are_not_xml() {
    for bytes in [
        &b""[..],
        b"   \n",
        b"Service Unavailable",
        b"\xef\xbb\xbf",
        b"<!-- only a comment -->",
    ] {
        assert_eq!(
            read_caps(bytes).unwrap_err(),
            ReadError::NotXml,
            "{bytes:?}"
        );
    }
}

#[test]
fn a_caps_document_that_breaks_off_is_an_error_and_so_is_a_syntax_error() {
    let whole = fixture("caps-full", "caps.xml");
    for cut in [whole.len() - 10, whole.len() / 2, 60] {
        let error = read_caps(&whole[..cut]).unwrap_err();
        assert!(matches!(error, ReadError::Xml { .. }), "{cut}: {error:?}");
    }
    let mismatched = b"<caps><searching></caps>";
    assert!(matches!(
        read_caps(mismatched).unwrap_err(),
        ReadError::Xml { .. }
    ));
}

#[test]
fn a_document_over_the_limit_is_refused_before_it_is_read() {
    let big = vec![b' '; MAX_CAPS_BYTES + 1];
    assert_eq!(
        read_caps(&big).unwrap_err(),
        ReadError::TooLarge {
            len: MAX_CAPS_BYTES + 1,
            limit: MAX_CAPS_BYTES
        }
    );
    let at_the_limit = vec![b' '; MAX_CAPS_BYTES];
    assert_eq!(read_caps(&at_the_limit).unwrap_err(), ReadError::NotXml);
}

#[test]
fn caps_with_a_byte_order_mark_or_latin_1_text_are_read() {
    let mut with_bom = vec![0xef, 0xbb, 0xbf];
    with_bom.extend(fixture("caps-minimal", "caps.xml"));
    assert!(read_caps(&with_bom).unwrap().searching.search.available);
    let latin1 =
        b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><caps><server title=\"Caf\xe9\"/></caps>";
    assert_eq!(
        read_caps(latin1).unwrap().server_title.as_deref(),
        Some("Café")
    );
}

#[test]
fn caps_that_are_written_and_read_again_are_the_same_caps() {
    for case in [
        "caps-full",
        "caps-audio-search-only",
        "caps-minimal",
        "caps-entity-bomb",
    ] {
        let caps = read(case).unwrap();
        let written = write_caps(&caps);
        let reread = read_caps(written.as_bytes()).unwrap();
        assert_eq!(reread, caps, "{case}\n{written}");
        assert_eq!(write_caps(&reread), written, "{case}");
    }
}

#[test]
fn caps_that_are_built_by_hand_survive_a_round_trip_including_awkward_text() {
    let caps = Caps {
        server_title: Some("fusenet <\"&'>".to_owned()),
        limits: Limits { max: 7, default: 3 },
        searching: fusenet_newznab::Searching {
            tv: cap(
                true,
                &[P::Q, P::Other("x&y".to_owned())],
                Some(SearchEngine::Other("my\"engine".to_owned())),
            ),
            ..Default::default()
        },
        categories: vec![CapsCategory {
            id: 100_001,
            name: "a\nb\tc & <d>".to_owned(),
            subcategories: vec![CapsSubcategory {
                id: 100_002,
                name: "\"q\"".to_owned(),
            }],
        }],
        problems: Vec::new(),
    };
    let written = write_caps(&caps);
    let reread = read_caps(written.as_bytes()).unwrap();
    assert_eq!(reread, caps, "{written}");
}

#[test]
fn the_writer_leaves_out_characters_xml_cannot_hold() {
    let caps = Caps {
        server_title: Some("a\u{1}b\u{b}c\u{fffe}d\u{7f}".to_owned()),
        ..Caps::default()
    };
    let written = write_caps(&caps);
    assert!(written.contains("title=\"abcd\u{7f}\""), "{written}");
    assert!(read_caps(written.as_bytes()).is_ok());
}

#[test]
fn music_search_is_written_again_as_audio_search_for_older_clients() {
    let mut caps = Caps::default();
    caps.searching.music = cap(true, &[P::Q, P::Artist], None);
    let written = write_caps(&caps);
    assert!(
        written.contains(r#"<music-search available="yes" supportedParams="q,artist"/>"#),
        "{written}"
    );
    assert!(
        written.contains(r#"<audio-search available="yes" supportedParams="q,artist"/>"#),
        "{written}"
    );
}

#[test]
fn the_written_form_of_empty_caps_is_what_a_client_expects() {
    assert_eq!(
        write_caps(&Caps::default()),
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<caps>\n",
            "<limits max=\"100\" default=\"100\"/>\n",
            "<searching>\n",
            "<search available=\"no\"/>\n",
            "<tv-search available=\"no\"/>\n",
            "<movie-search available=\"no\"/>\n",
            "<music-search available=\"no\"/>\n",
            "<audio-search available=\"no\"/>\n",
            "<book-search available=\"no\"/>\n",
            "</searching>\n",
            "<categories>\n",
            "</categories>\n",
            "</caps>\n",
        )
    );
}

#[test]
fn a_standard_tree_in_the_caps_lists_a_category_with_its_children_inside_it() {
    let caps = Caps {
        categories: CapsCategory::standard_tree(),
        ..Caps::default()
    };
    let written = write_caps(&caps);
    assert!(
        written.contains(
            "<category id=\"5000\" name=\"TV\">\n<subcat id=\"5010\" name=\"TV/WEB-DL\"/>"
        ),
        "{written}"
    );
    assert!(
        written.contains("<subcat id=\"5040\" name=\"TV/HD\"/>"),
        "{written}"
    );
    assert_eq!(read_caps(written.as_bytes()).unwrap(), caps);
}

#[test]
fn search_params_have_the_names_clients_send() {
    for (param, name) in [
        (P::Q, "q"),
        (P::Season, "season"),
        (P::Ep, "ep"),
        (P::ImdbId, "imdbid"),
        (P::TmdbId, "tmdbid"),
        (P::TvdbId, "tvdbid"),
        (P::TvRageId, "rid"),
        (P::TvmazeId, "tvmazeid"),
        (P::TraktId, "traktid"),
        (P::DoubanId, "doubanid"),
        (P::Year, "year"),
        (P::Genre, "genre"),
        (P::Artist, "artist"),
        (P::Album, "album"),
        (P::Label, "label"),
        (P::Track, "track"),
        (P::Author, "author"),
        (P::Title, "title"),
        (P::Publisher, "publisher"),
    ] {
        assert_eq!(param.name(), name);
        assert_eq!(P::parse(name), param);
        assert_eq!(P::parse(&name.to_uppercase()), param);
    }
    assert_eq!(P::parse("Zebra"), P::Other("Zebra".to_owned()));
    assert_eq!(P::Other("Zebra".to_owned()).name(), "Zebra");
}
