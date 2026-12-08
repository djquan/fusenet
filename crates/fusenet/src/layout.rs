//! Whether the articles of a file, written where their `=ypart` lines said, make the file.
//!
//! Each article is written at the offset it declares, and nothing but the article says where
//! that is. An NZB that lists one article under two numbers, a server that answers with
//! another article, or an NZB that leaves out the last segment all produce a file with a hole
//! or a stretch two articles wrote, and neither is a missing segment anyone counted.

use crate::ids::SegmentIndex;
use crate::segments::FactsId;

/// Where one decoded article went.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placed {
    pub(crate) segment: SegmentIndex,
    pub(crate) offset: u64,
    pub(crate) len: u32,
    /// The claim about the file's size that the article voted for.
    pub(crate) claim: FactsId,
    /// Some of its bytes were another article's when it committed, so they are not in the file.
    pub(crate) crowded: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    /// Two articles, of any claim, wrote some of the same bytes. One of them may have
    /// overwritten the other.
    pub(crate) overlapping: bool,
    /// The articles of the winning claim leave bytes of the file unwritten.
    pub(crate) uncovered: bool,
}

/// Checks the placements of a file of `size` bytes whose winning claim is `winner`. Sorts
/// `placed`.
pub(crate) fn check(placed: &mut [Placed], winner: FactsId, size: u64) -> Layout {
    placed.sort_unstable_by_key(|p| (p.offset, p.len));
    let mut layout = Layout::default();
    let mut reach = 0u64;
    let mut written = 0u64;
    for article in placed.iter().filter(|article| article.len > 0) {
        let end = article.offset.saturating_add(u64::from(article.len));
        layout.overlapping |= article.offset < reach;
        reach = reach.max(end);
        if article.claim == winner {
            layout.uncovered |= article.offset > written;
            written = written.max(end);
        }
    }
    layout.uncovered |= written < size;
    layout
}

/// Whether an article of the winning claim ends where the file of `size` bytes ends. Then no
/// article can lie past it.
pub(crate) fn reaches_end(placed: &[Placed], winner: FactsId, size: u64) -> bool {
    placed.iter().any(|article| {
        article.claim == winner && article.offset.saturating_add(u64::from(article.len)) == size
    })
}

/// The articles of the winning claim that landed crowded where an article of another claim
/// lies: that article may have committed first, so its bytes, not theirs, may be in their place.
pub(crate) fn displaced(placed: &[Placed], winner: FactsId) -> Vec<SegmentIndex> {
    let end = |article: &Placed| article.offset.saturating_add(u64::from(article.len));
    // The other claims' articles by offset, each with the furthest any of them up to it
    // reaches: an article overlaps one of them when one that starts before its end reaches
    // past its start.
    let mut others: Vec<(u64, u64)> = placed
        .iter()
        .filter(|other| other.claim != winner)
        .map(|other| (other.offset, end(other)))
        .collect();
    others.sort_unstable();
    let mut reach = 0;
    for other in &mut others {
        reach = reach.max(other.1);
        other.1 = reach;
    }
    placed
        .iter()
        .filter(|article| {
            let before = others.partition_point(|&(offset, _)| offset < end(article));
            article.crowded
                && article.claim == winner
                && before
                    .checked_sub(1)
                    .and_then(|last| others.get(last))
                    .is_some_and(|&(_, reach)| reach > article.offset)
        })
        .map(|article| article.segment)
        .collect()
}

/// The byte ranges of a file of `size` bytes that the articles of the winning claim leave
/// unwritten, as `start..end` pairs in order.
pub(crate) fn holes(placed: &[Placed], winner: FactsId, size: u64) -> Vec<(u64, u64)> {
    let mut won: Vec<&Placed> = placed
        .iter()
        .filter(|article| article.claim == winner && article.len > 0)
        .collect();
    won.sort_unstable_by_key(|article| (article.offset, article.len));
    let mut found = Vec::new();
    let mut written = 0u64;
    for article in won {
        if article.offset > written {
            found.push((written, article.offset.min(size)));
        }
        written = written.max(article.offset.saturating_add(u64::from(article.len)));
    }
    if written < size {
        found.push((written, size));
    }
    found.retain(|&(start, end)| start < end);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: FactsId = FactsId(0);
    const LOSE: FactsId = FactsId(1);

    fn placed(parts: &[(u64, u32, FactsId)]) -> Vec<Placed> {
        parts
            .iter()
            .enumerate()
            .map(|(at, &(offset, len, claim))| Placed {
                segment: SegmentIndex::new(at as u32),
                offset,
                len,
                claim,
                crowded: false,
            })
            .collect()
    }

    fn check_parts(parts: &[(u64, u32, FactsId)], size: u64) -> Layout {
        check(&mut placed(parts), WIN, size)
    }

    #[test]
    fn only_an_article_of_the_winning_claim_that_ends_at_the_size_reaches_the_end() {
        let end = placed(&[(0, 100, WIN), (200, 100, WIN)]);
        assert!(
            reaches_end(&end, WIN, 300),
            "a hole before the last article does not matter"
        );
        assert!(!reaches_end(&end, WIN, 400));
        assert!(!reaches_end(&placed(&[(200, 100, LOSE)]), WIN, 300));
        assert!(!reaches_end(&[], WIN, 300));
        assert!(
            reaches_end(&placed(&[(0, 0, WIN)]), WIN, 0),
            "an empty file"
        );
    }

    #[test]
    fn articles_that_tile_the_file_are_sound_in_any_arrival_order() {
        let tiles = [(200, 100, WIN), (0, 100, WIN), (100, 100, WIN)];
        assert_eq!(check_parts(&tiles, 300), Layout::default());
        assert_eq!(check_parts(&[(0, 300, WIN)], 300), Layout::default());
    }

    #[test]
    fn a_hole_in_the_middle_or_at_either_end_is_uncovered() {
        let middle = check_parts(&[(0, 100, WIN), (200, 100, WIN)], 300);
        assert_eq!(
            middle,
            Layout {
                overlapping: false,
                uncovered: true
            }
        );
        assert!(check_parts(&[(0, 100, WIN), (100, 100, WIN)], 300).uncovered);
        assert!(check_parts(&[(50, 250, WIN)], 300).uncovered);
        assert!(check_parts(&[], 300).uncovered);
    }

    #[test]
    fn two_articles_over_the_same_bytes_overlap_and_leave_the_other_range_uncovered() {
        let twice = check_parts(&[(0, 100, WIN), (100, 100, WIN), (100, 100, WIN)], 300);
        assert_eq!(
            twice,
            Layout {
                overlapping: true,
                uncovered: true
            }
        );
        assert!(check_parts(&[(0, 150, WIN), (100, 200, WIN)], 300).overlapping);
        assert!(
            check_parts(&[(0, 300, WIN), (100, 10, WIN)], 300).overlapping,
            "a short one inside a long one"
        );
    }

    #[test]
    fn articles_that_only_touch_do_not_overlap() {
        assert!(!check_parts(&[(0, 100, WIN), (100, 100, WIN), (200, 100, WIN)], 300).overlapping);
    }

    #[test]
    fn a_loser_that_wrote_over_the_winners_bytes_is_an_overlap_but_one_elsewhere_is_not() {
        let over = check_parts(&[(0, 100, WIN), (100, 100, LOSE), (100, 100, WIN)], 200);
        assert_eq!(
            over,
            Layout {
                overlapping: true,
                uncovered: false
            }
        );
        let elsewhere = check_parts(&[(0, 100, WIN), (100, 100, WIN), (500, 100, LOSE)], 200);
        assert_eq!(elsewhere, Layout::default());
    }

    #[test]
    fn the_losers_do_not_cover_what_the_winners_leave_open() {
        let layout = check_parts(&[(0, 100, WIN), (100, 100, LOSE)], 200);
        assert_eq!(
            layout,
            Layout {
                overlapping: false,
                uncovered: true
            }
        );
    }

    #[test]
    fn a_file_of_no_bytes_is_sound_and_empty_articles_never_overlap() {
        assert_eq!(check_parts(&[(0, 0, WIN)], 0), Layout::default());
        assert_eq!(
            check_parts(&[(0, 0, WIN), (0, 0, WIN)], 0),
            Layout::default()
        );
        assert_eq!(
            check_parts(&[(0, 100, WIN), (50, 0, WIN), (100, 100, WIN)], 200),
            Layout::default()
        );
    }

    #[test]
    fn huge_offsets_do_not_overflow() {
        let layout = check_parts(&[(u64::MAX - 5, 100, WIN)], u64::MAX);
        assert!(layout.uncovered);
    }

    #[test]
    fn only_a_crowded_winner_over_a_losers_bytes_is_displaced() {
        let mut parts = placed(&[
            (0, 100, WIN),
            (100, 100, WIN),
            (100, 50, LOSE),
            (200, 100, WIN),
            (200, 100, WIN),
            (300, 100, WIN),
            (400, 100, LOSE),
        ]);
        for at in [1, 4, 5] {
            parts[at].crowded = true;
        }
        let found: Vec<u32> = displaced(&parts, WIN).iter().map(|s| s.get()).collect();
        assert_eq!(
            found,
            [1],
            "over a loser; over another winner only; next to a loser, touching it"
        );
        parts[2].crowded = true;
        parts[6].crowded = true;
        assert_eq!(
            displaced(&parts, WIN),
            [SegmentIndex::new(1)],
            "a crowded loser is no winner"
        );
        assert_eq!(
            displaced(&parts, LOSE),
            [SegmentIndex::new(2)],
            "whichever claim wins"
        );
    }

    /// The definition: a crowded article of the winning claim that shares a byte with any
    /// article of another claim, found by comparing every pair.
    fn displaced_by_definition(placed: &[Placed], winner: FactsId) -> Vec<SegmentIndex> {
        let end = |article: &Placed| article.offset + u64::from(article.len);
        placed
            .iter()
            .filter(|article| {
                article.crowded
                    && article.claim == winner
                    && placed.iter().any(|other| {
                        other.claim != winner
                            && other.offset < end(article)
                            && article.offset < end(other)
                    })
            })
            .map(|article| article.segment)
            .collect()
    }

    #[test]
    fn the_displaced_are_the_crowded_winners_that_share_a_byte_with_another_claim() {
        for seed in 0..2_000u64 {
            let roll = |n: u64| crate::tuning::mix(seed << 16 | n);
            let count = 1 + roll(0) % 12;
            let mut parts: Vec<Placed> = (0..count)
                .map(|n| {
                    let dice = roll(n + 1);
                    Placed {
                        segment: SegmentIndex::new(n as u32),
                        offset: dice % 40,
                        len: (dice >> 8) as u32 % 12,
                        claim: FactsId((dice >> 16) as u8 % 3),
                        crowded: (dice >> 24) % 2 == 0,
                    }
                })
                .collect();
            for _ in 0..2 {
                for winner in [WIN, LOSE, FactsId(2)] {
                    assert_eq!(
                        displaced(&parts, winner),
                        displaced_by_definition(&parts, winner),
                        "seed {seed}, {parts:?}"
                    );
                }
                parts.reverse();
            }
        }
    }

    /// A post whose 100,000 articles all claim the first byte lands every article but the first
    /// crowded, and one article of another claim lies there too. Comparing each crowded article
    /// with every other is 10^10 steps, minutes of an async worker.
    #[test]
    fn finding_the_displaced_among_many_crowded_articles_is_not_quadratic() {
        let mut claims = vec![(0, 1, WIN); 100_000];
        claims.push((0, 1, LOSE));
        let mut parts = placed(&claims);
        for part in &mut parts[1..100_000] {
            part.crowded = true;
        }
        let started = std::time::Instant::now();
        let found = displaced(&parts, WIN);
        let took = started.elapsed();
        assert_eq!(found.len(), 99_999);
        // timing: a ceiling far beyond the work: sorting and searching 10^5 articles takes
        // milliseconds, and only the 10^10 steps of a quadratic scan reach it.
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn holes_are_the_ranges_the_winning_articles_leave() {
        let found = |parts: &[(u64, u32, FactsId)], size| holes(&placed(parts), WIN, size);
        assert_eq!(found(&[(0, 100, WIN), (100, 100, WIN)], 200), []);
        assert_eq!(found(&[(0, 100, WIN), (200, 100, WIN)], 300), [(100, 200)]);
        assert_eq!(found(&[(100, 100, WIN)], 300), [(0, 100), (200, 300)]);
        assert_eq!(found(&[], 300), [(0, 300)]);
        assert_eq!(
            found(&[(0, 100, WIN), (100, 100, LOSE), (200, 100, WIN)], 300),
            [(100, 200)],
            "a losing claim does not fill a hole"
        );
        assert_eq!(
            found(&[(0, 500, WIN)], 300),
            [],
            "an article past the end leaves none"
        );
    }
}
