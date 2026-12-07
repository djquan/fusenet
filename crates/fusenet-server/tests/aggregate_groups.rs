//! The grouping of the aggregate (HP10 of `docs/web-server/plan.md`), on built release lists:
//! the copies of one post that different indexers list are one `Post`, the copy that is served
//! and the others, and no copy is discarded. The Newznab feed serves each post's best copy, so
//! the last part of this file holds that to what the fold kept before posts were grouped: a
//! frozen copy of that fold is the oracle.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeSet, HashSet};

use fusenet_newznab::{Item, Request};
use fusenet_server::indexers::aggregate::{Entry, Lane, Merged, Post, group, same_post};

const TITLE: &str = "Show.S01E01.1080p.WEB.h264-FUSE";
const SIZE: u64 = 1_500_000_000;
const DATE: i64 = 1_800_000_000;

fn titled(indexer: u16, priority: u8, guid: &str, title: &str, date: i64) -> Entry {
    Entry::new(
        indexer,
        priority,
        i64::from(indexer) * 10_000 + 1,
        Item {
            title: title.to_owned(),
            guid: guid.to_owned(),
            posted: Some(date),
            size: Some(SIZE),
            ..Item::default()
        },
    )
}

fn entry(indexer: u16, priority: u8, guid: &str, date: i64) -> Entry {
    titled(indexer, priority, guid, TITLE, date)
}

fn with(entry: Entry, change: impl FnOnce(&mut Item)) -> Entry {
    let mut item = Item::clone(&entry.item);
    change(&mut item);
    Entry::new(entry.indexer, entry.priority, entry.release, item)
}

fn key(entry: &Entry) -> String {
    format!("{}:{}", entry.indexer, entry.item.guid)
}

/// A post's copies as `indexer:guid`, the best first.
fn copies(post: &Post) -> Vec<String> {
    post.copies().map(key).collect()
}

/// Every post's copies, in the order the posts came.
fn shape(posts: &[Post]) -> Vec<Vec<String>> {
    posts.iter().map(copies).collect()
}

fn grouped(ready: Vec<Entry>) -> Vec<Post> {
    group(&mut [], ready)
}

mod grouping {
    use super::*;

    #[test]
    fn copies_of_one_post_on_different_indexers_are_one_post_and_none_is_discarded() {
        let posts = grouped(vec![
            entry(1, 25, "a", DATE),
            entry(2, 10, "b", DATE + 60),
            entry(3, 20, "c", DATE - 60),
        ]);
        assert_eq!(posts.len(), 1);
        assert_eq!(copies(&posts[0]), ["2:b", "3:c", "1:a"]);
        assert_eq!(key(posts[0].best()), "2:b");
        assert_eq!(posts[0].others().len(), 2);
    }

    #[test]
    fn the_best_copy_has_the_best_priority_then_the_newest_date_then_the_lower_indexer_number() {
        let posts = grouped(vec![
            entry(5, 30, "e", DATE + 900),
            entry(4, 10, "d", DATE),
            entry(3, 10, "c", DATE + 600),
            entry(2, 10, "b", DATE + 600),
            entry(1, 20, "a", DATE + 300),
        ]);
        assert_eq!(posts.len(), 1);
        assert_eq!(
            copies(&posts[0]),
            ["2:b", "3:c", "4:d", "1:a", "5:e"],
            "priority 10 first (the newest, the lower indexer on a tie), then 20, then 30"
        );
    }

    #[test]
    fn a_title_is_the_same_by_its_letters_and_digits_and_a_different_title_is_another_post() {
        let same = grouped(vec![
            entry(1, 25, "a", DATE),
            titled(2, 25, "b", "show s01e01 1080p web h264 fuse", DATE),
            titled(3, 25, "c", "SHOW_S01E01-1080p.WEB.h264-fuse", DATE),
        ]);
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].others().len(), 2);
        let other = grouped(vec![
            entry(1, 25, "a", DATE),
            titled(2, 25, "b", "Show.S01E02.1080p.WEB.h264-FUSE", DATE),
        ]);
        assert_eq!(shape(&other), [["1:a"], ["2:b"]]);
        let blank = grouped(vec![
            titled(1, 25, "a", "...", DATE),
            titled(2, 25, "b", "...", DATE),
        ]);
        assert_eq!(
            blank.len(),
            2,
            "a title with no letter or digit says nothing"
        );
    }

    /// One copy of `TITLE` on indexer 1, and `other` on indexer 2: whether they group.
    fn groups(other: Entry) -> bool {
        let a = entry(1, 25, "a", DATE);
        let posts = grouped(vec![a.clone(), other.clone()]);
        let one = posts.len() == 1;
        assert_eq!(
            one,
            same_post(&a, &other),
            "the grouping and same_post disagree"
        );
        one
    }

    #[test]
    fn the_dates_edge_is_two_hours_and_a_date_nobody_knows_proves_nothing() {
        assert!(groups(entry(2, 25, "b", DATE + 7200)));
        assert!(groups(entry(2, 25, "b", DATE - 7200)));
        assert!(!groups(entry(2, 25, "b", DATE + 7201)));
        assert!(!groups(entry(2, 25, "b", DATE - 7201)));
        assert!(!groups(
            with(entry(2, 25, "b", DATE), |item| item.posted = None)
        ));
    }

    #[test]
    fn the_sizes_edge_is_one_percent_and_a_size_nobody_knows_proves_nothing() {
        let sized = |size: Option<u64>| with(entry(2, 25, "b", DATE), |item| item.size = size);
        assert!(groups(sized(Some(SIZE))));
        assert!(groups(sized(Some(SIZE + SIZE / 100))), "1 % over");
        assert!(groups(sized(Some(SIZE - SIZE / 100))), "1 % under");
        assert!(!groups(sized(Some(SIZE + SIZE / 100 + SIZE / 1000))));
        assert!(!groups(sized(Some(SIZE - SIZE / 100 - SIZE / 1000))));
        assert!(!groups(sized(None)));
        assert!(!groups(sized(Some(0))));
    }

    #[test]
    fn a_poster_or_a_group_that_both_know_has_to_agree_and_one_that_is_unknown_agrees_with_any() {
        let on = |indexer: u16, poster: Option<&str>, group: Option<&str>| {
            with(entry(indexer, 25, &format!("g{indexer}"), DATE), |item| {
                item.poster = poster.map(str::to_owned);
                item.group = group.map(str::to_owned);
            })
        };
        let one = |a: Entry, b: Entry| grouped(vec![a, b]).len() == 1;
        assert!(one(
            on(1, Some("p@x"), Some("alt.bin")),
            on(2, Some(" P@X "), Some("ALT.bin"))
        ));
        assert!(!one(on(1, Some("p@x"), None), on(2, Some("q@x"), None)));
        assert!(!one(
            on(1, None, Some("alt.bin")),
            on(2, None, Some("alt.other"))
        ));
        assert!(one(on(1, Some("p@x"), None), on(2, None, None)));
        assert!(one(on(1, None, None), on(2, None, None)));
    }

    #[test]
    fn two_listings_of_one_indexer_are_never_copies_of_each_other() {
        let posts = grouped(vec![entry(1, 25, "a", DATE), entry(1, 25, "b", DATE)]);
        assert_eq!(shape(&posts), [["1:a"], ["1:b"]]);
    }

    #[test]
    fn a_post_one_indexer_lists_twice_keeps_both_listings_beside_the_other_indexers_copy() {
        // Indexer 2 has the better priority, so its copy is the best, and both of indexer 1's
        // listings are the same post as it.
        let posts = grouped(vec![
            entry(1, 25, "repost", DATE),
            entry(1, 25, "first", DATE + 10),
            entry(2, 10, "b", DATE),
        ]);
        assert_eq!(shape(&posts), [["2:b", "1:first", "1:repost"]]);
        assert_eq!(
            posts[0]
                .copies()
                .map(|entry| entry.indexer)
                .collect::<BTreeSet<_>>()
                .len(),
            2,
            "two indexers, three copies"
        );
    }

    #[test]
    fn grouping_is_by_the_best_copy_and_not_a_chain() {
        // a ~ b and b ~ c but a !~ c: a is the best and takes b, and c is compared with a.
        let a = entry(1, 10, "a", DATE);
        let b = entry(2, 20, "b", DATE + 6000);
        let c = entry(3, 30, "c", DATE + 12_000);
        assert!(same_post(&a, &b) && same_post(&b, &c) && !same_post(&a, &c));
        let posts = grouped(vec![c, b, a]);
        assert_eq!(shape(&posts), vec![vec!["1:a", "2:b"], vec!["3:c"]]);
    }

    #[test]
    fn a_guid_an_indexer_lists_twice_is_one_copy() {
        let posts = grouped(vec![
            entry(1, 25, "a", DATE),
            entry(1, 25, "a", DATE),
            entry(2, 25, "b", DATE),
            entry(2, 25, "b", DATE),
        ]);
        assert_eq!(shape(&posts), [["1:a", "2:b"]]);
    }

    #[test]
    fn posts_of_another_title_date_or_size_stay_apart_in_the_order_of_their_best() {
        let posts = grouped(vec![
            entry(1, 25, "late", DATE + 100_000),
            titled(1, 25, "other", "Other.S01E01", DATE),
            entry(2, 25, "early", DATE),
            with(entry(2, 25, "big", DATE), |item| item.size = Some(SIZE * 2)),
        ]);
        assert_eq!(
            shape(&posts),
            [["1:late"], ["1:other"], ["2:big"], ["2:early"]],
            "a repack or a post of another size is a row of its own"
        );
    }

    #[test]
    fn the_same_copies_group_the_same_whatever_order_they_come_in() {
        let ready = vec![
            entry(1, 25, "a", DATE),
            entry(2, 10, "b", DATE + 300),
            entry(3, 20, "c", DATE - 300),
            entry(4, 10, "d", DATE + 300),
            titled(1, 25, "x", "Other.S01E01", DATE),
            titled(2, 25, "y", "Other.S01E01", DATE + 20_000),
            with(entry(3, 25, "z", DATE), |item| item.size = Some(SIZE * 3)),
        ];
        let expected = shape(&grouped(ready.clone()));
        assert!(expected.contains(&vec![
            "2:b".to_owned(),
            "4:d".to_owned(),
            "3:c".to_owned(),
            "1:a".to_owned()
        ]));
        let mut order: Vec<usize> = (0..ready.len()).collect();
        let mut tried = 0;
        loop {
            let shuffled: Vec<Entry> = order.iter().map(|&at| ready[at].clone()).collect();
            assert_eq!(shape(&grouped(shuffled)), expected, "{order:?}");
            tried += 1;
            if !next_permutation(&mut order) {
                break;
            }
        }
        assert_eq!(tried, 5040, "every order of seven copies");
    }

    fn next_permutation(items: &mut [usize]) -> bool {
        let Some(pivot) = (1..items.len()).rev().find(|&at| items[at - 1] < items[at]) else {
            return false;
        };
        let pivot = pivot - 1;
        let swap = (pivot + 1..items.len())
            .rev()
            .find(|&at| items[at] > items[pivot])
            .unwrap();
        items.swap(pivot, swap);
        items[pivot + 1..].reverse();
        true
    }
}

mod after_it_was_served {
    use super::*;

    fn served() -> Vec<Post> {
        grouped(vec![entry(1, 30, "a", DATE + 500)])
    }

    #[test]
    fn a_copy_that_comes_later_joins_the_served_post_and_never_replaces_its_best() {
        let mut served = served();
        let fresh = group(&mut served, vec![entry(2, 10, "b", DATE)]);
        assert!(fresh.is_empty(), "it is a copy, not a new post");
        assert_eq!(
            key(served[0].best()),
            "1:a",
            "what was served stays as it was"
        );
        assert_eq!(copies(&served[0]), ["1:a", "2:b"]);
    }

    #[test]
    fn the_copies_that_join_later_are_kept_in_the_order_of_preference() {
        let mut served = served();
        group(&mut served, vec![entry(3, 25, "c", DATE)]);
        group(&mut served, vec![entry(2, 10, "b", DATE)]);
        group(
            &mut served,
            vec![entry(5, 25, "e", DATE + 100), entry(4, 25, "d", DATE + 100)],
        );
        assert_eq!(
            copies(&served[0]),
            ["1:a", "2:b", "4:d", "5:e", "3:c"],
            "the best copy stays first, and the others follow by priority, date and number"
        );
    }

    #[test]
    fn a_copy_that_was_listed_before_is_not_added_again() {
        let mut served = served();
        group(&mut served, vec![entry(2, 10, "b", DATE)]);
        let fresh = group(
            &mut served,
            vec![entry(1, 30, "a", DATE + 500), entry(2, 10, "b", DATE)],
        );
        assert!(fresh.is_empty());
        assert_eq!(copies(&served[0]), ["1:a", "2:b"]);
    }

    #[test]
    fn a_copy_of_nothing_that_was_served_is_a_new_post_that_a_later_copy_can_join() {
        let mut served = served();
        let fresh = group(
            &mut served,
            vec![
                titled(2, 25, "x", "Other.S01E01", DATE),
                titled(3, 25, "y", "Other.S01E01", DATE),
            ],
        );
        assert_eq!(shape(&fresh), [["2:x", "3:y"]]);
        assert_eq!(copies(&served[0]), ["1:a"], "the served post is untouched");
    }

    #[test]
    fn a_copy_goes_to_the_served_post_it_is_the_same_post_as_and_not_to_a_new_one_beside_it() {
        let mut served = served();
        let fresh = group(
            &mut served,
            vec![
                entry(2, 10, "b", DATE + 400),
                entry(3, 10, "c", DATE + 5000),
            ],
        );
        assert_eq!(
            copies(&served[0]),
            ["1:a", "3:c", "2:b"],
            "both join, the newer first: the same priority"
        );
        assert!(fresh.is_empty());
    }
}

mod feed {
    use super::*;

    /// The fold as it was before the posts were grouped, which the feed was built on: each entry
    /// in order of preference is kept unless it repeats a guid, or is the same post as something
    /// served or something kept before it. It is a copy of that code, so that a change of the
    /// grouping cannot change what it says.
    fn old_fold(served: &[Entry], mut ready: Vec<Entry>) -> Vec<Entry> {
        ready.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| b.date().cmp(&a.date()))
                .then_with(|| a.indexer.cmp(&b.indexer))
                .then_with(|| a.item.guid.cmp(&b.item.guid))
        });
        let mut seen: HashSet<(u16, String)> = served
            .iter()
            .map(|entry| (entry.indexer, entry.item.guid.clone()))
            .collect();
        let mut kept: Vec<Entry> = Vec::new();
        for entry in ready {
            if !seen.insert((entry.indexer, entry.item.guid.clone())) {
                continue;
            }
            let same = |other: &Entry| same_post(&entry, other);
            if served.iter().any(same) || kept.iter().any(same) {
                continue;
            }
            kept.push(entry);
        }
        kept
    }

    /// A small deterministic generator: a test that picks its cases at random must say which.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self, below: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 % u64::try_from(below).unwrap()).unwrap()
        }
    }

    /// Entries that collide often: a few titles, dates a half hour apart over three hours, three
    /// sizes (two of them within 1 %), a few posters and groups, on up to five indexers with
    /// their own priorities. An item is made from its indexer and its guid alone, so a guid that
    /// comes again, as an indexer's page may repeat one, is the same item.
    fn scenario(rng: &mut Rng) -> Vec<Entry> {
        const TITLES: [&str; 3] = ["Show.S01E01", "show s01e01", "Show.S01E02"];
        const SIZES: [u64; 3] = [1_000_000_000, 1_005_000_000, 1_200_000_000];
        const POSTERS: [Option<&str>; 3] = [None, Some("a@x"), Some("b@x")];
        const GROUPS: [Option<&str>; 2] = [None, Some("alt.bin")];
        let count = 2 + rng.next(10);
        (0..count)
            .map(|_| {
                let indexer = u16::try_from(1 + rng.next(5)).unwrap();
                let number = rng.next(7);
                let mut own =
                    Rng(0x2545_F491_4F6C_DD1D ^ (u64::from(indexer) << 8 | number as u64));
                own.next(2);
                let priority = [10, 10, 20, 25, 25][usize::from(indexer) - 1];
                with(
                    titled(
                        indexer,
                        priority,
                        &format!("g{number}"),
                        TITLES[own.next(3)],
                        DATE + i64::try_from(own.next(7)).unwrap() * 1800,
                    ),
                    |item| {
                        item.size = Some(SIZES[own.next(3)]);
                        item.poster = POSTERS[own.next(3)].map(str::to_owned);
                        item.group = GROUPS[own.next(2)].map(str::to_owned);
                    },
                )
            })
            .collect()
    }

    fn distinct(entries: &[Entry]) -> BTreeSet<String> {
        entries.iter().map(key).collect()
    }

    #[test]
    fn the_best_copies_are_exactly_what_the_fold_kept_and_no_copy_is_lost_or_in_two_posts() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut grouped_cases = 0;
        for case in 0..400 {
            let ready = scenario(&mut rng);
            let posts = grouped(ready.clone());
            let bests: Vec<Entry> = posts.iter().map(|post| post.best().clone()).collect();
            assert_eq!(bests, old_fold(&[], ready.clone()), "case {case}");
            let held: Vec<String> = posts.iter().flat_map(copies).collect();
            assert_eq!(
                held.len(),
                held.iter().collect::<BTreeSet<_>>().len(),
                "case {case}: a copy is in two posts"
            );
            assert_eq!(
                held.iter().cloned().collect::<BTreeSet<_>>(),
                distinct(&ready),
                "case {case}: every copy is somewhere"
            );
            grouped_cases += usize::from(posts.iter().any(|post| !post.others().is_empty()));
        }
        assert!(
            grouped_cases > 150,
            "the cases hold a post of several copies often enough to mean something: {grouped_cases}"
        );
    }

    #[test]
    fn what_comes_after_a_post_was_served_leaves_the_served_bests_and_the_new_bests_as_the_fold_had_them()
     {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let mut joined_cases = 0;
        for case in 0..400 {
            let first = scenario(&mut rng);
            let later = scenario(&mut rng);
            let mut served = grouped(first.clone());
            let served_bests: Vec<Entry> = served.iter().map(|post| post.best().clone()).collect();
            let before: usize = served.iter().map(|post| post.others().len()).sum();
            let fresh = group(&mut served, later.clone());
            let after: usize = served.iter().map(|post| post.others().len()).sum();
            joined_cases += usize::from(after > before);
            assert_eq!(
                served
                    .iter()
                    .map(|post| post.best().clone())
                    .collect::<Vec<_>>(),
                served_bests,
                "case {case}: a served best never changes"
            );
            let new_bests: Vec<Entry> = fresh.iter().map(|post| post.best().clone()).collect();
            assert_eq!(
                new_bests,
                old_fold(&served_bests, later.clone()),
                "case {case}"
            );
            let held: BTreeSet<String> = served.iter().chain(&fresh).flat_map(copies).collect();
            let all: Vec<Entry> = first.into_iter().chain(later).collect();
            assert_eq!(held, distinct(&all), "case {case}: every copy is somewhere");
        }
        assert!(
            joined_cases > 100,
            "copies join a served post often enough to mean something: {joined_cases}"
        );
    }

    fn lane(indexer: u16, priority: u8) -> Lane {
        let request = Request::from_pairs([("t", "search")]).unwrap();
        Lane::new(indexer, priority, request, 2)
    }

    /// The best copy of each post `merged` serves, as `indexer:guid`.
    fn bests(merged: &Merged) -> Vec<String> {
        merged
            .slice(0, usize::MAX)
            .iter()
            .map(|post| key(post.best()))
            .collect()
    }

    #[test]
    fn a_post_whose_copies_lie_on_both_sides_of_the_horizon_is_one_post_and_its_best_is_the_one_served()
     {
        // Indexer 1 (priority 10) lists post T at 5000 and X at 4000; indexer 2 (priority 20)
        // lists Y at 5100 and its copy of T at 5010. Both first pages are full, so the horizon is
        // 5010 (the newer of the two oldest dates): indexer 1's copy of T is below it and waits,
        // and indexer 2's is served alone.
        let mut merged = Merged::new(vec![lane(1, 10), lane(2, 20)]);
        merged.add_page(
            1,
            vec![
                titled(1, 10, "t1", "Post.T", 5000),
                titled(1, 10, "x1", "Post.X", 4000),
            ],
            2,
        );
        merged.add_page(
            2,
            vec![
                titled(2, 20, "y2", "Post.Y", 5100),
                titled(2, 20, "t2", "Post.T", 5010),
            ],
            2,
        );
        assert_eq!(bests(&merged), ["2:y2", "2:t2"]);
        assert_eq!(merged.len(), 2);
        let served = merged.slice(0, 10).to_vec();
        assert!(
            served[1].others().is_empty(),
            "the other copy has not come yet"
        );

        // The next page of indexer 2 is short, so only indexer 1 may have anything older (down
        // to 4000), and its copy of T is now above the horizon.
        merged.add_page(2, vec![titled(2, 20, "z2", "Post.Z", 3000)], 1);
        assert_eq!(
            bests(&merged),
            ["2:y2", "2:t2", "1:x1"],
            "the feed is what it was: T from indexer 2, and no second T"
        );
        let post = &merged.slice(0, 10)[1];
        assert_eq!(copies(post), ["2:t2", "1:t1"], "and T has both sources now");
        assert_eq!(
            merged.slice(0, 10)[..1],
            served[..1],
            "what was served before is the same"
        );

        merged.add_page(1, vec![titled(1, 10, "w1", "Post.W", 2000)], 1);
        assert_eq!(bests(&merged), ["2:y2", "2:t2", "1:x1", "2:z2", "1:w1"]);
        assert_eq!(merged.len(), 5, "the total counts posts, not copies");
    }

    /// A lane whose pages are never full, so that nothing can be older than what it gave.
    fn short(indexer: u16, priority: u8) -> Lane {
        let request = Request::from_pairs([("t", "search")]).unwrap();
        Lane::new(indexer, priority, request, 10)
    }

    #[test]
    fn the_posts_of_a_page_are_ordered_by_their_best_copy_and_counted_as_posts() {
        let mut merged = Merged::new(vec![short(1, 10), short(2, 20)]);
        merged.add_page(1, vec![titled(1, 10, "a1", "Post.A", 100)], 1);
        merged.add_page(
            2,
            vec![
                titled(2, 20, "a2", "Post.A", 150),
                titled(2, 20, "b2", "Post.B", 120),
            ],
            2,
        );
        // Indexer 1 has the better priority, so its copy of A, dated 100, is the best of A; B,
        // dated 120, is newer than that.
        assert_eq!(bests(&merged), ["2:b2", "1:a1"]);
        assert_eq!(merged.len(), 2, "three copies, two posts");
        assert_eq!(merged.slice(1, 5).len(), 1);
        assert_eq!(merged.slice(2, 5).len(), 0);
        assert_eq!(copies(&merged.slice(0, 10)[1]), ["1:a1", "2:a2"]);
    }

    #[test]
    fn a_merged_search_counts_the_bytes_of_every_copy_for_the_cache() {
        let merged = |copies: &[Entry]| {
            let mut merged = Merged::new(vec![short(1, 10), short(2, 20), short(3, 25)]);
            for indexer in 1..=3 {
                let own: Vec<Entry> = copies
                    .iter()
                    .filter(|copy| copy.indexer == indexer)
                    .cloned()
                    .collect();
                merged.add_page(indexer, own.clone(), own.len());
            }
            merged
        };
        let a = titled(1, 10, "a", "Post.A", 100);
        let b = titled(2, 20, "b", "Post.A", 100);
        let c = titled(3, 25, "c", "Post.A", 100);
        let alone = merged(std::slice::from_ref(&a));
        let three = merged(&[a, b.clone(), c.clone()]);
        assert_eq!((alone.len(), three.len()), (1, 1));
        assert!(
            (three.bytes() - alone.bytes()) * 2 >= b.bytes() + c.bytes(),
            "{} against {}: the two other copies are counted",
            three.bytes(),
            alone.bytes()
        );
    }
}
