//! `plan_repair`: which blocks it picks, and every way it refuses, all before any file is read.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;
use std::sync::mpsc;
use std::time::Duration;

use fusenet_par2::{DamageReport, FileState, MAX_LOST_SLICES, RecoverySet, RepairError, scan};
use support::{
    Built, TYPE_FILE_DESC, TYPE_IFSC, TYPE_MAIN, TYPE_RECOVERY, bytes, md5, packet, padded_name,
};

fn set_of(built: &Built, exponents: &[u32]) -> RecoverySet {
    let volume = built.volume_of(exponents);
    RecoverySet::from_scans([scan(&mut Cursor::new(volume)).unwrap()]).unwrap()
}

/// A report with the given state for each file, in Main order.
fn report(set: &RecoverySet, states: Vec<FileState>) -> DamageReport {
    let needed = states
        .iter()
        .zip(&set.files)
        .map(|(s, f)| match s {
            FileState::Complete => 0,
            FileState::Damaged { bad_slices, .. } => bad_slices.len(),
            FileState::Missing => f.slices.len(),
        })
        .sum::<usize>();
    DamageReport {
        files: set.files.iter().map(|f| f.id).zip(states).collect(),
        blocks_needed: needed as u32,
        blocks_available: set.recovery_blocks.len() as u32,
    }
}

fn damaged(bad_slices: &[u32]) -> FileState {
    FileState::Damaged {
        bad_slices: bad_slices.to_vec(),
        oversize: false,
    }
}

/// One file of 10 slices of 8 bytes (the last one 4 bytes short).
fn one_file() -> Built {
    Built::new(8, &[("a.bin", bytes(1, 76))])
}

fn exponents(plan: &fusenet_par2::RepairPlan) -> Vec<u32> {
    plan.blocks_used().iter().map(|b| b.exponent).collect()
}

#[test]
fn a_clean_report_plans_nothing() {
    let set = set_of(&one_file(), &[0, 1]);
    let plan = set
        .plan_repair(&report(&set, vec![FileState::Complete]))
        .unwrap();
    assert_eq!(plan.blocks_needed(), 0);
    assert!(plan.blocks_used().is_empty());
    assert_eq!(plan.files_to_write(), 0);
}

#[test]
fn damage_exactly_at_the_limit_is_planned_with_every_block() {
    let set = set_of(&one_file(), &[0, 1, 2]);
    let plan = set
        .plan_repair(&report(&set, vec![damaged(&[1, 4, 9])]))
        .unwrap();
    assert_eq!(plan.blocks_needed(), 3);
    assert_eq!(exponents(&plan), [0, 1, 2]);
    assert_eq!(plan.files_to_write(), 1);
}

#[test]
fn one_past_the_limit_is_unrepairable_with_exact_counts() {
    let set = set_of(&one_file(), &[0, 1, 2]);
    let err = set
        .plan_repair(&report(&set, vec![damaged(&[0, 1, 4, 9])]))
        .unwrap_err();
    assert!(
        matches!(
            err,
            RepairError::Unrepairable {
                needed: 4,
                available: 3
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "repair needs 4 recovery blocks, 3 are usable"
    );
}

#[test]
fn a_set_with_no_recovery_blocks_is_unrepairable_at_zero() {
    let set = set_of(&one_file(), &[]);
    let err = set
        .plan_repair(&report(&set, vec![damaged(&[3])]))
        .unwrap_err();
    assert!(matches!(
        err,
        RepairError::Unrepairable {
            needed: 1,
            available: 0
        }
    ));
}

#[test]
fn the_lowest_exponents_are_used_wherever_they_sit() {
    let set = set_of(&one_file(), &[40, 5, 9, 2, 300]);
    let plan = set
        .plan_repair(&report(&set, vec![damaged(&[0, 7])]))
        .unwrap();
    assert_eq!(exponents(&plan), [2, 5]);
}

#[test]
fn exponents_the_format_cannot_use_are_neither_used_nor_counted() {
    let set = set_of(&one_file(), &[0, 65534, 65535, 70000, u32::MAX]);
    let err = set
        .plan_repair(&report(&set, vec![damaged(&[0, 1, 2])]))
        .unwrap_err();
    assert!(matches!(
        err,
        RepairError::Unrepairable {
            needed: 3,
            available: 2
        }
    ));
    let plan = set
        .plan_repair(&report(&set, vec![damaged(&[0, 1])]))
        .unwrap();
    assert_eq!(exponents(&plan), [0, 65534]);
}

#[test]
fn a_dependent_block_is_skipped_for_the_next_one() {
    // Slices 2 and 3 have constants 2^4 and 2^7. Exponents 0 and 21845 give the rows (1, 1) and
    // (g, g), which are dependent; exponent 1 is not.
    let set = set_of(&one_file(), &[0, 21845, 1]);
    let plan = set
        .plan_repair(&report(&set, vec![damaged(&[2, 3])]))
        .unwrap();
    assert_eq!(exponents(&plan), [0, 1]);
}

#[test]
fn when_every_choice_is_dependent_the_plan_says_how_much_it_can_solve() {
    let set = set_of(&one_file(), &[0, 21845]);
    let err = set
        .plan_repair(&report(&set, vec![damaged(&[2, 3])]))
        .unwrap_err();
    assert!(
        matches!(err, RepairError::Singular { needed: 2, rank: 1 }),
        "{err:?}"
    );
}

#[test]
fn a_flood_of_dependent_blocks_ends_the_plan() {
    // The constants 2^l of the lost slices have every l equal modulo 257, so exponents that
    // differ by 255 give rows that are multiples of each other: five of them are independent
    // here, and 1280 more add nothing. Trying a block costs as much as keeping one, so planning
    // does not try them all to reach the last, which would complete the choice.
    let lost: Vec<u32> = (1..65535u32)
        .filter(|l| [3, 5, 17, 257].iter().all(|p| l % p != 0))
        .enumerate()
        .filter(|(_, l)| l % 257 == 1)
        .map(|(slice, _)| slice as u32)
        .take(6)
        .collect();
    let independent = 255 * 256 + 10;
    let mut blocks: Vec<u32> = (0..257)
        .flat_map(|k| (0..5).map(move |r| 255 * k + r))
        .collect();
    blocks.push(independent);
    let built = Built::new(8, &[("a.bin", bytes(1, 8 * (lost[5] as usize + 1)))]);

    let few = set_of(&built, &[0, 1, 2, 3, 4, independent]);
    let plan = few
        .plan_repair(&report(&few, vec![damaged(&lost)]))
        .unwrap();
    assert_eq!(exponents(&plan), [0, 1, 2, 3, 4, independent]);

    let flooded = set_of(&built, &blocks);
    let err = flooded
        .plan_repair(&report(&flooded, vec![damaged(&lost)]))
        .unwrap_err();
    assert!(
        matches!(err, RepairError::Singular { needed: 6, rank: 5 }),
        "{err:?}"
    );
}

#[test]
fn consecutive_exponents_from_any_start_are_always_solvable() {
    for first in [0u32, 1, 7, 1000, 65000] {
        let list: Vec<u32> = (first..first + 5).collect();
        let set = set_of(&one_file(), &list);
        let plan = set
            .plan_repair(&report(&set, vec![damaged(&[0, 3, 4, 8, 9])]))
            .unwrap();
        assert_eq!(exponents(&plan), list);
    }
}

#[test]
fn a_missing_file_costs_one_block_per_slice_and_an_empty_one_costs_a_write_only() {
    let built = Built::new(
        8,
        &[
            ("a.bin", bytes(1, 20)),
            ("b.bin", Vec::new()),
            ("c.bin", bytes(2, 9)),
        ],
    );
    let set = set_of(&built, &[0, 1, 2, 3, 4]);
    assert_eq!(set.total_slices(), 5);
    let all_missing = vec![FileState::Missing; 3];
    let plan = set.plan_repair(&report(&set, all_missing)).unwrap();
    assert_eq!(plan.blocks_needed(), 5);
    assert_eq!(plan.files_to_write(), 3);

    let only_empty = set
        .files
        .iter()
        .map(|f| {
            if f.length == 0 {
                FileState::Missing
            } else {
                FileState::Complete
            }
        })
        .collect();
    let plan = set.plan_repair(&report(&set, only_empty)).unwrap();
    assert_eq!(plan.blocks_needed(), 0);
    assert!(plan.blocks_used().is_empty());
    assert_eq!(plan.files_to_write(), 1);
}

#[test]
fn trailing_bytes_alone_need_a_write_but_no_blocks() {
    let set = set_of(&one_file(), &[]);
    let plan = set
        .plan_repair(&report(
            &set,
            vec![FileState::Damaged {
                bad_slices: Vec::new(),
                oversize: true,
            }],
        ))
        .unwrap();
    assert_eq!(plan.blocks_needed(), 0);
    assert_eq!(plan.files_to_write(), 1);
}

#[test]
fn a_damaged_file_with_nothing_wrong_needs_no_write() {
    let set = set_of(&one_file(), &[]);
    let plan = set.plan_repair(&report(&set, vec![damaged(&[])])).unwrap();
    assert_eq!(plan.files_to_write(), 0);
}

#[test]
fn a_set_at_the_slice_limit_plans_the_repair_of_its_last_slice() {
    let at_limit = Built::new(4, &[("big.bin", bytes(3, 4 * 32768))]);
    let set = set_of(&at_limit, &[0]);
    assert_eq!(set.total_slices(), 32768);
    set.plan_repair(&report(&set, vec![damaged(&[32767])]))
        .unwrap();
}

#[test]
fn a_report_from_another_set_is_refused() {
    let built = Built::new(8, &[("a.bin", bytes(1, 20)), ("b.bin", bytes(2, 30))]);
    let set = set_of(&built, &[0, 1, 2]);
    let good = report(&set, vec![damaged(&[1]), FileState::Complete]);
    assert!(set.plan_repair(&good).is_ok());

    let mismatch = |r: &DamageReport| match set.plan_repair(r).unwrap_err() {
        RepairError::ReportMismatch { reason } => reason,
        other => panic!("{other:?}"),
    };

    let mut short = good.clone();
    short.files.pop();
    assert!(mismatch(&short).contains("number of files"));

    let mut swapped = good.clone();
    swapped.files.swap(0, 1);
    assert!(mismatch(&swapped).contains("other files"));

    for bad in [vec![10], vec![0, 0], vec![2, 1], vec![u32::MAX]] {
        let r = DamageReport {
            files: vec![good.files[0].clone(), (good.files[1].0, damaged(&bad))],
            blocks_needed: bad.len() as u32,
            blocks_available: 3,
        };
        assert!(
            mismatch(&r).contains("out of range or not ascending"),
            "{bad:?}"
        );
    }

    let mut wrong_count = good.clone();
    wrong_count.blocks_needed = 2;
    assert!(mismatch(&wrong_count).contains("blocks_needed"));
}

/// A set of one file of `slices` slices of `slice_size` bytes, with recovery blocks of the
/// exponents `0..recovery`: packets only, with zeros for checksums and recovery data.
fn one_described_file(slices: u32, slice_size: u64, recovery: u32) -> RecoverySet {
    let id = [7u8; 16];
    let mut main = slice_size.to_le_bytes().to_vec();
    main.extend_from_slice(&1u32.to_le_bytes());
    main.extend_from_slice(&id);
    let set = md5(&main);
    let mut data = packet(set, &TYPE_MAIN, &main);
    let mut description = id.to_vec();
    description.extend_from_slice(&[0; 32]);
    description.extend_from_slice(&(slice_size * u64::from(slices)).to_le_bytes());
    description.extend_from_slice(&padded_name("x"));
    data.extend(packet(set, &TYPE_FILE_DESC, &description));
    let mut checksums = id.to_vec();
    checksums.resize(16 + 20 * slices as usize, 0);
    data.extend(packet(set, &TYPE_IFSC, &checksums));
    for exponent in 0..recovery {
        let mut block = exponent.to_le_bytes().to_vec();
        block.resize(4 + slice_size as usize, 0);
        data.extend(packet(set, &TYPE_RECOVERY, &block));
    }
    RecoverySet::from_scans([scan(&mut Cursor::new(&data)).unwrap()]).unwrap()
}

/// What planning the repair of every slice of the set says, given at most a minute.
fn plan_everything(set: RecoverySet) -> Result<u32, RepairError> {
    let report = set.verify::<Cursor<Vec<u8>>>(vec![]).unwrap();
    let (done, planned) = mpsc::channel();
    std::thread::spawn(move || done.send(set.plan_repair(&report).map(|p| p.blocks_needed())));
    planned
        .recv_timeout(Duration::from_secs(60))
        .unwrap_or_else(|_| panic!("planning took over a minute"))
}

#[test]
fn a_solve_far_costlier_than_the_repair_it_serves_is_refused_at_once() {
    // A 754 KB index: 8192 four-byte slices to rebuild 32 KiB from, which took 222 s to solve.
    let set = one_described_file(8192, 4, 8192);
    let err = plan_everything(set).unwrap_err();
    assert!(
        matches!(err, RepairError::TooManyLost { lost: 8192, max } if max < 8192),
        "{err:?}"
    );
}

#[test]
fn up_to_1024_lost_slices_are_solved_however_small_and_more_only_when_the_set_is_large() {
    // With no recovery blocks, Unrepairable says the solve's cost was let through.
    let unrepairable = |needed| RepairError::Unrepairable {
        needed,
        available: 0,
    };
    let refused = |lost, max| RepairError::TooManyLost { lost, max };
    let cases = [
        (1024, 4, unrepairable(1024)),
        (1025, 4, refused(1025, 1024)),
        // A solve for `m` slices costs about `4 * m^3` bytes of work, a repair `m` times the
        // set's bytes: 4000 slices are worth solving once the set has 64 MB.
        (4000, 16_000, unrepairable(4000)),
        (4000, 15_996, refused(4000, 3999)),
    ];
    for (slices, slice_size, want) in cases {
        let got = plan_everything(one_described_file(slices, slice_size, 0)).unwrap_err();
        assert_eq!(
            format!("{got:?}"),
            format!("{want:?}"),
            "{slices} slices of {slice_size}"
        );
    }
}

#[test]
fn thousands_of_lost_slices_of_a_realistic_size_are_solved_up_to_the_ceiling() {
    for (slices, want) in [
        (
            MAX_LOST_SLICES,
            RepairError::Unrepairable {
                needed: MAX_LOST_SLICES,
                available: 0,
            },
        ),
        (
            MAX_LOST_SLICES + 1,
            RepairError::TooManyLost {
                lost: MAX_LOST_SLICES + 1,
                max: MAX_LOST_SLICES,
            },
        ),
    ] {
        let got = plan_everything(one_described_file(slices, 768_000, 0)).unwrap_err();
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{slices} slices");
    }
}
