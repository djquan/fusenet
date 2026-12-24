//! The RSS reader and writer, held to the fixtures in `fixtures/newznab/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_newznab::{
    ApiError, ApiLimits, Feed, Ids, Item, MAX_FEED_BYTES, Problem, ProblemKind, ReadError,
    Response, read_feed, write_error, write_feed,
};
use support::fixture;

fn read(case: &str) -> Result<Feed, ReadError> {
    read_feed(&fixture(case, "feed.xml"))
}

fn problem(item: usize, kind: ProblemKind) -> Problem {
    Problem {
        item: Some(item),
        kind,
    }
}

#[test]
fn a_typical_page_is_read_in_every_part() {
    let feed = read("rss-typical").unwrap();
    assert_eq!(feed.title, "Example Indexer");
    assert_eq!(
        feed.response,
        Some(Response {
            offset: 0,
            total: 3
        })
    );
    assert_eq!(feed.api_limits, None);
    assert!(feed.problems.is_empty());
    assert_eq!(feed.items.len(), 3);

    let first = &feed.items[0];
    let guid = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";
    assert_eq!(
        first.title,
        "Show.Name.S01E02.1080p.WEB-DL.DD5.1.H.264-GROUP"
    );
    assert_eq!(
        first.guid,
        format!("https://indexer.example.invalid/details/{guid}")
    );
    assert_eq!(
        first.download_url,
        format!("https://indexer.example.invalid/getnzb/{guid}.nzb&i=11&r=SECRETKEY")
    );
    assert_eq!(
        first.comments.as_deref(),
        Some(format!("https://indexer.example.invalid/details/{guid}#comments").as_str())
    );
    assert_eq!(first.description.as_deref(), Some(first.title.as_str()));
    assert_eq!(first.posted, Some(1_426_352_283), "usenetdate, not pubDate");
    assert_eq!(first.size, Some(1_610_612_736));
    assert_eq!(first.categories, [5000, 5040]);
    assert_eq!(first.files, Some(52));
    assert_eq!(first.grabs, Some(17));
    assert_eq!(
        first.poster.as_deref(),
        Some("poster@example.invalid (Poster)")
    );
    assert_eq!(first.group.as_deref(), Some("alt.binaries.example"));
    assert_eq!(first.password, Some(0));
    assert_eq!(
        first.ids,
        Ids {
            tvdb: Some(81189),
            tvrage: Some(18164),
            ..Ids::default()
        }
    );
    let rest: Vec<(&str, &str)> = first
        .attrs
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        rest,
        [
            ("guid", guid),
            ("comments", "0"),
            ("season", "S01"),
            ("episode", "E02"),
            ("tvtitle", "Pilot"),
        ]
    );

    let second = &feed.items[1];
    assert_eq!(second.posted, Some(1_426_347_000));
    assert_eq!(second.size, Some(734_003_200));
    assert_eq!(second.categories, [5000, 5030]);
    assert_eq!(second.password, Some(1));
    assert_eq!(second.poster, None);
    assert_eq!(
        second.ids,
        Ids {
            tvmaze: Some(82),
            imdb: Some(903_747),
            tmdb: Some(1396),
            ..Ids::default()
        }
    );
    assert_eq!(
        second.attrs.last().unwrap(),
        &(
            "coverurl".to_owned(),
            "https://indexer.example.invalid/covers/tv/81189.jpg?r=SECRETKEY".to_owned()
        )
    );

    let third = &feed.items[2];
    assert_eq!(third.categories, [5000, 5040, 100_123]);
    assert_eq!(third.posted, Some(1_426_291_199));
    assert_eq!(third.poster.as_deref(), Some("someone@example.invalid"));
}

#[test]
fn size_and_date_come_from_the_first_source_that_has_one() {
    let feed = read("rss-sizes-and-dates").unwrap();
    let found: Vec<(&str, Option<u64>, Option<i64>, &str)> = feed
        .items
        .iter()
        .map(|item| {
            (
                item.title.as_str(),
                item.size,
                item.posted,
                item.download_url.as_str(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "attr-size-usenetdate",
                Some(1000),
                Some(1_426_353_042),
                "https://i.example.invalid/get/g1"
            ),
            (
                "enclosure-size-pubdate-with-zone",
                Some(2000),
                Some(1_426_353_042),
                "https://i.example.invalid/get/g2"
            ),
            (
                "attr-wins-and-usenetdate-wins",
                Some(3000),
                Some(1_426_353_042),
                "https://i.example.invalid/get/g3"
            ),
            (
                "no-size-anywhere",
                None,
                Some(1_426_371_000),
                "https://i.example.invalid/get/g4"
            ),
            (
                "bad-size-and-bad-date",
                None,
                None,
                "https://i.example.invalid/get/g5"
            ),
            (
                "link-only",
                Some(6000),
                Some(1_426_353_042),
                "https://i.example.invalid/get/g6"
            ),
            (
                "torrent-enclosure-is-ignored",
                None,
                None,
                "https://i.example.invalid/get/g7"
            ),
            (
                "no-guid",
                Some(8000),
                None,
                "https://i.example.invalid/get/g8"
            ),
        ]
    );
    assert_eq!(
        feed.items[7].guid, "https://i.example.invalid/get/g8",
        "no guid means the URL"
    );
    assert_eq!(feed.items[0].guid, "g1");
    assert_eq!(
        feed.problems,
        [
            problem(4, ProblemKind::BadSize),
            problem(4, ProblemKind::BadDate)
        ]
    );
}

#[test]
fn the_first_usable_nzb_enclosure_supplies_both_the_address_and_size() {
    let feed = read_feed(
        br#"<rss><channel>
          <item><title>one</title><link>http://h/details</link>
            <enclosure url="http://h/cover" type="image/jpeg" length="100"/>
            <enclosure url="http://h/post" type="application/x-nzb" length="200"/>
            <enclosure url="http://h/other" length="300"/>
          </item>
          <item><title>two</title>
            <enclosure url=" " length="123"/>
            <enclosure url="http://h/second" length="456"/>
          </item>
        </channel></rss>"#,
    )
    .unwrap();
    assert_eq!(feed.items[0].download_url, "http://h/post");
    assert_eq!(feed.items[0].size, Some(200));
    assert!(feed.problems.is_empty(), "{:?}", feed.problems);
    assert_eq!(feed.items[1].download_url, "http://h/second");
    assert_eq!(feed.items[1].size, Some(456));
}

#[test]
fn a_size_that_is_zero_is_no_size_and_does_not_hide_the_enclosures() {
    let doc = br#"<rss><channel>
        <item><title>a</title><link>http://h/a</link>
          <enclosure url="http://h/a" length="777" type="application/x-nzb"/>
          <newznab:attr name="size" value="0"/></item>
        </channel></rss>"#;
    let feed = read_feed(doc).unwrap();
    assert_eq!(feed.items[0].size, Some(777));
    assert!(feed.problems.is_empty());
}

#[test]
fn a_size_that_is_zero_does_not_hide_a_size_after_it() {
    let feed = read_feed(
        br#"<rss><channel><item><title>T</title><link>http://h/1</link>
          <newznab:attr name="size" value="0"/><newznab:attr name="size" value="777"/>
          </item></channel></rss>"#,
    )
    .unwrap();
    assert_eq!(feed.items[0].size, Some(777));
    assert!(feed.items[0].attrs.is_empty(), "{:?}", feed.items[0].attrs);
    let written = write_feed(&feed);
    let reread = read_feed(written.as_bytes()).unwrap();
    assert_eq!(reread.items, feed.items, "it reads as it was written");
}

#[test]
fn apilimits_and_the_response_element_are_read() {
    let feed = read("rss-apilimits-response").unwrap();
    assert_eq!(feed.title, "nZEDb");
    assert_eq!(
        feed.response,
        Some(Response {
            offset: 100,
            total: 100
        })
    );
    assert_eq!(
        feed.api_limits,
        Some(ApiLimits {
            api_current: Some(12),
            api_max: Some(500),
            grab_current: Some(3),
            grab_max: Some(50),
            api_oldest: Some(1_426_323_600),
            grab_oldest: Some(1_426_329_000),
        })
    );
    assert_eq!(feed.items.len(), 1);
    assert_eq!(
        feed.items[0].download_url,
        "https://nzedb.example.invalid/getnzb/abc123&i=1&r=SECRETKEY"
    );
}

#[test]
fn an_apilimits_with_only_some_attributes_has_only_those() {
    let doc = br#"<rss xmlns:newznab="x"><channel>
        <newznab:apilimits apimax="100" apicurrent="x" graboldesttime="never"/></channel></rss>"#;
    let feed = read_feed(doc).unwrap();
    assert_eq!(
        feed.api_limits,
        Some(ApiLimits {
            api_max: Some(100),
            ..ApiLimits::default()
        })
    );
    let doc = br#"<rss><channel><newznab:response offset="1"/></channel></rss>"#;
    assert_eq!(
        read_feed(doc).unwrap().response,
        None,
        "a response needs both numbers"
    );
}

#[test]
fn entities_cdata_and_stray_ampersands_come_out_as_text() {
    let feed = read("rss-entities").unwrap();
    assert_eq!(feed.title, "Tom & Jerry é");
    let titles: Vec<&str> = feed.items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Predefined & numeric: <b> \"q\" 'a' éé \u{1F600}",
            "Unknown &foo; entity, lone & here, Tom & Jerry, and &#0; &#x110000; refs",
            "CDATA <title> & \"quotes\"",
            "Control&#1;char&#8; and raw ctrl  end",
        ]
    );
    assert_eq!(
        feed.items[0].description.as_deref(),
        Some("Named: café naïve\u{a0}–—… © €")
    );
    assert_eq!(
        feed.items[1].download_url,
        "https://i.example.invalid/get/e2?t=get&id=e2&apikey=SECRETKEY"
    );
    assert_eq!(
        feed.items[2].description.as_deref(),
        Some("<b>bold</b> & <script>alert(1)</script>")
    );
    assert_eq!(feed.items[2].poster.as_deref(), Some("a & b é <c>"));
    assert_eq!(
        feed.items[2].attrs,
        [(
            "coverurl".to_owned(),
            "https://i.example.invalid/c.jpg?a=1&r=SECRETKEY".to_owned()
        )]
    );
    assert!(feed.problems.is_empty());
}

#[test]
fn a_dtd_cannot_declare_an_entity_and_its_references_stay_as_written() {
    let feed = read("rss-entity-bomb").unwrap();
    assert_eq!(feed.title, "&lol9;");
    assert_eq!(feed.items[0].title, "Bomb &lol9; and file &xxe; end");
    assert_eq!(feed.items[0].description.as_deref(), Some("&lol9;"));
}

#[test]
fn an_item_that_cannot_be_used_is_left_out_and_the_rest_are_read() {
    let feed = read("rss-unparseable-items").unwrap();
    let titles: Vec<&str> = feed.items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "item 0 is fine",
            "item 2 is fine",
            "item 5 is fine",
            "item 7 is fine"
        ]
    );
    let kinds: Vec<(Option<usize>, std::mem::Discriminant<ProblemKind>)> = feed
        .problems
        .iter()
        .map(|problem| (problem.item, std::mem::discriminant(&problem.kind)))
        .collect();
    assert_eq!(
        kinds,
        [
            (Some(1), std::mem::discriminant(&ProblemKind::MissingTitle)),
            (
                Some(3),
                std::mem::discriminant(&ProblemKind::MissingDownloadUrl)
            ),
            (
                Some(4),
                std::mem::discriminant(&ProblemKind::Xml(String::new()))
            ),
            (
                Some(6),
                std::mem::discriminant(&ProblemKind::Xml(String::new()))
            ),
        ]
    );
    assert!(feed.problems.iter().all(Problem::drops_item));
    assert_eq!(feed.items_in_document(), 8);
    assert!(matches!(&feed.problems[2].kind, ProblemKind::Xml(message) if !message.is_empty()));
}

#[test]
fn a_feed_cut_off_in_an_item_keeps_the_whole_items_before_it() {
    let feed = read("rss-truncated").unwrap();
    let titles: Vec<&str> = feed.items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["item 0 is whole", "item 1 is whole"]);
    assert_eq!(feed.problems, [problem(2, ProblemKind::Truncated)]);
    assert_eq!(feed.items_in_document(), 3);
}

#[test]
fn a_feed_cut_inside_a_tag_a_comment_or_a_cdata_section_is_truncated_not_a_syntax_error() {
    let head = "<rss><channel><item><title>whole</title><link>http://h/1</link></item><item><title>cut</title>";
    for tail in [
        "<link",
        "<link>http://h/2</li",
        "<enclosure url=\"http://h/",
        "<newznab:attr name=\"x\" value=\"1\"",
        "<!-- never closed",
        "<![CDATA[ never closed",
    ] {
        let feed = read_feed(format!("{head}{tail}").as_bytes()).unwrap();
        assert_eq!(feed.items.len(), 1, "{tail}");
        assert_eq!(
            feed.problems,
            [problem(1, ProblemKind::Truncated)],
            "{tail}"
        );
    }
}

#[test]
fn a_feed_cut_off_between_items_or_before_them_is_noted_once() {
    let whole = fixture("rss-typical", "feed.xml");
    let at_channel = std::str::from_utf8(&whole).unwrap().find("<item>").unwrap();
    let feed = read_feed(&whole[..at_channel]).unwrap();
    assert!(feed.items.is_empty());
    assert_eq!(
        feed.problems,
        [Problem {
            item: None,
            kind: ProblemKind::Truncated
        }]
    );
    assert_eq!(
        feed.response,
        Some(Response {
            offset: 0,
            total: 3
        })
    );
}

#[test]
fn every_prefix_of_a_feed_is_read_or_refused_and_never_more_than_the_whole_gives() {
    let whole = fixture("rss-typical", "feed.xml");
    let all = read_feed(&whole).unwrap();
    for cut in 0..whole.len() {
        match read_feed(&whole[..cut]) {
            Ok(feed) => {
                assert!(feed.items.len() <= all.items.len(), "{cut}");
                assert_eq!(feed.items, all.items[..feed.items.len()], "{cut}");
            }
            Err(ReadError::NotXml | ReadError::Xml { .. }) => {}
            Err(other) => panic!("{cut}: {other:?}"),
        }
    }
}

#[test]
fn an_error_document_is_an_api_error() {
    assert_eq!(
        read("rss-error").unwrap_err(),
        ReadError::Api(ApiError::new(100, "Incorrect user credentials"))
    );
    let error = match read("rss-error-request-limit").unwrap_err() {
        ReadError::Api(error) => error,
        other => panic!("{other:?}"),
    };
    assert_eq!(error, ApiError::request_limit());
    assert!(error.is_limit());
    assert!(!error.is_auth());
}

#[test]
fn a_document_that_is_not_a_feed_is_refused_by_its_root() {
    let page = fixture("html-block-page", "page.html");
    assert_eq!(
        read_feed(&page).unwrap_err(),
        ReadError::WrongRoot {
            found: "html".to_owned(),
            expected: "rss"
        }
    );
    let caps = fixture("caps-full", "caps.xml");
    assert_eq!(
        read_feed(&caps).unwrap_err(),
        ReadError::WrongRoot {
            found: "caps".to_owned(),
            expected: "rss"
        }
    );
    for bytes in [&b""[..], b"Service Unavailable", b"   ", b"<!-- x -->"] {
        assert_eq!(
            read_feed(bytes).unwrap_err(),
            ReadError::NotXml,
            "{bytes:?}"
        );
    }
}

#[test]
fn a_syntax_error_before_the_feed_starts_is_an_error() {
    for doc in [&b"<rss"[..], b"<rss version=", b"<<rss>"] {
        assert!(
            matches!(
                read_feed(doc),
                Err(ReadError::Xml { .. } | ReadError::NotXml | ReadError::WrongRoot { .. })
            ),
            "{:?}: {:?}",
            String::from_utf8_lossy(doc),
            read_feed(doc)
        );
    }
}

#[test]
fn a_syntax_error_after_the_feed_starts_is_noted_and_the_feed_is_returned() {
    let feed = read_feed(b"<rss></channel>").unwrap();
    assert!(feed.items.is_empty());
    assert_eq!(feed.problems.len(), 1);
    assert_eq!(feed.problems[0].item, None);
}

#[test]
fn a_feed_with_no_items_is_a_feed() {
    let feed = read("rss-empty-channel").unwrap();
    assert_eq!(feed.title, "Nothing today");
    assert!(feed.items.is_empty());
    assert!(feed.problems.is_empty());
    assert_eq!(
        feed.response,
        Some(Response {
            offset: 0,
            total: 0
        })
    );
    let bare = read_feed(b"<rss/>").unwrap();
    assert_eq!(bare, Feed::default());
}

#[test]
fn latin_1_text_is_read_when_the_bytes_are_not_utf_8() {
    let feed = read("rss-latin1").unwrap();
    assert_eq!(feed.items[0].title, "Café Français S01E01");
}

#[test]
fn a_feed_that_says_it_is_utf_8_reads_a_byte_that_is_not_as_latin_1() {
    // A title in Latin-1, as older posts carry, beside UTF-8 text.
    for prolog in [
        &b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>"[..],
        b"\xef\xbb\xbf",
    ] {
        let mut doc = prolog.to_vec();
        doc.extend_from_slice(
            "<rss><channel><item><title>Pokémon S01E01</title><link>http://x/1</link></item>\
             <item><title>Am"
                .as_bytes(),
        );
        doc.push(0xe9);
        doc.extend_from_slice(b"lie 2001</title><link>http://x/2</link></item></channel></rss>");
        let feed = read_feed(&doc).unwrap();
        assert_eq!(feed.items[0].title, "Pokémon S01E01");
        assert_eq!(feed.items[1].title, "Amélie 2001");
    }
}

#[test]
fn what_prowlarr_writes_is_read() {
    let feed = read("rss-prowlarr-shape").unwrap();
    assert_eq!(feed.title, "Prowlarr");
    let item = &feed.items[0];
    assert_eq!(
        item.title,
        "Show.Name.S01E02.1080p.WEB-DL.DD5.1.H.264-GROUP"
    );
    assert_eq!(
        item.guid,
        "https://indexer.example.invalid/details/0a1b2c3d"
    );
    assert_eq!(
        item.download_url,
        "http://prowlarr.example.invalid:9696/12/download?apikey=PROWLARRKEY&link=ZW5jcnlwdGVk&file=Show.Name.S01E02"
    );
    assert_eq!(
        item.posted,
        Some(1_426_367_442),
        "-0400 is four hours behind UTC"
    );
    assert_eq!(item.size, Some(1_610_612_736));
    assert_eq!(item.categories, [5000, 5040]);
    assert_eq!(
        item.ids,
        Ids {
            tvdb: Some(81189),
            imdb: Some(903_747),
            ..Ids::default()
        }
    );
    assert_eq!((item.files, item.grabs), (Some(52), Some(17)));
    assert!(item.attrs.is_empty(), "{:?}", item.attrs);
    assert!(feed.problems.is_empty());
}

#[test]
fn the_item_reader_takes_the_first_of_a_repeated_field_and_keeps_the_rest_of_the_attributes() {
    let doc = br#"<rss><channel>
        <item>
          <title>first</title><title>second</title>
          <link>http://h/1</link><link>http://h/2</link>
          <newznab:attr name="files" value="1"/><newznab:attr name="files" value="2"/>
          <newznab:attr name="grabs" value="many"/>
          <newznab:attr name="Poster" value="P"/>
          <newznab:attr name="  tvdbid " value=" 7 "/>
          <newznab:attr name="onlyname"/>
          <newznab:attr value="onlyvalue"/>
          <newznab:attr name="empty" value=""/>
        </item></channel></rss>"#;
    let item = &read_feed(doc).unwrap().items[0];
    assert_eq!(item.title, "first");
    assert_eq!(item.download_url, "http://h/1");
    assert_eq!(item.files, Some(1));
    assert_eq!(item.poster.as_deref(), Some("P"));
    assert_eq!(item.ids.tvdb, Some(7));
    assert_eq!(
        item.attrs,
        [
            ("files".to_owned(), "2".to_owned()),
            ("grabs".to_owned(), "many".to_owned()),
            ("empty".to_owned(), String::new()),
        ]
    );
}

/// What an indexer writes for a release it matched to no show: every id is there, and each is 0.
const UNMATCHED_ITEM: &str = r#"<item>
  <title>Show.Name.S01E02.720p.HDTV.x264-GRP</title>
  <guid isPermaLink="true">https://indexer.example.invalid/details/9f8e7d6c</guid>
  <link>https://indexer.example.invalid/getnzb/9f8e7d6c.nzb&amp;i=11&amp;r=KEY</link>
  <pubDate>Sat, 14 Mar 2015 17:10:42 +0000</pubDate>
  <category>TV &gt; HD</category>
  <newznab:attr name="category" value="5000"/>
  <newznab:attr name="category" value="5040"/>
  <newznab:attr name="size" value="1610612736"/>
  <newznab:attr name="tvdbid" value="0"/>
  <newznab:attr name="rageid" value="0"/>
  <newznab:attr name="tvmazeid" value="0"/>
  <newznab:attr name="imdb" value="0"/>
  <newznab:attr name="tmdbid" value="0"/>
  <newznab:attr name="traktid" value="0"/>
  <newznab:attr name="doubanid" value="0"/>
</item>"#;

fn feed_of(items: &str) -> Feed {
    let doc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" \
         xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\">\
         <channel><title>Example Indexer</title>{items}</channel></rss>"
    );
    read_feed(doc.as_bytes()).unwrap()
}

#[test]
fn an_id_of_zero_is_no_id() {
    let feed = feed_of(UNMATCHED_ITEM);
    let item = &feed.items[0];
    assert_eq!(item.ids, Ids::default(), "{:?}", item.ids);
    assert_eq!(item.size, Some(1_610_612_736));
    assert_eq!(item.categories, [5000, 5040]);
    assert!(feed.problems.is_empty());
}

#[test]
fn an_id_of_zero_stays_among_the_attributes_so_the_item_is_written_as_it_came() {
    let item = feed_of(UNMATCHED_ITEM).items.remove(0);
    let names: Vec<&str> = item.attrs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "tvdbid", "rageid", "tvmazeid", "imdb", "tmdbid", "traktid", "doubanid"
        ]
    );
    assert!(item.attrs.iter().all(|(_, value)| value == "0"));
    let written = write_feed(&Feed {
        items: vec![item],
        ..Feed::default()
    });
    assert!(
        written.contains("<newznab:attr name=\"tvdbid\" value=\"0\"/>"),
        "{written}"
    );
}

#[test]
fn an_id_of_zero_leaves_the_ids_that_are_there() {
    let item = feed_of(
        r#"<item><title>t</title><link>http://h/1</link>
          <newznab:attr name="tvdbid" value="0"/>
          <newznab:attr name="tvmazeid" value="526"/>
          <newznab:attr name="imdb" value="tt0000000"/>
          <newznab:attr name="tmdbid" value="0"/>
          <newznab:attr name="tmdbid" value="2316"/>
        </item>"#,
    )
    .items
    .remove(0);
    assert_eq!(
        item.ids,
        Ids {
            tvmaze: Some(526),
            tmdb: Some(2316),
            ..Ids::default()
        }
    );
}

#[test]
fn an_id_below_zero_or_that_is_not_a_number_is_no_id() {
    let item = feed_of(
        r#"<item><title>t</title><link>http://h/1</link>
          <newznab:attr name="tvdbid" value="-1"/>
          <newznab:attr name="tvmazeid" value="00"/>
          <newznab:attr name="imdb" value="tt"/>
          <newznab:attr name="tmdbid" value="none"/>
        </item>"#,
    )
    .items
    .remove(0);
    assert_eq!(item.ids, Ids::default());
    assert_eq!(item.attrs.len(), 4);
}

#[test]
fn text_inside_an_item_but_outside_its_fields_is_ignored() {
    let doc = br#"<rss><channel>
        <item>stray text<title>t</title>
          <media:content><title>nested title</title><link>http://nested</link></media:content>
          <atom:link href="http://atom"/><link>http://h/real</link>
        </item></channel></rss>"#;
    let feed = read_feed(doc).unwrap();
    assert_eq!(feed.items[0].title, "t");
    assert_eq!(feed.items[0].download_url, "http://h/real");
}

#[test]
fn a_page_of_fifty_thousand_items_is_read() {
    let mut doc = String::from("<rss><channel>");
    for n in 0..50_000 {
        doc.push_str(&format!(
            "<item><title>t{n}</title><link>http://h/{n}</link></item>"
        ));
    }
    doc.push_str("</channel></rss>");
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items.len(), 50_000);
    assert_eq!(feed.items[49_999].title, "t49999");
}

#[test]
fn a_document_over_the_limit_is_refused_before_it_is_read() {
    let big = vec![b' '; MAX_FEED_BYTES + 1];
    assert_eq!(
        read_feed(&big).unwrap_err(),
        ReadError::TooLarge {
            len: MAX_FEED_BYTES + 1,
            limit: MAX_FEED_BYTES
        }
    );
}

fn sample_item() -> Item {
    Item {
        title: "Show.S01E01.720p".to_owned(),
        guid: "g1".to_owned(),
        download_url: "http://h/get?id=g1&r=K".to_owned(),
        comments: Some("http://h/details/g1".to_owned()),
        description: None,
        posted: Some(1_426_353_042),
        size: Some(123),
        categories: vec![5000, 5040],
        files: Some(2),
        grabs: Some(3),
        poster: Some("p@x".to_owned()),
        group: Some("alt.b".to_owned()),
        password: Some(0),
        ids: Ids {
            tvdb: Some(81189),
            imdb: Some(903_747),
            ..Ids::default()
        },
        attrs: vec![("season".to_owned(), "S01".to_owned())],
    }
}

#[test]
fn a_feed_is_written_in_prowlarrs_shape() {
    let feed = Feed {
        title: "fusenet".to_owned(),
        items: vec![sample_item()],
        ..Feed::default()
    };
    assert_eq!(
        write_feed(&feed),
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<rss version=\"2.0\" xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\">\n",
            "<channel>\n",
            "<title>fusenet</title>\n",
            "<item>\n",
            "<title>Show.S01E01.720p</title>\n",
            "<guid isPermaLink=\"false\">g1</guid>\n",
            "<link>http://h/get?id=g1&amp;r=K</link>\n",
            "<comments>http://h/details/g1</comments>\n",
            "<pubDate>Sat, 14 Mar 2015 17:10:42 +0000</pubDate>\n",
            "<category>5000</category>\n",
            "<category>5040</category>\n",
            "<size>123</size>\n",
            "<enclosure url=\"http://h/get?id=g1&amp;r=K\" length=\"123\" type=\"application/x-nzb\"/>\n",
            "<newznab:attr name=\"category\" value=\"5000\"/>\n",
            "<newznab:attr name=\"category\" value=\"5040\"/>\n",
            "<newznab:attr name=\"size\" value=\"123\"/>\n",
            "<newznab:attr name=\"usenetdate\" value=\"Sat, 14 Mar 2015 17:10:42 +0000\"/>\n",
            "<newznab:attr name=\"files\" value=\"2\"/>\n",
            "<newznab:attr name=\"grabs\" value=\"3\"/>\n",
            "<newznab:attr name=\"poster\" value=\"p@x\"/>\n",
            "<newznab:attr name=\"group\" value=\"alt.b\"/>\n",
            "<newznab:attr name=\"password\" value=\"0\"/>\n",
            "<newznab:attr name=\"tvdbid\" value=\"81189\"/>\n",
            "<newznab:attr name=\"imdb\" value=\"0903747\"/>\n",
            "<newznab:attr name=\"season\" value=\"S01\"/>\n",
            "</item>\n",
            "</channel>\n",
            "</rss>\n",
        )
    );
}

#[test]
fn the_response_and_the_apilimits_are_written_only_when_there_are_some() {
    let bare = write_feed(&Feed::default());
    assert!(!bare.contains("newznab:response"), "{bare}");
    assert!(!bare.contains("apilimits"), "{bare}");
    let feed = Feed {
        response: Some(Response {
            offset: 100,
            total: 250,
        }),
        api_limits: Some(ApiLimits {
            api_current: Some(1),
            api_max: Some(2),
            grab_oldest: Some(1_426_353_042),
            ..ApiLimits::default()
        }),
        ..Feed::default()
    };
    let written = write_feed(&feed);
    assert!(
        written.contains("<newznab:response offset=\"100\" total=\"250\"/>\n"),
        "{written}"
    );
    assert!(
        written.contains("<newznab:apilimits apicurrent=\"1\" apimax=\"2\" graboldesttime=\"Sat, 14 Mar 2015 17:10:42 +0000\"/>\n"),
        "{written}"
    );
    assert_eq!(read_feed(written.as_bytes()).unwrap(), feed);
}

#[test]
fn an_item_always_has_a_guid_a_link_and_an_enclosure_and_a_size_it_does_not_know_is_zero() {
    let item = Item {
        title: "t".to_owned(),
        guid: "g".to_owned(),
        download_url: "http://h/x".to_owned(),
        ..Item::default()
    };
    let written = write_feed(&Feed {
        items: vec![item],
        ..Feed::default()
    });
    assert!(
        written.contains("<guid isPermaLink=\"false\">g</guid>"),
        "{written}"
    );
    assert!(written.contains("<link>http://h/x</link>"), "{written}");
    assert!(
        written.contains("<enclosure url=\"http://h/x\" length=\"0\" type=\"application/x-nzb\"/>"),
        "{written}"
    );
    assert!(!written.contains("name=\"size\""), "{written}");
    assert!(!written.contains("<size>"), "{written}");
    assert!(!written.contains("pubDate"), "{written}");
    assert!(!written.contains("usenetdate"), "{written}");
}

#[test]
fn text_is_escaped_and_what_xml_cannot_hold_is_left_out() {
    let item = Item {
        title: "<script>alert(\"1\")</script> & 'x' \u{1}\u{b}\u{1f}\u{fffe}ok\r".to_owned(),
        guid: "g&<>\"".to_owned(),
        download_url: "http://h/x?a=1&b=2\"<>\n\t\r".to_owned(),
        comments: Some("javascript:alert(1)".to_owned()),
        description: Some("<b>bold</b>]]>".to_owned()),
        poster: Some("a\"b".to_owned()),
        attrs: vec![("na\"me".to_owned(), "va\nl\"ue".to_owned())],
        ..Item::default()
    };
    let written = write_feed(&Feed {
        title: "t<>&".to_owned(),
        items: vec![item.clone()],
        ..Feed::default()
    });
    assert!(
        written.contains("<title>t&lt;&gt;&amp;</title>"),
        "{written}"
    );
    assert!(
        written
            .contains("<title>&lt;script&gt;alert(\"1\")&lt;/script&gt; &amp; 'x' ok&#13;</title>"),
        "{written}"
    );
    assert!(
        written.contains("<guid isPermaLink=\"false\">g&amp;&lt;&gt;\"</guid>"),
        "{written}"
    );
    assert!(
        written.contains("<description>&lt;b&gt;bold&lt;/b&gt;]]&gt;</description>"),
        "{written}"
    );
    assert!(
        written.contains("name=\"na&quot;me\" value=\"va&#10;l&quot;ue\""),
        "{written}"
    );
    assert!(written.contains("value=\"a&quot;b\""), "{written}");
    assert!(
        written.contains("url=\"http://h/x?a=1&amp;b=2&quot;&lt;&gt;&#10;&#9;&#13;\""),
        "{written}"
    );
    let reread = read_feed(written.as_bytes()).unwrap();
    assert!(reread.problems.is_empty(), "{:?}", reread.problems);
    let back = &reread.items[0];
    assert_eq!(
        back.title,
        "<script>alert(\"1\")</script> & 'x' ok\r".trim()
    );
    assert_eq!(back.guid, item.guid);
    assert_eq!(back.download_url, item.download_url.trim());
    assert_eq!(back.poster, item.poster);
    assert_eq!(back.attrs, [("na\"me".to_owned(), "va\nl\"ue".to_owned())]);
}

#[test]
fn a_dates_year_is_four_digits_whatever_it_is() {
    let item = Item {
        title: "t".to_owned(),
        guid: "g".to_owned(),
        download_url: "http://h/x".to_owned(),
        posted: Some(i64::MIN),
        ..Item::default()
    };
    let written = write_feed(&Feed {
        items: vec![item],
        ..Feed::default()
    });
    assert!(
        written.contains("<pubDate>Sat, 01 Jan 0000 00:00:00 +0000</pubDate>"),
        "{written}"
    );
}

#[test]
fn a_feed_that_is_written_and_read_again_is_the_same_feed() {
    for case in [
        "rss-typical",
        "rss-sizes-and-dates",
        "rss-apilimits-response",
        "rss-entities",
        "rss-entity-bomb",
        "rss-prowlarr-shape",
        "rss-latin1",
        "rss-empty-channel",
    ] {
        let feed = read(case).unwrap();
        let written = write_feed(&feed);
        let reread = read_feed(written.as_bytes()).unwrap();
        let expected = Feed {
            problems: reread.problems.clone(),
            ..feed.clone()
        };
        assert_eq!(reread, expected, "{case}\n{written}");
        assert_eq!(write_feed(&reread), written, "{case}");
    }
}

#[test]
fn what_is_written_has_no_key_that_was_not_in_the_model() {
    let feed = read("rss-typical").unwrap();
    let mut scrubbed = feed.clone();
    for item in &mut scrubbed.items {
        item.download_url = item.download_url.replace("SECRETKEY", "KEY");
        item.attrs.retain(|(_, value)| !value.contains("SECRETKEY"));
    }
    assert!(!write_feed(&scrubbed).contains("SECRETKEY"));
    assert!(write_feed(&feed).contains("SECRETKEY"));
}

#[test]
fn an_error_document_is_written_and_read_back_as_the_same_error() {
    let error = ApiError::new(500, "Request limit reached");
    assert_eq!(
        write_error(&error),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<error code=\"500\" description=\"Request limit reached\"/>\n"
    );
    for error in [
        ApiError::incorrect_credentials(),
        ApiError::new(201, "Incorrect parameter (\"q\" & <x>)"),
        ApiError::new(900, ""),
        ApiError::no_such_item(),
    ] {
        let written = write_error(&error);
        assert_eq!(
            read_feed(written.as_bytes()).unwrap_err(),
            ReadError::Api(error.clone()),
            "{written}"
        );
    }
}
