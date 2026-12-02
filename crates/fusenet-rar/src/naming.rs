use std::collections::BTreeMap;

/// Position of a volume within its set: the scheme's letter class, then its number.
type Rank = (u32, u64);

/// Groups file names into candidate volume sets by naming scheme and puts each set in volume
/// order.
///
/// Two schemes are recognised, both case-insensitively: `base.partNN.rar` (the number may have
/// any width) and `base.rar` followed by `base.r00`, `base.r01`, and on through `base.s00` and
/// the letters after it. Names that match neither scheme are left out. The result only suggests
/// which files belong together: [`VolumeSet::new`](crate::VolumeSet::new) takes the real order
/// and membership from the archive headers, because posters obfuscate names.
///
/// Sets come back sorted by their base name, so the output does not depend on the input order.
pub fn group_volume_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<Vec<&'a str>> {
    let mut sets: BTreeMap<String, Vec<(Rank, &'a str)>> = BTreeMap::new();
    for name in names {
        if let Some((key, rank)) = classify(name) {
            sets.entry(key).or_default().push((rank, name));
        }
    }
    sets.into_values()
        .map(|mut set| {
            set.sort();
            set.into_iter().map(|(_, name)| name).collect()
        })
        .collect()
}

/// The set key and the position within the set.
fn classify(name: &str) -> Option<(String, Rank)> {
    let lower = name.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".rar") {
        if let Some((base, digits)) = stem.rsplit_once(".part")
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            let number = digits.parse::<u64>().unwrap_or(u64::MAX);
            return Some((format!("{base}.part#"), (0, number)));
        }
        return Some((stem.to_owned(), (0, 0)));
    }
    let (stem, ext) = lower.rsplit_once('.')?;
    let (letter, digits) = ext.split_at_checked(1)?;
    let letter = letter.bytes().next()?;
    if !(b'r'..=b'z').contains(&letter)
        || digits.len() < 2
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let number = digits.parse::<u64>().unwrap_or(u64::MAX);
    Some((stem.to_owned(), (u32::from(letter - b'r') + 1, number)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_scheme_sorts_numerically() {
        let names = ["x.part10.rar", "x.part2.rar", "x.part1.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["x.part1.rar", "x.part2.rar", "x.part10.rar"]]
        );
    }

    #[test]
    fn part_scheme_with_zero_padding_and_mixed_widths() {
        let names = ["x.part001.rar", "x.part010.rar", "x.part002.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["x.part001.rar", "x.part002.rar", "x.part010.rar"]]
        );
    }

    #[test]
    fn old_scheme_puts_rar_first_then_r_then_s() {
        let names = ["x.s00", "x.r01", "x.rar", "x.r99", "x.r00"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["x.rar", "x.r00", "x.r01", "x.r99", "x.s00"]]
        );
    }

    #[test]
    fn old_scheme_three_digit_volumes_sort_after_two_digit() {
        let names = ["x.r100", "x.r99", "x.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["x.rar", "x.r99", "x.r100"]]
        );
    }

    #[test]
    fn matching_ignores_case_and_keeps_original_spelling() {
        let names = ["Show.PART2.RAR", "Show.Part1.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["Show.Part1.rar", "Show.PART2.RAR"]]
        );
    }

    #[test]
    fn separate_sets_stay_separate_and_come_out_sorted() {
        let names = ["b.part1.rar", "a.rar", "a.r00", "b.part2.rar", "c.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![
                vec!["a.rar", "a.r00"],
                vec!["b.part1.rar", "b.part2.rar"],
                vec!["c.rar"],
            ]
        );
    }

    #[test]
    fn part_and_old_scheme_with_same_base_are_different_sets() {
        let names = ["x.rar", "x.part1.rar"];
        let sets = group_volume_names(names);
        assert_eq!(sets.len(), 2);
    }

    #[test]
    fn unrelated_names_are_ignored() {
        let names = [
            "readme.txt",
            "x.par2",
            "x.nfo",
            "x.r0",
            "x.r",
            "x.part.rar.txt",
            "x.7z",
        ];
        assert_eq!(group_volume_names(names), Vec::<Vec<&str>>::new());
    }

    #[test]
    fn dotted_base_names_work() {
        let names = ["My.Show.S01E01.part2.rar", "My.Show.S01E01.part1.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["My.Show.S01E01.part1.rar", "My.Show.S01E01.part2.rar"]]
        );
    }

    #[test]
    fn part_without_digits_is_an_ordinary_rar() {
        let names = ["x.part.rar"];
        assert_eq!(group_volume_names(names), vec![vec!["x.part.rar"]]);
    }

    #[test]
    fn huge_part_numbers_do_not_panic() {
        let names = ["x.part99999999999999999999999.rar", "x.part1.rar"];
        assert_eq!(
            group_volume_names(names),
            vec![vec!["x.part1.rar", "x.part99999999999999999999999.rar"]]
        );
    }

    #[test]
    fn non_ascii_names_do_not_panic() {
        let names = ["é.rar", "日本.r00", "x.é00", "x.ré"];
        let sets = group_volume_names(names);
        assert_eq!(sets, vec![vec!["é.rar"], vec!["日本.r00"]]);
    }

    #[test]
    fn empty_input_gives_no_sets() {
        assert!(group_volume_names(std::iter::empty()).is_empty());
    }
}
