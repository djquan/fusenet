#![no_main]

use fusenet_newznab::{MAX_ITEM_CATEGORIES, MAX_NAME_BYTES, MAX_URL_BYTES, read_feed, write_feed};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(feed) = read_feed(data) else {
        return;
    };
    for item in &feed.items {
        assert!(!item.title.is_empty());
        assert!(!item.download_url.is_empty());
        assert!(!item.guid.is_empty());
        assert!(item.title.len() <= MAX_NAME_BYTES);
        assert!(item.guid.len() <= MAX_URL_BYTES && item.download_url.len() <= MAX_URL_BYTES);
        assert!(item.categories.len() <= MAX_ITEM_CATEGORIES);
        assert_ne!(item.size, Some(0));
    }
    assert!(feed.items_in_document() >= feed.items.len());
    let written = write_feed(&feed);
    let reread = read_feed(written.as_bytes()).expect("what write_feed wrote is readable");
    assert!(reread.problems.is_empty(), "{:?}", reread.problems);
    assert_eq!(write_feed(&reread), written);
});
