//! The compressed RAR 5.0 corpus: every method, dictionary sizes, solid chains, volumes,
//! encryption, each filter, hand-written streams and streams that must be refused.
//!
//! Registered in `fixtures.rs`, whose registry fails for any fixture directory without an
//! assertion here. Expected bytes come from `expected.sha256`, written by `unrar`.

use std::io::Cursor;

use super::*;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

/// A compressed entry of algorithm version 0 with the dictionary rar recorded.
fn packed(path: &'static str, size: u64, dictionary: u64) -> Want {
    file(path, size).compressed(0, dictionary)
}

fn rar5(case: &str, password: Option<&str>, wants: &[Want]) {
    succeeds(case, password, Format::Rar5, wants);
}

/// Opens with the default options, whose dictionary cap is 1 GiB.
fn open_default(case: &str) -> Result<Archive<VolumeSet<File>>, RarError> {
    let volumes = volume_paths(case)
        .iter()
        .map(|p| File::open(p).unwrap())
        .collect();
    open_set(volumes, &OpenOptions::default())
}

pub(super) const CASES: &[(&str, Case)] = &[
    ("rar5-bench-64m", bench_64m),
    ("rar5-bad-block-checksum", bad_block_checksum),
    (
        "rar5-bad-block-ends-inside-a-code",
        bad_block_ends_inside_a_code,
    ),
    ("rar5-bad-block-size-field", bad_block_size_field),
    (
        "rar5-bad-empty-block-with-tables",
        bad_empty_block_with_tables,
    ),
    ("rar5-bad-filter-overlap", bad_filter_overlap),
    ("rar5-bad-filter-past-end", bad_filter_past_end),
    ("rar5-bad-filter-too-long", bad_filter_too_long),
    ("rar5-bad-filter-unknown-type", bad_filter_unknown_type),
    ("rar5-bad-invalid-code", bad_invalid_code),
    ("rar5-bad-match-before-start", bad_match_before_start),
    ("rar5-bad-match-past-dictionary", bad_match_past_dictionary),
    ("rar5-bad-missing-tables", bad_missing_tables),
    ("rar5-bad-newer-version", bad_newer_version),
    ("rar5-bad-no-data", bad_no_data),
    ("rar5-bad-output-overrun", bad_output_overrun),
    ("rar5-bad-output-short", bad_output_short),
    ("rar5-bad-oversubscribed-table", bad_oversubscribed_table),
    ("rar5-bad-too-many-filters", bad_too_many_filters),
    ("rar5-bad-truncated-block", bad_truncated_block),
    ("rar5-compressed-encrypted", compressed_encrypted),
    (
        "rar5-compressed-encrypted-headers",
        compressed_encrypted_headers,
    ),
    (
        "rar5-compressed-encrypted-multivolume",
        compressed_encrypted_multivolume,
    ),
    ("rar5-compressed-multivolume", compressed_multivolume),
    ("rar5-crafted-filters", crafted_filters),
    ("rar5-crafted-matches", crafted_matches),
    ("rar5-crafted-solid", crafted_solid),
    ("rar5-crafted-tables", crafted_tables),
    ("rar5-crafted-version1", crafted_version1),
    (
        "rar5-damaged-compressed-encrypted-flipped",
        damaged_compressed_encrypted_flipped,
    ),
    (
        "rar5-damaged-compressed-flipped-block-header",
        damaged_compressed_flipped_block_header,
    ),
    (
        "rar5-damaged-compressed-flipped-data",
        damaged_compressed_flipped_data,
    ),
    (
        "rar5-damaged-compressed-flipped-tables",
        damaged_compressed_flipped_tables,
    ),
    (
        "rar5-damaged-compressed-multivolume-flipped",
        damaged_compressed_multivolume_flipped,
    ),
    (
        "rar5-damaged-solid-flipped-data",
        damaged_solid_flipped_data,
    ),
    ("rar5-data-constant", data_constant),
    ("rar5-data-incompressible", data_incompressible),
    ("rar5-data-tiny", data_tiny),
    ("rar5-data-tiny-solid", data_tiny_solid),
    ("rar5-dict-128k", dict_128k),
    ("rar5-dict-256m", dict_256m),
    ("rar5-dict-256m-small-data", dict_256m_small_data),
    ("rar5-dict-4608m-version1", dict_4608m_version1),
    ("rar5-dict-4m", dict_4m),
    ("rar5-filter-delta-2ch", filter_delta_2ch),
    ("rar5-filter-delta-3ch", filter_delta_3ch),
    ("rar5-filter-delta-4ch", filter_delta_4ch),
    ("rar5-filter-delta-audio", filter_delta_audio),
    ("rar5-filter-delta-bitmap", filter_delta_bitmap),
    ("rar5-filter-x86", filter_x86),
    ("rar5-filter-x86-calls", filter_x86_calls),
    ("rar5-method-1", method_1),
    ("rar5-method-2", method_2),
    ("rar5-method-3", method_3),
    ("rar5-method-4", method_4),
    ("rar5-method-5", method_5),
    ("rar5-solid-dict128k", solid_dict128k),
    ("rar5-solid-encrypted", solid_encrypted),
    ("rar5-solid-m5", solid_m5),
    ("rar5-solid-reused-tables", solid_reused_tables),
    ("rar5-solid-mixed", solid_mixed),
    ("rar5-solid-multivolume", solid_multivolume),
];

// ---- methods and dictionaries ---------------------------------------------------------------

fn method(case: &str) {
    rar5(case, None, &[packed("words.txt", 300_000, 512 * KIB)]);
}
fn method_1() {
    method("rar5-method-1");
}
fn method_2() {
    method("rar5-method-2");
}
fn method_3() {
    method("rar5-method-3");
}
fn method_4() {
    method("rar5-method-4");
}
fn method_5() {
    method("rar5-method-5");
}

fn dict_128k() {
    rar5(
        "rar5-dict-128k",
        None,
        &[
            packed("words.txt", 300_000, 128 * KIB),
            packed("x86.bin", 200_000, 128 * KIB),
        ],
    );
}

fn dict_4m() {
    rar5(
        "rar5-dict-4m",
        None,
        &[
            packed("words.txt", 300_000, 512 * KIB),
            packed("bitmap.bin", 150_000, 512 * KIB),
        ],
    );
}

fn bench_64m() {
    rar5(
        "rar5-bench-64m",
        None,
        &[packed("pages.bin", 64 * MIB, 32 * MIB)],
    );
}

fn dict_256m_small_data() {
    rar5(
        "rar5-dict-256m-small-data",
        None,
        &[packed("words.txt", 300_000, 512 * KIB)],
    );
}

fn dict_256m() {
    rar5(
        "rar5-dict-256m",
        None,
        &[packed("far-256m.bin", 136_321_380, 256 * MIB)],
    );
}

const HUGE_SIZE: u64 = 4_718_598_500;
const HUGE_DICTIONARY: u64 = 4_831_838_208;

fn huge_want() -> Want {
    file("huge.bin", HUGE_SIZE).compressed(1, HUGE_DICTIONARY)
}

/// The entry needs a 4.7 GB window and checksum to extract, so the default run checks what
/// opening reveals; [`huge_dictionary_extracts`] does the rest.
fn dict_4608m_version1() {
    assert!(matches!(
        open_default("rar5-dict-4608m-version1"),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::DictionaryTooLarge
        })
    ));
    let archive = open_in_order("rar5-dict-4608m-version1", &[0], None).unwrap();
    assert_listing(
        "rar5-dict-4608m-version1",
        archive.entries(),
        &[huge_want()],
    );
    let oracle = expected_hashes("rar5-dict-4608m-version1");
    assert_eq!(oracle["huge.bin"].len(), 64);
}

/// A 4.7 GB entry with a 4.5 GiB dictionary, extracted in full. Takes a few seconds with
/// optimisations and much longer without: `cargo test --release -p fusenet-rar --test fixtures
/// -- --ignored`.
#[test]
#[ignore = "decodes 4.7 GB into a 4.7 GB window; run with --release --ignored"]
fn huge_dictionary_extracts() {
    use sha2::Digest;

    struct Hash(Sha256, u64);
    impl std::io::Write for Hash {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            self.1 += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut archive = open_in_order("rar5-dict-4608m-version1", &[0], None).unwrap();
    let mut sink = Hash(Sha256::new(), 0);
    archive.extract(0, &mut sink).unwrap();
    assert_eq!(sink.1, HUGE_SIZE);
    let digest: String = sink
        .0
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        digest,
        expected_hashes("rar5-dict-4608m-version1")["huge.bin"]
    );
}

// ---- solid chains ---------------------------------------------------------------------------

fn solid_mixed() {
    rar5(
        "rar5-solid-mixed",
        None,
        &[
            packed("audio16.bin", 150_000, 4 * MIB),
            packed("bitmap.bin", 150_000, 4 * MIB).solid(),
            packed("random-100k.bin", 100_000, 4 * MIB).solid(),
            packed("x86.bin", 200_000, 4 * MIB).solid(),
            packed("zeros-3m.bin", 3_000_000, 4 * MIB).solid(),
            packed("words.txt", 300_000, 4 * MIB).solid(),
            packed("words2.txt", 120_000, 4 * MIB).solid(),
        ],
    );
}

fn solid_dict128k() {
    rar5(
        "rar5-solid-dict128k",
        None,
        &[
            packed("x86.bin", 200_000, 128 * KIB),
            packed("words.txt", 300_000, 128 * KIB).solid(),
            packed("words2.txt", 120_000, 128 * KIB).solid(),
        ],
    );
}

fn solid_m5() {
    rar5("rar5-solid-m5", None, &solid_three());
}

fn solid_reused_tables() {
    rar5(
        "rar5-solid-reused-tables",
        None,
        &[
            packed("pattern.bin", 2_000_000, 8 * MIB),
            packed("small.bin", 4000, 8 * MIB).solid(),
            packed("zeros-3m.bin", 3_000_000, 8 * MIB).solid(),
        ],
    );
}

fn solid_three() -> Vec<Want> {
    vec![
        packed("x86.bin", 200_000, MIB),
        packed("words.txt", 300_000, MIB).solid(),
        packed("words2.txt", 120_000, MIB).solid(),
    ]
}

fn solid_multivolume() {
    assert_eq!(volume_paths("rar5-solid-multivolume").len(), 3);
    rar5("rar5-solid-multivolume", None, &solid_three());
}

fn solid_encrypted() {
    let wants: Vec<Want> = solid_three().into_iter().map(Want::enc).collect();
    rar5("rar5-solid-encrypted", Some(PASSWORD), &wants);
}

// ---- volumes and encryption -----------------------------------------------------------------

fn compressed_multivolume() {
    assert_eq!(volume_paths("rar5-compressed-multivolume").len(), 2);
    rar5(
        "rar5-compressed-multivolume",
        None,
        &[packed("words.txt", 300_000, 512 * KIB)],
    );
}

fn compressed_encrypted() {
    rar5(
        "rar5-compressed-encrypted",
        Some(PASSWORD),
        &[
            packed("words.txt", 300_000, 512 * KIB).enc(),
            packed("x86.bin", 200_000, 512 * KIB).enc(),
        ],
    );
    // Without the password the entries are listed and refuse to extract.
    let mut archive = open("rar5-compressed-encrypted", None).unwrap();
    assert!(matches!(
        archive.extract(0, &mut Vec::new()),
        Err(RarError::PasswordRequired)
    ));
    let mut archive = open("rar5-compressed-encrypted", Some("wrong")).unwrap();
    assert!(matches!(
        archive.extract(0, &mut Vec::new()),
        Err(RarError::WrongPassword)
    ));
}

fn compressed_encrypted_headers() {
    rar5(
        "rar5-compressed-encrypted-headers",
        Some(PASSWORD),
        &[packed("words.txt", 300_000, 512 * KIB).enc()],
    );
}

fn compressed_encrypted_multivolume() {
    assert_eq!(
        volume_paths("rar5-compressed-encrypted-multivolume").len(),
        2
    );
    rar5(
        "rar5-compressed-encrypted-multivolume",
        Some(PASSWORD),
        &[packed("words.txt", 300_000, 512 * KIB).enc()],
    );
}

// ---- filters --------------------------------------------------------------------------------

fn filter_x86() {
    rar5(
        "rar5-filter-x86",
        None,
        &[packed("x86.bin", 200_000, 256 * KIB)],
    );
}
fn filter_x86_calls() {
    rar5(
        "rar5-filter-x86-calls",
        None,
        &[packed("x86.bin", 200_000, 256 * KIB)],
    );
}
fn filter_delta_audio() {
    rar5(
        "rar5-filter-delta-audio",
        None,
        &[
            packed("audio16.bin", 150_000, 256 * KIB),
            packed("audio24.bin", 100_000, 256 * KIB),
            packed("audio8.bin", 80_000, 256 * KIB),
        ],
    );
}
fn filter_delta_bitmap() {
    rar5(
        "rar5-filter-delta-bitmap",
        None,
        &[packed("bitmap.bin", 150_000, 256 * KIB)],
    );
}
fn filter_delta_2ch() {
    rar5(
        "rar5-filter-delta-2ch",
        None,
        &[packed("audio16.bin", 150_000, 256 * KIB)],
    );
}
fn filter_delta_3ch() {
    rar5(
        "rar5-filter-delta-3ch",
        None,
        &[packed("bitmap.bin", 150_000, 256 * KIB)],
    );
}
fn filter_delta_4ch() {
    rar5(
        "rar5-filter-delta-4ch",
        None,
        &[packed("audio16.bin", 150_000, 256 * KIB)],
    );
}

// ---- kinds of data --------------------------------------------------------------------------

fn data_constant() {
    rar5(
        "rar5-data-constant",
        None,
        &[
            packed("zeros-3m.bin", 3_000_000, 4 * MIB),
            packed("pattern.bin", 2_000_000, 4 * MIB),
        ],
    );
}

fn data_incompressible() {
    // rar stores what it cannot shrink, so this entry is method 0 whatever `-m` said.
    rar5(
        "rar5-data-incompressible",
        None,
        &[file("random-100k.bin", 100_000)],
    );
}

fn data_tiny() {
    rar5(
        "rar5-data-tiny",
        None,
        &[
            file("tiny-1.bin", 1),
            packed("tiny-100.txt", 100, 128 * KIB),
            packed("tiny-2k.txt", 2000, 128 * KIB),
            file("empty.dat", 0),
        ],
    );
}

fn data_tiny_solid() {
    rar5(
        "rar5-data-tiny-solid",
        None,
        &[
            packed("tiny-1.bin", 1, MIB),
            packed("empty.dat", 0, MIB).solid(),
            packed("tiny-100.txt", 100, MIB).solid(),
            packed("tiny-2k.txt", 2000, MIB).solid(),
        ],
    );
}

// ---- hand-written streams -------------------------------------------------------------------

fn crafted_filters() {
    rar5(
        "rar5-crafted-filters",
        None,
        &[packed("filters.bin", 466_335, 128 * KIB).no_checksum()],
    );
}
fn crafted_matches() {
    rar5(
        "rar5-crafted-matches",
        None,
        &[packed("matches.bin", 1_708_476, 4 * MIB).no_checksum()],
    );
}
fn crafted_tables() {
    rar5(
        "rar5-crafted-tables",
        None,
        &[packed("tables.bin", 3030, 512 * KIB).no_checksum()],
    );
}
fn crafted_solid() {
    rar5(
        "rar5-crafted-solid",
        None,
        &[
            packed("one.bin", 3383, MIB).no_checksum(),
            packed("two.bin", 370, MIB).solid().no_checksum(),
            packed("three.bin", 230, MIB).solid().no_checksum(),
        ],
    );
}
fn crafted_version1() {
    // A 1.25 GiB dictionary is above the default cap; the listing has to survive it.
    assert!(matches!(
        open_default("rar5-crafted-version1"),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::DictionaryTooLarge
        })
    ));
    rar5(
        "rar5-crafted-version1",
        None,
        &[file("version1.bin", 3894)
            .compressed(1, 1_342_177_280)
            .no_checksum()],
    );
}

// ---- damaged --------------------------------------------------------------------------------

/// What a damaged entry may do: fail as corrupt or by its checksum. Never succeed, never panic.
fn is_damage(result: &Result<(), RarError>) -> bool {
    matches!(
        result,
        Err(RarError::Corrupt { .. } | RarError::ChecksumMismatch { .. })
    )
}

fn damaged_single(case: &str, password: Option<&str>) -> RarError {
    let mut archive = open(case, password).unwrap();
    match archive.extract(0, &mut Vec::new()) {
        Ok(()) => panic!("{case}: a damaged entry extracted"),
        Err(e) => e,
    }
}

fn damaged_compressed_flipped_data() {
    let e = damaged_single("rar5-damaged-compressed-flipped-data", None);
    assert!(
        matches!(
            e,
            RarError::Corrupt { .. } | RarError::ChecksumMismatch { entry: 0 }
        ),
        "{e:?}"
    );
}

fn damaged_compressed_flipped_tables() {
    let e = damaged_single("rar5-damaged-compressed-flipped-tables", None);
    assert!(
        matches!(
            e,
            RarError::Corrupt { .. } | RarError::ChecksumMismatch { entry: 0 }
        ),
        "{e:?}"
    );
}

fn damaged_compressed_flipped_block_header() {
    let e = damaged_single("rar5-damaged-compressed-flipped-block-header", None);
    assert!(
        matches!(
            e,
            RarError::Corrupt {
                volume: 0,
                reason: CorruptReason::BlockHeader
            }
        ),
        "{e:?}"
    );
}

fn damaged_compressed_multivolume_flipped() {
    // The flipped bit is in volume 2 (index 1), but a decoder reads one byte stream and cannot
    // say so: the error names the volume the entry starts in.
    let e = damaged_single("rar5-damaged-compressed-multivolume-flipped", None);
    assert!(
        matches!(
            e,
            RarError::Corrupt { volume: 0, .. } | RarError::ChecksumMismatch { entry: 0 }
        ),
        "{e:?}"
    );
}

fn damaged_compressed_encrypted_flipped() {
    let e = damaged_single("rar5-damaged-compressed-encrypted-flipped", Some(PASSWORD));
    assert!(
        matches!(
            e,
            RarError::Corrupt { .. } | RarError::ChecksumMismatch { entry: 0 }
        ),
        "{e:?}"
    );
}

fn damaged_solid_flipped_data() {
    let case = "rar5-damaged-solid-flipped-data";
    let oracle = expected_hashes("rar5-solid-m5");
    let mut archive = open(case, None).unwrap();
    let first = archive.extract(0, &mut Vec::new());
    assert!(is_damage(&first), "{first:?}");
    // The entries after it share its window. They may fail or, if nothing they copy came from
    // the damaged bytes, still extract, but what comes out is right or an error.
    for (index, path) in [(1, "words.txt"), (2, "words2.txt")] {
        let mut out = Vec::new();
        match archive.extract(index, &mut out) {
            Ok(()) => assert_eq!(sha256_hex(&out), oracle[path], "{path}"),
            Err(e) => assert!(is_damage(&Err(e)), "{path}"),
        }
    }
}

// ---- streams that must be refused -----------------------------------------------------------

fn refused(case: &str) -> RarError {
    let mut archive = open(case, None).unwrap_or_else(|e| panic!("{case} did not open: {e}"));
    let mut out = Vec::new();
    match archive.extract(0, &mut out) {
        Ok(()) => panic!("{case} extracted"),
        Err(e) => e,
    }
}

fn corrupt_as(case: &str, expected: CorruptReason) {
    let e = refused(case);
    assert!(
        matches!(e, RarError::Corrupt { volume: 0, reason } if reason == expected),
        "{case}: {e:?}, wanted {expected}"
    );
}

fn bad_block_checksum() {
    corrupt_as("rar5-bad-block-checksum", CorruptReason::BlockHeader);
}
fn bad_block_size_field() {
    corrupt_as("rar5-bad-block-size-field", CorruptReason::BlockHeader);
}
fn bad_truncated_block() {
    corrupt_as("rar5-bad-truncated-block", CorruptReason::BlockTruncated);
}
fn bad_no_data() {
    corrupt_as("rar5-bad-no-data", CorruptReason::BlockTruncated);
}
fn bad_empty_block_with_tables() {
    corrupt_as(
        "rar5-bad-empty-block-with-tables",
        CorruptReason::BlockTruncated,
    );
}
fn bad_block_ends_inside_a_code() {
    corrupt_as(
        "rar5-bad-block-ends-inside-a-code",
        CorruptReason::BlockTruncated,
    );
}
fn bad_missing_tables() {
    corrupt_as("rar5-bad-missing-tables", CorruptReason::MissingTables);
}
fn bad_oversubscribed_table() {
    corrupt_as("rar5-bad-oversubscribed-table", CorruptReason::HuffmanTable);
}
fn bad_invalid_code() {
    corrupt_as("rar5-bad-invalid-code", CorruptReason::HuffmanCode);
}
fn bad_match_before_start() {
    corrupt_as("rar5-bad-match-before-start", CorruptReason::BackReference);
}
fn bad_match_past_dictionary() {
    corrupt_as(
        "rar5-bad-match-past-dictionary",
        CorruptReason::BackReference,
    );
}
fn bad_output_overrun() {
    corrupt_as("rar5-bad-output-overrun", CorruptReason::OutputOverrun);
}
fn bad_output_short() {
    corrupt_as("rar5-bad-output-short", CorruptReason::OutputShort);
}
fn bad_filter_past_end() {
    corrupt_as("rar5-bad-filter-past-end", CorruptReason::BadFilter);
}
fn bad_filter_overlap() {
    corrupt_as("rar5-bad-filter-overlap", CorruptReason::BadFilter);
}
fn bad_filter_unknown_type() {
    corrupt_as("rar5-bad-filter-unknown-type", CorruptReason::BadFilter);
}
fn bad_filter_too_long() {
    corrupt_as("rar5-bad-filter-too-long", CorruptReason::BadFilter);
}
fn bad_too_many_filters() {
    corrupt_as("rar5-bad-too-many-filters", CorruptReason::BadFilter);
}
fn bad_newer_version() {
    let e = refused("rar5-bad-newer-version");
    assert!(
        matches!(
            e,
            RarError::UnsupportedArchive {
                reason: Unsupported::CompressionVersion(2)
            }
        ),
        "{e:?}"
    );
}

// ---- behaviour beyond one extraction --------------------------------------------------------

/// Loads every volume of `case` into memory, in file-name order.
fn volume_bytes(case: &str) -> Vec<Vec<u8>> {
    volume_paths(case)
        .iter()
        .map(|p| fs::read(p).unwrap())
        .collect()
}

fn open_memory(
    volumes: Vec<Vec<u8>>,
    password: Option<&str>,
) -> Result<Archive<VolumeSet<Cursor<Vec<u8>>>>, RarError> {
    let options = OpenOptions {
        password: password.map(str::to_owned),
        dictionary_cap: u64::MAX,
    };
    open_set(volumes.into_iter().map(Cursor::new).collect(), &options)
}

/// Extracts `index`, returning its SHA-256 or the error.
fn hash_entry(
    archive: &mut Archive<VolumeSet<Cursor<Vec<u8>>>>,
    index: usize,
) -> Result<String, RarError> {
    let mut out = Vec::new();
    archive.extract(index, &mut out)?;
    Ok(sha256_hex(&out))
}

fn oracle_for(archive: &Archive<VolumeSet<Cursor<Vec<u8>>>>, case: &str) -> Vec<Option<String>> {
    let oracle = expected_hashes(case);
    archive
        .entries()
        .iter()
        .map(|e| oracle.get(e.path.as_str()).cloned())
        .collect()
}

/// Solid entries extracted in any order, any number of times, from one archive object, each time
/// give the bytes `unrar` gives.
#[test]
fn solid_entries_extract_in_any_order() {
    let cases: &[(&str, Option<&str>)] = &[
        ("rar5-solid-mixed", None),
        ("rar5-solid-dict128k", None),
        ("rar5-solid-multivolume", None),
        ("rar5-solid-encrypted", Some(PASSWORD)),
        ("rar5-data-tiny-solid", None),
        ("rar4-lz-solid", None),
        ("rar4-lz-solid-delta", None),
        ("rar4-lz-solid-incompressible", None),
        ("rar4-lz-solid-multivolume", None),
        ("rar4-ppmd-solid", None),
        ("rar4-ppmd-solid-auto", None),
    ];
    for &(case, password) in cases {
        let mut archive = open_memory(volume_bytes(case), password).unwrap();
        let oracle = oracle_for(&archive, case);
        let count = archive.entries().len();
        let forward: Vec<usize> = (0..count).collect();
        let reverse: Vec<usize> = forward.iter().rev().copied().collect();
        let mut rotated = forward.clone();
        rotated.rotate_left(count / 2);
        let skipping: Vec<usize> = (0..count).step_by(2).chain((1..count).step_by(2)).collect();
        let repeated: Vec<usize> = forward.iter().flat_map(|&i| [i, i]).collect();
        let back_and_forth: Vec<usize> = forward
            .iter()
            .chain(reverse.iter())
            .chain(forward.iter())
            .copied()
            .collect();
        for (label, order) in [
            ("forward", forward),
            ("reverse", reverse),
            ("rotated", rotated),
            ("skipping", skipping),
            ("repeated", repeated),
            ("back and forth", back_and_forth),
        ] {
            for &index in &order {
                let got = hash_entry(&mut archive, index)
                    .unwrap_or_else(|e| panic!("{case} {label} entry {index}: {e}"));
                if let Some(want) = &oracle[index] {
                    assert_eq!(&got, want, "{case} {label} entry {index}");
                }
            }
        }
        // A fresh archive asked for only the last entry has to decode everything before it.
        let mut fresh = open_memory(volume_bytes(case), password).unwrap();
        let last = count - 1;
        if let Some(want) = &oracle[last] {
            assert_eq!(&hash_entry(&mut fresh, last).unwrap(), want, "{case} last");
        }
    }
}

/// One damaged entry does not stop a later, independent one.
#[test]
fn a_damaged_entry_does_not_poison_the_next_independent_one() {
    let case = "rar5-dict-4m";
    let mut volumes = volume_bytes(case);
    let oracle = expected_hashes(case);
    // Flip a bit well inside the first entry's compressed data.
    volumes[0][40_000] ^= 0x10;
    let mut archive = open_memory(volumes, None).unwrap();
    assert!(is_damage(&archive.extract(0, &mut Vec::new())));
    assert_eq!(hash_entry(&mut archive, 1).unwrap(), oracle["bitmap.bin"]);
    // And the damaged one fails the same way again.
    assert!(is_damage(&archive.extract(0, &mut Vec::new())));
}

/// Flipping one bit anywhere in a compressed archive yields an error or the original bytes,
/// never a panic and never different bytes that pass as good.
#[test]
fn a_flipped_bit_never_yields_wrong_bytes() {
    // (case, password, step): archives that are costly to decode, because they build a PPMd model
    // or derive a key for every attempt, are sampled more sparsely.
    let cases: &[(&str, Option<&str>, usize)] = &[
        ("rar5-method-3", None, 1),
        ("rar5-filter-x86", None, 1),
        ("rar5-filter-delta-audio", None, 1),
        ("rar5-dict-128k", None, 1),
        ("rar5-solid-m5", None, 1),
        ("rar5-compressed-encrypted", Some(PASSWORD), 6),
        ("rar5-data-tiny-solid", None, 1),
        ("rar5-crafted-filters", None, 1),
        ("rar5-crafted-matches", None, 1),
        ("rar5-crafted-tables", None, 1),
        ("rar5-crafted-solid", None, 1),
        ("rar4-lz-m3", None, 1),
        ("rar4-lz-solid", None, 1),
        ("rar4-ppmd", None, 6),
        ("rar4-ppmd-solid-auto", None, 6),
        ("rar4-filter-e8e9", None, 1),
        ("rar4-filter-rgb", None, 1),
        ("rar4-filter-audio", None, 1),
        ("rar4-filter-delta", None, 1),
    ];
    for &(case, password, step) in cases {
        let pristine = volume_bytes(case);
        let oracle = expected_hashes(case);
        let len = pristine[0].len();
        // The first 160 bytes hold the headers and the first block's header and tables; after
        // that every 997th byte.
        let positions: Vec<usize> = (0..160.min(len))
            .step_by(step)
            .chain((160..len).step_by(997 * step))
            .collect();
        for &pos in &positions {
            for bit in [1u8, 6] {
                let mut volumes = pristine.clone();
                volumes[0][pos] ^= 1 << bit;
                let Ok(mut archive) = open_memory(volumes, password) else {
                    continue;
                };
                for index in 0..archive.entries().len() {
                    let path = archive.entries()[index].path.as_str().to_owned();
                    let mut out = Vec::new();
                    match archive.extract(index, &mut out) {
                        Ok(()) => {
                            // Hand-written streams carry no checksum, so a changed bit can
                            // legitimately change the output; the bytes are checked only where
                            // the archive could notice.
                            let checked = archive.entries()[index].checksum != Some(Checksum::None);
                            if let Some(want) = oracle.get(&path).filter(|_| checked) {
                                assert_eq!(
                                    &sha256_hex(&out),
                                    want,
                                    "{case}: bit {bit} of byte {pos} changed {path} undetected"
                                );
                            }
                        }
                        Err(RarError::Io(e)) => {
                            panic!("{case}: bit {bit} of byte {pos}: unexpected I/O error {e}")
                        }
                        Err(_) => {}
                    }
                }
            }
        }
    }
}

/// Cutting a compressed volume anywhere either fails to open or fails to extract.
#[test]
fn a_truncated_compressed_volume_fails_cleanly() {
    for case in [
        "rar5-method-3",
        "rar5-solid-m5",
        "rar5-filter-delta-audio",
        "rar4-lz-m3",
        "rar4-ppmd",
    ] {
        let pristine = volume_bytes(case);
        let len = pristine[0].len();
        for cut in (0..len).step_by((len / 40).max(1)) {
            let mut volumes = pristine.clone();
            volumes[0].truncate(cut);
            let Ok(mut archive) = open_memory(volumes, None) else {
                continue;
            };
            for index in 0..archive.entries().len() {
                assert!(
                    archive.extract(index, &mut Vec::new()).is_err(),
                    "{case}: cut at {cut} extracted entry {index}"
                );
            }
        }
    }
}

/// A PPMd block declares its own model memory, apart from the dictionary. The cap bounds it
/// too: a block that asks for more than the cap is corrupt, and the same archive extracts when
/// the cap allows it.
#[test]
fn the_dictionary_cap_also_bounds_ppmd_memory() {
    // `-mc2:16t+` asks for a 16 MiB model.
    let case = "rar4-ppmd-order2";
    let oracle = expected_hashes(case);
    let extract = |cap: u64| {
        let options = OpenOptions {
            dictionary_cap: cap,
            ..OpenOptions::default()
        };
        let mut archive = open_set(
            volume_paths(case)
                .iter()
                .map(|p| File::open(p).unwrap())
                .collect(),
            &options,
        )?;
        let mut out = Vec::new();
        archive.extract(0, &mut out).map(|()| sha256_hex(&out))
    };
    assert_eq!(extract(32 * MIB).unwrap(), oracle["prose.txt"]);
    let refused = extract(8 * MIB).unwrap_err();
    assert!(matches!(refused, RarError::Corrupt { .. }), "{refused:?}");
}

#[test]
fn the_dictionary_cap_applies_to_the_corpus() {
    let at = |cap: u64| {
        let options = OpenOptions {
            dictionary_cap: cap,
            ..OpenOptions::default()
        };
        let volumes = volume_paths("rar5-dict-128k")
            .iter()
            .map(|p| File::open(p).unwrap())
            .collect();
        open_set(volumes, &options)
    };
    assert!(at(128 * KIB).is_ok());
    assert!(matches!(
        at(128 * KIB - 1),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::DictionaryTooLarge
        })
    ));
    // A solid chain is as large as its largest entry.
    let solid = |cap: u64| {
        let options = OpenOptions {
            dictionary_cap: cap,
            ..OpenOptions::default()
        };
        let volumes = volume_paths("rar5-solid-mixed")
            .iter()
            .map(|p| File::open(p).unwrap())
            .collect();
        open_set(volumes, &options)
    };
    assert!(solid(4 * MIB).is_ok());
    assert!(solid(4 * MIB - 1).is_err());
}
