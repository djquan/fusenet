//! An indexer is not trusted: what a hostile or broken one can make the readers do.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_newznab::{
    ApiError, MAX_ITEM_CATEGORIES, MAX_NAME_BYTES, MAX_URL_BYTES, ProblemKind, ReadError,
    read_caps, read_feed, write_feed,
};
use support::fixture;

/// An internal subset that, expanded, would be 10^levels copies of `lol`.
fn bomb_dtd(root: &str, levels: usize) -> String {
    let mut dtd = format!("<?xml version=\"1.0\"?>\n<!DOCTYPE {root} [\n<!ENTITY e0 \"lol\">\n");
    for level in 1..=levels {
        let previous = level - 1;
        dtd.push_str(&format!(
            "<!ENTITY e{level} \"{}\">\n",
            format!("&e{previous};").repeat(10)
        ));
    }
    dtd.push_str("]>\n");
    dtd
}

#[test]
fn a_billion_laughs_with_a_googol_of_expansions_is_read_as_fast_as_any_document() {
    let dtd = bomb_dtd("rss", 30);
    let feed = format!(
        "{dtd}<rss><channel><title>&e30;</title><item><title>&e30;&e29;&e1;</title><link>http://h/&e30;</link></item></channel></rss>"
    );
    let feed = read_feed(feed.as_bytes()).unwrap();
    assert_eq!(feed.title, "&e30;");
    assert_eq!(feed.items[0].title, "&e30;&e29;&e1;");
    assert_eq!(feed.items[0].download_url, "http://h/&e30;");

    let dtd = bomb_dtd("caps", 30);
    let caps = format!(
        "{dtd}<caps><server title=\"&e30;\"/><categories><category id=\"1\" name=\"&e30;\"/></categories></caps>"
    );
    let caps = read_caps(caps.as_bytes()).unwrap();
    assert_eq!(caps.server_title.as_deref(), Some("&e30;"));
    assert_eq!(caps.categories[0].name, "&e30;");
}

#[test]
fn an_entity_in_a_doctype_is_not_defined_for_the_document_after_it() {
    let doc = r#"<?xml version="1.0"?>
<!DOCTYPE rss [<!ENTITY secret "expanded"><!ENTITY % param "also">]>
<rss><channel><item><title>&secret; %param; &#x73;ecret</title><link>http://h/x</link></item></channel></rss>"#;
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items[0].title, "&secret; %param; secret");
}

#[test]
fn thousands_of_nested_elements_do_not_exhaust_the_stack() {
    let depth = 200_000;
    let mut doc =
        String::from("<rss><channel><item><title>t</title><link>http://h/x</link><description>");
    doc.push_str(&"<a>".repeat(depth));
    doc.push_str("deep");
    doc.push_str(&"</a>".repeat(depth));
    doc.push_str("</description></item></channel></rss>");
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items.len(), 1);
    assert_eq!(feed.items[0].description, None, "nested markup is not text");
    assert!(feed.problems.is_empty());

    let depth = 100_000;
    let mut caps = String::from("<caps><searching>");
    caps.push_str(&"<x>".repeat(depth));
    caps.push_str(&"</x>".repeat(depth));
    caps.push_str("<search available=\"yes\"/></searching></caps>");
    assert!(
        read_caps(caps.as_bytes())
            .unwrap()
            .searching
            .search
            .available
    );
}

#[test]
fn a_hundred_thousand_categories_keep_sixty_four_and_the_rest_stay_attributes() {
    let mut doc = String::from("<rss><channel><item><title>t</title><link>http://h/x</link>");
    for id in 0..100_000 {
        doc.push_str(&format!("<newznab:attr name=\"category\" value=\"{id}\"/>"));
    }
    doc.push_str("</item></channel></rss>");
    let feed = read_feed(doc.as_bytes()).unwrap();
    let item = &feed.items[0];
    assert_eq!(item.categories.len(), MAX_ITEM_CATEGORIES);
    assert_eq!(item.categories[0], 0);
    assert_eq!(item.attrs.len(), 100_000 - MAX_ITEM_CATEGORIES);
    let again = read_feed(write_feed(&feed).as_bytes()).unwrap();
    assert_eq!(again.items, feed.items, "the overflow is stable");
}

/// A release's title, guid and address are stored and shown, so one of 16 MiB would be too.
#[test]
fn an_item_whose_title_guid_or_address_is_too_long_is_left_out_and_the_rest_are_read() {
    let item = |title: usize, guid: usize, link: usize| {
        let long = |what: &str, len: usize| format!("{what}{}", "x".repeat(len - what.len()));
        format!(
            "<item><title>{}</title><guid>{}</guid><link>{}</link></item>",
            long("t", title),
            long("g", guid),
            long("http://h/", link),
        )
    };
    let (name, url) = (MAX_NAME_BYTES, MAX_URL_BYTES);
    let doc = format!(
        "<rss><channel>{}{}{}{}</channel></rss>",
        item(name, url, url),
        item(name + 1, 10, 10),
        item(10, url + 1, 10),
        item(10, 10, url + 1),
    );
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items.len(), 1);
    assert_eq!(feed.items[0].title.len(), name);
    assert_eq!(feed.items_in_document(), 4);
    let left_out: Vec<_> = feed
        .problems
        .iter()
        .map(|problem| (problem.item, &problem.kind))
        .collect();
    let long = &ProblemKind::TooLong;
    assert_eq!(
        left_out,
        [(Some(1), long), (Some(2), long), (Some(3), long)]
    );
}

#[test]
fn a_repeated_category_counts_once() {
    let mut doc = String::from("<rss><channel><item><title>t</title><link>http://h/x</link>");
    for _ in 0..1000 {
        doc.push_str("<category>5040</category><newznab:attr name=\"category\" value=\"5040\"/>");
    }
    doc.push_str("</item></channel></rss>");
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items[0].categories, [5040]);
    assert!(feed.items[0].attrs.is_empty());
}

#[test]
fn twenty_thousand_broken_items_are_twenty_thousand_problems_and_cost_linear_time() {
    let mut doc = String::from("<rss><channel>");
    for n in 0..20_000 {
        if n % 2 == 0 {
            doc.push_str("<item><title>broken</titel><link>http://h/x</link></item>");
        } else {
            doc.push_str(&format!(
                "<item><title>fine {n}</title><link>http://h/{n}</link></item>"
            ));
        }
    }
    doc.push_str("</channel></rss>");
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items.len(), 10_000);
    assert_eq!(feed.problems.len(), 10_000);
    assert!(
        feed.problems
            .iter()
            .all(|problem| matches!(problem.kind, ProblemKind::Xml(_)))
    );
    assert_eq!(feed.items_in_document(), 20_000);
    assert_eq!(feed.items[1].title, "fine 3");
}

#[test]
fn a_broken_item_with_no_end_swallows_only_to_the_end_of_the_document() {
    let doc = "<rss><channel><item><title>fine</title><link>http://h/1</link></item><item><title>x</titel>";
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items.len(), 1);
    assert_eq!(feed.problems.len(), 1);
    assert!(matches!(feed.problems[0].kind, ProblemKind::Xml(_)));
}

#[test]
fn a_syntax_error_in_the_channel_header_skips_to_the_first_item() {
    let doc = "<rss><channel><title>t</titel><item><title>fine</title><link>http://h/1</link></item></channel></rss>";
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items.len(), 1);
    assert_eq!(feed.items[0].title, "fine");
    assert_eq!(feed.problems.len(), 1);
    assert_eq!(feed.problems[0].item, None);
}

#[test]
fn what_an_error_document_says_is_cut_to_a_length_a_log_can_hold() {
    let long = "x".repeat(900_000);
    let doc = format!("<error code=\"100\" description=\"{long}\"/>");
    for error in [
        read_feed(doc.as_bytes()).unwrap_err(),
        read_caps(doc.as_bytes()).unwrap_err(),
    ] {
        let ReadError::Api(error) = error else {
            panic!("not an api error: {error:?}");
        };
        assert_eq!(error.description.len(), 1024);
        assert_eq!(error.code, 100);
    }

    let doc = format!("<{long}/>");
    let ReadError::WrongRoot { found, .. } = read_feed(doc.as_bytes()).unwrap_err() else {
        panic!("not a root error");
    };
    assert_eq!(found.len(), 1024);
    let error = ApiError::new(1, "a");
    assert_eq!(error.description, "a");
}

#[test]
fn a_huge_value_is_one_value_and_its_memory_is_the_documents() {
    let big = "A".repeat(7 << 20);
    let doc = format!(
        "<rss><channel><item><title>t</title><link>http://h/x</link><description>{big}</description><newznab:attr name=\"poster\" value=\"{big}\"/></item></channel></rss>"
    );
    let feed = read_feed(doc.as_bytes()).unwrap();
    assert_eq!(feed.items[0].description.as_ref().unwrap().len(), 7 << 20);
    assert_eq!(feed.items[0].poster.as_ref().unwrap().len(), 7 << 20);
}

#[test]
fn numbers_past_their_type_are_unreadable_and_not_wrapped() {
    let doc = br#"<rss><channel><newznab:response offset="4294967296" total="1"/><item>
        <title>t</title><link>http://h/x</link>
        <newznab:attr name="size" value="18446744073709551616"/>
        <newznab:attr name="files" value="4294967296"/>
        <newznab:attr name="password" value="256"/>
        <newznab:attr name="tvdbid" value="99999999999"/>
        </item></channel></rss>"#;
    let feed = read_feed(doc).unwrap();
    assert_eq!(feed.response, None);
    let item = &feed.items[0];
    assert_eq!(item.size, None);
    assert_eq!(item.files, None);
    assert_eq!(item.password, None);
    assert_eq!(item.ids.tvdb, None);
    assert_eq!(
        feed.problems.len(),
        1,
        "only the size is a problem: {:?}",
        feed.problems
    );
    assert_eq!(item.attrs.len(), 3);
}

/// xorshift64*, so the mutations are the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % bound as u64).unwrap_or(0)
    }
}

fn mutate(rng: &mut Rng, whole: &[u8]) -> Vec<u8> {
    let mut bytes = whole.to_vec();
    for _ in 0..1 + rng.below(6) {
        if bytes.is_empty() {
            break;
        }
        let at = rng.below(bytes.len());
        match rng.below(6) {
            0 => bytes[at] = rng.next().to_le_bytes()[0],
            1 => {
                bytes.remove(at);
            }
            2 => bytes.insert(at, b"<>&\"';/="[rng.below(8)]),
            3 => bytes.truncate(at),
            4 => {
                let end = (at + rng.below(200)).min(bytes.len());
                let piece = bytes[at..end].to_vec();
                bytes.splice(at..at, piece);
            }
            _ => {
                let end = (at + rng.below(200)).min(bytes.len());
                bytes.drain(at..end);
            }
        }
    }
    bytes
}

#[test]
fn ten_thousand_mutated_documents_never_break_what_the_readers_promise() {
    let feeds: Vec<Vec<u8>> = [
        "rss-typical",
        "rss-sizes-and-dates",
        "rss-entities",
        "rss-prowlarr-shape",
        "rss-unparseable-items",
        "rss-apilimits-response",
    ]
    .iter()
    .map(|case| fixture(case, "feed.xml"))
    .collect();
    let caps: Vec<Vec<u8>> = ["caps-full", "caps-sloppy", "caps-audio-search-only"]
        .iter()
        .map(|case| fixture(case, "caps.xml"))
        .collect();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut feeds_read, mut caps_read) = (0, 0);
    for round in 0..10_000 {
        let source = &feeds[round % feeds.len()];
        let mutated = mutate(&mut rng, source);
        if let Ok(feed) = read_feed(&mutated) {
            feeds_read += 1;
            for item in &feed.items {
                assert!(
                    !item.title.is_empty()
                        && !item.download_url.is_empty()
                        && !item.guid.is_empty()
                );
                assert!(item.categories.len() <= MAX_ITEM_CATEGORIES);
            }
            let written = write_feed(&feed);
            let reread = read_feed(written.as_bytes()).unwrap();
            assert!(
                reread.problems.is_empty(),
                "{round}: {:?}\n{written}",
                reread.problems
            );
            assert_eq!(write_feed(&reread), written, "{round}");
        }
        let mutated = mutate(&mut rng, &caps[round % caps.len()]);
        if let Ok(parsed) = read_caps(&mutated) {
            caps_read += 1;
            let written = fusenet_newznab::write_caps(&parsed);
            let reread = read_caps(written.as_bytes()).unwrap();
            assert_eq!(fusenet_newznab::write_caps(&reread), written, "{round}");
        }
    }
    assert!(
        feeds_read > 5_000 && caps_read > 500,
        "{feeds_read} feeds and {caps_read} caps documents were read; the mutations are too harsh to test anything"
    );
}
