//! The rules of the aggregate feed that need no socket (HP9 and HP10 of
//! `docs/web-server/plan.md`): which indexer is asked for which request, the caps the aggregate
//! serves, the fold of a release that two indexers list, and the order and the horizon that make
//! pages that never repeat and never skip.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_newznab::{Caps, Function, Item, Request, SearchCap, SearchParam};
use fusenet_server::indexers::aggregate::{
    Entry, Lane, MAX_FETCHED, MAX_PAGES, Merged, Post, group, route, union_caps,
};

fn caps_with(params: &[(Function, &[SearchParam])]) -> Caps {
    let mut caps = Caps::default();
    for (function, listed) in params {
        *caps.searching.get_mut(*function).unwrap() = SearchCap {
            available: true,
            params: listed.to_vec(),
            engine: None,
        };
    }
    caps
}

fn tv_request() -> Request {
    let mut request = Request::new(Function::TvSearch);
    request.categories = vec![5000, 5040];
    request.offset = Some(0);
    request.limit = Some(100);
    request
}

mod routing {
    use super::*;
    use SearchParam::{Ep, ImdbId, Q, Season, TvdbId};

    #[test]
    fn an_rss_request_goes_to_an_indexer_that_has_the_function_as_it_is() {
        let caps = caps_with(&[(Function::TvSearch, &[Q, Season, Ep])]);
        assert_eq!(route(&tv_request(), &caps), Some(tv_request()));
    }

    #[test]
    fn an_rss_request_goes_as_a_plain_search_to_an_indexer_that_lacks_the_function() {
        let caps = caps_with(&[(Function::Search, &[Q])]);
        let routed = route(&tv_request(), &caps).unwrap();
        assert_eq!(routed.function, Function::Search);
        assert_eq!(routed.query, None, "no q: it is a list of the latest");
        assert_eq!(routed.categories, [5000, 5040], "cat is kept");
        assert_eq!((routed.offset, routed.limit), (Some(0), Some(100)));
    }

    #[test]
    fn an_rss_request_skips_an_indexer_that_can_search_nothing() {
        assert_eq!(route(&tv_request(), &Caps::default()), None);
        let music_only = caps_with(&[(Function::Music, &[Q])]);
        assert_eq!(route(&tv_request(), &music_only), None);
    }

    #[test]
    fn a_function_that_is_listed_but_not_available_is_not_the_function() {
        let mut caps = caps_with(&[(Function::Search, &[Q])]);
        caps.searching.tv = SearchCap {
            available: false,
            params: vec![Q, TvdbId],
            engine: None,
        };
        assert_eq!(
            route(&tv_request(), &caps).unwrap().function,
            Function::Search
        );
    }

    #[test]
    fn a_request_with_an_id_and_no_text_goes_only_to_an_indexer_that_takes_one_of_its_ids() {
        let mut request = tv_request();
        request.ids.tvdb = Some(81189);
        request.ids.imdb = Some(944947);
        let by_tvdb = caps_with(&[(Function::TvSearch, &[Q, Season, Ep, TvdbId])]);
        let by_imdb = caps_with(&[(Function::TvSearch, &[ImdbId])]);
        let by_title = caps_with(&[
            (Function::TvSearch, &[Q, Season, Ep]),
            (Function::Search, &[Q]),
        ]);
        assert_eq!(route(&request, &by_tvdb), Some(request.clone()));
        assert_eq!(route(&request, &by_imdb), Some(request.clone()));
        assert_eq!(
            route(&request, &by_title),
            None,
            "an id search sent as a title search returns noise and spends a query"
        );
        assert_eq!(
            route(&request, &caps_with(&[(Function::Search, &[Q])])),
            None
        );
    }

    #[test]
    fn a_request_with_text_goes_to_every_indexer_that_has_the_function_or_a_search() {
        let mut request = tv_request();
        request.query = Some("Show".to_owned());
        request.season = Some(fusenet_newznab::Season(1));
        request.episode = Some(fusenet_newznab::Episode::Number(2));
        let tv = caps_with(&[(Function::TvSearch, &[Q, Season, Ep])]);
        assert_eq!(route(&request, &tv), Some(request.clone()));
        let plain = route(&request, &caps_with(&[(Function::Search, &[Q])])).unwrap();
        assert_eq!(plain.function, Function::Search);
        assert_eq!(plain.query.as_deref(), Some("Show"));
        assert_eq!((plain.season, plain.episode), (None, None));
        assert_eq!(route(&request, &Caps::default()), None);
    }

    #[test]
    fn text_with_an_id_no_indexer_takes_still_goes_to_an_indexer_that_has_the_function() {
        let mut request = tv_request();
        request.query = Some("Show".to_owned());
        request.ids.tvdb = Some(81189);
        let title_only = caps_with(&[(Function::TvSearch, &[Q, Season, Ep])]);
        assert_eq!(
            route(&request, &title_only).unwrap().function,
            Function::TvSearch
        );
    }

    #[test]
    fn a_movie_rss_request_goes_to_an_indexer_with_movie_search() {
        let mut request = Request::new(Function::Movie);
        request.categories = vec![2000];
        let movie = caps_with(&[(Function::Movie, &[Q, ImdbId])]);
        assert_eq!(route(&request, &movie), Some(request.clone()));
        let plain = route(&request, &caps_with(&[(Function::Search, &[Q])])).unwrap();
        assert_eq!(plain.function, Function::Search);
        assert_eq!(plain.categories, [2000]);
    }

    #[test]
    fn a_search_request_needs_a_search() {
        let request = Request::new(Function::Search);
        assert_eq!(route(&request, &Caps::default()), None);
        let caps = caps_with(&[(Function::Search, &[Q])]);
        assert_eq!(route(&request, &caps), Some(request));
    }
}

mod caps {
    use super::*;
    use SearchParam::{Ep, ImdbId, Q, Season, TvdbId};

    #[test]
    fn the_union_has_every_function_any_indexer_has_and_every_param_once_in_the_order_seen() {
        let first = caps_with(&[
            (Function::Search, &[Q]),
            (Function::TvSearch, &[Q, Season, Ep, TvdbId]),
        ]);
        let second = caps_with(&[
            (Function::TvSearch, &[Q, ImdbId, TvdbId]),
            (Function::Movie, &[Q, ImdbId]),
        ]);
        let union = union_caps(&[&first, &second]);
        assert_eq!(union.server_title.as_deref(), Some("fusenet"));
        assert_eq!((union.limits.max, union.limits.default), (100, 100));
        assert!(union.searching.search.available);
        assert_eq!(
            union.searching.tv.params,
            [Q, Season, Ep, TvdbId, ImdbId],
            "the first indexer's order, then what the second adds"
        );
        assert!(union.searching.movie.available);
        assert_eq!(union.searching.movie.params, [Q, ImdbId]);
        assert!(!union.searching.music.available);
        assert!(!union.searching.book.available);
    }

    #[test]
    fn the_categories_are_the_standard_tree_not_any_indexers_own() {
        let mut one = caps_with(&[(Function::Search, &[Q])]);
        one.categories = vec![fusenet_newznab::CapsCategory {
            id: 100_001,
            name: "Site".to_owned(),
            subcategories: Vec::new(),
        }];
        let union = union_caps(&[&one]);
        assert_eq!(
            union.categories,
            fusenet_newznab::CapsCategory::standard_tree()
        );
    }

    #[test]
    fn no_indexer_gives_caps_that_offer_nothing() {
        let union = union_caps(&[]);
        for function in [
            Function::Search,
            Function::TvSearch,
            Function::Movie,
            Function::Music,
            Function::Book,
        ] {
            assert!(
                !union.searching.get(function).unwrap().available,
                "{function:?}"
            );
        }
        assert!(!union.categories.is_empty());
    }

    #[test]
    fn the_union_passes_sonarrs_rule_when_an_indexer_would() {
        let one = caps_with(&[(Function::TvSearch, &[Q, Season, Ep, TvdbId])]);
        let union = union_caps(&[&one]);
        assert!(union.supports(Function::TvSearch, &Q));
        assert!(union.supports(Function::TvSearch, &Season));
        assert!(union.supports(Function::TvSearch, &Ep));
    }
}

fn item(guid: &str, title: &str, date: i64) -> Item {
    Item {
        title: title.to_owned(),
        guid: guid.to_owned(),
        posted: Some(date),
        size: Some(1_500_000_000),
        ..Item::default()
    }
}

fn entry(indexer: u16, priority: u8, guid: &str, title: &str, date: i64) -> Entry {
    Entry::new(
        indexer,
        priority,
        i64::from(indexer) * 10_000 + 1,
        item(guid, title, date),
    )
}

fn with(mut entry: Entry, change: impl FnOnce(&mut Item)) -> Entry {
    let mut item = Item::clone(&entry.item);
    change(&mut item);
    entry = Entry::new(entry.indexer, entry.priority, entry.release, item);
    entry
}

mod folding {
    use super::*;
    use fusenet_server::indexers::aggregate::{normalized, same_post};

    /// The copies that are served for the posts `ready` makes beside the posts `committed` are
    /// already: each post's best, which is what the feed lists. The others are in
    /// `aggregate_groups.rs`.
    fn fold(committed: &[Entry], ready: Vec<Entry>) -> Vec<Entry> {
        let mut served: Vec<Post> = committed.iter().cloned().map(Post::new).collect();
        group(&mut served, ready)
            .iter()
            .map(|post| post.best().clone())
            .collect()
    }

    const TITLE: &str = "Show.S01E01.1080p.WEB.h264-FUSE";

    #[test]
    fn a_title_is_compared_by_its_letters_and_digits_without_case() {
        assert_eq!(
            normalized(TITLE),
            normalized("show s01e01 1080p web h264 FUSE")
        );
        assert_eq!(
            normalized(TITLE),
            normalized("Show_S01E01-1080p.WEB.h264-fuse")
        );
        assert_ne!(
            normalized(TITLE),
            normalized("Show.S01E02.1080p.WEB.h264-FUSE")
        );
        assert_eq!(normalized("Café.S01"), normalized("café s01"));
        assert_eq!(normalized("..."), "");
    }

    #[test]
    fn the_same_post_on_two_indexers_is_a_duplicate() {
        let a = entry(1, 25, "a", TITLE, 1_000_000);
        let b = entry(2, 25, "b", "show.s01e01.1080p.web.h264-fuse", 1_000_300);
        assert!(same_post(&a, &b));
        assert!(same_post(&b, &a));
    }

    #[test]
    fn two_listings_on_one_indexer_are_never_folded() {
        let a = entry(1, 25, "a", TITLE, 1_000_000);
        let b = entry(1, 25, "b", TITLE, 1_000_000);
        assert!(!same_post(&a, &b));
    }

    #[test]
    fn the_dates_must_be_within_two_hours() {
        let a = entry(1, 25, "a", TITLE, 1_000_000);
        let near = entry(2, 25, "b", TITLE, 1_000_000 + 7200);
        let far = entry(2, 25, "b", TITLE, 1_000_000 + 7201);
        assert!(same_post(&a, &near), "two hours exactly");
        assert!(!same_post(&a, &far));
        let undated = with(entry(2, 25, "b", TITLE, 0), |item| item.posted = None);
        assert!(
            !same_post(&a, &undated),
            "a date nobody knows proves nothing"
        );
    }

    #[test]
    fn the_sizes_must_be_within_one_percent() {
        let sized =
            |size: Option<u64>| with(entry(2, 25, "b", TITLE, 1_000_000), |item| item.size = size);
        let a = with(entry(1, 25, "a", TITLE, 1_000_000), |item| {
            item.size = Some(1_000_000_000);
        });
        assert!(same_post(&a, &sized(Some(1_000_000_000))));
        assert!(same_post(&a, &sized(Some(1_010_000_000))));
        assert!(same_post(&a, &sized(Some(990_000_000))));
        assert!(!same_post(&a, &sized(Some(1_010_200_000))));
        assert!(!same_post(&a, &sized(Some(980_000_000))));
        assert!(
            !same_post(&a, &sized(None)),
            "a size nobody knows proves nothing"
        );
    }

    #[test]
    fn a_poster_or_a_group_that_both_know_has_to_be_equal() {
        let base = |poster: Option<&str>, group: Option<&str>| {
            with(entry(1, 25, "a", TITLE, 1_000_000), |item| {
                item.poster = poster.map(str::to_owned);
                item.group = group.map(str::to_owned);
            })
        };
        let other = |poster: Option<&str>, group: Option<&str>| {
            with(entry(2, 25, "b", TITLE, 1_000_000), |item| {
                item.poster = poster.map(str::to_owned);
                item.group = group.map(str::to_owned);
            })
        };
        assert!(same_post(
            &base(Some("p@x"), Some("alt.bin")),
            &other(Some("P@X"), Some("alt.bin"))
        ));
        assert!(!same_post(
            &base(Some("p@x"), None),
            &other(Some("q@x"), None)
        ));
        assert!(!same_post(
            &base(None, Some("alt.bin")),
            &other(None, Some("alt.other"))
        ));
        assert!(
            same_post(&base(Some("p@x"), None), &other(None, None)),
            "one side unknown"
        );
        assert!(same_post(&base(None, None), &other(None, None)));
    }

    #[test]
    fn the_copy_from_the_indexer_with_the_best_priority_is_kept() {
        let worse = entry(1, 30, "a", TITLE, 1_000_500);
        let better = entry(2, 10, "b", TITLE, 1_000_000);
        let kept = fold(&[], vec![worse, better]);
        assert_eq!(kept.len(), 1);
        assert_eq!(
            (kept[0].indexer, kept[0].priority),
            (2, 10),
            "a lower number is better"
        );
    }

    #[test]
    fn at_the_same_priority_the_newest_copy_is_kept() {
        let older = entry(1, 25, "a", TITLE, 1_000_000);
        let newer = entry(2, 25, "b", TITLE, 1_000_900);
        let kept = fold(&[], vec![older, newer]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].indexer, 2);
    }

    #[test]
    fn at_the_same_priority_and_date_the_lower_indexer_number_is_kept_so_the_answer_is_stable() {
        let a = entry(7, 25, "a", TITLE, 1_000_000);
        let b = entry(3, 25, "b", TITLE, 1_000_000);
        let one = fold(&[], vec![a.clone(), b.clone()]);
        let two = fold(&[], vec![b, a]);
        assert_eq!(one[0].indexer, 3);
        assert_eq!(two[0].indexer, 3);
    }

    #[test]
    fn different_posts_and_different_listings_of_one_indexer_all_stay() {
        let kept = fold(
            &[],
            vec![
                entry(1, 25, "a", "Show.S01E01.1080p-FUSE", 1_000_000),
                entry(2, 25, "b", "Show.S01E02.1080p-FUSE", 1_000_000),
                entry(1, 25, "c", "Show.S01E01.1080p-FUSE", 1_000_100),
            ],
        );
        assert_eq!(kept.len(), 3);
    }

    #[test]
    fn a_guid_that_comes_twice_from_one_indexer_is_one_release() {
        let kept = fold(
            &[],
            vec![
                entry(1, 25, "a", TITLE, 1_000_000),
                entry(1, 25, "a", TITLE, 1_000_000),
            ],
        );
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn a_copy_of_something_already_served_is_dropped_even_when_it_is_better() {
        let served = vec![entry(1, 30, "a", TITLE, 1_000_500)];
        let kept = fold(&served, vec![entry(2, 10, "b", TITLE, 1_000_000)]);
        assert!(kept.is_empty(), "what was served stays as it was");
        let again = fold(&served, vec![entry(1, 30, "a", TITLE, 1_000_500)]);
        assert!(again.is_empty(), "and a repeat of it is no new release");
    }

    #[test]
    fn folding_is_by_preference_not_a_chain() {
        // a ~ b and b ~ c but a !~ c: a is the best, b folds into it, and c is compared with
        // what was kept, so it stays.
        let a = entry(1, 10, "a", TITLE, 1_000_000);
        let b = entry(2, 20, "b", TITLE, 1_000_000 + 6000);
        let c = entry(3, 30, "c", TITLE, 1_000_000 + 12_000);
        assert!(same_post(&a, &b) && same_post(&b, &c) && !same_post(&a, &c));
        let kept = fold(&[], vec![c, b, a]);
        let mut indexers: Vec<u16> = kept.iter().map(|entry| entry.indexer).collect();
        indexers.sort_unstable();
        assert_eq!(indexers, [1, 3]);
    }
}

fn lane(indexer: u16, priority: u8, page_size: u32) -> Lane {
    Lane::new(indexer, priority, tv_request(), page_size)
}

/// The guids of what `merged` serves from `offset`.
fn guids(merged: &Merged, offset: usize, limit: usize) -> Vec<String> {
    merged
        .slice(offset, limit)
        .iter()
        .map(|post| format!("{}:{}", post.best().indexer, post.best().item.guid))
        .collect()
}

fn page(indexer: u16, dates: &[i64]) -> Vec<Entry> {
    dates
        .iter()
        .map(|&date| {
            entry(
                indexer,
                25,
                &format!("g{date}"),
                &format!("Release {indexer} {date}"),
                date,
            )
        })
        .collect()
}

mod merging {
    use super::*;

    #[test]
    fn nothing_is_served_until_every_indexer_has_given_a_page() {
        let mut merged = Merged::new(vec![lane(1, 25, 3), lane(2, 25, 3)]);
        assert_eq!(
            merged.next_fetch(10),
            [1, 2],
            "both are asked for their first page at once"
        );
        merged.add_page(1, page(1, &[900, 800]), 2);
        assert_eq!(merged.len(), 0, "indexer 2 might have anything newer");
        assert_eq!(merged.next_fetch(10), [2]);
        merged.add_page(2, page(2, &[950, 850]), 2);
        assert_eq!(merged.len(), 4);
    }

    #[test]
    fn indexers_whose_page_was_short_set_no_horizon_so_everything_is_served_newest_first() {
        let mut merged = Merged::new(vec![lane(1, 25, 5), lane(2, 25, 5)]);
        merged.add_page(1, page(1, &[900, 700, 500]), 3);
        merged.add_page(2, page(2, &[800, 600]), 2);
        assert_eq!(merged.horizon(), None);
        assert_eq!(
            guids(&merged, 0, 10),
            ["1:g900", "2:g800", "1:g700", "2:g600", "1:g500"]
        );
        assert!(
            merged.next_fetch(10).is_empty(),
            "nothing is full, so nothing is deeper"
        );
    }

    #[test]
    fn the_horizon_is_the_newest_of_the_oldest_dates_of_the_indexers_whose_page_was_full() {
        let mut merged = Merged::new(vec![lane(1, 25, 3), lane(2, 25, 3), lane(3, 25, 3)]);
        merged.add_page(1, page(1, &[900, 800, 700]), 3);
        merged.add_page(2, page(2, &[950, 600, 500]), 3);
        merged.add_page(3, page(3, &[990, 400]), 2);
        assert_eq!(
            merged.horizon(),
            Some(700),
            "indexer 1 is full to 700, 2 to 500, 3 is short"
        );
        assert_eq!(
            guids(&merged, 0, 10),
            ["3:g990", "2:g950", "1:g900", "1:g800", "1:g700"],
            "700 is served: nothing that is still to come is newer"
        );
    }

    #[test]
    fn the_next_fetch_goes_to_the_indexer_that_sets_the_horizon_and_never_to_one_that_is_done() {
        let mut merged = Merged::new(vec![lane(1, 25, 3), lane(2, 25, 3), lane(3, 25, 3)]);
        merged.add_page(1, page(1, &[900, 800, 700]), 3);
        merged.add_page(2, page(2, &[950, 600, 500]), 3);
        merged.add_page(3, page(3, &[990, 400]), 2);
        assert_eq!(merged.next_fetch(10), [1]);
        assert!(merged.next_fetch(5).is_empty(), "five are served already");
        merged.add_page(1, page(1, &[650, 640, 630]), 3);
        assert_eq!(merged.horizon(), Some(630));
        assert_eq!(merged.next_fetch(10), [1]);
        merged.add_page(1, page(1, &[620]), 1);
        assert_eq!(
            merged.next_fetch(100),
            [2],
            "indexer 1 ran out, indexer 2 is the next to go deeper"
        );
        merged.add_page(2, page(2, &[450, 440]), 2);
        assert_eq!(merged.horizon(), None);
        assert!(merged.next_fetch(100).is_empty());
    }

    #[test]
    fn a_fetch_asks_the_page_after_the_last_one() {
        let mut merged = Merged::new(vec![lane(1, 25, 3)]);
        assert_eq!(merged.lanes()[0].next_request().offset, Some(0));
        assert_eq!(merged.lanes()[0].next_request().limit, Some(3));
        merged.add_page(1, page(1, &[900, 800, 700]), 3);
        let next = merged.lanes()[0].next_request();
        assert_eq!((next.offset, next.limit), (Some(3), Some(3)));
        assert_eq!(
            next.categories,
            [5000, 5040],
            "the rest of the request is as it was"
        );
    }

    #[test]
    fn a_page_that_is_longer_than_asked_moves_the_offset_by_what_came() {
        let mut merged = Merged::new(vec![lane(1, 25, 2)]);
        merged.add_page(1, page(1, &[900, 800, 700, 600]), 4);
        assert_eq!(merged.lanes()[0].next_request().offset, Some(4));
    }

    #[test]
    fn a_page_with_dropped_items_still_counts_as_full_by_what_the_document_held() {
        let mut merged = Merged::new(vec![lane(1, 25, 3)]);
        merged.add_page(1, page(1, &[900, 800]), 3);
        assert_eq!(
            merged.next_fetch(10),
            [1],
            "3 items came, one was unusable, so there may be more"
        );
    }

    #[test]
    fn an_indexer_that_failed_keeps_what_it_gave_and_is_not_asked_again() {
        let mut merged = Merged::new(vec![lane(1, 25, 2), lane(2, 25, 2)]);
        merged.add_page(1, page(1, &[900, 860]), 2);
        merged.add_page(2, page(2, &[950, 850]), 2);
        assert_eq!(
            merged.next_fetch(10),
            [1],
            "indexer 1 sets the horizon at 860"
        );
        merged.fail(1);
        assert!(merged.lanes()[0].failed());
        assert_eq!(merged.next_fetch(10), [2]);
        merged.add_page(2, page(2, &[700]), 1);
        assert_eq!(
            guids(&merged, 0, 10),
            ["2:g950", "1:g900", "1:g860", "2:g850", "2:g700"]
        );
        assert!(merged.next_fetch(10).is_empty());
    }

    #[test]
    fn a_full_page_with_no_date_cannot_be_paged_by_date_and_ends_the_indexer() {
        let mut merged = Merged::new(vec![lane(1, 25, 2)]);
        let undated = (0..2)
            .map(|n| {
                with(
                    entry(1, 25, &format!("u{n}"), &format!("Undated {n}"), 0),
                    |item| {
                        item.posted = None;
                    },
                )
            })
            .collect();
        merged.add_page(1, undated, 2);
        assert!(merged.next_fetch(10).is_empty());
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn a_release_with_no_date_comes_last_and_only_when_nothing_more_can_come() {
        let mut merged = Merged::new(vec![lane(1, 25, 2), lane(2, 25, 3)]);
        let undated = with(entry(2, 25, "u", "Undated", 0), |item| item.posted = None);
        merged.add_page(1, page(1, &[900, 800]), 2);
        merged.add_page(2, vec![undated, entry(2, 25, "d", "Dated", 850)], 2);
        assert_eq!(guids(&merged, 0, 10), ["1:g900", "2:d", "1:g800"]);
        merged.add_page(1, page(1, &[700]), 1);
        assert_eq!(
            guids(&merged, 0, 10),
            ["1:g900", "2:d", "1:g800", "1:g700", "2:u"]
        );
    }

    #[test]
    fn what_was_served_is_never_changed_by_a_later_page() {
        let title = "Show.S01E01.1080p.WEB.h264-FUSE";
        let mut merged = Merged::new(vec![lane(1, 30, 2), lane(2, 10, 2)]);
        merged.add_page(
            1,
            vec![
                entry(1, 30, "a", title, 1_000_500),
                entry(1, 30, "x", "Other", 1_000_400),
            ],
            2,
        );
        merged.add_page(
            2,
            vec![
                entry(2, 10, "z", "Newest", 1_000_900),
                entry(2, 10, "y", "Another", 1_000_450),
            ],
            2,
        );
        let before = guids(&merged, 0, 10);
        assert_eq!(
            before,
            ["2:z", "1:a", "2:y"],
            "1000450 is the horizon, and is served"
        );
        merged.add_page(2, vec![entry(2, 10, "b", title, 1_000_000)], 1);
        merged.add_page(1, Vec::new(), 0);
        let after = guids(&merged, 0, 10);
        assert_eq!(after, ["2:z", "1:a", "2:y", "1:x"]);
        assert_eq!(
            &after[..before.len()],
            &before[..],
            "the prefix is as it was"
        );
        assert!(
            !after.contains(&"2:b".to_owned()),
            "the better copy that came late is folded into the one that was served"
        );
    }

    #[test]
    fn the_cap_waits_for_all_the_first_pages_already_asked_for() {
        let mut merged = Merged::new(vec![lane(1, 25, 100), lane(2, 25, 100)]);
        let dates: Vec<_> = (0..MAX_FETCHED as i64).rev().collect();
        merged.add_page(1, page(1, &dates), dates.len());
        assert!(
            merged.is_empty(),
            "the second indexer may have newer releases"
        );
        merged.add_page(2, page(2, &[10_000]), 1);
        assert_eq!(guids(&merged, 0, 1), ["2:g10000"]);
        assert!(merged.complete());
        assert_eq!(merged.len(), MAX_FETCHED + 1);
    }

    #[test]
    fn even_dates_before_the_epoch_come_before_undated_releases() {
        let mut merged = Merged::new(vec![lane(1, 25, 2)]);
        let undated = with(entry(1, 25, "u", "Undated", 0), |item| item.posted = None);
        merged.add_page(1, vec![entry(1, 25, "d", "Dated", -1), undated], 2);
        assert_eq!(guids(&merged, 0, 10), ["1:d"]);
        merged.add_page(1, page(1, &[-10]), 1);
        assert_eq!(guids(&merged, 0, 10), ["1:d", "1:g-10", "1:u"]);
    }

    #[test]
    fn the_cap_on_releases_ends_every_indexer_at_once() {
        let mut merged = Merged::new(vec![lane(1, 25, 100), lane(2, 25, 100)]);
        let mut date = 10_000_000;
        let mut pages = 0;
        while let Some(&indexer) = merged.next_fetch(usize::MAX).first() {
            let dates: Vec<i64> = (0..100)
                .map(|_| {
                    date -= 1;
                    date
                })
                .collect();
            merged.add_page(indexer, page(indexer, &dates), 100);
            pages += 1;
            assert!(pages <= 40, "the cap holds");
        }
        assert_eq!(pages, MAX_FETCHED / 100);
        assert_eq!(
            merged.len(),
            MAX_FETCHED,
            "and everything fetched is served"
        );
    }

    #[test]
    fn the_cap_on_pages_ends_an_indexer_that_never_runs_dry() {
        let mut merged = Merged::new(vec![lane(1, 25, 1)]);
        let mut date = 1_000_000;
        for _ in 0..MAX_PAGES {
            assert_eq!(merged.next_fetch(usize::MAX), [1]);
            merged.add_page(1, page(1, &[date]), 1);
            date -= 10;
        }
        assert!(
            merged.next_fetch(usize::MAX).is_empty(),
            "the 30th page was the last"
        );
        assert_eq!(
            merged.len(),
            MAX_PAGES as usize,
            "and what was fetched is all served"
        );
    }
}

/// Indexers' catalogs, paged through the way the server does: for each page of the answer, fetch
/// until the page can be served, then read it.
mod paging {
    use super::*;
    use std::cell::RefCell;

    /// What an indexer lists: dates, newest first.
    struct Catalog {
        indexer: u16,
        priority: u8,
        dates: Vec<i64>,
        page_size: usize,
        asked: RefCell<Vec<usize>>,
    }

    impl Catalog {
        fn new(indexer: u16, newest: i64, step: i64, count: usize, page_size: usize) -> Self {
            Self {
                indexer,
                priority: 25,
                dates: (0..count)
                    .map(|n| newest - step * i64::try_from(n).unwrap())
                    .collect(),
                page_size,
                asked: RefCell::new(Vec::new()),
            }
        }

        fn with_dates(indexer: u16, priority: u8, dates: &[i64], page_size: usize) -> Self {
            Self {
                priority,
                dates: dates.to_vec(),
                ..Self::new(indexer, 0, 0, 0, page_size)
            }
        }

        /// A release's guid: its date and its place in the catalog, because an indexer may list
        /// two releases with one date.
        fn guid(date: i64, place: usize) -> String {
            format!("g{date}.{place}")
        }

        fn page(&self, offset: usize) -> (Vec<Entry>, usize) {
            self.asked.borrow_mut().push(offset);
            let end = (offset + self.page_size).min(self.dates.len());
            let dates = self.dates.get(offset..end).unwrap_or(&[]);
            let entries = dates
                .iter()
                .enumerate()
                .map(|(at, &date)| {
                    let title = format!("Release {} {date}", self.indexer);
                    let guid = Self::guid(date, offset + at);
                    entry(self.indexer, self.priority, &guid, &title, date)
                })
                .collect();
            (entries, dates.len())
        }
    }

    fn serve(catalogs: &[Catalog], per_page: usize, pages: usize) -> Vec<Vec<String>> {
        let lanes = catalogs
            .iter()
            .map(|c| {
                let size = u32::try_from(c.page_size).unwrap();
                Lane::new(c.indexer, c.priority, tv_request(), size)
            })
            .collect();
        let mut merged = Merged::new(lanes);
        let mut served = Vec::new();
        for number in 0..pages {
            let wanted = (number + 1) * per_page;
            loop {
                let next = merged.next_fetch(wanted);
                if next.is_empty() {
                    break;
                }
                for indexer in next {
                    let catalog = catalogs.iter().find(|c| c.indexer == indexer).unwrap();
                    let lane = merged
                        .lanes()
                        .iter()
                        .find(|l| l.indexer() == indexer)
                        .unwrap();
                    let offset = usize::try_from(lane.next_request().offset.unwrap()).unwrap();
                    let (entries, in_document) = catalog.page(offset);
                    merged.add_page(indexer, entries, in_document);
                }
            }
            served.push(guids(&merged, number * per_page, per_page));
        }
        served
    }

    /// Every release of every catalog: newest first, a tie by priority, then indexer.
    fn every_release_in_order(catalogs: &[Catalog]) -> Vec<String> {
        let mut all: Vec<(i64, u8, u16, String)> = catalogs
            .iter()
            .flat_map(|c| {
                c.dates.iter().enumerate().map(move |(place, date)| {
                    (*date, c.priority, c.indexer, Catalog::guid(*date, place))
                })
            })
            .collect();
        all.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
        });
        all.into_iter()
            .map(|(_, _, indexer, guid)| format!("{indexer}:{guid}"))
            .collect()
    }

    fn flat(served: &[Vec<String>]) -> Vec<String> {
        served.iter().flatten().cloned().collect()
    }

    #[test]
    fn interleaved_dense_and_short_catalogs_page_with_no_repeat_and_no_gap() {
        // One indexer ten times denser than the others, and dates that interleave: 1 is every
        // 100 s, 2 every 70 s from a little later, 3 every 10 s.
        let catalogs = [
            Catalog::new(1, 100_000, 100, 45, 10),
            Catalog::new(2, 99_950, 70, 33, 10),
            Catalog::new(3, 99_990, 10, 400, 25),
        ];
        let expected = every_release_in_order(&catalogs);
        let served = serve(&catalogs, 20, 5);
        for (number, page) in served.iter().enumerate() {
            assert_eq!(page.len(), 20, "page {}", number + 1);
        }
        assert_eq!(
            flat(&served),
            expected[..100],
            "the first 100 of the true order"
        );
    }

    #[test]
    fn paging_to_the_end_serves_every_release_once() {
        let catalogs = [
            Catalog::new(1, 100_000, 100, 45, 10),
            Catalog::new(2, 99_950, 70, 33, 10),
            Catalog::new(3, 99_990, 90, 12, 25),
        ];
        let expected = every_release_in_order(&catalogs);
        let served = serve(&catalogs, 16, 7);
        assert_eq!(flat(&served), expected, "all 90, in order");
        assert_eq!(served[5].len(), 10);
        assert!(served[6].is_empty(), "past the end is empty");
    }

    #[test]
    fn a_page_of_every_size_agrees_with_the_true_order() {
        let catalogs = [
            Catalog::new(1, 100_000, 130, 60, 7),
            Catalog::new(2, 99_970, 20, 150, 13),
            Catalog::new(3, 99_999, 55, 41, 9),
        ];
        let expected = every_release_in_order(&catalogs);
        for per_page in [1, 2, 7, 10, 25, 100] {
            let pages = expected.len().div_ceil(per_page) + 1;
            let served = serve(&catalogs, per_page, pages);
            assert_eq!(flat(&served), expected, "pages of {per_page}");
        }
    }

    #[test]
    fn a_deeper_fetch_goes_only_to_an_indexer_whose_last_page_was_full() {
        let catalogs = [
            Catalog::new(1, 100_000, 100, 45, 10),
            Catalog::new(2, 99_950, 70, 5, 10),
        ];
        serve(&catalogs, 20, 3);
        assert_eq!(
            *catalogs[1].asked.borrow(),
            [0],
            "indexer 2 had 5 of 10 in its first page, so it was never asked again"
        );
        let first = catalogs[0].asked.borrow();
        assert!(first.len() > 1, "indexer 1 went deeper: {first:?}");
        assert!(
            first.windows(2).all(|w| w[1] == w[0] + 10),
            "one page after the other: {first:?}"
        );
    }

    /// What `served` holds, as the dates it names: a guid is `indexer:g{date}.{place}`.
    fn dates(served: &[Vec<String>]) -> Vec<i64> {
        flat(served)
            .iter()
            .map(|guid| {
                let (_, rest) = guid.split_once(":g").unwrap();
                rest.split('.').next().unwrap().parse().unwrap()
            })
            .collect()
    }

    /// Releases that share a date can come in different orders for different page sizes, since
    /// what is served stays where it was served. What may not differ is that each comes once, that
    /// none is left out, and that the dates never rise.
    fn assert_each_once_and_dates_never_rise(catalogs: &[Catalog], per_pages: &[usize]) {
        let mut expected = every_release_in_order(catalogs);
        expected.sort();
        for &per_page in per_pages {
            let pages = expected.len().div_ceil(per_page) + 1;
            let served = serve(catalogs, per_page, pages);
            let mut flat = flat(&served);
            let dates = dates(&served);
            assert!(
                dates.windows(2).all(|w| w[0] >= w[1]),
                "pages of {per_page}: {dates:?}"
            );
            flat.sort();
            assert_eq!(flat, expected, "pages of {per_page}");
        }
    }

    #[test]
    fn releases_with_the_same_date_on_two_indexers_are_each_served_once() {
        let mut worse = Catalog::new(1, 100_000, 100, 20, 4);
        let mut better = Catalog::new(2, 100_000, 100, 20, 4);
        worse.priority = 25;
        better.priority = 10;
        assert_each_once_and_dates_never_rise(&[worse, better], &[1, 3, 5, 6]);
    }

    #[test]
    fn a_date_that_runs_over_a_page_boundary_is_served_once_and_nothing_older_comes_before_it() {
        // Indexer 2 lists two releases at 80 and its first page ends between them.
        let catalogs = [
            Catalog::with_dates(2, 10, &[100, 90, 80, 80, 70], 3),
            Catalog::with_dates(1, 25, &[95, 85, 80], 10),
        ];
        assert_each_once_and_dates_never_rise(&catalogs, &[1, 2, 3, 4, 5, 8]);
    }
}
