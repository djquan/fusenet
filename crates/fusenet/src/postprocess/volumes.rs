//! Which skipped PAR2 recovery volumes to fetch when the downloaded ones fall short.

/// The most table cells (volumes times block sums) the exact search may fill. A post with more
/// volumes than this allows gets a greedy cover instead of the cheapest one.
const EXACT_LIMIT: usize = 1 << 24;

/// The volumes, given by their block counts, to fetch to gain at least `shortfall` blocks: the
/// set with the fewest blocks in all (that is the least to download), then the fewest volumes.
/// Returns the volumes' positions in `offered`, ascending, or `None` when `offered` does not hold
/// `shortfall` blocks at all.
pub(super) fn cheapest_cover(offered: &[u32], shortfall: u32) -> Option<Vec<usize>> {
    cover_within(offered, shortfall, EXACT_LIMIT)
}

fn cover_within(offered: &[u32], shortfall: u32, limit: usize) -> Option<Vec<usize>> {
    if shortfall == 0 {
        return Some(Vec::new());
    }
    let single = offered
        .iter()
        .enumerate()
        .filter(|&(_, &blocks)| blocks >= shortfall)
        .min_by_key(|&(position, &blocks)| (blocks, position));
    let small: Vec<(usize, u32)> = offered
        .iter()
        .enumerate()
        .filter(|&(_, &blocks)| blocks > 0 && blocks < shortfall)
        .map(|(position, &blocks)| (position, blocks))
        .collect();
    let combination = combine(&small, shortfall, limit);
    let mut chosen = match (single, combination) {
        (Some((position, &blocks)), Some((total, _))) if u64::from(blocks) <= total => {
            vec![position]
        }
        (_, Some((_, positions))) => positions,
        (Some((position, _)), None) => vec![position],
        (None, None) => return None,
    };
    chosen.sort_unstable();
    Some(chosen)
}

/// The cheapest set of `small` volumes (none of which covers the shortfall alone) that does,
/// with its total, or `None` if even all of them do not.
fn combine(small: &[(usize, u32)], shortfall: u32, limit: usize) -> Option<(u64, Vec<usize>)> {
    let largest = small.iter().map(|&(_, blocks)| blocks).max()?;
    let sum: u64 = small.iter().map(|&(_, blocks)| u64::from(blocks)).sum();
    if sum < u64::from(shortfall) {
        return None;
    }
    // Any cover that is a whole volume heavier than the shortfall can drop that volume and
    // still cover, so the cheapest one is lighter than the shortfall plus its lightest volume.
    let reach = usize::try_from(u64::from(shortfall) + u64::from(largest) - 1).ok()?;
    let width = reach + 1;
    match small.len().checked_mul(width) {
        Some(cells) if cells <= limit => Some(exact(small, shortfall, reach)),
        _ => Some(greedy(small, shortfall)),
    }
}

/// Subset sums by 0/1 knapsack: `count[s]` is the fewest volumes that add up to exactly `s`
/// blocks, and `used[k][s]` records that volume `k` made it smaller.
fn exact(small: &[(usize, u32)], shortfall: u32, reach: usize) -> (u64, Vec<usize>) {
    let width = reach + 1;
    let mut count = vec![u32::MAX; width];
    count[0] = 0;
    let mut used = vec![false; small.len() * width];
    for (k, &(_, blocks)) in small.iter().enumerate() {
        let blocks = blocks as usize;
        for sum in (blocks..width).rev() {
            let before = count[sum - blocks];
            if before != u32::MAX && before + 1 < count[sum] {
                count[sum] = before + 1;
                used[k * width + sum] = true;
            }
        }
    }
    let total = (shortfall as usize..width)
        .find(|&sum| count[sum] != u32::MAX)
        .unwrap_or(reach);
    let mut chosen = Vec::new();
    let mut sum = total;
    for k in (0..small.len()).rev() {
        if used[k * width + sum] {
            chosen.push(small[k].0);
            sum -= small[k].1 as usize;
        }
    }
    (total as u64, chosen)
}

/// The heaviest volumes first until they cover, then each volume dropped, lightest first, that
/// the rest cover without. Not the cheapest cover, but one no volume can be taken out of.
fn greedy(small: &[(usize, u32)], shortfall: u32) -> (u64, Vec<usize>) {
    let mut order: Vec<(usize, u32)> = small.to_vec();
    order.sort_by_key(|&(position, blocks)| (std::cmp::Reverse(blocks), position));
    let mut total = 0u64;
    let mut chosen = Vec::new();
    for &(position, blocks) in &order {
        if total >= u64::from(shortfall) {
            break;
        }
        total += u64::from(blocks);
        chosen.push((position, blocks));
    }
    chosen.sort_by_key(|&(position, blocks)| (blocks, std::cmp::Reverse(position)));
    let mut kept = Vec::new();
    for &(position, blocks) in &chosen {
        if total - u64::from(blocks) >= u64::from(shortfall) {
            total -= u64::from(blocks);
        } else {
            kept.push(position);
        }
    }
    (total, kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The ladder par2 writes: volumes of 1, 2, 4 and 8 blocks.
    const LADDER: [u32; 4] = [1, 2, 4, 8];

    fn total(offered: &[u32], chosen: &[usize]) -> u64 {
        chosen.iter().map(|&i| u64::from(offered[i])).sum()
    }

    #[test]
    fn nothing_is_fetched_when_nothing_is_short() {
        assert_eq!(cheapest_cover(&LADDER, 0), Some(vec![]));
        assert_eq!(cheapest_cover(&[], 0), Some(vec![]));
    }

    #[test]
    fn a_post_without_enough_blocks_offers_no_cover() {
        assert_eq!(cheapest_cover(&LADDER, 16), None);
        assert_eq!(cheapest_cover(&[], 1), None);
        assert_eq!(cheapest_cover(&[0, 0], 1), None);
    }

    #[test]
    fn the_whole_post_is_a_cover_when_it_just_fits() {
        assert_eq!(cheapest_cover(&LADDER, 15), Some(vec![0, 1, 2, 3]));
    }

    #[test]
    fn the_cheapest_cover_of_the_ladder_follows_the_binary_digits() {
        let cases: [(u32, &[usize]); 8] = [
            (1, &[0]),
            (2, &[1]),
            (3, &[0, 1]),
            (4, &[2]),
            (5, &[0, 2]),
            (6, &[1, 2]),
            (7, &[0, 1, 2]),
            (8, &[3]),
        ];
        for (shortfall, want) in cases {
            assert_eq!(
                cheapest_cover(&LADDER, shortfall).as_deref(),
                Some(want),
                "shortfall {shortfall}"
            );
        }
    }

    #[test]
    fn two_volumes_that_add_up_beat_a_larger_one_that_overshoots() {
        let offered = [2, 4, 5];
        assert_eq!(cheapest_cover(&offered, 7), Some(vec![0, 2]));
        assert_eq!(cheapest_cover(&offered, 6), Some(vec![0, 1]));
        assert_eq!(cheapest_cover(&offered, 3), Some(vec![1]));
    }

    #[test]
    fn a_tie_in_blocks_goes_to_the_fewer_volumes_and_then_the_earlier() {
        assert_eq!(cheapest_cover(&[1, 2, 3], 3), Some(vec![2]));
        assert_eq!(cheapest_cover(&[3, 3], 3), Some(vec![0]));
        assert_eq!(cheapest_cover(&[4, 1, 3, 4], 4), Some(vec![0]));
    }

    #[test]
    fn empty_volumes_are_never_chosen() {
        assert_eq!(cheapest_cover(&[0, 3, 0], 2), Some(vec![1]));
    }

    #[test]
    fn counts_near_the_top_of_u32_do_not_overflow() {
        let offered = [u32::MAX, u32::MAX, 1];
        assert_eq!(cheapest_cover(&offered, u32::MAX), Some(vec![0]));
        assert_eq!(cheapest_cover(&offered, 1), Some(vec![2]));
        let big = [u32::MAX - 1, 2];
        assert_eq!(cheapest_cover(&big, u32::MAX), Some(vec![0, 1]));
    }

    #[test]
    fn a_post_too_big_for_the_exact_search_still_gets_a_cover_nothing_can_be_cut_from() {
        let offered: Vec<u32> = (1..=40).collect();
        for shortfall in [1, 7, 100, 400, 820] {
            let chosen = cover_within(&offered, shortfall, 0).unwrap();
            let sum = total(&offered, &chosen);
            assert!(sum >= u64::from(shortfall), "shortfall {shortfall}");
            for &dropped in &chosen {
                let rest = sum - u64::from(offered[dropped]);
                assert!(rest < u64::from(shortfall), "shortfall {shortfall}");
            }
        }
    }

    fn brute_force(offered: &[u32], shortfall: u32) -> Option<(u64, usize)> {
        (0u32..1 << offered.len())
            .filter_map(|mask| {
                let chosen: Vec<usize> =
                    (0..offered.len()).filter(|i| mask >> i & 1 == 1).collect();
                let sum = total(offered, &chosen);
                (sum >= u64::from(shortfall)).then_some((sum, chosen.len()))
            })
            .min()
    }

    proptest! {
        #[test]
        fn the_cover_is_the_cheapest_there_is(
            offered in proptest::collection::vec(0u32..14, 0..11),
            shortfall in 0u32..50,
        ) {
            let got = cheapest_cover(&offered, shortfall);
            let want = brute_force(&offered, shortfall);
            match (got, want) {
                (None, None) => {}
                (Some(chosen), Some((sum, count))) => {
                    prop_assert_eq!(total(&offered, &chosen), sum);
                    prop_assert_eq!(chosen.len(), count);
                    prop_assert!(chosen.windows(2).all(|pair| pair[0] < pair[1]));
                }
                (got, want) => prop_assert!(false, "{:?} against {:?}", got, want),
            }
        }
    }
}
