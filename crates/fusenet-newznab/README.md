# fusenet-newznab

Newznab for fusenet: the request a client sends, an indexer's capabilities (`t=caps`) and RSS answers, the standard category tree, the error codes, and RFC 822 dates. It does no IO: it takes bytes and returns values, and the other way round. `fusenet-server` uses it on both sides of the wire, to read what the indexers send and to write what Sonarr, Radarr and Lidarr read. `fusenet-testserver` writes its fake indexer's answers with it.

The reader follows `fusenet-nzb`'s rule: real indexers are sloppy, so it records what it could not parse instead of failing the whole document.

## Entry points

| Item | Role |
| --- | --- |
| `Request`, `Function`, `Season`, `Episode`, `ApiKey` | One request: `t=caps\|search\|tvsearch\|movie\|music\|book`, `q`, `cat`, the ids, `season` and `ep`, `offset`, `limit`, `extended`. `Request::from_pairs` reads decoded `name=value` pairs and fails with the `ApiError` an indexer would answer (200, 201, 202). `to_pairs` writes them in a fixed order and without the key. `Season(0)` is written `00`. `ApiKey` prints as `<redacted>` |
| `read_caps` -> `Caps` | `server`, `limits` (100 and 100 when absent), `searching` (`SearchCap` per function with `available`, `supportedParams` and `searchEngine`; `audio-search` stands in for a missing `music-search`) and the categories |
| `write_caps` | The same, with `audio-search` written beside `music-search` |
| `read_feed` -> `Feed` | `items`, `response` (`newznab:response`), `api_limits` (`newznab:apilimits`), and `problems` |
| `Item` | One release: title, guid, download URL, posted time, size, category numbers, files, grabs, poster, group, password, ids, and every other `newznab:attr` in `attrs` |
| `write_feed`, `write_error` | Prowlarr's RSS shape, and the `<error code description>` document |
| `ApiError`, `code`, `ReadError`, `Problem`, `ProblemKind` | An indexer's error reply with the codes the spec lists (and 500, `Request limit reached`); a document that cannot be read at all; what the reader skipped or repaired |
| `STANDARD_CATEGORIES`, `category_name`, `parent_category`, `category_matches` | The numbers every client hardcodes, 5000 TV, 5040 TV/HD and so on |
| `parse_rfc822`, `format_rfc822`, `days_from_civil`, `civil_from_days`, `weekday` | Dates and the civil calendar in UTC, by hand |

## What the reader does with what indexers send

- **Size** comes from `newznab:attr size`, else the enclosure's `length`. **Posted** is `usenetdate`, else `pubDate`. A size or date that is there but not readable is dropped and noted (`BadSize`, `BadDate`); the item stays.
- **Download URL** is the enclosure's `url` when it has no type or an NZB type, else `<link>`. An item with no title or no download URL is left out and noted.
- A **syntax error** inside one `<item>` drops that item, and the reader goes on after its `</item>`. A document cut off in the middle keeps the items before the cut. `Feed::items_in_document` counts the items the document had, kept or not, which is what decides whether a page was full.
- **Entities:** the five XML ones, numeric references, and the HTML 4 named ones (`&eacute;`, `&nbsp;`). A DTD can neither declare nor expand an entity, and its `DOCTYPE` is skipped, so a billion-laughs document reads in time proportional to its length. Anything else, such as `&lol9;`, stays as written. A lone `&` is text, as indexers leave it in links.
- Characters XML cannot hold are dropped on the way in and on the way out. An `<error>` document is `ReadError::Api`. A root that is neither (a Cloudflare page) is `WrongRoot`.
- Documents over `MAX_CAPS_BYTES` (1 MiB) and `MAX_FEED_BYTES` (16 MiB) are refused before anything is read. An item whose title is over `MAX_NAME_BYTES` (1,024), or whose guid or address is over `MAX_URL_BYTES` (8 KiB), is left out and noted (`TooLong`), as all three are stored for each release. An item keeps at most `MAX_ITEM_CATEGORIES` categories, text echoed into an error is cut to 1024 characters, and a request lists at most `MAX_CATEGORIES`.

## Examples

```rust
use fusenet_newznab::{ProblemKind, ReadError, read_feed};

fn main() -> Result<(), ReadError> {
    let xml = br#"<?xml version="1.0"?>
<rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/">
<channel>
<title>Example</title>
<item>
  <title>Show.S01E02.1080p.WEB-DL-GROUP</title>
  <guid>abc123</guid>
  <link>https://indexer.example/getnzb/abc123.nzb&amp;r=KEY</link>
  <pubDate>Sat, 14 Mar 2015 17:10:42 -0400</pubDate>
  <enclosure url="https://indexer.example/getnzb/abc123.nzb&amp;r=KEY" length="1048576" type="application/x-nzb"/>
  <newznab:attr name="category" value="5040"/>
  <newznab:attr name="tvdbid" value="81189"/>
</item>
<item><guid>no-title</guid><link>https://indexer.example/x</link></item>
</channel>
</rss>"#;
    let feed = read_feed(xml)?;
    assert_eq!(feed.items.len(), 1);
    let item = &feed.items[0];
    assert_eq!(item.size, Some(1_048_576));
    assert_eq!(item.posted, Some(1_426_367_442));
    assert_eq!(item.categories, [5040]);
    assert_eq!(item.ids.tvdb, Some(81189));
    assert_eq!(feed.problems[0].kind, ProblemKind::MissingTitle);
    assert_eq!(feed.items_in_document(), 2);
    Ok(())
}
```

A request is read from decoded pairs and written back in a fixed order, without its key. Season 0 goes out as `00`:

```rust
use fusenet_newznab::{ApiError, Function, Request, Season};

fn main() -> Result<(), ApiError> {
    let request = Request::from_pairs([
        ("t", "tvsearch"),
        ("tvdbid", "81189"),
        ("season", "0"),
        ("ep", "3"),
        ("cat", "5000,5040"),
        ("apikey", "SECRET"),
    ])?;
    assert_eq!(request.function, Function::TvSearch);
    assert_eq!(request.season, Some(Season(0)));
    assert!(!format!("{request:?}").contains("SECRET"));
    let pairs: Vec<String> = request
        .to_pairs()
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    assert_eq!(pairs, ["t=tvsearch", "cat=5000,5040", "tvdbid=81189", "season=00", "ep=3"]);
    assert_eq!(Request::from_pairs([("q", "x")]).unwrap_err().code, 200);
    Ok(())
}
```

Caps are written for a client and read back equal:

```rust
use fusenet_newznab::{Caps, CapsCategory, Function, SearchCap, SearchParam, read_caps, write_caps};

fn main() {
    let mut caps = Caps::default();
    caps.server_title = Some("fusenet".to_owned());
    caps.searching.tv = SearchCap {
        available: true,
        params: vec![SearchParam::Q, SearchParam::TvdbId, SearchParam::Season, SearchParam::Ep],
        engine: None,
    };
    caps.categories = CapsCategory::standard_tree();
    let xml = write_caps(&caps);
    assert!(xml.contains("<tv-search available=\"yes\" supportedParams=\"q,tvdbid,season,ep\"/>"));
    let back = read_caps(xml.as_bytes()).unwrap();
    assert_eq!(back, caps);
    assert!(back.supports(Function::TvSearch, &SearchParam::TvdbId));
}
```

These examples run as doctests (`cargo test -p fusenet-newznab --doc`).

## Tests

- `tests/caps.rs` and `tests/feed.rs` read every case in [`fixtures/newznab/`](../../fixtures/newznab/) and check the exact model, and that what the reader read writes and reads back the same. `fixtures/README.md` says what each case exercises. The fixtures are written by hand from the spec; no recorded indexer answers were available.
- `tests/request.rs`, `tests/categories.rs` and `tests/dates.rs` hold the request model, the tree and the calendar to known values. The dates test walks every day from year 0 to year 9999.
- `tests/hostile.rs` has the billion-laughs documents, 200,000 nested elements, 100,000 categories, 20,000 broken items, and 10,000 deterministic mutations of the fixtures that must never panic and must write and read back to the same bytes.
- The `newznab_rss` and `newznab_caps` fuzz targets ([`fuzz/README.md`](../../fuzz/README.md)) read arbitrary bytes.
