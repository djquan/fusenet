//! Differential tests: every compressed RAR 4 entry under `fixtures/rar` must decode to the
//! bytes `unrar` extracted, recorded in `expected.sha256`. The packed bytes come from the same
//! header parser the archive reader uses, so these tests exercise the decoder exactly as the
//! reader will hand it data.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::ppmd::Paths;
use super::*;
use crate::model::{Checksum, EntryKind, Method};
use crate::rar4;
use crate::volume::{Encryption, Header, RawFile};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/rar")
}

pub(super) struct PackedEntry {
    pub(super) path: String,
    pub(super) file: RawFile,
    pub(super) packed: Vec<u8>,
}

/// The entries of a RAR 4 case with their packed bytes joined across volumes. `None` when the
/// case is not an unencrypted RAR 4 archive.
pub(super) fn packed_entries(case: &str) -> Option<Vec<PackedEntry>> {
    let dir = fixtures_dir().join(case);
    let mut volumes = Vec::new();
    for item in fs::read_dir(&dir).unwrap() {
        let path = item.unwrap().path();
        if path.file_name().unwrap() == "expected.sha256" {
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        if !bytes.starts_with(&rar4::SIGNATURE) {
            return None;
        }
        let mut cursor = Cursor::new(&bytes[..]);
        let mut headers = rar4::Headers::new(bytes.len() as u64);
        let mut files = Vec::new();
        let number = loop {
            match headers.next(&mut cursor).ok()? {
                Header::Number(_) => {}
                Header::File(file) => files.push(file),
                Header::End { number, .. } => break number,
            }
        };
        volumes.push((number.unwrap(), bytes, files));
    }
    volumes.sort_by_key(|v| v.0);
    let mut entries: Vec<PackedEntry> = Vec::new();
    for (_, bytes, files) in volumes {
        for file in files {
            if file.encryption != Encryption::None {
                return None;
            }
            let data = &bytes[file.data_offset as usize..][..file.packed_size as usize];
            if file.split_before {
                let last = entries.last_mut()?;
                last.packed.extend_from_slice(data);
                last.file.checksum = file.checksum;
            } else {
                entries.push(PackedEntry {
                    path: file.path.as_str().to_owned(),
                    packed: data.to_vec(),
                    file,
                });
            }
        }
    }
    Some(entries)
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn expected(case: &str) -> BTreeMap<String, String> {
    fs::read_to_string(fixtures_dir().join(case).join("expected.sha256"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path.to_owned(), hash.to_owned())
        })
        .collect()
}

pub(super) struct Decoded {
    /// Each file entry's path and bytes, in archive order.
    pub(super) files: Vec<(String, Vec<u8>)>,
    /// The standard filters the streams defined.
    pub(super) filters: BTreeSet<String>,
    /// What the decoding went through, summed over the entries.
    pub(super) stats: Stats,
    /// The rare paths of the PPMd model, taken over the entries.
    pub(super) paths: Paths,
}

/// Decodes every entry of a case in archive order with one decoder, the way a solid run does.
pub(super) fn decode_case(case: &str) -> Result<Decoded, RarError> {
    let entries = packed_entries(case).unwrap();
    let mut decoder: Option<Unpack3> = None;
    let mut results = Vec::new();
    let mut kinds = BTreeSet::new();
    let mut stats = Stats::default();
    let mut paths = Paths::default();
    for entry in entries {
        if entry.file.kind == EntryKind::Directory {
            continue;
        }
        let mut out = Vec::new();
        match entry.file.method {
            Method::Stored => out = entry.packed.clone(),
            Method::Compressed {
                version,
                dictionary,
            } => {
                check_version(version)?;
                let decoder = decoder.get_or_insert_with(|| Unpack3::new(dictionary));
                decoder.unpack(
                    &mut &entry.packed[..],
                    entry.file.unpacked_size,
                    entry.file.solid,
                    &mut out,
                )?;
                kinds.extend(decoder.filter_kinds().iter().map(|k| format!("{k:?}")));
                paths = decoder.ppmd.model.paths;
                stats = decoder.stats();
            }
        }
        results.push((entry.path, out));
    }
    Ok(Decoded {
        files: results,
        filters: kinds,
        stats,
        paths,
    })
}

fn assert_matches_unrar(case: &str) {
    let want = expected(case);
    let got = decode_case(case)
        .unwrap_or_else(|e| panic!("{case}: {e}"))
        .files;
    let mut names: Vec<&str> = got.iter().map(|(p, _)| p.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        want.keys().map(String::as_str).collect::<Vec<_>>(),
        "{case}: entry names"
    );
    let entries = packed_entries(case).unwrap();
    for ((path, data), entry) in got
        .iter()
        .zip(entries.iter().filter(|e| e.file.kind == EntryKind::File))
    {
        assert_eq!(data.len() as u64, entry.file.unpacked_size, "{case} {path}");
        assert_eq!(&sha256_hex(data), &want[path], "{case} {path}");
        if let Checksum::Crc32(crc) = entry.file.checksum {
            assert_eq!(crc32fast::hash(data), crc, "{case} {path}: stored CRC");
        }
    }
}

/// Fixtures the corpus walk must reach, so a parser change cannot make it skip them silently.
const REQUIRED: &[&str] = &[
    "rar4-compressed",
    "rar4-filter-audio",
    "rar4-filter-delta",
    "rar4-filter-e8",
    "rar4-filter-e8e9",
    "rar4-filter-rgb",
    "rar4-filter-then-ppmd",
    "rar4-lz-dict-4m",
    "rar4-lz-dict-64k",
    "rar4-lz-edge",
    "rar4-lz-m1",
    "rar4-lz-m2",
    "rar4-lz-m3",
    "rar4-lz-m4",
    "rar4-lz-m5",
    "rar4-lz-multivolume",
    "rar4-lz-records",
    "rar4-lz-solid",
    "rar4-lz-solid-multivolume",
    "rar4-lz-wrap",
    "rar4-lz-solid-delta",
    "rar4-lz-solid-incompressible",
];

fn rar4_cases() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("rar4-"))
        .collect();
    names.sort();
    names
}

/// Every unencrypted RAR 4 fixture that holds a compressed entry decodes to what `unrar` wrote.
#[test]
fn every_compressed_rar4_fixture_matches_unrar() {
    let mut checked = Vec::new();
    for name in rar4_cases() {
        let Some(entries) = packed_entries(&name) else {
            continue;
        };
        // Patched copies have their own tests.
        if name.starts_with("rar4-legacy-") {
            continue;
        }
        if entries
            .iter()
            .any(|e| matches!(e.file.method, Method::Compressed { .. }))
        {
            assert_matches_unrar(&name);
            checked.push(name);
        }
    }
    for required in REQUIRED {
        assert!(
            checked.iter().any(|c| c == required),
            "{required} was not checked"
        );
    }
}

/// What the PPMd fixtures go through, so that none can quietly stop covering its path.
#[test]
fn ppmd_fixtures_cover_their_paths() {
    // A mixed file switches between block types, with a PPMd block after LZ ones.
    let auto = decode_case("rar4-ppmd-auto").unwrap().stats;
    assert!(auto.lz_blocks >= 2 && auto.ppmd_blocks >= 1, "{auto:?}");

    // A small model runs out of memory and restarts, which the stream never announces.
    let restart = decode_case("rar4-ppmd-restart").unwrap();
    let paths = restart.paths;
    assert!(paths.restarts >= 3, "{paths:?}");
    // Running out of memory exercises the allocator's slow paths: merging free blocks and
    // splitting a bigger block.
    assert!(
        paths.glued > 0 && paths.split_blocks > 0 && paths.rescaled > 0,
        "{paths:?}"
    );
    // With more memory the frequencies rescale instead: symbols are dropped from a context,
    // its symbol list shrinks, and a context can be left with one symbol.
    let roomy = decode_case("rar4-ppmd-order2").unwrap().paths;
    assert!(
        roomy.shrunk > 0 && roomy.dropped_symbols > 0 && roomy.collapsed_to_one > 0,
        "{roomy:?}"
    );
    assert_eq!(decode_case("rar4-ppmd").unwrap().paths.restarts, 0);

    // Text with long repeats uses the in-band match commands; the chosen escape byte is not 2,
    // so the block headers carry the escape flag.
    let text = decode_case("rar4-ppmd").unwrap().stats;
    assert!(
        text.ppmd_long_matches > 0 && text.ppmd_repeats > 0,
        "{text:?}"
    );
    assert!(text.ppmd_escaped_escapes > 0, "{text:?}");

    // A solid chain goes from an LZ entry into a PPMd entry with a fresh model and on into one
    // that continues that model.
    let solid = decode_case("rar4-ppmd-solid").unwrap().stats;
    assert!(solid.lz_blocks >= 1 && solid.ppmd_blocks >= 2, "{solid:?}");

    // A solid chain that goes from PPMd to LZ and back, so a PPMd entry is followed by an LZ one
    // that keeps the code lengths of the last LZ table, and by a PPMd one that keeps the model.
    let auto = decode_case("rar4-ppmd-solid-auto").unwrap().stats;
    assert!(auto.lz_blocks >= 2 && auto.ppmd_blocks >= 3, "{auto:?}");

    // rar ends an entry with an empty block before the end marker, and the entries after it
    // start without a table header.
    let delta = decode_case("rar4-lz-solid-delta").unwrap().stats;
    assert!(delta.trailing_blocks >= 2, "{delta:?}");

    // An LZ block defines a filter and a PPMd block follows it.
    let mixed = decode_case("rar4-filter-then-ppmd").unwrap();
    assert!(mixed.stats.lz_blocks >= 1 && mixed.stats.ppmd_blocks >= 1);
    assert!(mixed.filters.contains("E8"));
}

/// The `-mc` switches and the data make rar choose a filter, so a fixture can silently stop
/// covering one if rar changes its mind. Pin which standard program each fixture defines.
#[test]
fn filter_fixtures_define_the_filter_they_are_named_for() {
    for (case, kind) in [
        ("rar4-filter-audio", "Audio"),
        ("rar4-filter-delta", "Delta"),
        ("rar4-filter-e8", "E8"),
        ("rar4-filter-e8e9", "E8E9"),
        ("rar4-filter-rgb", "Rgb"),
    ] {
        let kinds = decode_case(case).unwrap().filters;
        assert_eq!(kinds, BTreeSet::from([kind.to_owned()]), "{case}");
    }
}

#[test]
fn a_ppmd_block_that_asks_for_more_than_the_limit_is_corrupt() {
    let entries = packed_entries("rar4-ppmd-order2").unwrap();
    let entry = &entries[0];
    let size = entry.file.unpacked_size;
    // The block declares 16 MB of model memory.
    let mut decoder = Unpack3::new(1 << 20).with_ppmd_limit(8 << 20);
    let result = decoder.unpack(&mut &entry.packed[..], size, false, &mut Vec::new());
    assert!(matches!(
        result,
        Err(RarError::Corrupt {
            reason: CorruptReason::Rar4Ppmd,
            ..
        })
    ));
    let mut out = Vec::new();
    Unpack3::new(1 << 20)
        .with_ppmd_limit(16 << 20)
        .unpack(&mut &entry.packed[..], size, false, &mut out)
        .unwrap();
    assert_eq!(out.len() as u64, size);
}

/// Entries that claim an old unpack version are refused whatever their bytes hold.
#[test]
fn rar_1_5_and_2_0_entries_are_unsupported() {
    for (case, version) in [
        ("rar4-legacy-v15", 15),
        ("rar4-legacy-v20", 20),
        ("rar4-legacy-v26", 26),
    ] {
        let entries = packed_entries(case).unwrap();
        let Method::Compressed { version: seen, .. } = entries[0].file.method else {
            panic!("{case}: the first entry is not compressed");
        };
        assert_eq!(seen, version);
        let err = decode_case(case).err().unwrap();
        assert!(
            matches!(
                err,
                RarError::UnsupportedArchive {
                    reason: Unsupported::LegacyMethod
                }
            ),
            "{case}: {err:?}"
        );
    }
}

/// Flipping any bit of real compressed data either fails cleanly or changes the output; it
/// never panics and never writes past the declared size. Only the start of each stream is
/// decoded and flipped, so the test stays quick in a debug build.
#[test]
fn flipped_bits_in_real_streams_never_panic() {
    for case in [
        "rar4-compressed",
        "rar4-ppmd-order2",
        "rar4-filter-audio",
        "rar4-filter-e8",
        "rar4-lz-m5",
    ] {
        let entries = packed_entries(case).unwrap();
        let entry = entries
            .iter()
            .find(|e| matches!(e.file.method, Method::Compressed { .. }))
            .unwrap();
        let Method::Compressed { dictionary, .. } = entry.file.method else {
            unreachable!();
        };
        let size = entry.file.unpacked_size.min(12_000);
        let bits = entry.packed.len().min(1500) * 8;
        let mut runs = 0;
        for bit in (0..bits).step_by(bits / 120) {
            let mut flipped = entry.packed.clone();
            flipped[bit / 8] ^= 1 << (bit % 8);
            let mut out = Vec::new();
            let result = Unpack3::new(dictionary).unpack(&mut &flipped[..], size, false, &mut out);
            match result {
                Ok(()) => assert_eq!(out.len() as u64, size),
                Err(RarError::Truncated { .. } | RarError::Corrupt { .. }) => {
                    assert!(out.len() as u64 <= size);
                }
                Err(other) => panic!("{case} bit {bit}: {other:?}"),
            }
            runs += 1;
        }
        assert!(runs >= 100, "{case}: {runs}");
    }
}

/// A solid run whose first entry is damaged either fails there or carries garbage forward; the
/// later entries must still come back as errors or output, never a panic.
#[test]
fn a_damaged_solid_chain_never_panics() {
    for case in ["rar4-lz-solid", "rar4-ppmd-solid"] {
        let entries = packed_entries(case).unwrap();
        for bit in (0..entries[0].packed.len() * 8).step_by(entries[0].packed.len() * 8 / 8) {
            let mut decoder: Option<Unpack3> = None;
            for (i, entry) in entries.iter().enumerate() {
                let Method::Compressed { dictionary, .. } = entry.file.method else {
                    continue;
                };
                let mut packed = entry.packed.clone();
                if i == 0 {
                    packed[bit / 8] ^= 1 << (bit % 8);
                }
                let mut out = Vec::new();
                let _ = decoder
                    .get_or_insert_with(|| Unpack3::new(dictionary))
                    .unpack(
                        &mut &packed[..],
                        entry.file.unpacked_size,
                        entry.file.solid,
                        &mut out,
                    );
                assert!(out.len() as u64 <= entry.file.unpacked_size);
            }
        }
    }
}

/// An opt-in differential run: `FUSENET_RAR4_CAMPAIGN` names a directory of archives made by
/// `fixtures/scripts/rar/rar4-campaign.py` (random methods, dictionaries, solid and volume
/// settings, PPMd parameters and filter modules), each with the hashes `unrar` extracted.
/// Missing input fails the test rather than passing it.
#[test]
#[ignore = "needs archives made with rar; set FUSENET_RAR4_CAMPAIGN"]
fn campaign_archives_match_unrar() {
    let root = PathBuf::from(
        std::env::var("FUSENET_RAR4_CAMPAIGN")
            .expect("set FUSENET_RAR4_CAMPAIGN to a directory made by rar4-campaign.py"),
    );
    let mut cases: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "no cases in {}", root.display());
    let mut failures = Vec::new();
    for case in &cases {
        let name = case.to_string_lossy().into_owned();
        assert!(
            packed_entries(&name).is_some(),
            "{name} is not a RAR 4 case"
        );
        if std::panic::catch_unwind(|| assert_matches_unrar(&name)).is_err() {
            let args = fs::read_to_string(format!("{name}.args")).unwrap_or_default();
            failures.push(format!("{name} [{}]", args.trim()));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} archives differ from unrar: {failures:#?}",
        failures.len(),
        cases.len()
    );
}

/// Decodes `first` as a fresh entry and then `second` as the next entry of a solid run, the way
/// the `rar4_unpack` fuzz target does with one decoder.
fn solid_pair(
    dictionary: u64,
    first: (&[u8], u64),
    second: (&[u8], u64),
) -> [Result<Vec<u8>, RarError>; 2] {
    let mut decoder = Unpack3::new(dictionary).with_ppmd_limit(8 << 20);
    [(first, false), (second, true)].map(|((packed, size), solid)| {
        let mut out = Vec::new();
        decoder
            .unpack(&mut &packed[..], size, solid, &mut out)
            .map(|()| out)
    })
}

/// Two `rar4_unpack` fuzz finds, minimised. The first entry is an order-15 PPMd block of 12
/// bytes; reading its end-of-entry marker fails part way through an escape, after the model has
/// moved to a shorter context but before it has learnt a symbol. The second entry is solid and
/// its PPMd block continues the model without a reset, which once walked that half-updated
/// model out of its arena.
#[test]
fn a_ppmd_model_cut_off_mid_symbol_is_not_continued() {
    let cases: [(&[u8], &[u8], u64); 2] = [
        (
            &[0xAE, 0x00, 0x2D, 0x00, 0x00, 0x00, 0x00, 0x07],
            &[0xC1, 0x0E, 0x28, 0xFB, 0x73, 0x73],
            0x01_0000,
        ),
        (
            &[0xAE, 0x00, 0x2D, 0xFF, 0xFF, 0xFF, 0xFF],
            &[0x95, 0x2B, 0x00, 0x00, 0x00],
            0x01_FFFF,
        ),
    ];
    for (first, second, second_size) in cases {
        let [first, second] = solid_pair(128 << 10, (first, 12), (second, second_size));
        assert_eq!(first.unwrap().len(), 12);
        assert!(
            matches!(
                second,
                Err(RarError::Corrupt {
                    reason: CorruptReason::Rar4Ppmd,
                    ..
                })
            ),
            "{second:?}"
        );
    }
}
