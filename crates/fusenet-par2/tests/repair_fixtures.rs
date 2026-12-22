//! Repairs every fixture that has `par2 repair`'s verdict next to it and compares the bytes with
//! the SHA-256 of what `par2` wrote (`expected.sha256`), so the oracle is `par2`, not this crate.
//! The cases `par2` could not repair must fail the same way, with the counts it names.
//!
//! The recovery data of every repaired set is also recomputed by the test encoder and compared
//! with the bytes `par2` stored, which ties the encoder behind the property tests to the format.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use fusenet_par2::{
    FileState, RecoverySet, RepairError, RepairOptions, RepairStats, Source, looks_like_par2, scan,
};
use sha2::{Digest, Sha256};
use support::encoder;
use support::storage::{DirStorage, TempDir};

enum Outcome {
    /// `par2` repaired it: `lost` slices rebuilt from blocks with these exponents.
    Repaired { lost: u32, used: &'static [u32] },
    /// `par2` said repair is not possible.
    Unrepairable { needed: u32, available: u32 },
}

use Outcome::{Repaired, Unrepairable};

const CASES: &[(&str, Outcome)] = &[
    (
        "damaged-missing-file",
        Repaired {
            lost: 2,
            used: &[0, 1],
        },
    ),
    (
        "damaged-one-slice",
        Repaired {
            lost: 1,
            used: &[0],
        },
    ),
    ("damaged-oversize", Repaired { lost: 0, used: &[] }),
    (
        "damaged-several-slices",
        Repaired {
            lost: 4,
            used: &[0, 1, 2, 3],
        },
    ),
    (
        "damaged-too-many",
        Unrepairable {
            needed: 9,
            available: 8,
        },
    ),
    (
        "damaged-truncated",
        Repaired {
            lost: 3,
            used: &[0, 1, 2],
        },
    ),
    (
        "damaged-zeroed-range",
        Repaired {
            lost: 3,
            used: &[0, 1, 2],
        },
    ),
    (
        "repair-at-limit",
        Repaired {
            lost: 8,
            used: &[0, 1, 2, 3, 4, 5, 6, 7],
        },
    ),
    (
        "repair-at-limit-damaged-recovery",
        Repaired {
            lost: 7,
            used: &[0, 1, 2, 3, 5, 6, 7],
        },
    ),
    (
        "repair-first-volume-missing",
        Repaired {
            lost: 3,
            used: &[3, 4, 5],
        },
    ),
    (
        "repair-high-exponents",
        Repaired {
            lost: 5,
            used: &[100, 101, 102, 103, 104],
        },
    ),
    (
        "repair-large-slices",
        Repaired {
            lost: 3,
            used: &[0, 1, 2],
        },
    ),
    (
        "repair-short-last-slice",
        Repaired {
            lost: 2,
            used: &[0, 1],
        },
    ),
    (
        "repair-small-slices",
        Repaired {
            lost: 8,
            used: &[0, 1, 2, 3, 4, 5, 6, 7],
        },
    ),
];

/// Intact sets whose recovery data the encoder must reproduce.
const INTACT: &[&str] = &["multi-file", "single-file"];

const METADATA: &[&str] = &["par2-verify.txt", "par2-repair.txt", "expected.sha256"];

fn case_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/par2")
        .join(case)
}

/// Every regular file under `dir`, as paths relative to it.
fn walk(dir: &Path, prefix: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let relative = prefix.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            walk(&entry.path(), &relative, out);
        } else {
            out.push(relative);
        }
    }
}

fn is_par2(path: &Path) -> bool {
    let mut head = [0u8; 8];
    let n = File::open(path).unwrap().read(&mut head).unwrap();
    looks_like_par2(&head[..n])
}

/// The case's PAR2 volumes in name order, in place, and a copy of its inputs in a temp dir.
fn stage(case: &str) -> (TempDir, Vec<PathBuf>) {
    let dir = case_dir(case);
    let mut files = Vec::new();
    walk(&dir, Path::new(""), &mut files);
    files.sort();
    let work = TempDir::new("fixture");
    let mut volumes = Vec::new();
    for relative in files {
        let from = dir.join(&relative);
        if is_par2(&from) {
            volumes.push(from);
        } else if !METADATA.contains(&relative.to_str().unwrap()) {
            let to = work.path().join(&relative);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(&from, &to).unwrap();
        }
    }
    (work, volumes)
}

fn set_of(volumes: &[PathBuf]) -> RecoverySet {
    let scans = volumes
        .iter()
        .map(|v| scan(&mut File::open(v).unwrap()).unwrap());
    RecoverySet::from_scans(scans).unwrap()
}

fn report(set: &RecoverySet, root: &Path) -> fusenet_par2::DamageReport {
    set.verify_with(|f| match File::open(root.join(&f.name)) {
        Ok(file) => Ok(Source::Read(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Source::Missing),
        Err(e) => Err(e),
    })
    .unwrap()
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `(relative path, hash)` pairs from `expected.sha256`.
fn expected(case: &str) -> Vec<(String, String)> {
    let text = fs::read_to_string(case_dir(case).join("expected.sha256")).unwrap();
    text.lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path.to_owned(), hash.to_owned())
        })
        .collect()
}

fn par2_repair_text(case: &str) -> String {
    fs::read_to_string(case_dir(case).join("par2-repair.txt")).unwrap()
}

/// The defaults plus small chunks and tight memory. Tiny chunks mean a pass for every few words,
/// so the smallest is only for slices small enough to finish quickly.
fn option_sets(slice_size: u64) -> Vec<RepairOptions> {
    let tiny = if slice_size <= 4096 { 16 } else { 1024 };
    vec![
        RepairOptions::default(),
        RepairOptions {
            chunk_size: tiny,
            memory_limit: usize::MAX,
            ..RepairOptions::default()
        },
        RepairOptions {
            chunk_size: 1000,
            memory_limit: 50_000,
            ..RepairOptions::default()
        },
        RepairOptions {
            chunk_size: 1 << 20,
            memory_limit: 20_000,
            ..RepairOptions::default()
        },
    ]
}

/// Repairs a fresh copy of `case` and returns it with the stats.
fn repair_copy(case: &str, options: &RepairOptions) -> (TempDir, RecoverySet, RepairStats) {
    let (work, volumes) = stage(case);
    let set = set_of(&volumes);
    let plan = set.plan_repair(&report(&set, work.path())).unwrap();
    let mut storage = DirStorage::new(work.path(), volumes);
    let stats = set.repair(&plan, &mut storage, options).unwrap();
    (work, set, stats)
}

#[test]
fn every_repair_fixture_has_an_entry() {
    let mut on_disk = BTreeSet::new();
    for entry in fs::read_dir(case_dir("")).unwrap() {
        let entry = entry.unwrap();
        if entry.path().join("par2-repair.txt").is_file() {
            on_disk.insert(entry.file_name().into_string().unwrap());
        }
    }
    let registered: BTreeSet<String> = CASES.iter().map(|(n, _)| (*n).to_owned()).collect();
    assert_eq!(on_disk, registered);
}

/// Every GF(2^16) kernel this machine has, the scalar oracle first, each forced in turn. This is
/// the only test in this binary that forces one, and every kernel gives the same bytes, so the
/// tests running beside it are unaffected.
#[test]
fn repaired_files_match_what_par2_wrote_byte_for_byte() {
    let kernels = fusenet_par2::fuzzing::kernels();
    assert_eq!(kernels[0], "scalar");
    for kernel in kernels {
        assert!(fusenet_par2::fuzzing::force_kernel(Some(kernel)));
        assert_eq!(fusenet_par2::fuzzing::selected_kernel(), kernel);
        repair_every_case_and_compare_with_par2(kernel);
    }
    assert!(fusenet_par2::fuzzing::force_kernel(None));
}

fn repair_every_case_and_compare_with_par2(kernel: &str) {
    for (case, outcome) in CASES {
        let Repaired { lost, used } = outcome else {
            continue;
        };
        let text = par2_repair_text(case);
        assert!(text.ends_with("exit status: 0\n"), "{case}");
        assert!(text.contains("Repair complete."), "{case}");
        let want = expected(case);
        assert!(!want.is_empty(), "{case}");

        let slice_size = set_of(&stage(case).1).slice_size;
        for options in option_sets(slice_size) {
            let (work, set, stats) = repair_copy(case, &options);
            assert_eq!(stats.slices_repaired, *lost, "{case}");

            let after = report(&set, work.path());
            assert_eq!(after.blocks_needed, 0, "{case}: still damaged");
            assert!(
                after.files.iter().all(|(_, s)| *s == FileState::Complete),
                "{case}"
            );
            for (path, hash) in &want {
                let ours = fs::read(work.path().join(path)).unwrap();
                assert_eq!(
                    &sha256_hex(&ours),
                    hash,
                    "{case}: {path} ({options:?}, {kernel})"
                );
            }
        }

        let (work, volumes) = stage(case);
        let set = set_of(&volumes);
        let plan = set.plan_repair(&report(&set, work.path())).unwrap();
        let exponents: Vec<u32> = plan.blocks_used().iter().map(|b| b.exponent).collect();
        assert_eq!(&exponents, used, "{case}: blocks used");
        assert_eq!(plan.blocks_needed(), *lost, "{case}");
    }
}

#[test]
fn what_par2_could_not_repair_is_unrepairable_with_its_counts_and_nothing_is_touched() {
    for (case, outcome) in CASES {
        let Unrepairable { needed, available } = outcome else {
            continue;
        };
        let text = par2_repair_text(case);
        assert!(text.contains("Repair is not possible."), "{case}");
        let missing = format!("You need {} more recovery blocks", needed - available);
        assert!(text.contains(&missing), "{case}: {text}");
        assert!(!case_dir(case).join("expected.sha256").exists());

        let (work, volumes) = stage(case);
        let set = set_of(&volumes);
        let before: Vec<_> = fs::read_dir(work.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let err = set.plan_repair(&report(&set, work.path())).unwrap_err();
        assert!(
            matches!(err, RepairError::Unrepairable { needed: n, available: a } if n == *needed && a == *available),
            "{case}: {err:?}"
        );
        let after: Vec<_> = fs::read_dir(work.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(before, after);
    }
}

/// Reads `len` bytes of recovery data at `offset` of a PAR2 file.
fn stored_recovery(path: &Path, offset: u64, len: u64) -> Vec<u8> {
    let mut file = File::open(path).unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    let mut data = vec![0; usize::try_from(len).unwrap()];
    file.read_exact(&mut data).unwrap();
    data
}

/// The test encoder against the recovery slices `par2` wrote, for every block of the set.
fn assert_encoder_matches_par2(case: &str, set: &RecoverySet, volumes: &[PathBuf], root: &Path) {
    let contents: Vec<Vec<u8>> = set
        .files
        .iter()
        .map(|f| fs::read(root.join(&f.name)).unwrap())
        .collect();
    let refs: Vec<&[u8]> = contents.iter().map(Vec::as_slice).collect();
    let size = usize::try_from(set.slice_size).unwrap();
    assert!(!set.recovery_blocks.is_empty(), "{case}");
    for block in &set.recovery_blocks {
        let stored = stored_recovery(&volumes[block.source], block.offset, set.slice_size);
        let ours = encoder::recovery_data(size, &refs, block.exponent);
        assert!(
            stored == ours,
            "{case}: recovery data for exponent {} differs from par2's",
            block.exponent
        );
    }
}

#[test]
fn the_test_encoder_reproduces_the_recovery_data_par2_wrote() {
    for case in INTACT {
        let (work, volumes) = stage(case);
        let set = set_of(&volumes);
        assert_encoder_matches_par2(case, &set, &volumes, work.path());
    }
    for (case, outcome) in CASES {
        if matches!(outcome, Unrepairable { .. }) {
            continue;
        }
        let (work, set, _) = repair_copy(case, &RepairOptions::default());
        let (_, volumes) = stage(case);
        assert_encoder_matches_par2(case, &set, &volumes, work.path());
    }
}
