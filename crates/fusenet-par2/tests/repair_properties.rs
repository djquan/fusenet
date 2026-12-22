//! Property test: random files, a random slice size, random damage, and repair must restore the
//! original bytes exactly whenever the recovery blocks suffice, and must refuse with the exact
//! counts when they do not.
//!
//! Recovery data comes from the independent encoder in `support::encoder`, which the fixtures
//! check byte for byte against what `par2` writes. Damage lands on real files in a temp
//! directory and the damage report comes from the crate's own verification.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::fs;

use fusenet_par2::{FileState, RepairError, RepairOptions};
use proptest::prelude::*;
use support::bytes;
use support::storage::World;

#[derive(Debug, Clone)]
enum Damage {
    /// One slice, picked over the whole set: its bytes flipped, zeroed or overwritten.
    Slice {
        pick: usize,
        mode: u8,
        at: usize,
    },
    Delete {
        file: usize,
    },
    Truncate {
        file: usize,
        keep: usize,
    },
    Append {
        file: usize,
        n: usize,
    },
}

fn damage() -> impl Strategy<Value = Damage> {
    prop_oneof![
        24 => (any::<usize>(), 0..3u8, any::<usize>())
            .prop_map(|(pick, mode, at)| Damage::Slice { pick, mode, at }),
        1 => any::<usize>().prop_map(|file| Damage::Delete { file }),
        1 => (any::<usize>(), any::<usize>()).prop_map(|(file, keep)| Damage::Truncate { file, keep }),
        2 => (any::<usize>(), 1..40usize).prop_map(|(file, n)| Damage::Append { file, n }),
    ]
}

/// Consecutive exponents from anywhere, or a scattered set. Consecutive ones can never be
/// singular; scattered ones can, rarely.
fn exponents() -> impl Strategy<Value = (Vec<u32>, bool)> {
    prop_oneof![
        (0..65_000u32, 2..13u32).prop_map(|(first, n)| ((first..first + n).collect(), true)),
        prop::collection::btree_set(0..65_535u32, 2..13)
            .prop_map(|s| (s.into_iter().collect::<Vec<_>>(), false)),
    ]
}

fn options() -> impl Strategy<Value = RepairOptions> {
    prop_oneof![
        Just(RepairOptions::default()),
        (1..40usize).prop_map(|words| RepairOptions {
            chunk_size: words * 4,
            memory_limit: usize::MAX,
            ..RepairOptions::default()
        }),
        (200..4000usize).prop_map(|memory| RepairOptions {
            chunk_size: 1 << 20,
            memory_limit: memory,
            ..RepairOptions::default()
        }),
    ]
}

/// Damages slice `global` of the set (counted in Main order) in the way `mode` says. Returns
/// false if the file is gone or the slice does not exist.
fn damage_slice(world: &World, slice_size: usize, global: usize, mode: u8, at: usize) -> bool {
    let mut left = global;
    for f in &world.built.files {
        let slices = f.data.len().div_ceil(slice_size);
        if left >= slices {
            left -= slices;
            continue;
        }
        let path = world.path(&f.name);
        let Ok(mut data) = fs::read(&path) else {
            return false;
        };
        let start = left * slice_size;
        let end = (start + slice_size).min(data.len());
        if start >= end {
            return false;
        }
        match mode {
            0 => data[start + at % (end - start)] ^= 0x01,
            1 => data[start..end].fill(0),
            _ => {
                let first = data[start];
                data[start..end].copy_from_slice(&bytes(!(at as u64), end - start));
                if data[start] == first {
                    data[start] ^= 0x80;
                }
            }
        }
        fs::write(path, data).unwrap();
        return true;
    }
    false
}

fn total_slices(world: &World, slice_size: usize) -> usize {
    world
        .built
        .files
        .iter()
        .map(|f| f.data.len().div_ceil(slice_size))
        .sum()
}

fn apply(world: &World, slice_size: usize, edits: &[Damage]) {
    let total = total_slices(world, slice_size);
    let names: Vec<&String> = world.built.files.iter().map(|f| &f.name).collect();
    for edit in edits {
        match edit {
            Damage::Slice { pick, mode, at } if total > 0 => {
                damage_slice(world, slice_size, pick % total, *mode, *at);
            }
            Damage::Delete { file } => {
                let _ = fs::remove_file(world.path(names[file % names.len()]));
            }
            Damage::Truncate { file, keep } => {
                let path = world.path(names[file % names.len()]);
                if let Ok(data) = fs::read(&path) {
                    fs::write(path, &data[..keep % (data.len() + 1)]).unwrap();
                }
            }
            Damage::Append { file, n } => {
                let path = world.path(names[file % names.len()]);
                if let Ok(mut data) = fs::read(&path) {
                    data.extend(std::iter::repeat_n(0xEE, *n));
                    fs::write(path, data).unwrap();
                }
            }
            Damage::Slice { .. } => {}
        }
    }
}

fn named_files(sizes: &[usize], seed: u64) -> (Vec<String>, Vec<Vec<u8>>) {
    let names = (0..sizes.len())
        .map(|i| {
            if i % 2 == 1 {
                format!("dir/f{i}.bin")
            } else {
                format!("f{i}.bin")
            }
        })
        .collect();
    let data = sizes
        .iter()
        .enumerate()
        .map(|(i, n)| bytes(seed.wrapping_add(i as u64), *n))
        .collect();
    (names, data)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn random_damage_is_repaired_exactly_or_refused_with_exact_counts(
        first in 1..2200usize,
        others in prop::collection::vec(0..2200usize, 0..3),
        slice_words in 4..80usize,
        seed in any::<u64>(),
        (exponents, consecutive) in exponents(),
        volumes in 1..4usize,
        edits in prop::collection::vec(damage(), 0..8),
        options in options(),
    ) {
        let slice_size = slice_words * 4;
        let sizes: Vec<usize> = std::iter::once(first).chain(others).collect();
        let (names, data) = named_files(&sizes, seed);
        let files: Vec<(&str, Vec<u8>)> = names.iter().map(String::as_str).zip(data).collect();
        let world = World::new(slice_size as u64, &files, &exponents, volumes);
        apply(&world, slice_size, &edits);

        let report = world.report();
        let needed = report.blocks_needed;
        let available = u32::try_from(exponents.len()).unwrap();
        let outcome = world.set.plan_repair(&report);
        if needed > available {
            match outcome {
                Err(RepairError::Unrepairable { needed: n, available: a }) => {
                    prop_assert_eq!((n, a), (needed, available));
                }
                other => prop_assert!(false, "wanted Unrepairable, got {other:?}"),
            }
            return Ok(());
        }
        let plan = match outcome {
            Ok(plan) => plan,
            Err(RepairError::Singular { needed: n, rank }) => {
                prop_assert!(!consecutive, "consecutive exponents were singular");
                prop_assert_eq!(n, needed);
                prop_assert!(rank < n);
                return Ok(());
            }
            Err(other) => return Err(TestCaseError::fail(format!("{other:?}"))),
        };
        prop_assert_eq!(plan.blocks_needed(), needed);
        prop_assert_eq!(plan.blocks_used().len() as u32, needed);
        let used: Vec<u32> = plan.blocks_used().iter().map(|b| b.exponent).collect();
        prop_assert!(used.windows(2).all(|w| w[0] < w[1]), "ascending: {used:?}");
        if consecutive {
            prop_assert_eq!(&used[..], &exponents[..needed as usize]);
        } else {
            let all: BTreeSet<u32> = exponents.iter().copied().collect();
            prop_assert!(used.iter().all(|e| all.contains(e)));
        }

        let mut storage = world.storage();
        let stats = world.set.repair(&plan, &mut storage, &options).unwrap();
        prop_assert_eq!(stats.slices_repaired, needed);

        for f in &world.built.files {
            prop_assert_eq!(&fs::read(world.path(&f.name)).unwrap(), &f.data, "{}", f.name);
        }
        let after = world.report();
        prop_assert_eq!(after.blocks_needed, 0);
        prop_assert!(after.files.iter().all(|(_, s)| *s == FileState::Complete));
    }
}

/// `count` distinct values below `total`, in a seeded order.
fn pick_distinct(total: usize, count: usize, seed: u64) -> Vec<usize> {
    let mut all: Vec<usize> = (0..total).collect();
    let mut state = seed | 1;
    for i in (1..all.len()).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        all.swap(i, (state >> 33) as usize % (i + 1));
    }
    all.truncate(count);
    all
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Exactly as many damaged slices as recovery blocks is repaired; one more is refused.
    #[test]
    fn damage_exactly_at_the_limit_is_repaired_and_one_past_it_is_refused(
        sizes in prop::collection::vec(1..2200usize, 1..4),
        slice_words in 4..80usize,
        seed in any::<u64>(),
        first in 0..65_000u32,
        blocks in 1..10usize,
        mode in 0..3u8,
        volumes in 1..4usize,
        options in options(),
    ) {
        let slice_size = slice_words * 4;
        let (names, data) = named_files(&sizes, seed);
        let files: Vec<(&str, Vec<u8>)> = names.iter().map(String::as_str).zip(data).collect();
        let exponents: Vec<u32> = (first..first + blocks as u32).collect();
        let world = World::new(slice_size as u64, &files, &exponents, volumes);
        let total = total_slices(&world, slice_size);
        prop_assume!(total > blocks);

        let order = pick_distinct(total, blocks + 1, seed);
        for (i, slice) in order[..blocks].iter().enumerate() {
            prop_assert!(damage_slice(&world, slice_size, *slice, mode, seed as usize + i));
        }
        let report = world.report();
        prop_assert_eq!(report.blocks_needed as usize, blocks);
        let plan = world.set.plan_repair(&report).unwrap();
        prop_assert_eq!(plan.blocks_used().len(), blocks);

        // One more slice damaged: past the limit, nothing may be written.
        let before: Vec<Vec<u8>> = world
            .built
            .files
            .iter()
            .map(|f| fs::read(world.path(&f.name)).unwrap())
            .collect();
        prop_assert!(damage_slice(&world, slice_size, order[blocks], mode, seed as usize));
        match world.set.plan_repair(&world.report()) {
            Err(RepairError::Unrepairable { needed, available }) => {
                prop_assert_eq!((needed as usize, available as usize), (blocks + 1, blocks));
            }
            other => prop_assert!(false, "wanted Unrepairable, got {other:?}"),
        }
        // Undo that one: restore the file it hit to what it was before.
        for (f, original) in world.built.files.iter().zip(&before) {
            fs::write(world.path(&f.name), original).unwrap();
        }

        let mut storage = world.storage();
        world.set.repair(&plan, &mut storage, &options).unwrap();
        for f in &world.built.files {
            prop_assert_eq!(&fs::read(world.path(&f.name)).unwrap(), &f.data);
        }
        prop_assert_eq!(world.report().blocks_needed, 0);
    }
}
