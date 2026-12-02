//! Scans, verifies and renames every PAR2 set under `fixtures/par2` and checks the exact result.
//!
//! `CASES` is the registry: `every_fixture_directory_has_an_assertion` fails when a directory
//! has no entry, so a new fixture cannot go unchecked. The sets come from `par2` 2.0.0, and the
//! damaged ones carry `par2 v` output (`par2-verify.txt`) that the damage maps are compared with.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use fusenet_par2::{
    DamageReport, FileId, FileState, Inconsistency, Par2Error, RecoverySet, Scan, Source,
    first_16k_md5, looks_like_par2, scan,
};
use md5::{Digest, Md5};

type Case = fn();

const CASES: &[(&str, Case)] = &[
    ("corrupt-packet-middle", corrupt_packet_middle),
    ("damaged-missing-file", damaged_missing_file),
    ("damaged-one-slice", damaged_one_slice),
    ("damaged-oversize", damaged_oversize),
    ("damaged-several-slices", damaged_several_slices),
    ("damaged-too-many", damaged_too_many),
    ("damaged-truncated", damaged_truncated),
    ("damaged-zeroed-range", damaged_zeroed_range),
    ("duplicate-packets", duplicate_packets),
    ("multi-file", multi_file),
    ("obfuscated", obfuscated),
    ("obfuscated-damaged-head", obfuscated_damaged_head),
    ("obfuscated-damaged-tail", obfuscated_damaged_tail),
    ("obfuscated-identical-files", obfuscated_identical_files),
    ("recovery-volume-damaged", recovery_volume_damaged),
    ("recovery-volume-truncated", recovery_volume_truncated),
    ("repair-at-limit", repair_at_limit),
    (
        "repair-at-limit-damaged-recovery",
        repair_at_limit_damaged_recovery,
    ),
    ("repair-first-volume-missing", repair_first_volume_missing),
    ("repair-high-exponents", repair_high_exponents),
    ("repair-large-slices", repair_large_slices),
    ("repair-short-last-slice", repair_short_last_slice),
    ("repair-small-slices", repair_small_slices),
    ("single-file", single_file),
    ("unknown-packet-type", unknown_packet_type),
];

const BASE_FILES: [(&str, u64, usize); 4] = [
    ("alpha.bin", 12000, 3),
    ("beta.txt", 1500, 1),
    ("docs/delta.bin", 17000, 5),
    ("gamma.dat", 8192, 2),
];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/par2")
}

fn case_dir(case: &str) -> PathBuf {
    fixtures_dir().join(case)
}

fn read(case: &str, name: &str) -> Vec<u8> {
    fs::read(case_dir(case).join(name)).unwrap()
}

fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

fn scan_file(path: &Path) -> Scan {
    scan(&mut File::open(path).unwrap()).unwrap()
}

/// Names of the files of a case that start with the PAR2 magic, sorted.
fn par2_names(case: &str) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(case_dir(case)).unwrap() {
        let entry = entry.unwrap();
        if !entry.file_type().unwrap().is_file() {
            continue;
        }
        let mut prefix = [0u8; 8];
        let n = File::open(entry.path()).unwrap().read(&mut prefix).unwrap();
        if looks_like_par2(&prefix[..n]) {
            names.push(entry.file_name().into_string().unwrap());
        }
    }
    names.sort();
    names
}

fn scans_of(case: &str, names: &[String]) -> Vec<Scan> {
    names
        .iter()
        .map(|n| scan_file(&case_dir(case).join(n)))
        .collect()
}

/// The set from every PAR2 file of the case.
fn set_of(case: &str) -> RecoverySet {
    RecoverySet::from_scans(scans_of(case, &par2_names(case))).unwrap()
}

fn find<'a>(set: &'a RecoverySet, name: &str) -> &'a fusenet_par2::FileDescription {
    set.files.iter().find(|f| f.name == name).unwrap()
}

fn id_of(set: &RecoverySet, name: &str) -> FileId {
    find(set, name).id
}

fn exponents(set: &RecoverySet) -> Vec<u32> {
    set.recovery_blocks.iter().map(|b| b.exponent).collect()
}

fn names_in_main_order(set: &RecoverySet) -> Vec<&str> {
    set.files.iter().map(|f| f.name.as_str()).collect()
}

// What `par2 v` said ------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Verdict {
    recovery_loaded: u32,
    /// `Target: "x" - damaged. Found A of B data blocks.` as (A, B).
    damaged: BTreeMap<String, (u32, u32)>,
    missing: BTreeSet<String>,
    no_data: BTreeSet<String>,
    /// `File: "obfuscated" - is a match for "x".`
    matches: BTreeMap<String, String>,
    /// `File: "obfuscated" - found A of B data blocks from "x".`
    partial: BTreeMap<String, (String, u32, u32)>,
    data_blocks: Option<(u32, u32)>,
    recovery_available: Option<u32>,
    possible: Option<bool>,
    exit: i32,
}

fn quoted(line: &str) -> Vec<&str> {
    line.split('"').skip(1).step_by(2).collect()
}

fn numbers(line: &str) -> Vec<u32> {
    line.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect()
}

fn verdict(case: &str) -> Verdict {
    let text = String::from_utf8(read(case, "par2-verify.txt")).unwrap();
    let mut v = Verdict::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Loaded ") {
            if rest.contains("recovery blocks") {
                v.recovery_loaded += numbers(rest)[1];
            }
        } else if let Some(rest) = line.strip_prefix("Target: ") {
            let name = quoted(rest)[0].to_owned();
            if rest.contains("- missing.") {
                v.missing.insert(name);
            } else if rest.contains("- damaged. Found") {
                let n = numbers(rest);
                v.damaged.insert(name, (n[0], n[1]));
            }
        } else if let Some(rest) = line.strip_prefix("File: ") {
            let q = quoted(rest);
            if rest.contains("no data found") {
                v.no_data.insert(q[0].to_owned());
            } else if rest.contains("is a match for") {
                v.matches.insert(q[0].to_owned(), q[1].to_owned());
            } else if rest.contains("data blocks from") {
                let n = numbers(rest);
                v.partial
                    .insert(q[0].to_owned(), (q[1].to_owned(), n[0], n[1]));
            }
        } else if line.starts_with("You have") && line.contains("data blocks available") {
            let n = numbers(line);
            v.data_blocks = Some((n[0], n[1]));
        } else if line.starts_with("You have") && line.contains("recovery blocks available") {
            v.recovery_available = Some(numbers(line)[0]);
        } else if line.starts_with("Repair is possible") {
            v.possible = Some(true);
        } else if line.starts_with("Repair is not possible") {
            v.possible = Some(false);
        } else if let Some(code) = line.strip_prefix("exit status: ") {
            v.exit = code.parse().unwrap();
        }
    }
    v
}

// Expected damage maps -----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Want {
    Complete,
    Bad(&'static [u32]),
    Oversize(&'static [u32]),
    Missing,
}

fn by_name(set: &RecoverySet, report: &DamageReport) -> BTreeMap<String, FileState> {
    report
        .files
        .iter()
        .map(|(id, state)| (set.file(*id).unwrap().name.clone(), state.clone()))
        .collect()
}

fn assert_report(
    set: &RecoverySet,
    report: &DamageReport,
    want: &[(&str, Want)],
    needed: u32,
    available: u32,
) {
    let got = by_name(set, report);
    assert_eq!(got.len(), want.len());
    for (name, expect) in want {
        let state = &got[*name];
        let ok = match expect {
            Want::Complete => *state == FileState::Complete,
            Want::Missing => *state == FileState::Missing,
            Want::Bad(bad) => {
                *state
                    == FileState::Damaged {
                        bad_slices: bad.to_vec(),
                        oversize: false,
                    }
            }
            Want::Oversize(bad) => {
                *state
                    == FileState::Damaged {
                        bad_slices: bad.to_vec(),
                        oversize: true,
                    }
            }
        };
        assert!(ok, "{name}: wanted {expect:?}, got {state:?}");
    }
    assert_eq!(report.blocks_needed, needed, "blocks needed");
    assert_eq!(report.blocks_available, available, "blocks available");
    assert_eq!(report.repairable(), needed <= available);
    let order: Vec<FileId> = report.files.iter().map(|(id, _)| *id).collect();
    assert_eq!(order, set.files.iter().map(|f| f.id).collect::<Vec<_>>());
}

/// Opens the case's inputs under their real names, as the set names them, and verifies them.
fn verify_plain(case: &str, set: &RecoverySet) -> DamageReport {
    set.verify_with(|f| match File::open(case_dir(case).join(&f.name)) {
        Ok(file) => Ok(Source::Read(file)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Source::Missing),
        Err(e) => Err(e),
    })
    .unwrap()
}

/// The damage map must say what `par2 v` said about the same directory.
fn assert_agrees_with_par2(case: &str, set: &RecoverySet, report: &DamageReport) {
    let v = verdict(case);
    assert_eq!(
        v.recovery_loaded, report.blocks_available,
        "recovery blocks"
    );
    if let Some(r) = v.recovery_available {
        assert_eq!(r, report.blocks_available);
    }
    let all_good = report.files.iter().all(|(_, s)| *s == FileState::Complete);
    assert_eq!(v.exit == 0, all_good, "par2 exit {}", v.exit);
    match v.data_blocks {
        Some((have, total)) => {
            assert_eq!(total, set.total_slices(), "total slices");
            assert_eq!(have, total - report.blocks_needed, "slices par2 can use");
            assert_eq!(v.possible, Some(report.repairable()), "repairable");
            assert_eq!(v.exit == 1, report.repairable());
            assert_eq!(v.exit == 2, !report.repairable());
        }
        None => assert!(all_good),
    }
    let states = by_name(set, report);
    for (name, (found, total)) in &v.damaged {
        let FileState::Damaged { bad_slices, .. } = &states[name] else {
            panic!("{name}: par2 says damaged, got {:?}", states[name]);
        };
        assert_eq!(*total as usize, find(set, name).slices.len(), "{name}");
        assert_eq!(bad_slices.len() as u32, total - found, "{name}");
    }
    for name in &v.missing {
        assert_eq!(states[name], FileState::Missing, "{name}");
    }
    for name in &v.no_data {
        let FileState::Damaged { bad_slices, .. } = &states[name] else {
            panic!("{name}: par2 finds no data, got {:?}", states[name]);
        };
        assert_eq!(bad_slices.len(), find(set, name).slices.len(), "{name}");
    }
}

fn check_damaged(
    case: &str,
    want: &[(&str, Want)],
    needed: u32,
    available: u32,
) -> (RecoverySet, DamageReport) {
    let set = set_of(case);
    let report = verify_plain(case, &set);
    assert_report(&set, &report, want, needed, available);
    assert_agrees_with_par2(case, &set, &report);
    (set, report)
}

// Cases --------------------------------------------------------------------------------------

fn base_wants() -> Vec<(&'static str, Want)> {
    BASE_FILES
        .iter()
        .map(|(n, _, _)| (*n, Want::Complete))
        .collect()
}

fn with(mut wants: Vec<(&'static str, Want)>, name: &str, w: Want) -> Vec<(&'static str, Want)> {
    for entry in &mut wants {
        if entry.0 == name {
            entry.1 = w;
            return wants;
        }
    }
    panic!("no file {name}");
}

fn multi_file() {
    let set = set_of("multi-file");
    assert_eq!(set.slice_size, 4096);
    assert_eq!(set.total_slices(), 11);
    assert_eq!(exponents(&set), (0..8).collect::<Vec<u32>>());
    assert!(
        set.creator
            .as_deref()
            .unwrap()
            .starts_with("Created by par2cmdline"),
        "{:?}",
        set.creator
    );

    // Main order is ascending file id, the 16 bytes read as a little-endian integer.
    let ids: Vec<u128> = set
        .files
        .iter()
        .map(|f| u128::from_le_bytes(*f.id.as_bytes()))
        .collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    let mut names = names_in_main_order(&set);
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["alpha.bin", "beta.txt", "docs/delta.bin", "gamma.dat"]
    );

    // Everything the packets say, recomputed from the files they describe.
    for (name, length, slices) in BASE_FILES {
        let data = read("multi-file", name);
        let f = find(&set, name);
        assert_eq!(data.len() as u64, length);
        assert_eq!(f.length, length);
        assert_eq!(f.hash, md5(&data));
        assert_eq!(f.hash_16k, md5(&data[..data.len().min(16 * 1024)]));
        assert_eq!(f.slices.len(), slices);
        for (i, chunk) in data.chunks(4096).enumerate() {
            let mut padded = chunk.to_vec();
            padded.resize(4096, 0);
            assert_eq!(f.slices[i].md5, md5(&padded), "{name} slice {i} md5");
            assert_eq!(
                f.slices[i].crc32,
                crc32fast::hash(&padded),
                "{name} slice {i} crc"
            );
        }
    }

    // The recorded offsets point at the exponent and then the slice data inside the volumes.
    let names = par2_names("multi-file");
    for block in &set.recovery_blocks {
        let bytes = read("multi-file", &names[block.source]);
        let at = usize::try_from(block.offset).unwrap();
        assert_eq!(bytes[at - 4..at], block.exponent.to_le_bytes());
        assert!(at + 4096 <= bytes.len());
    }
    let sources: Vec<&str> = set
        .recovery_blocks
        .iter()
        .map(|b| names[b.source].as_str())
        .collect();
    assert_eq!(
        sources,
        vec![
            "multi.vol0+3.par2",
            "multi.vol0+3.par2",
            "multi.vol0+3.par2",
            "multi.vol3+3.par2",
            "multi.vol3+3.par2",
            "multi.vol3+3.par2",
            "multi.vol6+2.par2",
            "multi.vol6+2.par2",
        ]
    );

    // The index alone has the set but no recovery blocks; each file scans clean.
    let index =
        RecoverySet::from_scans([scan_file(&case_dir("multi-file").join("multi.par2"))]).unwrap();
    assert_eq!(index.files, set.files);
    assert!(index.recovery_blocks.is_empty());
    for n in &names {
        assert_eq!(
            scan_file(&case_dir("multi-file").join(n)).corrupt_packets,
            0
        );
    }
    for (name, ..) in BASE_FILES {
        assert!(!looks_like_par2(&read("multi-file", name)));
    }

    let report = verify_plain("multi-file", &set);
    assert_report(&set, &report, &base_wants(), 0, 8);
    assert_agrees_with_par2("multi-file", &set, &report);
}

fn single_file() {
    let set = set_of("single-file");
    assert_eq!(set.slice_size, 16384);
    assert_eq!(names_in_main_order(&set), vec!["data.bin"]);
    assert_eq!(set.files[0].length, 33000);
    assert_eq!(set.files[0].slices.len(), 3);
    assert_eq!(exponents(&set), vec![0, 1]);
    let report = verify_plain("single-file", &set);
    assert_report(&set, &report, &[("data.bin", Want::Complete)], 0, 2);
    assert_agrees_with_par2("single-file", &set, &report);
}

fn damaged_one_slice() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[1]));
    check_damaged("damaged-one-slice", &wants, 1, 8);
}

fn damaged_several_slices() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0, 2]));
    let wants = with(wants, "gamma.dat", Want::Bad(&[1]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[4]));
    check_damaged("damaged-several-slices", &wants, 4, 8);
}

fn damaged_truncated() {
    let wants = with(base_wants(), "docs/delta.bin", Want::Bad(&[2, 3, 4]));
    check_damaged("damaged-truncated", &wants, 3, 8);
}

fn damaged_missing_file() {
    let wants = with(base_wants(), "gamma.dat", Want::Missing);
    check_damaged("damaged-missing-file", &wants, 2, 8);
}

fn repair_at_limit() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0, 1, 2]));
    let wants = with(wants, "gamma.dat", Want::Bad(&[0, 1]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[0, 2, 4]));
    check_damaged("repair-at-limit", &wants, 8, 8);
}

fn repair_at_limit_damaged_recovery() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0, 1, 2]));
    let wants = with(wants, "gamma.dat", Want::Bad(&[0, 1]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[0, 2]));
    let (set, _) = check_damaged("repair-at-limit-damaged-recovery", &wants, 7, 7);
    assert_eq!(exponents(&set), [0, 1, 2, 3, 5, 6, 7]);
}

fn repair_first_volume_missing() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0]));
    let wants = with(wants, "gamma.dat", Want::Bad(&[1]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[2]));
    let (set, _) = check_damaged("repair-first-volume-missing", &wants, 3, 5);
    assert_eq!(exponents(&set), [3, 4, 5, 6, 7]);
}

fn repair_high_exponents() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0, 2]));
    let wants = with(wants, "gamma.dat", Want::Bad(&[1]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[1, 4]));
    let (set, _) = check_damaged("repair-high-exponents", &wants, 5, 8);
    assert_eq!(exponents(&set), (100..108).collect::<Vec<u32>>());
}

fn repair_large_slices() {
    let wants = vec![
        ("big.bin", Want::Bad(&[1, 3])),
        ("small.bin", Want::Bad(&[0])),
    ];
    let (set, _) = check_damaged("repair-large-slices", &wants, 3, 3);
    assert_eq!(set.slice_size, 32768);
}

fn repair_short_last_slice() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[2]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[4]));
    check_damaged("repair-short-last-slice", &wants, 2, 8);
}

fn repair_small_slices() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0, 50]));
    let wants = with(wants, "gamma.dat", Want::Bad(&[3, 4, 5, 81]));
    let wants = with(wants, "docs/delta.bin", Want::Bad(&[80, 169]));
    let (set, _) = check_damaged("repair-small-slices", &wants, 8, 12);
    assert_eq!(set.slice_size, 100);
    assert_eq!(set.total_slices(), 120 + 15 + 82 + 170);
}

fn damaged_zeroed_range() {
    let wants = with(base_wants(), "alpha.bin", Want::Bad(&[0, 1, 2]));
    check_damaged("damaged-zeroed-range", &wants, 3, 8);
}

fn damaged_too_many() {
    let wants = with(base_wants(), "alpha.bin", Want::Missing);
    let wants = with(wants, "docs/delta.bin", Want::Missing);
    let wants = with(wants, "beta.txt", Want::Bad(&[0]));
    let (_, report) = check_damaged("damaged-too-many", &wants, 9, 8);
    assert!(!report.repairable());
}

fn damaged_oversize() {
    let wants = with(base_wants(), "gamma.dat", Want::Oversize(&[]));
    let (_, report) = check_damaged("damaged-oversize", &wants, 0, 8);
    assert!(report.repairable());
}

// Rename by hash -----------------------------------------------------------------------------

/// `mapping.txt`: obfuscated name to original name.
fn mapping(case: &str) -> BTreeMap<String, String> {
    String::from_utf8(read(case, "mapping.txt"))
        .unwrap()
        .lines()
        .map(|l| {
            let (obf, name) = l.split_once(' ').unwrap();
            (obf.to_owned(), name.to_owned())
        })
        .collect()
}

struct Obfuscated {
    set: RecoverySet,
    /// Obfuscated payload file name to what `identify` made of it.
    identified: BTreeMap<String, Option<FileId>>,
    mapping: BTreeMap<String, String>,
}

/// The whole flow the engine will run: classify by magic, scan, then identify what is left.
fn open_obfuscated(case: &str) -> Obfuscated {
    let mapping = mapping(case);
    let par2 = par2_names(case);
    let expected_par2: Vec<&String> = mapping
        .keys()
        .filter(|k| mapping[*k].ends_with(".par2"))
        .collect();
    assert_eq!(
        par2.iter().collect::<Vec<_>>(),
        expected_par2,
        "magic classification"
    );
    let set = RecoverySet::from_scans(scans_of(case, &par2)).unwrap();

    let mut identified = BTreeMap::new();
    for obf in mapping.keys().filter(|k| !par2.contains(k)) {
        let path = case_dir(case).join(obf);
        let length = fs::metadata(&path).unwrap().len();
        let head = first_16k_md5(File::open(&path).unwrap()).unwrap();
        identified.insert(obf.clone(), set.identify(head, length));
    }
    Obfuscated {
        set,
        identified,
        mapping,
    }
}

impl Obfuscated {
    fn name_of(&self, obf: &str) -> Option<&str> {
        self.identified[obf].map(|id| self.set.file(id).unwrap().name.as_str())
    }

    fn verify(&self, case: &str) -> DamageReport {
        let files = self
            .identified
            .iter()
            .filter_map(|(obf, id)| {
                id.map(|id| (id, Some(File::open(case_dir(case).join(obf)).unwrap())))
            })
            .collect();
        self.set.verify(files).unwrap()
    }
}

fn obfuscated() {
    let o = open_obfuscated("obfuscated");
    for obf in o.identified.keys() {
        assert_eq!(o.name_of(obf), Some(o.mapping[obf].as_str()), "{obf}");
    }
    assert_eq!(o.identified.len(), 4);
    // par2 matched the same four files by content.
    let v = verdict("obfuscated");
    assert_eq!(v.matches.len(), 4);
    for (obf, name) in &v.matches {
        assert_eq!(o.name_of(obf), Some(name.as_str()));
    }
    // Names in the packets are the originals, whatever the files are called now.
    assert!(o.mapping.values().any(|n| n == "docs/delta.bin"));
    let report = o.verify("obfuscated");
    assert_report(&o.set, &report, &base_wants(), 0, 8);
}

fn obfuscated_damaged_head() {
    let o = open_obfuscated("obfuscated-damaged-head");
    let unidentified: Vec<&str> = o
        .identified
        .iter()
        .filter(|(_, id)| id.is_none())
        .map(|(obf, _)| o.mapping[obf].as_str())
        .collect();
    assert_eq!(unidentified, vec!["docs/delta.bin", "gamma.dat"]);
    for obf in o.identified.keys() {
        if let Some(name) = o.name_of(obf) {
            assert_eq!(name, o.mapping[obf]);
        }
    }
    // par2 does find these two, by their blocks; the head hash cannot, and says so.
    let v = verdict("obfuscated-damaged-head");
    assert_eq!(v.matches.len(), 2);
    assert_eq!(v.partial.len(), 2);
    for (obf, (name, ..)) in &v.partial {
        assert_eq!(o.mapping[obf], *name);
        assert_eq!(o.identified[obf], None);
    }
    for (obf, name) in &v.matches {
        assert_eq!(o.name_of(obf), Some(name.as_str()));
    }
    let report = o.verify("obfuscated-damaged-head");
    let wants = with(base_wants(), "docs/delta.bin", Want::Missing);
    let wants = with(wants, "gamma.dat", Want::Missing);
    assert_report(&o.set, &report, &wants, 7, 8);
}

fn obfuscated_damaged_tail() {
    let o = open_obfuscated("obfuscated-damaged-tail");
    for obf in o.identified.keys() {
        assert_eq!(o.name_of(obf), Some(o.mapping[obf].as_str()), "{obf}");
    }
    let report = o.verify("obfuscated-damaged-tail");
    let wants = with(base_wants(), "docs/delta.bin", Want::Bad(&[4]));
    assert_report(&o.set, &report, &wants, 1, 8);
    let v = verdict("obfuscated-damaged-tail");
    assert_eq!(v.data_blocks, Some((10, 11)));
    assert_eq!(v.partial.len(), 1);
    assert_eq!(v.partial.values().next().unwrap().0, "docs/delta.bin");
}

fn obfuscated_identical_files() {
    let o = open_obfuscated("obfuscated-identical-files");
    assert_eq!(o.set.files.len(), 3);
    let twins: Vec<&String> = o
        .mapping
        .iter()
        .filter(|(_, n)| n.starts_with("copy-"))
        .map(|(obf, _)| obf)
        .collect();
    assert_eq!(twins.len(), 2);
    for obf in &twins {
        assert_eq!(
            o.identified[*obf], None,
            "identical files must not be guessed"
        );
        let path = case_dir("obfuscated-identical-files").join(obf);
        let head = first_16k_md5(File::open(&path).unwrap()).unwrap();
        let length = fs::metadata(&path).unwrap().len();
        let candidates: BTreeSet<FileId> = o.set.candidates(head, length).collect();
        let want: BTreeSet<FileId> = ["copy-a.bin", "copy-b.bin"]
            .iter()
            .map(|n| id_of(&o.set, n))
            .collect();
        assert_eq!(candidates, want);
    }
    let other = o
        .mapping
        .iter()
        .find(|(_, n)| *n == "other.bin")
        .map(|(obf, _)| obf)
        .unwrap();
    assert_eq!(o.name_of(other), Some("other.bin"));
    // Without a guess for the twins, only the third file can be checked: the others are missing.
    let report = o.verify("obfuscated-identical-files");
    let wants = [
        ("copy-a.bin", Want::Missing),
        ("copy-b.bin", Want::Missing),
        ("other.bin", Want::Complete),
    ];
    assert_report(&o.set, &report, &wants, 4, 4);
}

// Packet-level cases -------------------------------------------------------------------------

fn corrupt_packet_middle() {
    let case = "corrupt-packet-middle";
    let intact_path = case_dir(case).join("index-intact.par2");
    let volumes: Vec<String> = par2_names(case)
        .into_iter()
        .filter(|n| n.starts_with("multi.vol"))
        .collect();
    assert_eq!(volumes.len(), 3);
    let reference = RecoverySet::from_scans([scan_file(&intact_path)]).unwrap();
    assert_eq!(scan_file(&intact_path).corrupt_packets, 0);
    let beta = id_of(&reference, "beta.txt");
    let gamma = id_of(&reference, "gamma.dat");

    let one = |name: &str| scan_file(&case_dir(case).join(name));

    // A flipped bit in the middle of the index loses exactly that packet.
    let flipped = one("index-flipped-body.par2");
    assert_eq!(flipped.corrupt_packets, 1);
    match RecoverySet::from_scans([flipped.clone()]) {
        Err(Par2Error::Inconsistent { reason }) => {
            assert_eq!(reason, Inconsistency::MissingDescription(beta));
        }
        other => panic!("{other:?}"),
    }

    // A longer length field that still fits in the file loses only that packet too: the scan
    // restarts at the next magic inside the claimed extent.
    let long = one("index-bad-length.par2");
    assert_eq!(long.corrupt_packets, 1);
    match RecoverySet::from_scans([long.clone()]) {
        Err(Par2Error::Inconsistent { reason }) => {
            assert_eq!(reason, Inconsistency::MissingChecksums(gamma));
        }
        other => panic!("{other:?}"),
    }

    // Junk between packets costs the junk, not the neighbours.
    let junk = one("index-junk-between.par2");
    assert_eq!(junk.corrupt_packets, 2);
    let from_junk = RecoverySet::from_scans([junk]).unwrap();
    assert_eq!(from_junk.files, reference.files);

    // The volumes repeat the index packets, so a damaged index plus the volumes is complete.
    let vol_scans: Vec<Scan> = volumes.iter().map(|n| one(n)).collect();
    for damaged in [flipped, long] {
        let set =
            RecoverySet::from_scans(std::iter::once(damaged).chain(vol_scans.clone())).unwrap();
        assert_eq!(set.files, reference.files);
        assert_eq!(exponents(&set), (0..8).collect::<Vec<u32>>());
    }
}

fn duplicate_packets() {
    let case = "duplicate-packets";
    let names = par2_names(case);
    assert_eq!(names.len(), 6);
    let reference = RecoverySet::from_scans(scans_of(
        case,
        &names
            .iter()
            .filter(|n| n.starts_with("multi"))
            .cloned()
            .collect::<Vec<_>>(),
    ))
    .unwrap();

    let copy = scan_file(&case_dir(case).join("copy-of-index.par2"));
    let index = scan_file(&case_dir(case).join("multi.par2"));
    assert_eq!(read(case, "copy-of-index.par2"), read(case, "multi.par2"));
    let both = RecoverySet::from_scans([copy, index]).unwrap();
    assert_eq!(both.files, reference.files);

    // One file holding the index twice and two volumes: repeats inside a file are kept once.
    let concat = scan_file(&case_dir(case).join("concatenated.par2"));
    assert_eq!(concat.corrupt_packets, 0);
    let alone = RecoverySet::from_scans([concat]).unwrap();
    assert_eq!(alone.files, reference.files);
    assert_eq!(exponents(&alone), (0..6).collect::<Vec<u32>>());

    // Every file together: still 8 distinct blocks, 4 files, and the first source wins.
    let all = RecoverySet::from_scans(scans_of(case, &names)).unwrap();
    assert_eq!(all.files, reference.files);
    assert_eq!(exponents(&all), (0..8).collect::<Vec<u32>>());
    let first_sources: Vec<&str> = all
        .recovery_blocks
        .iter()
        .map(|b| names[b.source].as_str())
        .collect();
    assert_eq!(
        first_sources,
        vec![
            "concatenated.par2",
            "concatenated.par2",
            "concatenated.par2",
            "concatenated.par2",
            "concatenated.par2",
            "concatenated.par2",
            "multi.vol6+2.par2",
            "multi.vol6+2.par2",
        ]
    );
}

fn unknown_packet_type() {
    let case = "unknown-packet-type";
    let s = scan_file(&case_dir(case).join("multi.par2"));
    assert_eq!(s.corrupt_packets, 0);
    assert_eq!(s.unknown_packets, 3);
    let set = RecoverySet::from_scans([s]).unwrap();
    let plain =
        RecoverySet::from_scans([scan_file(&case_dir("multi-file").join("multi.par2"))]).unwrap();
    assert_eq!(set.files, plain.files);
    assert_eq!(set.id, plain.id);
    assert_eq!(set.creator, plain.creator);
    let all = set_of(case);
    assert_eq!(exponents(&all), (0..8).collect::<Vec<u32>>());
}

fn recovery_volume_damaged() {
    let case = "recovery-volume-damaged";
    let damaged = scan_file(&case_dir(case).join("multi.vol3+3.par2"));
    assert_eq!(damaged.corrupt_packets, 1);
    let set = set_of(case);
    // The second recovery packet of the second volume is gone, as par2 also found.
    assert_eq!(exponents(&set), vec![0, 1, 2, 3, 5, 6, 7]);
    let report = verify_plain(case, &set);
    assert_report(&set, &report, &base_wants(), 0, 7);
    assert_agrees_with_par2(case, &set, &report);
}

fn recovery_volume_truncated() {
    let case = "recovery-volume-truncated";
    let cut = scan_file(&case_dir(case).join("multi.vol3+3.par2"));
    assert_eq!(cut.corrupt_packets, 1);
    let set = set_of(case);
    assert_eq!(exponents(&set), vec![0, 1, 2, 3, 4, 6, 7]);
    let report = verify_plain(case, &set);
    assert_report(&set, &report, &base_wants(), 0, 7);
    assert_agrees_with_par2(case, &set, &report);
}

#[test]
fn every_fixture_directory_has_an_assertion() {
    let on_disk: BTreeSet<String> = fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_dir())
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    let registered: BTreeSet<String> = CASES.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(
        on_disk.difference(&registered).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "fixture directories with no assertion"
    );
    assert_eq!(
        registered.difference(&on_disk).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "registered cases with no fixture directory"
    );
    assert_eq!(registered.len(), CASES.len(), "a case is registered twice");
}

#[test]
fn every_fixture_case() {
    let mut failed = Vec::new();
    for (name, case) in CASES {
        if std::panic::catch_unwind(case).is_err() {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "failing fixture cases: {failed:?}");
}
