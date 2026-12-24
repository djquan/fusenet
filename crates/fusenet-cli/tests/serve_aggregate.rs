//! `fusenet serve`'s aggregate Newznab feed, `/newznab/api` and `/api?t=`, run as a process
//! against several fake indexers: the caps it serves, Sonarr's test sequence, the RSS rule that
//! reaches every indexer, the fold of one post that two indexers list, the order, paging that
//! never repeats or skips, and who may ask (HP9 and HP10 of `docs/web-server/plan.md`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_newznab::{CapsCategory, Feed, Function, SearchParam, read_caps, read_feed};
use fusenet_testserver::{ErrorReply, IndexerFaults, Malformed, SeenKind, full_caps};
use support::fleet::{Fleet, Spec};
use support::indexers::{NEWEST, World};
use support::serve::Req;

fn titles(feed: &Feed) -> Vec<String> {
    feed.items.iter().map(|item| item.title.clone()).collect()
}

/// Every release of `specs`, newest first, as the titles an app reads. The tests that use it
/// keep dates apart, so no two share one.
fn newest_first(specs: &[&Spec]) -> Vec<String> {
    let mut all: Vec<(i64, String)> = specs
        .iter()
        .flat_map(|spec| (1..=spec.count).map(|n| (spec.date(n), spec.title(n))))
        .collect();
    all.sort_by_key(|(date, _)| std::cmp::Reverse(*date));
    all.into_iter().map(|(_, title)| title).collect()
}

fn error_code(text: &str) -> String {
    let (_, rest) = text.split_once("code=\"").unwrap_or(("", ""));
    rest.split('"').next().unwrap_or("").to_owned()
}

fn without_tv_ids() -> fusenet_newznab::Caps {
    let mut caps = full_caps();
    caps.searching.tv.params = vec![SearchParam::Q, SearchParam::Season, SearchParam::Ep];
    caps
}

fn search_only() -> fusenet_newznab::Caps {
    let mut caps = full_caps();
    caps.searching.tv.available = false;
    caps.searching.movie.available = false;
    caps
}

mod caps {
    use super::*;

    #[tokio::test]
    async fn the_caps_are_the_union_of_the_indexers_under_fusenets_name_on_both_paths() {
        let mut title_only = without_tv_ids();
        title_only.searching.movie.available = false;
        let fleet = Fleet::start(
            "agg-caps",
            vec![
                Spec::new(1, "Alpha", 1001).caps(search_only()),
                Spec::new(2, "Beta", 1002).caps(title_only),
            ],
        )
        .await;
        for path in ["/newznab/api?t=caps", "/api?t=caps"] {
            let response = fleet.get(path).await;
            assert_eq!(response.status, 200, "{path}: {}", response.text());
            let caps = read_caps(&response.body).unwrap();
            assert_eq!(caps.server_title.as_deref(), Some("fusenet"), "{path}");
            assert_eq!((caps.limits.max, caps.limits.default), (100, 100));
            assert!(caps.searching.search.available);
            assert_eq!(caps.searching.search.params, [SearchParam::Q]);
            assert_eq!(
                caps.searching.tv.params,
                [SearchParam::Q, SearchParam::Season, SearchParam::Ep],
                "the second indexer's, since the first has no tv search"
            );
            assert!(!caps.searching.movie.available);
            assert_eq!(caps.categories, CapsCategory::standard_tree());
        }
    }

    #[tokio::test]
    async fn an_id_search_is_offered_when_any_indexer_takes_ids() {
        let fleet = Fleet::start(
            "agg-caps-ids",
            vec![
                Spec::new(1, "Alpha", 1001).caps(without_tv_ids()),
                Spec::new(2, "Beta", 1002),
            ],
        )
        .await;
        let caps = read_caps(&fleet.get("/newznab/api?t=caps").await.body).unwrap();
        assert!(caps.supports(Function::TvSearch, &SearchParam::TvdbId));
        assert!(caps.supports(Function::Movie, &SearchParam::ImdbId));
        assert!(!caps.searching.music.available);
    }

    #[tokio::test]
    async fn each_indexer_is_asked_for_its_caps_once() {
        let fleet = Fleet::start(
            "agg-caps-once",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        for _ in 0..3 {
            fleet.get("/newznab/api?t=caps").await;
        }
        fleet.items("t=tvsearch&cat=5000").await;
        for id in [1, 2] {
            let caps = fleet
                .indexer(id)
                .requests()
                .iter()
                .filter(|seen| seen.kind == SeenKind::Caps)
                .count();
            assert_eq!(caps, 1, "indexer {id}");
        }
    }

    #[tokio::test]
    async fn with_no_indexer_enabled_the_caps_offer_nothing_and_a_search_finds_nothing() {
        let fleet = Fleet::start(
            "agg-caps-none",
            vec![Spec::new(1, "Alpha", 1001).config("enabled = false")],
        )
        .await;
        let caps = read_caps(&fleet.get("/newznab/api?t=caps").await.body).unwrap();
        assert!(!caps.searching.search.available && !caps.searching.tv.available);
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert!(feed.items.is_empty());
        assert_eq!(feed.response.map(|r| (r.offset, r.total)), Some((0, 0)));
        assert_eq!(
            fleet.indexer(1).requests().len(),
            0,
            "a disabled indexer is not asked"
        );
    }
}

mod sonarr {
    use super::*;

    #[tokio::test]
    async fn the_test_sequence_passes_on_the_aggregate_and_on_bare_api() {
        let fleet = Fleet::start(
            "agg-sonarr",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        for base in ["/newznab/api", "/api"] {
            let caps = read_caps(&fleet.get(&format!("{base}?t=caps")).await.body).unwrap();
            let tv = |param: SearchParam| caps.supports(Function::TvSearch, &param);
            assert!(
                tv(SearchParam::Q) && tv(SearchParam::Season) && tv(SearchParam::Ep),
                "{base}: Sonarr's rule on the caps"
            );
            let page = fleet
                .get(&format!(
                    "{base}?t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100"
                ))
                .await;
            assert_eq!(page.status, 200, "{base}: {}", page.text());
            assert_eq!(
                page.header("content-type"),
                Some("application/rss+xml; charset=utf-8")
            );
            let feed = read_feed(&page.body).unwrap();
            assert_eq!(feed.items.len(), 10, "{base}: Sonarr fails an empty result");
            for item in &feed.items {
                assert!(item.size.is_some(), "Sonarr rejects an item with no size");
                assert!(item.posted.is_some() && !item.download_url.is_empty());
                assert_eq!(item.categories, [5000, 5040]);
            }
        }
    }

    #[tokio::test]
    async fn an_rss_request_with_a_category_nobody_has_is_empty_as_sonarr_reads_it() {
        let fleet = Fleet::start("agg-sonarr-empty", vec![Spec::new(1, "Alpha", 1001)]).await;
        let feed = fleet.items("t=tvsearch&cat=2000").await;
        assert!(feed.items.is_empty());
        assert_eq!(feed.response.map(|r| r.total), Some(0));
    }

    #[tokio::test]
    async fn a_request_to_bare_api_with_the_full_key_or_in_a_form_body_is_the_same_feed() {
        let fleet = Fleet::start("agg-api", vec![Spec::new(1, "Alpha", 1001)]).await;
        let by_feed_key = fleet.get("/api?t=tvsearch&cat=5000").await;
        let by_full_key = fleet
            .stack
            .serve
            .get(&format!(
                "/api?t=tvsearch&cat=5000&apikey={}",
                fleet.full_key()
            ))
            .await;
        let posted = fleet
            .stack
            .serve
            .send(&Req::post("/api").form(&[
                ("t", "tvsearch"),
                ("cat", "5000"),
                ("apikey", &fleet.feed_key()),
            ]))
            .await;
        assert_eq!(by_feed_key.status, 200, "{}", by_feed_key.text());
        assert_eq!(by_full_key.body, by_feed_key.body);
        assert_eq!(
            posted.body, by_feed_key.body,
            "a POST to /api reads its body"
        );
    }
}

mod rss_rule {
    use super::*;

    fn asked(fleet: &Fleet, id: u16) -> Vec<(Function, Option<String>, Option<String>)> {
        fleet
            .indexer(id)
            .requests()
            .into_iter()
            .filter_map(|seen| match seen.kind {
                SeenKind::Search(function) => Some((function, seen.param("q"), seen.param("cat"))),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn an_rss_request_reaches_every_indexer_and_a_plain_search_for_one_without_the_function()
    {
        let fleet = Fleet::start(
            "agg-rss",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002).caps(without_tv_ids()),
                Spec::new(3, "Gamma", 1003).caps(search_only()),
            ],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000,5040&extended=1").await;
        assert_eq!(feed.items.len(), 15, "five releases from each of the three");
        let cat = Some("5000,5040".to_owned());
        assert_eq!(asked(&fleet, 1), [(Function::TvSearch, None, cat.clone())]);
        assert_eq!(asked(&fleet, 2), [(Function::TvSearch, None, cat.clone())]);
        assert_eq!(
            asked(&fleet, 3),
            [(Function::Search, None, cat)],
            "no tv search there, so the latest releases as t=search with no q, as Sonarr does"
        );
    }

    #[tokio::test]
    async fn an_id_search_does_not_call_an_indexer_that_takes_none_of_its_ids() {
        let fleet = Fleet::start(
            "agg-ids",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002).caps(without_tv_ids()),
                Spec::new(3, "Gamma", 1003).caps(search_only()),
            ],
        )
        .await;
        let feed = fleet
            .items("t=tvsearch&tvdbid=1001&season=1&ep=2&cat=5000")
            .await;
        assert_eq!(titles(&feed), ["Alpha.S01E02.1080p.WEB.h264-FUSE"]);
        assert_eq!(asked(&fleet, 1).len(), 1);
        assert!(
            asked(&fleet, 2).is_empty(),
            "a title-only indexer would answer an id search with noise and spend a query"
        );
        assert!(asked(&fleet, 3).is_empty());
    }

    #[tokio::test]
    async fn a_text_search_goes_to_every_indexer_that_has_the_function_or_a_search() {
        let fleet = Fleet::start(
            "agg-text",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002).caps(without_tv_ids()),
                Spec::new(3, "Gamma", 1003).caps(search_only()),
            ],
        )
        .await;
        let feed = fleet
            .items("t=tvsearch&q=beta&season=1&ep=3&cat=5000")
            .await;
        assert_eq!(titles(&feed), ["Beta.S01E03.1080p.WEB.h264-FUSE"]);
        for id in 1..=3 {
            assert_eq!(asked(&fleet, id).len(), 1, "indexer {id}");
        }
        assert_eq!(asked(&fleet, 3)[0].0, Function::Search);
        assert_eq!(asked(&fleet, 3)[0].1.as_deref(), Some("beta"));
    }

    #[tokio::test]
    async fn an_indexer_that_is_disabled_is_not_asked() {
        let fleet = Fleet::start(
            "agg-off",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002).config("enabled = false"),
            ],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert_eq!(feed.items.len(), 5);
        assert!(titles(&feed).iter().all(|title| title.starts_with("Alpha")));
        assert!(fleet.indexer(2).requests().is_empty());
    }
}

mod merged {
    use super::*;

    #[tokio::test]
    async fn the_releases_of_all_indexers_come_newest_first_with_the_response_element() {
        let a = Spec::new(1, "Alpha", 1001);
        let b = Spec::new(2, "Beta", 1002).dates(5, NEWEST - 1800, 3600);
        let fleet = Fleet::start("agg-order", vec![a.clone(), b.clone()]).await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert_eq!(titles(&feed), newest_first(&[&a, &b]));
        assert_eq!(
            titles(&feed)[..4],
            [a.title(1), b.title(1), a.title(2), b.title(2)],
            "they alternate: one an hour apart, half an hour out of step"
        );
        let posted: Vec<i64> = feed.items.iter().filter_map(|item| item.posted).collect();
        assert!(posted.windows(2).all(|w| w[0] > w[1]));
        let response = feed.response.unwrap();
        assert_eq!((response.offset, response.total), (0, 10));
    }

    #[tokio::test]
    async fn every_link_is_the_download_link_of_the_indexer_that_listed_the_release() {
        let fleet = Fleet::start(
            "agg-links",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(7, "Beta", 1002)],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        let origin = format!("http://{}", fleet.stack.serve.addr);
        for item in &feed.items {
            let link = &item.download_url;
            let id = if item.title.starts_with("Alpha") {
                1
            } else {
                7
            };
            assert!(
                link.starts_with(&format!("{origin}/{id}/download?")),
                "{link}"
            );
            assert_eq!(World::link_param(link, "apikey"), fleet.feed_key());
            assert_eq!(World::link_param(link, "link").len(), 38, "{link}");
            assert_eq!(Fleet::indexer_of(link), id);
            assert!(!link.contains(&fleet.full_key()), "never the full key");
        }
        let all: std::collections::HashSet<&String> =
            feed.items.iter().map(|item| &item.download_url).collect();
        assert_eq!(all.len(), 10, "ten different links");
    }

    #[tokio::test]
    async fn a_link_of_the_aggregate_downloads_the_release() {
        let fleet = Fleet::start("agg-grab", vec![Spec::new(4, "Alpha", 1001)]).await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        let response = fleet
            .stack
            .serve
            .get(&World::local(&feed.items[1].download_url))
            .await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(response.body, fleet.stack.nzb.as_bytes());
        assert_eq!(fleet.downloads(4), 1);
    }

    #[tokio::test]
    async fn one_post_on_two_indexers_is_one_release_and_it_is_the_better_priority_copy() {
        let fleet = Fleet::start(
            "agg-fold-priority",
            vec![
                Spec::new(1, "Same", 777).priority(30),
                Spec::new(2, "Same", 777).priority(10),
                Spec::new(3, "Other", 888),
            ],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert_eq!(feed.items.len(), 10, "five posts of Same and five of Other");
        for item in feed
            .items
            .iter()
            .filter(|item| item.title.starts_with("Same"))
        {
            assert_eq!(
                Fleet::indexer_of(&item.download_url),
                2,
                "{}: priority 10 is better than 30",
                item.title
            );
        }
        assert_eq!(
            feed.response.map(|r| r.total),
            Some(10),
            "the total counts releases, not copies"
        );
    }

    #[tokio::test]
    async fn at_one_priority_the_newest_copy_is_kept() {
        let fleet = Fleet::start(
            "agg-fold-newest",
            vec![
                Spec::new(1, "Same", 777),
                Spec::new(2, "Same", 777).dates(5, NEWEST + 600, 3600),
            ],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert_eq!(feed.items.len(), 5);
        assert!(
            feed.items
                .iter()
                .all(|item| Fleet::indexer_of(&item.download_url) == 2)
        );
    }

    #[tokio::test]
    async fn the_same_title_posted_more_than_two_hours_apart_is_two_releases() {
        let fleet = Fleet::start(
            "agg-fold-apart",
            vec![
                Spec::new(1, "Same", 777).dates(3, NEWEST, 100_000),
                Spec::new(2, "Same", 777).dates(3, NEWEST - 7201, 100_000),
            ],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert_eq!(feed.items.len(), 6);
    }

    #[tokio::test]
    async fn an_indexers_own_listings_of_one_title_are_not_folded() {
        // One indexer lists S01E01 twice, as a repost, under two guids.
        let fleet = Fleet::start("agg-fold-own", vec![Spec::new(1, "Alpha", 1001)]).await;
        let mut releases = fusenet_testserver::dated_episodes(
            "Alpha",
            1001,
            2,
            NEWEST,
            60,
            fleet.stack.nzb.as_bytes(),
        );
        let mut repost = releases[0].clone();
        repost.item.guid = "repost".to_owned();
        releases.push(repost);
        fleet.indexer(1).set_releases(releases);
        let feed = fleet.items("t=tvsearch&cat=5000").await;
        assert_eq!(feed.items.len(), 3);
    }

    #[tokio::test]
    async fn limit_above_a_hundred_is_a_hundred_and_offset_past_the_end_is_empty() {
        let fleet = Fleet::start(
            "agg-limit",
            vec![Spec::new(1, "Alpha", 1001).dates(150, NEWEST, 60)],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000&limit=1000").await;
        assert_eq!(feed.items.len(), 100);
        let rest = fleet
            .items("t=tvsearch&cat=5000&offset=100&limit=100")
            .await;
        assert_eq!(rest.items.len(), 50);
        assert_eq!(rest.response.map(|r| (r.offset, r.total)), Some((100, 150)));
        let past = fleet.items("t=tvsearch&cat=5000&offset=500").await;
        assert!(past.items.is_empty());
        assert_eq!(past.response.map(|r| r.offset), Some(500));
    }
}

mod paging {
    use super::*;

    /// Three indexers whose dates interleave: Alpha every 100 s, Beta every 70 s a little behind
    /// it, and Gamma, ten times denser than Alpha, every 10 s. They page 10, 10 and 25 releases
    /// at a time, so the aggregate has to go deeper in each. No two dates are equal.
    fn interleaved() -> Vec<Spec> {
        let paged = |size: u32| {
            let mut caps = full_caps();
            caps.limits.max = size;
            caps.limits.default = size;
            caps
        };
        vec![
            Spec::new(1, "Alpha", 1001)
                .dates(45, NEWEST, 100)
                .caps(paged(10)),
            Spec::new(2, "Beta", 1002)
                .dates(33, NEWEST - 33, 70)
                .caps(paged(10)),
            Spec::new(3, "Gamma", 1003)
                .dates(400, NEWEST - 4, 10)
                .caps(paged(25)),
        ]
    }

    async fn page_through(fleet: &Fleet, per_page: usize, pages: usize) -> Vec<Vec<String>> {
        let mut served = Vec::new();
        for number in 0..pages {
            let response = fleet
                .aggregate(&format!(
                    "t=tvsearch&cat=5000&extended=1&offset={}&limit={per_page}",
                    number * per_page
                ))
                .await;
            assert_eq!(response.status, 200, "page {number}: {}", response.text());
            let feed = read_feed(&response.body).unwrap();
            let info = feed.response.unwrap();
            assert_eq!(usize::try_from(info.offset).unwrap(), number * per_page);
            if !feed.items.is_empty() {
                assert!(
                    usize::try_from(info.total).unwrap() >= number * per_page + feed.items.len(),
                    "page {number}: the total says at least what was served"
                );
            }
            served.push(titles(&feed));
        }
        served
    }

    #[tokio::test]
    async fn interleaved_dense_and_short_indexers_page_with_no_repeat_and_no_gap() {
        let specs = interleaved();
        let fleet = Fleet::start("agg-paging", specs.clone()).await;
        let served = page_through(&fleet, 20, 20).await;
        let expected = newest_first(&specs.iter().collect::<Vec<_>>());
        let flat: Vec<String> = served.iter().flatten().cloned().collect();
        for (number, page) in served.iter().enumerate() {
            assert_eq!(page.len(), 20, "page {}", number + 1);
        }
        let unique: std::collections::HashSet<&String> = flat.iter().collect();
        assert_eq!(unique.len(), flat.len(), "no release twice");
        assert_eq!(
            flat,
            expected[..400],
            "and none missing: the true order, 400 deep"
        );
    }

    #[tokio::test]
    async fn a_deeper_page_is_asked_only_of_an_indexer_whose_last_page_was_full_and_each_once() {
        let fleet = Fleet::start("agg-paging-asks", interleaved()).await;
        page_through(&fleet, 20, 20).await;
        let beta = fleet.offsets(2);
        assert_eq!(
            beta,
            [0, 10, 20, 30],
            "33 releases: its page at 30 held 3 of 10, so it was never asked again"
        );
        for (id, size) in [(1, 10), (3, 25)] {
            let offsets = fleet.offsets(id);
            let expected: Vec<u32> = (0..u32::try_from(offsets.len()).unwrap())
                .map(|n| n * size)
                .collect();
            assert_eq!(offsets, expected, "indexer {id}: one page after the other");
            assert!(offsets.len() > 2, "indexer {id} went deeper");
            for seen in fleet.searches(id) {
                assert_eq!(
                    seen.param("limit"),
                    Some(size.to_string()),
                    "its own page size"
                );
            }
        }
        assert!(
            fleet.offsets(1).len() < 5,
            "Alpha is slow: it was asked for no more than 400 releases of dates needed"
        );
    }

    #[tokio::test]
    async fn pages_of_other_sizes_and_a_second_pass_over_the_same_pages_agree() {
        let specs = interleaved();
        let fleet = Fleet::start("agg-paging-sizes", specs.clone()).await;
        let expected = newest_first(&specs.iter().collect::<Vec<_>>());
        for per_page in [7, 100, 30] {
            let served = page_through(&fleet, per_page, 300usize.div_ceil(per_page)).await;
            let flat: Vec<String> = served.iter().flatten().cloned().collect();
            assert_eq!(flat, expected[..flat.len()], "pages of {per_page}");
        }
        let searches_before: usize = (1..=3).map(|id| fleet.searches(id).len()).sum();
        let again = page_through(&fleet, 7, 43).await;
        let flat: Vec<String> = again.iter().flatten().cloned().collect();
        assert_eq!(flat, expected[..flat.len()]);
        let searches_after: usize = (1..=3).map(|id| fleet.searches(id).len()).sum();
        assert_eq!(
            searches_after, searches_before,
            "the second pass costs the indexers nothing"
        );
    }

    #[tokio::test]
    async fn paging_to_the_end_serves_every_release_once() {
        let a = Spec::new(1, "Alpha", 1001).dates(25, NEWEST, 100);
        let b = Spec::new(2, "Beta", 1002).dates(17, NEWEST - 33, 70);
        let mut small = full_caps();
        small.limits.max = 6;
        let fleet = Fleet::start(
            "agg-paging-end",
            vec![a.clone().caps(small.clone()), b.clone().caps(small)],
        )
        .await;
        let served = page_through(&fleet, 9, 6).await;
        let flat: Vec<String> = served.iter().flatten().cloned().collect();
        assert_eq!(flat, newest_first(&[&a, &b]), "all 42, in order");
        assert_eq!(served[4].len(), 42 - 36);
        assert!(served[5].is_empty());
    }
}

mod keys {
    use super::*;

    #[tokio::test]
    async fn the_feed_key_and_the_full_key_open_the_aggregate_and_nothing_else_does() {
        let fleet = Fleet::start("agg-keys", vec![Spec::new(1, "Alpha", 1001)]).await;
        let serve = &fleet.stack.serve;
        let nzb_key = serve.key("nzb_key");
        let query = "t=tvsearch&cat=5000";
        for base in ["/newznab/api", "/api"] {
            let without = serve.get(&format!("{base}?{query}")).await;
            let wrong = serve.get(&format!("{base}?{query}&apikey=wrong")).await;
            let nzb = serve.get(&format!("{base}?{query}&apikey={nzb_key}")).await;
            for refused in [&without, &wrong, &nzb] {
                assert_eq!(refused.status, 401, "{base}: {}", refused.text());
                assert_eq!(error_code(&refused.text()), "100");
            }
            let by_feed = fleet.get(&format!("{base}?{query}")).await;
            let by_full = serve
                .get(&format!("{base}?{query}&apikey={}", fleet.full_key()))
                .await;
            let by_header = serve
                .send(&Req::get(&format!("{base}?{query}")).header("X-Api-Key", &fleet.feed_key()))
                .await;
            for allowed in [&by_feed, &by_full, &by_header] {
                assert_eq!(allowed.status, 200, "{base}: {}", allowed.text());
            }
        }
        assert_eq!(
            fleet.indexer(1).requests().len(),
            2,
            "caps, and one search for all six"
        );
    }

    #[tokio::test]
    async fn only_get_reaches_newznab_api() {
        let fleet = Fleet::start("agg-methods", vec![Spec::new(1, "Alpha", 1001)]).await;
        let response = fleet
            .stack
            .serve
            .send(&Req::post(&format!(
                "/newznab/api?t=caps&apikey={}",
                fleet.feed_key()
            )))
            .await;
        assert_eq!(response.status, 405);
    }

    #[tokio::test]
    async fn a_request_with_no_function_or_a_function_nobody_knows_is_a_newznab_error() {
        let fleet = Fleet::start("agg-errors", vec![Spec::new(1, "Alpha", 1001)]).await;
        let missing = fleet.aggregate("t=&cat=5000").await;
        let unknown = fleet.aggregate("t=nonsense").await;
        let bad = fleet.aggregate("t=tvsearch&tvdbid=abc").await;
        assert_eq!(error_code(&missing.text()), "200", "{}", missing.text());
        assert_eq!(error_code(&unknown.text()), "202");
        assert_eq!(error_code(&bad.text()), "201");
        assert!(
            fleet.indexer(1).requests().is_empty(),
            "none of them went upstream"
        );
    }
}

mod failures {
    use super::*;

    fn rate_limited() -> IndexerFaults {
        IndexerFaults {
            rate_limit: Some(60),
            ..IndexerFaults::default()
        }
    }

    #[tokio::test]
    async fn an_indexer_that_fails_is_left_out_and_the_others_answer() {
        let fleet = Fleet::start(
            "agg-one-down",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002).faults(rate_limited()),
                Spec::new(3, "Gamma", 1003).faults(IndexerFaults {
                    malformed: Some(Malformed::Html),
                    ..IndexerFaults::default()
                }),
            ],
        )
        .await;
        let response = fleet.aggregate("t=tvsearch&cat=5000").await;
        assert_eq!(response.status, 200, "{}", response.text());
        let feed = read_feed(&response.body).unwrap();
        assert_eq!(feed.items.len(), 5);
        assert!(titles(&feed).iter().all(|title| title.starts_with("Alpha")));
        assert_eq!(feed.response.map(|r| r.total), Some(5));
    }

    #[tokio::test]
    async fn when_every_indexer_is_over_its_limit_the_app_is_told_to_wait() {
        let fleet = Fleet::start(
            "agg-all-limited",
            vec![
                Spec::new(1, "Alpha", 1001).faults(rate_limited()),
                Spec::new(2, "Beta", 1002).faults(rate_limited()),
            ],
        )
        .await;
        let response = fleet.aggregate("t=tvsearch&cat=5000").await;
        assert_eq!(response.status, 429, "{}", response.text());
        let wait: u64 = response.header("retry-after").unwrap().parse().unwrap();
        assert!((1..=60).contains(&wait), "{wait}");
        assert_eq!(error_code(&response.text()), "500");
    }

    #[tokio::test]
    async fn when_every_indexer_answers_nonsense_the_app_gets_a_gateway_error_it_can_read() {
        let fleet = Fleet::start(
            "agg-all-down",
            vec![
                Spec::new(1, "Alpha", 1001).faults(IndexerFaults {
                    malformed: Some(Malformed::Html),
                    ..IndexerFaults::default()
                }),
                Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                    error: Some(ErrorReply {
                        status: 200,
                        code: 100,
                        description: "Incorrect user credentials".to_owned(),
                    }),
                    ..IndexerFaults::default()
                }),
            ],
        )
        .await;
        let response = fleet.aggregate("t=tvsearch&cat=5000").await;
        assert_eq!(response.status, 502, "{}", response.text());
        assert_eq!(error_code(&response.text()), "900");
        let held = fleet.get("/newznab/api?t=caps").await;
        assert_eq!(
            held.status, 429,
            "both are backed off now, and an app is told to wait as Prowlarr tells it"
        );
        assert!(held.header("retry-after").is_some());
    }

    #[tokio::test]
    async fn caps_that_no_indexer_could_give_are_the_failure_of_the_first() {
        let fleet = Fleet::start(
            "agg-caps-down",
            vec![
                Spec::new(1, "Alpha", 1001).faults(IndexerFaults {
                    malformed: Some(Malformed::Html),
                    ..IndexerFaults::default()
                }),
                Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                    malformed: Some(Malformed::Html),
                    ..IndexerFaults::default()
                }),
            ],
        )
        .await;
        let caps = fleet.get("/newznab/api?t=caps").await;
        assert_eq!(caps.status, 502, "{}", caps.text());
        assert_eq!(error_code(&caps.text()), "900");
    }

    #[tokio::test]
    async fn an_indexer_down_while_the_answer_is_built_does_not_stop_the_others_going_deeper() {
        let mut small = full_caps();
        small.limits.max = 5;
        let fleet = Fleet::start(
            "agg-deeper-down",
            vec![
                Spec::new(1, "Alpha", 1001)
                    .dates(30, NEWEST, 100)
                    .caps(small),
                Spec::new(2, "Beta", 1002).faults(rate_limited()),
            ],
        )
        .await;
        let feed = fleet.items("t=tvsearch&cat=5000&limit=20").await;
        assert_eq!(feed.items.len(), 20, "Alpha alone, four pages of five");
        assert_eq!(fleet.offsets(1), [0, 5, 10, 15]);
    }
}

mod cache {
    use super::*;

    #[tokio::test]
    async fn the_same_search_twice_costs_each_indexer_one_search_and_its_links_stay_the_same() {
        let fleet = Fleet::start(
            "agg-cache",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        let query = "t=tvsearch&cat=5000&extended=1&offset=0&limit=100";
        let first = fleet.aggregate(query).await;
        let second = fleet.aggregate(query).await;
        assert_eq!(first.body, second.body);
        for id in [1, 2] {
            assert_eq!(fleet.searches(id).len(), 1, "indexer {id}");
        }
    }

    #[tokio::test]
    async fn a_page_the_merged_list_already_holds_costs_nothing_and_a_new_search_costs_a_search() {
        let fleet = Fleet::start(
            "agg-cache-pages",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        fleet
            .aggregate("t=tvsearch&cat=5000&offset=0&limit=100")
            .await;
        fleet
            .aggregate("t=tvsearch&cat=5000&offset=3&limit=4")
            .await;
        fleet
            .aggregate("t=tvsearch&cat=5000&offset=0&limit=2")
            .await;
        for id in [1, 2] {
            assert_eq!(fleet.searches(id).len(), 1, "indexer {id}");
        }
        fleet.aggregate("t=tvsearch&cat=5040").await;
        for id in [1, 2] {
            assert_eq!(
                fleet.searches(id).len(),
                2,
                "indexer {id}: another cat is another search"
            );
        }
    }
}

mod secrets {
    use super::*;

    #[tokio::test]
    async fn no_indexer_key_is_in_an_answer_the_log_or_the_database() {
        let fleet = Fleet::start(
            "agg-secrets",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        let mut seen = String::new();
        for query in [
            "t=caps",
            "t=tvsearch&cat=5000&extended=1",
            "t=tvsearch&q=alpha",
            "t=search",
        ] {
            seen.push_str(&fleet.aggregate(query).await.text());
        }
        let stored = fleet.everything_stored();
        for spec in &fleet.specs {
            assert!(
                !seen.contains(&spec.key()),
                "indexer {}: an answer",
                spec.id
            );
            assert!(!stored.contains(&spec.key()), "indexer {}: stored", spec.id);
        }
        let placeholders: i64 = fleet
            .db()
            .query_row(
                "SELECT COUNT(*) FROM release WHERE upstream_url LIKE '%{{indexer_key}}%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            placeholders, 10,
            "every release has the key replaced by a placeholder"
        );
    }

    #[tokio::test]
    async fn the_searches_are_written_down_for_the_indexers_limits_with_the_app_that_asked() {
        let fleet = Fleet::start(
            "agg-events",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        fleet.aggregate("t=tvsearch&cat=5000").await;
        let events: Vec<(i64, String)> = fleet
            .db()
            .prepare("SELECT indexer_id, kind FROM indexer_event WHERE kind IN ('rss','query') ORDER BY indexer_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(events, [(1, "rss".to_owned()), (2, "rss".to_owned())]);
    }
}

mod bounds {
    use super::*;

    use std::time::Duration;

    /// How long each indexer takes to answer a search.
    const LATE: Duration = Duration::from_millis(150);

    /// HP16: a search fan-out holds one upstream page per indexer at a time. An indexer's next
    /// search can arrive only after it answered the one before, which is at least `LATE` after
    /// that one arrived, whatever the machine's speed.
    #[tokio::test]
    async fn searches_at_once_ask_each_indexer_for_one_page_at_a_time() {
        let late = IndexerFaults {
            api_delay: Some(LATE),
            ..IndexerFaults::default()
        };
        let fleet = Fleet::start(
            "agg-one-page",
            vec![
                Spec::new(1, "Alpha", 1001).faults(late.clone()),
                Spec::new(2, "Beta", 1002).faults(late),
            ],
        )
        .await;
        assert_eq!(fleet.aggregate("t=caps").await.status, 200);
        let (a, b, c, d) = tokio::join!(
            fleet.aggregate("t=tvsearch&cat=5000&q=one"),
            fleet.aggregate("t=tvsearch&cat=5000&q=two"),
            fleet.aggregate("t=tvsearch&cat=5000&q=three"),
            fleet.aggregate("t=tvsearch&cat=5000&q=four"),
        );
        for answer in [a, b, c, d] {
            assert_eq!(answer.status, 200, "{}", answer.text());
        }
        for id in [1, 2] {
            let mut arrived: Vec<Duration> =
                fleet.searches(id).iter().map(|seen| seen.at).collect();
            arrived.sort();
            assert_eq!(arrived.len(), 4, "indexer {id}: one search for each");
            for pair in arrived.windows(2) {
                assert!(
                    pair[1] - pair[0] >= LATE,
                    "indexer {id} was asked again before it answered: {arrived:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_later_page_over_the_query_limit_keeps_the_releases_already_found() {
    let mut caps = full_caps();
    caps.limits.max = 3;
    caps.limits.default = 3;
    let fleet = Fleet::start(
        "agg-partial",
        vec![
            Spec::new(1, "Alpha", 1001)
                .caps(caps)
                .config("query_limit = 1"),
        ],
    )
    .await;
    let response = fleet.aggregate("t=tvsearch&cat=5000&limit=5").await;
    assert_eq!(response.status, 200, "{}", response.text());
    let feed = read_feed(&response.body).unwrap();
    assert_eq!(
        titles(&feed),
        (1..=3).map(|n| fleet.spec(1).title(n)).collect::<Vec<_>>()
    );
    let later = fleet
        .aggregate("t=tvsearch&cat=5000&offset=3&limit=5")
        .await;
    assert_eq!(later.status, 429, "the missing page is still a failure");
}
