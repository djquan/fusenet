//! Property tests: random sets, random damage and random bytes, against a model written
//! independently of the crate's verification loop.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;

use fusenet_par2::{FileState, FileStatus, RecoverySet, scan};
use proptest::prelude::*;
use support::{Built, bytes};

#[derive(Debug, Clone)]
enum Damage {
    Flip(usize),
    Zero(usize, usize),
    Truncate(usize),
    Append(usize),
}

fn damage_strategy() -> impl Strategy<Value = Damage> {
    prop_oneof![
        any::<usize>().prop_map(Damage::Flip),
        (any::<usize>(), 1..600usize).prop_map(|(a, n)| Damage::Zero(a, n)),
        any::<usize>().prop_map(Damage::Truncate),
        (1..50usize).prop_map(Damage::Append),
    ]
}

fn apply(data: &[u8], damage: &[Damage]) -> Vec<u8> {
    let mut out = data.to_vec();
    for d in damage {
        match d {
            Damage::Flip(at) if !out.is_empty() => {
                let i = at % out.len();
                out[i] ^= 0x10;
            }
            Damage::Zero(at, n) if !out.is_empty() => {
                let start = at % out.len();
                let end = (start + n).min(out.len());
                out[start..end].fill(0);
            }
            Damage::Truncate(at) => {
                let keep = at % (out.len() + 1);
                out.truncate(keep);
            }
            Damage::Append(n) => out.extend(std::iter::repeat_n(0xEE, *n)),
            _ => {}
        }
    }
    out
}

/// A slice is lost when the file lacks some of its bytes or holds different ones there.
fn model(original: &[u8], damaged: &[u8], slice: usize) -> (Vec<u32>, bool) {
    let mut bad = Vec::new();
    for (i, chunk) in original.chunks(slice).enumerate() {
        let start = i * slice;
        let end = start + chunk.len();
        if damaged.len() < end || damaged[start..end] != *chunk {
            bad.push(i as u32);
        }
    }
    (bad, damaged.len() > original.len())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn verification_matches_the_model_for_any_damage(
        sizes in prop::collection::vec(0..2500usize, 1..4),
        slice in (1..200usize).prop_map(|s| s * 4),
        seed in any::<u64>(),
        damage in prop::collection::vec(prop::collection::vec(damage_strategy(), 0..4), 4),
        recovery in 0..5u32,
    ) {
        let named: Vec<(String, Vec<u8>)> = sizes
            .iter()
            .enumerate()
            .map(|(i, n)| (format!("f{i}.bin"), bytes(seed.wrapping_add(i as u64), *n)))
            .collect();
        let refs: Vec<(&str, Vec<u8>)> = named.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        let built = Built::new(slice as u64, &refs);
        let mut index = built.volume(0, recovery);
        // The index twice over: repeats must be harmless.
        index.extend(built.index());
        let set = RecoverySet::from_scans([scan(&mut Cursor::new(index)).unwrap()]).unwrap();
        prop_assert_eq!(&set.files, &built.expected_files());

        let mut needed = 0u32;
        let mut inputs = Vec::new();
        let mut want = Vec::new();
        for (i, (name, original)) in named.iter().enumerate() {
            let id = built.file(name).file_id();
            let damaged = apply(original, &damage[i]);
            let (bad, oversize) = model(original, &damaged, slice);
            needed += bad.len() as u32;
            let status = set.verify_file(id, Cursor::new(damaged.clone())).unwrap();
            let expected = if bad.is_empty() && !oversize {
                FileStatus::Complete
            } else {
                FileStatus::Damaged { bad_slices: bad.clone(), oversize }
            };
            prop_assert_eq!(&status, &expected);
            want.push((id, match expected {
                FileStatus::Complete => FileState::Complete,
                FileStatus::Damaged { bad_slices, oversize } => FileState::Damaged { bad_slices, oversize },
            }));
            inputs.push((id, Some(Cursor::new(damaged))));
        }
        let report = set.verify(inputs).unwrap();
        let got: Vec<_> = report.files.clone();
        let mut want_sorted = want.clone();
        want_sorted.sort_by_key(|(id, _)| set.files.iter().position(|f| f.id == *id));
        prop_assert_eq!(got, want_sorted);
        prop_assert_eq!(report.blocks_needed, needed);
        prop_assert_eq!(report.blocks_available, recovery);
    }

    #[test]
    fn packet_order_duplication_and_file_split_do_not_change_the_set(
        sizes in prop::collection::vec(1..1500usize, 1..4),
        seed in any::<u64>(),
        order in prop::collection::vec(any::<u16>(), 0..40),
        files_n in 1..4usize,
    ) {
        let named: Vec<(String, Vec<u8>)> = sizes
            .iter()
            .enumerate()
            .map(|(i, n)| (format!("g{i}.bin"), bytes(seed.wrapping_add(i as u64), *n)))
            .collect();
        let refs: Vec<(&str, Vec<u8>)> = named.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        let built = Built::new(512, &refs);

        let mut pool = vec![built.main(), built.creator("x")];
        for f in &built.files {
            pool.push(built.description(f));
            pool.push(built.ifsc(f));
        }
        for e in 0..3 {
            pool.push(built.recovery(e, 9));
        }
        // Every packet once, then random repeats, in a random order, spread over several files.
        let mut sequence: Vec<usize> = (0..pool.len()).collect();
        sequence.extend(order.iter().map(|o| usize::from(*o) % pool.len()));
        let mut shuffled = sequence.clone();
        for (i, o) in order.iter().enumerate() {
            let j = usize::from(*o) % shuffled.len();
            let k = i % shuffled.len();
            shuffled.swap(k, j);
        }
        let mut files = vec![Vec::new(); files_n];
        for (i, p) in shuffled.iter().enumerate() {
            files[i % files_n].extend_from_slice(&pool[*p]);
        }
        let scans: Vec<_> = files.iter().map(|f| scan(&mut Cursor::new(f)).unwrap()).collect();
        prop_assert!(scans.iter().all(|s| s.corrupt_packets == 0));
        let set = RecoverySet::from_scans(scans).unwrap();
        prop_assert_eq!(&set.files, &built.expected_files());
        let exps: Vec<u32> = set.recovery_blocks.iter().map(|b| b.exponent).collect();
        prop_assert_eq!(exps, vec![0, 1, 2]);
    }

    #[test]
    fn arbitrary_bytes_never_panic_and_never_count_more_than_their_length(
        data in prop::collection::vec(any::<u8>(), 0..3000),
    ) {
        let s = scan(&mut Cursor::new(&data)).unwrap();
        prop_assert!(s.corrupt_packets as usize <= data.len());
        let _ = RecoverySet::from_scans([s]);
    }

    #[test]
    fn edited_valid_files_never_panic(
        seed in any::<u64>(),
        edits in prop::collection::vec((any::<u16>(), any::<u8>(), 0..4u8), 1..8),
    ) {
        let built = Built::new(256, &[("a.bin", bytes(seed, 900)), ("b.bin", bytes(seed ^ 1, 300))]);
        let mut data = built.volume(0, 2);
        for (at, value, kind) in edits {
            if data.is_empty() { break; }
            let i = usize::from(at) % data.len();
            match kind {
                0 => data[i] = value,
                1 => { data.remove(i); }
                2 => data.insert(i, value),
                _ => data.truncate(i),
            }
        }
        let s = scan(&mut Cursor::new(&data)).unwrap();
        let _ = RecoverySet::from_scans([s]);
    }
}
