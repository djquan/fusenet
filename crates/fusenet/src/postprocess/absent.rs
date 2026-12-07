//! What became of the files of a post that the download got nothing of.
//!
//! Once repair is done, each absent file is in exactly one of three states:
//!
//! ```text
//!   absent file ──▶ repair made a file in its place? ──yes──▶ rebuilt: fine
//!                   (one of its name, or else one that
//!                   names left over and it could hold)
//!                      │ no
//!                      ▼
//!                   its name says PAR2? ───────────────yes──▶ a PAR2 file: costs only its
//!                      │ no                                    recovery blocks, which repair
//!                      ▼                                       planning counts
//!                   its name says nothing, a set is
//!                   loaded, and no file of the post
//!                   names itself PAR2? ────────────────yes──▶ likely a PAR2 file: reported,
//!                      │ no                                    since it may be payload the set
//!                      ▼                                       does not cover
//!                   missing payload: the job is incomplete
//! ```

use std::collections::HashMap;
use std::num::NonZeroU64;

use fusenet_nzb::FileKind;

use super::par2::par2_file_name;

/// What a file's name says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameSays {
    Par2,
    Payload,
    /// The file has no name, or one without an extension, as an obfuscated post names every
    /// file. It may be PAR2 data or payload.
    Nothing,
}

impl NameSays {
    pub(crate) fn of(name: Option<&str>) -> Self {
        match fusenet_nzb::classify(name) {
            FileKind::Par2Index | FileKind::Par2Volume { .. } => Self::Par2,
            FileKind::Payload if name.is_some_and(|name| name.contains('.')) => Self::Payload,
            FileKind::Payload => Self::Nothing,
        }
    }
}

/// A file of the post that the download got nothing of.
#[derive(Debug, Clone)]
pub(crate) struct AbsentFile {
    /// The name the NZB's subject suggests, if it suggests one.
    pub(crate) name: Option<String>,
    /// Segments it lacks.
    pub(crate) segments: u32,
    /// Its size as the NZB lists it, in encoded bytes, when the subject's segment total says
    /// how many articles the file has, the NZB lists each of them, and it gives the size of
    /// every one. The file is no larger.
    pub(crate) bytes: Option<NonZeroU64>,
}

impl AbsentFile {
    /// Whether the file could be one of `length` bytes. yEnc only grows a file, so one the NZB
    /// lists at fewer bytes is not it.
    fn could_hold(&self, length: u64) -> bool {
        self.bytes.is_none_or(|bytes| bytes.get() >= length)
    }
}

/// A file repair made, under the name and of the length its PAR2 set gives.
#[derive(Debug, Clone, Copy)]
pub(super) struct Made<'a> {
    pub(super) name: &'a str,
    pub(super) length: u64,
}

/// The absent files that are neither rebuilt nor named as PAR2 files.
#[derive(Debug, Default)]
pub(super) struct Unrebuilt<'a> {
    /// Segments of the files that are missing payload.
    pub(super) missing: u32,
    /// The files whose names give no clue in a post that hides its PAR2 files' names, while
    /// every file the set describes is whole. They were likely PAR2 files.
    pub(super) unexplained: Vec<&'a AbsentFile>,
}

/// The `absent` files that are not rebuilt and do not name themselves PAR2 files, sorted by the
/// states in the module's diagram.
///
/// `made` holds the files repair made, `others` the names of the post's other files, held or
/// skipped, and `set_loaded` says whether a recovery set was found. An absent file is paired
/// with a made one by name first: the last path component, named as it would be on disk,
/// ignoring ASCII case. Each made file pairs with one absent file, and of made files that share
/// a name the longest pairs first, leaving the shorter, which more absent files could hold. The
/// made files left over pair with the absent files left over that [`stand_ins`] picks.
pub(super) fn unrebuilt<'a, 'b>(
    absent: &'a [AbsentFile],
    made: &[Made<'_>],
    others: impl IntoIterator<Item = Option<&'b str>>,
    set_loaded: bool,
) -> Unrebuilt<'a> {
    let says = |file: &AbsentFile| NameSays::of(file.name.as_deref());
    let mut lengths = Vec::new();
    let mut by_name: HashMap<String, Vec<u64>> = HashMap::new();
    for made in made {
        match par2_file_name(made.name) {
            Some(name) => by_name
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(made.length),
            None => lengths.push(made.length),
        }
    }
    for lengths in by_name.values_mut() {
        lengths.sort_unstable();
    }
    let mut unpaired = Vec::new();
    for file in absent.iter().filter(|file| says(file) != NameSays::Par2) {
        let paired = file
            .name
            .as_deref()
            .and_then(par2_file_name)
            .and_then(|name| by_name.get_mut(&name.to_ascii_lowercase())?.pop());
        if paired.is_none() {
            unpaired.push(file);
        }
    }
    unpaired.sort_by_key(|file| says(file) != NameSays::Nothing);
    lengths.extend(by_name.into_values().flatten());
    let rebuilt = stand_ins(&unpaired, &lengths);

    let hidden = set_loaded
        && absent.iter().all(|file| says(file) != NameSays::Par2)
        && others
            .into_iter()
            .all(|name| NameSays::of(name) != NameSays::Par2);
    let mut unrebuilt = Unrebuilt::default();
    for (file, _) in unpaired
        .into_iter()
        .zip(rebuilt)
        .filter(|&(_, rebuilt)| !rebuilt)
    {
        if hidden && says(file) == NameSays::Nothing {
            unrebuilt.unexplained.push(file);
        } else {
            unrebuilt.missing = unrebuilt.missing.saturating_add(file.segments);
        }
    }
    unrebuilt
}

/// Which of the `absent` files stand in for the files of `lengths` bytes that repair made and
/// names could not pair. Each made file stands in for one absent file that could hold it, and
/// as many as can do. An empty made file stands in only for a file whose name says nothing: a
/// post may carry an empty file, but an absent file named as other payload is not it, and an
/// empty file costs no article to rebuild, so the set may describe one the post never carried.
///
/// The empty made files go first, each to a file whose name says nothing, those that could hold
/// the fewest other made files before the rest, in NZB order among equals. A pairing that gives
/// an empty file to one that could hold more can trade: the file that could hold fewer takes the
/// empty file, and the other takes the slot the first held, which it could hold too. So this
/// choice pairs no fewer.
///
/// Of the pairings of the other made files that pair the most, the one chosen pairs the earliest
/// absent files, so the caller puts first the files whose names say nothing: a file whose name
/// says payload that no made file carries is the least likely stand-in. An absent file that
/// could hold a made file could hold every smaller one, so these made files, smallest first,
/// are slots, and each absent file in turn takes the last free slot it could hold:
///
/// ```text
///   made, smallest first     absent, in order    could hold    takes
///   1  gamma.txt  30 KB      0b1c2d     any size  1 and 2       2
///   2  beta.bin   70 KB      0a1b2c     2 KB      neither       nothing
///                            gamma.nfo  31 KB     1             1
/// ```
///
/// Taking the last free slot leaves the earlier ones to files that could hold only those. A file
/// that finds no free slot could hold only taken ones. Let t be the end of the run of taken slots
/// that starts at slot 1 and covers the last slot the file could hold. Each file that took one of
/// slots 1 to t could hold none past t, or it would have taken slot t + 1, which is still free.
/// So those t files and this one could hold only t slots between them, and no pairing pairs them
/// all: a file goes without exactly when it and the files chosen before it cannot all be paired.
fn stand_ins(absent: &[&AbsentFile], lengths: &[u64]) -> Vec<bool> {
    let mut lengths = lengths.to_vec();
    lengths.sort_unstable();
    let empty = lengths.partition_point(|&length| length == 0);
    let lengths = &lengths[empty..];
    let holds = |file: &AbsentFile| lengths.partition_point(|&length| file.could_hold(length));

    let mut rebuilt = vec![false; absent.len()];
    let mut nameless: Vec<usize> = (0..absent.len())
        .filter(|&at| NameSays::of(absent[at].name.as_deref()) == NameSays::Nothing)
        .collect();
    nameless.sort_by_key(|&at| holds(absent[at]));
    for &at in nameless.iter().take(empty) {
        rebuilt[at] = true;
    }

    // Slots are numbered from 1; `free[slot]` leads, link by link, to the last free slot at or
    // before it, or to 0 when there is none.
    let mut free: Vec<usize> = (0..=lengths.len()).collect();
    for (file, rebuilt) in absent.iter().zip(&mut rebuilt) {
        if *rebuilt {
            continue;
        }
        let slot = last_free(&mut free, holds(file));
        if slot != 0 {
            free[slot] = slot - 1;
            *rebuilt = true;
        }
    }
    rebuilt
}

/// The last free slot at or before `slot`, shortening the links it follows.
fn last_free(free: &mut [usize], slot: usize) -> usize {
    let mut found = slot;
    while free[found] != found {
        found = free[found];
    }
    let mut at = slot;
    while free[at] != found {
        at = std::mem::replace(&mut free[at], found);
    }
    found
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use proptest::prelude::*;

    use super::*;

    fn lost(name: &str, segments: u32) -> AbsentFile {
        AbsentFile {
            name: Some(name.to_owned()),
            segments,
            bytes: None,
        }
    }

    fn listed(name: &str, segments: u32, bytes: u64) -> AbsentFile {
        AbsentFile {
            bytes: NonZeroU64::new(bytes),
            ..lost(name, segments)
        }
    }

    /// Files repair made under these names, of one byte each.
    fn made(names: &[&'static str]) -> Vec<Made<'static>> {
        names.iter().map(|&name| Made { name, length: 1 }).collect()
    }

    fn named(names: &[&'static str]) -> Vec<Option<&'static str>> {
        names.iter().map(|name| Some(*name)).collect()
    }

    #[test]
    fn a_file_made_under_a_set_name_with_a_directory_pairs_with_its_last_component() {
        let absent = [lost("extra.nfo", 2), lost("Beta.bin", 9)];
        let others = named(&["alpha.bin", "post.par2"]);
        for name in ["CD1/beta.bin", "CD1\\BETA.BIN", "beta.bin"] {
            let left = unrebuilt(&absent, &made(&[name]), others.clone(), true);
            assert_eq!(left.missing, 2, "{name}: only extra.nfo is missing");
            assert!(left.unexplained.is_empty());
        }
    }

    #[test]
    fn a_made_file_pairs_with_one_absent_file_only() {
        let absent = [lost("beta.bin", 9), lost("beta.bin", 5), lost("0a1b2c", 1)];
        let left = unrebuilt(&absent, &made(&["beta.bin"]), named(&["post.par2"]), true);
        assert_eq!(left.missing, 5 + 1);
    }

    #[test]
    fn of_made_files_that_share_a_name_the_lost_file_of_that_name_takes_the_longest_in_any_order() {
        let short = Made {
            name: "CD1/beta.bin",
            length: 10,
        };
        let long = Made {
            name: "CD2/beta.bin",
            length: 70_000,
        };
        let absent = [lost("beta.bin", 9), listed("0a1b2c", 1, 20)];
        for made in [[short, long], [long, short]] {
            let left = unrebuilt(&absent, &made, named(&["3c4d5e"]), true);
            assert_eq!(left.missing, 0, "{made:?}");
            assert!(
                left.unexplained.is_empty(),
                "{made:?}: the short one is left over for 0a1b2c"
            );
        }
    }

    #[test]
    fn absent_files_that_nothing_tells_apart_stand_in_for_made_files_in_nzb_order() {
        let absent = [lost("0a1b2c", 3), lost("0d0e0f", 4), lost("101112", 5)];
        let left = unrebuilt(
            &absent,
            &made(&["beta.bin", "gamma.txt"]),
            named(&["3c4d5e"]),
            true,
        );
        assert_eq!(left.missing, 0);
        let unexplained: Vec<u32> = left.unexplained.iter().map(|file| file.segments).collect();
        assert_eq!(
            unexplained,
            [5],
            "the post hides its PAR2 names, so the last is unexplained"
        );
    }

    #[test]
    fn a_par2_file_is_never_paired_and_never_missing() {
        let absent = [
            lost("post.PAR2", 1),
            lost("post.vol00+1.par2", 2),
            lost("b.bin", 3),
        ];
        let left = unrebuilt(&absent, &made(&["b.bin"]), named(&["a.bin"]), true);
        assert_eq!(left.missing, 0);
        let left = unrebuilt(&absent, &[], named(&["a.bin"]), false);
        assert_eq!(left.missing, 3, "without a set, b.bin alone is missing");
    }

    #[test]
    fn a_name_that_says_nothing_is_unexplained_only_with_a_set_in_a_post_that_hides_par2_names() {
        let absent = [
            lost("0a1b2c", 2),
            AbsentFile {
                name: None,
                segments: 3,
                bytes: None,
            },
        ];
        let hidden = named(&["3c4d5e", "6f7081"]);
        let left = unrebuilt(&absent, &[], hidden.clone(), true);
        assert_eq!(left.missing, 0);
        assert_eq!(left.unexplained.len(), 2);

        assert_eq!(unrebuilt(&absent, &[], hidden, false).missing, 5, "no set");
        assert_eq!(
            unrebuilt(&absent, &[], named(&["3c4d5e", "post.vol00+1.par2"]), true).missing,
            5,
            "a held or skipped file names itself PAR2"
        );
        let with_named_par2 = [lost("0a1b2c", 2), lost("post.par2", 1)];
        assert_eq!(
            unrebuilt(&with_named_par2, &[], named(&["3c4d5e"]), true).missing,
            2,
            "an absent file names itself PAR2"
        );
    }

    #[test]
    fn a_name_with_an_extension_is_missing_payload_even_in_a_post_that_hides_par2_names() {
        let absent = [lost("extra.nfo", 2)];
        assert_eq!(unrebuilt(&absent, &[], named(&["3c4d5e"]), true).missing, 2);
    }

    #[test]
    fn a_file_whose_name_says_nothing_stands_in_before_one_whose_name_says_payload() {
        let hidden = named(&["3c4d5e"]);
        for absent in [
            [lost("extra.nfo", 2), lost("0a1b2c", 9)],
            [lost("0a1b2c", 9), lost("extra.nfo", 2)],
        ] {
            let left = unrebuilt(&absent, &made(&["beta.bin"]), hidden.clone(), true);
            assert_eq!(left.missing, 2, "{absent:?}");
            assert!(left.unexplained.is_empty(), "{absent:?}");
        }
    }

    #[test]
    fn a_file_the_nzb_lists_at_fewer_bytes_than_a_made_file_does_not_stand_in_for_it() {
        let beta = [Made {
            name: "beta.bin",
            length: 70_000,
        }];
        let hidden = named(&["3c4d5e"]);
        let absent = [listed("0a1b2c", 1, 69_999), lost("beta.mkv", 9)];
        let left = unrebuilt(&absent, &beta, hidden.clone(), true);
        assert_eq!(left.missing, 0, "beta.mkv was beta.bin");
        let unexplained: Vec<u32> = left.unexplained.iter().map(|file| file.segments).collect();
        assert_eq!(unexplained, [1]);

        let absent = [listed("0a1b2c", 1, 70_000), lost("beta.mkv", 9)];
        let left = unrebuilt(&absent, &beta, hidden.clone(), true);
        assert_eq!(
            left.missing, 9,
            "0a1b2c could hold beta.bin, and its name says nothing"
        );

        let absent = [listed("0a1b2c", 1, 100), listed("beta.mkv", 9, 100)];
        let left = unrebuilt(&absent, &beta, hidden, true);
        assert_eq!(
            left.missing, 9,
            "neither could hold beta.bin, so it excuses neither"
        );
        assert_eq!(left.unexplained.len(), 1);
    }

    #[test]
    fn an_empty_made_file_pairs_by_name_and_stands_in_only_for_a_file_whose_name_says_nothing() {
        let empty = [Made {
            name: "empty.txt",
            length: 0,
        }];
        let hidden = named(&["3c4d5e"]);
        let named_payload = [lost("extra.nfo", 2)];
        let left = unrebuilt(&named_payload, &empty, hidden.clone(), true);
        assert_eq!(left.missing, 2, "extra.nfo was not the empty file");

        let same_name = [lost("EMPTY.TXT", 2)];
        let left = unrebuilt(&same_name, &empty, hidden.clone(), true);
        assert_eq!(left.missing, 0);

        let nameless = [lost("0a1b2c", 3)];
        let left = unrebuilt(&nameless, &empty, hidden.clone(), true);
        assert_eq!(left.missing, 0);
        assert!(left.unexplained.is_empty());

        let nameless = [lost("0a1b2c", 3)];
        let left = unrebuilt(&nameless, &empty, named(&["post.par2"]), true);
        assert_eq!(left.missing, 0, "a post that names its PAR2 files too");
    }

    #[test]
    fn an_empty_made_file_goes_to_the_nameless_file_that_could_hold_the_fewest_others() {
        let made = [
            Made {
                name: "empty.txt",
                length: 0,
            },
            Made {
                name: "beta.bin",
                length: 70_000,
            },
        ];
        let hidden = named(&["3c4d5e"]);
        let absent = [lost("0a1b2c", 9), listed("0d0e0f", 1, 120)];
        let left = unrebuilt(&absent, &made, hidden.clone(), true);
        assert!(
            left.unexplained.is_empty(),
            "0d0e0f could hold only the empty file, so 0a1b2c takes beta.bin"
        );

        let absent = [lost("0a1b2c", 1), lost("beta.mkv", 9)];
        let left = unrebuilt(&absent, &made, hidden, true);
        assert_eq!(
            left.missing, 0,
            "beta.mkv takes beta.bin, 0a1b2c the empty file"
        );
        assert!(left.unexplained.is_empty());
    }

    #[test]
    fn a_made_file_gives_way_to_one_that_only_it_can_stand_in_for() {
        let made = [
            Made {
                name: "gamma.txt",
                length: 30_000,
            },
            Made {
                name: "beta.bin",
                length: 70_000,
            },
        ];
        let absent = [listed("0b1c2d", 9, 72_000), listed("gamma.nfo", 4, 31_000)];
        let left = unrebuilt(&absent, &made, named(&["post.par2"]), true);
        assert_eq!(
            left.missing, 0,
            "0b1c2d first took gamma.txt, then moved to beta.bin for gamma.nfo"
        );

        let absent = [
            listed("0b1c2d", 9, 72_000),
            listed("extra.nfo", 2, 29_999),
            lost("0d0e0f", 4),
        ];
        let left = unrebuilt(&absent, &made, named(&["post.par2"]), true);
        assert_eq!(left.missing, 2, "extra.nfo is too small for either");
    }

    #[test]
    fn fifty_thousand_files_pair_by_name_and_twenty_thousand_by_size_at_once_on_a_small_stack() {
        let absent: Vec<AbsentFile> = (0..50_000)
            .map(|n| lost(&format!("m{n}.bin"), 1))
            .chain((0..20_000).map(|n| lost(&format!("{n:06x}"), 1)))
            .collect();
        let names: Vec<String> = (0..50_000)
            .rev()
            .map(|n| format!("CD1/M{n}.BIN"))
            .chain((0..10_000).map(|n| format!("x{n}.bin")))
            .collect();
        let worker = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                let made: Vec<Made<'_>> = names
                    .iter()
                    .enumerate()
                    .map(|(n, name)| Made {
                        name,
                        length: n as u64 + 1,
                    })
                    .collect();
                let start = Instant::now();
                let left = unrebuilt(&absent, &made, named(&["3c4d5e"]), true);
                let unexplained: Vec<String> = left
                    .unexplained
                    .iter()
                    .map(|file| file.name.clone().unwrap())
                    .collect();
                (start.elapsed(), left.missing, unexplained)
            })
            .unwrap();
        let (took, missing, unexplained) = worker.join().unwrap();
        // timing: idle this takes 0.26 s in a debug build; pairing by scanning every made file
        // for each lost one compares 3 billion names. 10 s leaves a slow machine 38 times over.
        assert!(took < Duration::from_secs(10), "took {took:?}");
        assert_eq!(missing, 0);
        let last: Vec<String> = (10_000..20_000).map(|n| format!("{n:06x}")).collect();
        assert_eq!(
            unexplained, last,
            "the m files paired by name, and the first 10,000 hex files in NZB order stand in"
        );
    }

    /// The stand-ins by definition: of the sets of absent files that can each be paired with a
    /// different made file they could be, the largest, and of those, the one that keeps the
    /// earliest files, tried over every set and every pairing. A file could be an empty made file
    /// only when its name says nothing.
    fn stand_ins_by_search(absent: &[&AbsentFile], lengths: &[u64]) -> Vec<bool> {
        fn pairs(set: &[&AbsentFile], lengths: &[u64], taken: &mut Vec<bool>) -> bool {
            let Some((file, rest)) = set.split_first() else {
                return true;
            };
            let could_be = |length: u64| {
                file.could_hold(length)
                    && (length > 0 || NameSays::of(file.name.as_deref()) == NameSays::Nothing)
            };
            (0..lengths.len()).any(|made| {
                if taken[made] || !could_be(lengths[made]) {
                    return false;
                }
                taken[made] = true;
                let paired = pairs(rest, lengths, taken);
                taken[made] = false;
                paired
            })
        }

        (0u32..1 << absent.len())
            .map(|mask| {
                (0..absent.len())
                    .map(|file| mask >> file & 1 == 1)
                    .collect::<Vec<bool>>()
            })
            .filter(|chosen| {
                let set: Vec<&AbsentFile> = absent
                    .iter()
                    .zip(chosen)
                    .filter_map(|(file, &chosen)| chosen.then_some(*file))
                    .collect();
                pairs(&set, lengths, &mut vec![false; lengths.len()])
            })
            .max_by(|a, b| {
                let size = |chosen: &[bool]| chosen.iter().filter(|&&chosen| chosen).count();
                size(a).cmp(&size(b)).then_with(|| a.cmp(b))
            })
            .unwrap()
    }

    proptest! {
        #[test]
        fn the_stand_ins_are_the_most_and_the_earliest_files_that_can_be_paired(
            bytes in proptest::collection::vec(proptest::option::of(1u64..10), 0..8),
            lengths in proptest::collection::vec(1u64..10, 0..8),
        ) {
            let absent: Vec<AbsentFile> = bytes
                .iter()
                .map(|&bytes| AbsentFile {
                    name: None,
                    segments: 1,
                    bytes: bytes.and_then(NonZeroU64::new),
                })
                .collect();
            let absent: Vec<&AbsentFile> = absent.iter().collect();
            prop_assert_eq!(
                stand_ins(&absent, &lengths),
                stand_ins_by_search(&absent, &lengths)
            );
        }

        #[test]
        fn empty_made_files_pair_as_many_files_as_any_pairing_does(
            files in proptest::collection::vec(
                (any::<bool>(), proptest::option::of(1u64..10)),
                0..8,
            ),
            lengths in proptest::collection::vec(0u64..10, 0..8),
        ) {
            let absent: Vec<AbsentFile> = files
                .iter()
                .map(|&(nameless, bytes)| AbsentFile {
                    name: (!nameless).then(|| "extra.nfo".to_owned()),
                    segments: 1,
                    bytes: bytes.and_then(NonZeroU64::new),
                })
                .collect();
            let absent: Vec<&AbsentFile> = absent.iter().collect();
            let count = |rebuilt: Vec<bool>| rebuilt.into_iter().filter(|&rebuilt| rebuilt).count();
            prop_assert_eq!(
                count(stand_ins(&absent, &lengths)),
                count(stand_ins_by_search(&absent, &lengths))
            );
        }
    }
}
