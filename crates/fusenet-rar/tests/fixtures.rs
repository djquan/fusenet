//! Opens and extracts every archive under `fixtures/rar` and checks the exact result.
//!
//! `CASES` is the registry: `every_fixture_directory_has_an_assertion` fails when a directory
//! has no entry, so a new fixture cannot go unchecked. Expected file contents come from
//! `expected.sha256`, written from `unrar` output; expected entry lists are written out below.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use fusenet_rar::{
    Archive, Checksum, CorruptReason, Entry, EntryKind, Format, Method, OpenOptions, RarError,
    Unsupported, VolumeSet, blake2sp::blake2sp,
};
use sha2::{Digest, Sha256};

const PASSWORD: &str = "secret";
const UNICODE_PASSWORD: &str = "p\u{e4}ssw\u{f6}rd\u{2603}";
const UNICODE_NAME: &str = "unicode-\u{fc}\u{f1}\u{ef} \u{65e5}\u{672c}.txt";

mod compressed;
mod support;

use support::open_set;

type Case = fn();

const CASES: &[(&str, Case)] = &[
    ("blake2sp-vectors", blake2sp_vectors),
    ("rar4-compressed", rar4_compressed),
    ("rar4-damaged-flipped-data", rar4_damaged_flipped_data),
    ("rar4-damaged-flipped-header", rar4_damaged_flipped_header),
    (
        "rar4-damaged-missing-first-volume",
        rar4_damaged_missing_first_volume,
    ),
    (
        "rar4-damaged-missing-last-volume",
        rar4_damaged_missing_last_volume,
    ),
    (
        "rar4-damaged-missing-middle-volume",
        rar4_damaged_missing_middle_volume,
    ),
    (
        "rar4-damaged-truncated-volume",
        rar4_damaged_truncated_volume,
    ),
    ("rar4-directories", rar4_directories),
    ("rar4-empty-file", rar4_empty_file),
    ("rar4-encrypted-data", rar4_encrypted_data),
    ("rar4-encrypted-headers", rar4_encrypted_headers),
    ("rar4-filter-audio", rar4_filter_audio),
    ("rar4-filter-delta", rar4_filter_delta),
    ("rar4-filter-e8", rar4_filter_e8),
    ("rar4-filter-e8e9", rar4_filter_e8e9),
    ("rar4-filter-rgb", rar4_filter_rgb),
    ("rar4-legacy-v15", rar4_legacy_v15),
    ("rar4-legacy-v20", rar4_legacy_v20),
    ("rar4-legacy-v26", rar4_legacy_v26),
    ("rar4-lz-dict-4m", rar4_lz_dict_4m),
    ("rar4-lz-dict-64k", rar4_lz_dict_64k),
    ("rar4-lz-edge", rar4_lz_edge),
    ("rar4-lz-m1", rar4_lz_m1),
    ("rar4-lz-m2", rar4_lz_m2),
    ("rar4-lz-m3", rar4_lz_m3),
    ("rar4-lz-m4", rar4_lz_m4),
    ("rar4-lz-m5", rar4_lz_m5),
    ("rar4-lz-multivolume", rar4_lz_multivolume),
    ("rar4-lz-records", rar4_lz_records),
    ("rar4-lz-wrap", rar4_lz_wrap),
    ("rar4-lz-solid", rar4_lz_solid),
    ("rar4-lz-solid-delta", rar4_lz_solid_delta),
    ("rar4-lz-solid-incompressible", rar4_lz_solid_incompressible),
    ("rar4-lz-solid-multivolume", rar4_lz_solid_multivolume),
    ("rar4-filter-then-ppmd", rar4_filter_then_ppmd),
    ("rar4-ppmd", rar4_ppmd),
    ("rar4-ppmd-auto", rar4_ppmd_auto),
    ("rar4-ppmd-multivolume", rar4_ppmd_multivolume),
    ("rar4-ppmd-order2", rar4_ppmd_order2),
    ("rar4-ppmd-order63", rar4_ppmd_order63),
    ("rar4-ppmd-restart", rar4_ppmd_restart),
    ("rar4-ppmd-solid", rar4_ppmd_solid),
    ("rar4-ppmd-solid-auto", rar4_ppmd_solid_auto),
    ("rar4-service-headers", rar4_service_headers),
    ("rar4-split-file", rar4_split_file),
    ("rar4-stored", rar4_stored),
    (
        "rar4-stored-multivolume-old-naming",
        rar4_stored_multivolume_old_naming,
    ),
    (
        "rar4-stored-multivolume-part-naming",
        rar4_stored_multivolume_part_naming,
    ),
    ("rar4-symlink", rar4_symlink),
    ("rar4-traversal-absolute", rar4_traversal_absolute),
    (
        "rar4-traversal-backslash-parent",
        rar4_traversal_backslash_parent,
    ),
    ("rar4-traversal-drive", rar4_traversal_drive),
    (
        "rar4-traversal-embedded-parent",
        rar4_traversal_embedded_parent,
    ),
    ("rar4-traversal-nested-parent", rar4_traversal_nested_parent),
    ("rar4-traversal-parent", rar4_traversal_parent),
    ("rar4-unicode-name", rar4_unicode_name),
    ("rar5-blake2sp", rar5_blake2sp),
    ("rar5-blake2sp-multivolume", rar5_blake2sp_multivolume),
    ("rar5-compressed", rar5_compressed),
    (
        "rar5-damaged-encrypted-flipped-data",
        rar5_damaged_encrypted_flipped_data,
    ),
    (
        "rar5-damaged-encrypted-flipped-header",
        rar5_damaged_encrypted_flipped_header,
    ),
    ("rar5-damaged-flipped-data", rar5_damaged_flipped_data),
    ("rar5-damaged-flipped-header", rar5_damaged_flipped_header),
    (
        "rar5-damaged-missing-first-volume",
        rar5_damaged_missing_first_volume,
    ),
    (
        "rar5-damaged-missing-last-volume",
        rar5_damaged_missing_last_volume,
    ),
    (
        "rar5-damaged-missing-middle-volume",
        rar5_damaged_missing_middle_volume,
    ),
    (
        "rar5-damaged-truncated-volume",
        rar5_damaged_truncated_volume,
    ),
    ("rar5-directories", rar5_directories),
    ("rar5-empty-file", rar5_empty_file),
    ("rar5-encrypted-blake2sp", rar5_encrypted_blake2sp),
    ("rar5-encrypted-data", rar5_encrypted_data),
    ("rar5-encrypted-headers", rar5_encrypted_headers),
    (
        "rar5-encrypted-headers-blake2sp",
        rar5_encrypted_headers_blake2sp,
    ),
    (
        "rar5-encrypted-headers-multivolume",
        rar5_encrypted_headers_multivolume,
    ),
    ("rar5-encrypted-long-password", rar5_encrypted_long_password),
    ("rar5-encrypted-multivolume", rar5_encrypted_multivolume),
    (
        "rar5-encrypted-unicode-password",
        rar5_encrypted_unicode_password,
    ),
    ("rar5-service-headers", rar5_service_headers),
    ("rar5-split-file", rar5_split_file),
    ("rar5-stored", rar5_stored),
    ("rar5-stored-multivolume", rar5_stored_multivolume),
    ("rar5-symlink", rar5_symlink),
    ("rar5-traversal-absolute", rar5_traversal_absolute),
    (
        "rar5-traversal-backslash-parent",
        rar5_traversal_backslash_parent,
    ),
    ("rar5-traversal-drive", rar5_traversal_drive),
    (
        "rar5-traversal-embedded-parent",
        rar5_traversal_embedded_parent,
    ),
    ("rar5-traversal-nested-parent", rar5_traversal_nested_parent),
    ("rar5-traversal-nul", rar5_traversal_nul),
    ("rar5-traversal-parent", rar5_traversal_parent),
    ("rar5-unicode-name", rar5_unicode_name),
];

fn all_cases() -> impl Iterator<Item = &'static (&'static str, Case)> {
    CASES.iter().chain(compressed::CASES)
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/rar")
}

/// The volume files of a case, sorted by name. The sort order is not volume order for the old
/// naming scheme (`.r00` sorts before `.rar`), which is the point: `open` must not care.
fn volume_paths(case: &str) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(fixtures_dir().join(case))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap() != "expected.sha256")
        .collect();
    paths.sort();
    paths
}

fn open_in_order(
    case: &str,
    order: &[usize],
    password: Option<&str>,
) -> Result<Archive<VolumeSet<File>>, RarError> {
    let paths = volume_paths(case);
    let volumes = order
        .iter()
        .map(|&i| File::open(&paths[i]).unwrap())
        .collect();
    // The dictionary cap has its own tests; these fixtures include entries that declare more
    // than the default allows.
    let options = OpenOptions {
        password: password.map(str::to_owned),
        dictionary_cap: u64::MAX,
    };
    open_set(volumes, &options)
}

fn natural(case: &str) -> Vec<usize> {
    (0..volume_paths(case).len()).collect()
}

fn open(case: &str, password: Option<&str>) -> Result<Archive<VolumeSet<File>>, RarError> {
    open_in_order(case, &natural(case), password)
}

/// Natural order, reversed, rotated by one, and a fixed shuffle.
fn orders(count: usize) -> Vec<Vec<usize>> {
    let natural: Vec<usize> = (0..count).collect();
    let reversed: Vec<usize> = natural.iter().rev().copied().collect();
    let mut rotated = natural.clone();
    rotated.rotate_left(1.min(count));
    let mut shuffled = natural.clone();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for i in (1..count).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        shuffled.swap(i, (state >> 33) as usize % (i + 1));
    }
    vec![natural, reversed, rotated, shuffled]
}

fn expected_hashes(case: &str) -> BTreeMap<String, String> {
    let text = fs::read_to_string(fixtures_dir().join(case).join("expected.sha256")).unwrap();
    text.lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path.to_owned(), hash.to_owned())
        })
        .collect()
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What one entry should look like.
#[derive(Clone)]
struct Want {
    path: &'static str,
    kind: EntryKind,
    size: u64,
    method: Method,
    solid: bool,
    encrypted: bool,
    checksum: Kind,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    None,
    Crc32,
    Blake2sp,
}

fn file(path: &'static str, size: u64) -> Want {
    Want {
        path,
        kind: EntryKind::File,
        size,
        method: Method::Stored,
        solid: false,
        encrypted: false,
        checksum: Kind::Crc32,
    }
}

fn dir(path: &'static str) -> Want {
    Want {
        path,
        kind: EntryKind::Directory,
        size: 0,
        method: Method::Stored,
        solid: false,
        encrypted: false,
        checksum: Kind::None,
    }
}

impl Want {
    fn blake(mut self) -> Self {
        self.checksum = Kind::Blake2sp;
        self
    }
    fn enc(mut self) -> Self {
        self.encrypted = true;
        self
    }
    fn compressed(mut self, version: u8, dictionary: u64) -> Self {
        self.method = Method::Compressed {
            version,
            dictionary,
        };
        self
    }
    /// Compressed by RAR 2.9 (LZ or PPMd) with a dictionary of `64 KiB << dictionary_step`.
    fn rar29(mut self, dictionary_step: u32) -> Self {
        self.method = Method::Compressed {
            version: 29,
            dictionary: (64 * 1024) << dictionary_step,
        };
        self
    }
    fn solid(mut self) -> Self {
        self.solid = true;
        self
    }
    fn no_checksum(mut self) -> Self {
        self.checksum = Kind::None;
        self
    }
}

fn checksum_kind(checksum: Checksum) -> Kind {
    match checksum {
        Checksum::None => Kind::None,
        Checksum::Crc32(_) => Kind::Crc32,
        Checksum::Blake2sp(_) => Kind::Blake2sp,
    }
}

fn assert_listing(case: &str, entries: &[Entry], wants: &[Want]) {
    let got: Vec<_> = entries
        .iter()
        .map(|e| {
            (
                e.path.as_str(),
                e.kind,
                e.unpacked_size,
                e.method,
                e.solid,
                e.encrypted,
                checksum_kind(e.checksum.unwrap()),
            )
        })
        .collect();
    let want: Vec<_> = wants
        .iter()
        .map(|w| {
            (
                w.path,
                w.kind,
                w.size,
                w.method,
                w.solid,
                w.encrypted,
                w.checksum,
            )
        })
        .collect();
    assert_eq!(got, want, "{case}");
}

/// What extracting an entry should do: the bytes `unrar` extracted, and the checksum the archive
/// stores.
fn assert_extraction(
    case: &str,
    archive: &mut Archive<VolumeSet<File>>,
    wants: &[Want],
    oracle: &BTreeMap<String, String>,
) {
    for (index, want) in wants.iter().enumerate() {
        let mut out = Vec::new();
        let result = archive.extract(index, &mut out);
        if want.kind == EntryKind::Directory {
            result.unwrap();
            assert!(out.is_empty(), "{case}: directory wrote bytes");
            continue;
        }
        result.unwrap_or_else(|e| panic!("{case} {}: {e}", want.path));
        assert_eq!(out.len() as u64, want.size, "{case} {}", want.path);
        assert_eq!(
            &sha256_hex(&out),
            &oracle[want.path],
            "{case} {}",
            want.path
        );
        let entry = &archive.entries()[index];
        match entry.checksum {
            Some(Checksum::Crc32(crc)) if !entry.encrypted => {
                assert_eq!(crc, crc32fast::hash(&out))
            }
            Some(Checksum::Blake2sp(hash)) if !entry.encrypted => {
                assert_eq!(hash, blake2sp(&out))
            }
            _ => {}
        }
    }
}

/// Opens `case` in several volume orders and checks listing and extraction each time.
fn succeeds(case: &str, password: Option<&str>, format: Format, wants: &[Want]) {
    let oracle = expected_hashes(case);
    let file_paths: BTreeSet<&str> = wants
        .iter()
        .filter(|w| w.kind == EntryKind::File)
        .map(|w| w.path)
        .collect();
    let oracle_paths: BTreeSet<&str> = oracle.keys().map(String::as_str).collect();
    assert_eq!(
        file_paths, oracle_paths,
        "{case}: listing and unrar disagree on the files"
    );

    let mut seen = BTreeSet::new();
    for order in orders(volume_paths(case).len()) {
        if !seen.insert(order.clone()) {
            continue;
        }
        let mut archive = open_in_order(case, &order, password)
            .unwrap_or_else(|e| panic!("{case} order {order:?}: {e}"));
        assert_eq!(archive.format(), format, "{case}");
        assert_listing(case, archive.entries(), wants);
        assert_extraction(case, &mut archive, wants, &oracle);
    }

    // The same archive read as extraction reaches its volumes, which must come out the same.
    // Opening reads volume 0 as far as its first entry, and no further.
    let mut gradual = open_gradually(case, password);
    let first_entry = gradual.entries().len() == 1 && gradual.volumes_read() == 0;
    let no_entry = gradual.entries().is_empty() && gradual.volumes_read() == 1;
    assert!(first_entry || no_entry, "{case}");
    assert_extraction(case, &mut gradual, wants, &oracle);
    assert_listing(case, gradual.entries(), wants);
}

/// Opens `case` with only the headers of volume 0 up to its first entry read.
fn open_gradually(case: &str, password: Option<&str>) -> Archive<VolumeSet<File>> {
    let volumes = volume_paths(case)
        .iter()
        .map(|p| File::open(p).unwrap())
        .collect();
    let options = OpenOptions {
        password: password.map(str::to_owned),
        dictionary_cap: u64::MAX,
    };
    let set = VolumeSet::new(volumes, password).unwrap();
    Archive::open(set, &options).unwrap()
}

fn open_err(case: &str, password: Option<&str>) -> RarError {
    match open(case, password) {
        Ok(_) => panic!("{case} opened"),
        Err(e) => e,
    }
}

fn alpha() -> Want {
    file("alpha.bin", 3000)
}
fn beta() -> Want {
    file("beta.txt", 700)
}
fn big() -> Want {
    file("big.bin", 100_000)
}
fn tree() -> Vec<Want> {
    vec![
        file("tree/top.txt", 120),
        file("tree/dir-a/file1.txt", 500),
        file("tree/dir-a/sub/file2.bin", 1500),
        dir("tree/dir-a/sub"),
        dir("tree/empty-dir"),
        dir("tree/dir-a"),
        dir("tree"),
    ]
}

// ---- stored RAR 5.0 -------------------------------------------------------------------------

fn rar5_stored() {
    succeeds("rar5-stored", None, Format::Rar5, &[alpha(), beta()]);
}

fn rar5_stored_multivolume() {
    assert_eq!(volume_paths("rar5-stored-multivolume").len(), 5);
    succeeds(
        "rar5-stored-multivolume",
        None,
        Format::Rar5,
        &[alpha(), beta()],
    );
}

fn rar5_split_file() {
    assert_eq!(volume_paths("rar5-split-file").len(), 53);
    succeeds("rar5-split-file", None, Format::Rar5, &[big()]);
}

fn rar5_blake2sp() {
    succeeds(
        "rar5-blake2sp",
        None,
        Format::Rar5,
        &[big().blake(), beta().blake()],
    );
}

fn rar5_blake2sp_multivolume() {
    assert_eq!(volume_paths("rar5-blake2sp-multivolume").len(), 7);
    succeeds(
        "rar5-blake2sp-multivolume",
        None,
        Format::Rar5,
        &[big().blake()],
    );
}

fn rar5_directories() {
    succeeds("rar5-directories", None, Format::Rar5, &tree());
}

fn rar5_empty_file() {
    succeeds(
        "rar5-empty-file",
        None,
        Format::Rar5,
        &[file("empty.dat", 0), beta()],
    );
}

fn rar5_unicode_name() {
    succeeds(
        "rar5-unicode-name",
        None,
        Format::Rar5,
        &[file(UNICODE_NAME, 300)],
    );
}

fn rar5_service_headers() {
    succeeds("rar5-service-headers", None, Format::Rar5, &[alpha()]);
}

fn rar5_compressed() {
    succeeds(
        "rar5-compressed",
        None,
        Format::Rar5,
        &[file("text.txt", 20_000).compressed(0, 128 * 1024), alpha()],
    );
}

// ---- stored RAR 4.x -------------------------------------------------------------------------

fn rar4_stored() {
    succeeds("rar4-stored", None, Format::Rar4, &[alpha(), beta()]);
}

fn rar4_stored_multivolume_old_naming() {
    let names: Vec<_> = volume_paths("rar4-stored-multivolume-old-naming")
        .iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        ["archive.r00", "archive.r01", "archive.r02", "archive.rar"]
    );
    succeeds(
        "rar4-stored-multivolume-old-naming",
        None,
        Format::Rar4,
        &[alpha(), beta()],
    );
}

fn rar4_stored_multivolume_part_naming() {
    assert_eq!(volume_paths("rar4-stored-multivolume-part-naming").len(), 4);
    succeeds(
        "rar4-stored-multivolume-part-naming",
        None,
        Format::Rar4,
        &[alpha(), beta()],
    );
}

fn rar4_split_file() {
    assert_eq!(volume_paths("rar4-split-file").len(), 51);
    succeeds("rar4-split-file", None, Format::Rar4, &[big()]);
}

fn rar4_directories() {
    succeeds("rar4-directories", None, Format::Rar4, &tree());
}

fn rar4_empty_file() {
    succeeds(
        "rar4-empty-file",
        None,
        Format::Rar4,
        &[file("empty.dat", 0), beta()],
    );
}

fn rar4_unicode_name() {
    succeeds(
        "rar4-unicode-name",
        None,
        Format::Rar4,
        &[file(UNICODE_NAME, 300)],
    );
}

fn rar4_service_headers() {
    succeeds("rar4-service-headers", None, Format::Rar4, &[alpha()]);
}

fn rar4_compressed() {
    succeeds(
        "rar4-compressed",
        None,
        Format::Rar4,
        &[file("text.txt", 20_000).compressed(29, 128 * 1024), alpha()],
    );
}

// ---- compressed RAR 4 ------------------------------------------------------------------------
//
// The listings come from the archives' own headers (read with an independent parser) and the
// sizes of the generated inputs. Extraction of compressed entries still reports `Compressed`
// here; `unpack3`'s own tests decode every one of these against `unrar`'s hashes.

fn prose() -> Want {
    file("prose.txt", 215_575)
}
fn table() -> Want {
    file("table.dat", 160_000)
}

fn rar4_lz_method(case: &str, step: u32) {
    succeeds(
        case,
        None,
        Format::Rar4,
        &[prose().rar29(step), table().rar29(step)],
    );
}

fn rar4_lz_m1() {
    rar4_lz_method("rar4-lz-m1", 2);
}
fn rar4_lz_m2() {
    rar4_lz_method("rar4-lz-m2", 2);
}
fn rar4_lz_m3() {
    rar4_lz_method("rar4-lz-m3", 2);
}
fn rar4_lz_m4() {
    rar4_lz_method("rar4-lz-m4", 2);
}
fn rar4_lz_m5() {
    rar4_lz_method("rar4-lz-m5", 2);
}

fn rar4_lz_dict_64k() {
    succeeds(
        "rar4-lz-dict-64k",
        None,
        Format::Rar4,
        &[prose().rar29(0), file("records.dat", 640_000).rar29(0)],
    );
}

fn rar4_lz_dict_4m() {
    succeeds(
        "rar4-lz-dict-4m",
        None,
        Format::Rar4,
        &[file("far.bin", 3_345_728).rar29(6)],
    );
}

fn rar4_lz_wrap() {
    succeeds(
        "rar4-lz-wrap",
        None,
        Format::Rar4,
        &[file("wrap.bin", 5_200_000).rar29(6)],
    );
}

fn rar4_lz_records() {
    succeeds(
        "rar4-lz-records",
        None,
        Format::Rar4,
        &[file("records.dat", 640_000).rar29(4)],
    );
}

fn rar4_lz_edge() {
    succeeds(
        "rar4-lz-edge",
        None,
        Format::Rar4,
        &[
            file("one.txt", 1),
            file("two.txt", 2),
            file("random.bin", 60_000),
            file("zeros.bin", 2_000_000).rar29(5),
        ],
    );
}

fn rar4_lz_solid() {
    succeeds(
        "rar4-lz-solid",
        None,
        Format::Rar4,
        &[
            file("records.dat", 640_000).rar29(5),
            table().rar29(5).solid(),
            file("prose-2.txt", 86_423).rar29(5).solid(),
            prose().rar29(5).solid(),
        ],
    );
}

fn rar4_lz_solid_delta() {
    succeeds(
        "rar4-lz-solid-delta",
        None,
        Format::Rar4,
        &[
            prose().rar29(4),
            file("prose-2.txt", 86_423).rar29(4).solid(),
            table().rar29(4).solid(),
            file("one.txt", 1).rar29(4).solid(),
        ],
    );
}

fn rar4_lz_solid_incompressible() {
    succeeds(
        "rar4-lz-solid-incompressible",
        None,
        Format::Rar4,
        &[
            file("random.bin", 60_000).rar29(4),
            table().rar29(4).solid(),
            prose().rar29(4).solid(),
        ],
    );
}

fn rar4_lz_multivolume() {
    assert!(volume_paths("rar4-lz-multivolume").len() > 3);
    rar4_lz_method("rar4-lz-multivolume", 2);
}

fn rar4_lz_solid_multivolume() {
    assert!(volume_paths("rar4-lz-solid-multivolume").len() > 3);
    succeeds(
        "rar4-lz-solid-multivolume",
        None,
        Format::Rar4,
        &[
            table().rar29(4),
            file("prose-2.txt", 86_423).rar29(4).solid(),
            prose().rar29(4).solid(),
        ],
    );
}

fn rar4_filter_audio() {
    succeeds(
        "rar4-filter-audio",
        None,
        Format::Rar4,
        &[file("wave.pcm", 160_000).rar29(2)],
    );
}

fn rar4_filter_delta() {
    succeeds("rar4-filter-delta", None, Format::Rar4, &[table().rar29(2)]);
}

fn rar4_filter_e8() {
    succeeds(
        "rar4-filter-e8",
        None,
        Format::Rar4,
        &[file("code.x86", 150_000).rar29(2)],
    );
}

fn rar4_filter_e8e9() {
    succeeds(
        "rar4-filter-e8e9",
        None,
        Format::Rar4,
        &[file("calls.x86", 150_000).rar29(2)],
    );
}

fn rar4_filter_rgb() {
    succeeds(
        "rar4-filter-rgb",
        None,
        Format::Rar4,
        &[file("image.rgb", 138_240).rar29(2)],
    );
}

fn rar4_ppmd() {
    succeeds(
        "rar4-ppmd",
        None,
        Format::Rar4,
        &[prose().rar29(2), file("mixed.bin", 202_361).rar29(2)],
    );
}

fn rar4_ppmd_order2() {
    succeeds("rar4-ppmd-order2", None, Format::Rar4, &[prose().rar29(2)]);
}

fn rar4_ppmd_order63() {
    succeeds("rar4-ppmd-order63", None, Format::Rar4, &[prose().rar29(2)]);
}

fn rar4_ppmd_restart() {
    succeeds(
        "rar4-ppmd-restart",
        None,
        Format::Rar4,
        &[prose().rar29(2), file("mixed.bin", 202_361).rar29(2)],
    );
}

fn rar4_ppmd_auto() {
    succeeds(
        "rar4-ppmd-auto",
        None,
        Format::Rar4,
        &[file("mixed.bin", 202_361).rar29(2)],
    );
}

fn rar4_ppmd_solid() {
    succeeds(
        "rar4-ppmd-solid",
        None,
        Format::Rar4,
        &[
            table().rar29(4),
            file("prose-2.txt", 86_423).rar29(4).solid(),
            prose().rar29(4).solid(),
        ],
    );
}

fn rar4_ppmd_solid_auto() {
    succeeds(
        "rar4-ppmd-solid-auto",
        None,
        Format::Rar4,
        &[
            prose().rar29(5),
            table().rar29(5).solid(),
            file("prose-2.txt", 86_423).rar29(5).solid(),
            file("records.dat", 640_000).rar29(5).solid(),
        ],
    );
}

fn rar4_ppmd_multivolume() {
    assert!(volume_paths("rar4-ppmd-multivolume").len() > 3);
    succeeds(
        "rar4-ppmd-multivolume",
        None,
        Format::Rar4,
        &[prose().rar29(2)],
    );
}

fn rar4_filter_then_ppmd() {
    succeeds(
        "rar4-filter-then-ppmd",
        None,
        Format::Rar4,
        &[file("code.x86", 150_000).rar29(2)],
    );
}

/// A compressed entry whose header names an old unpack version. Its bytes are those of the
/// current format, so listing works and extraction must refuse.
fn rar4_legacy(case: &str, version: u8) {
    let mut archive = open(case, None).unwrap();
    assert_listing(
        case,
        archive.entries(),
        &[
            file("text.txt", 20_000).compressed(version, 128 * 1024),
            alpha(),
        ],
    );
    let mut out = Vec::new();
    let refused = archive.extract(0, &mut out);
    assert!(
        matches!(
            refused,
            Err(RarError::UnsupportedArchive {
                reason: Unsupported::LegacyMethod
            })
        ),
        "{case}: {refused:?}"
    );
    assert!(out.is_empty());
    // The stored entry beside it is unaffected.
    archive.extract(1, &mut out).unwrap();
    assert_eq!(sha256_hex(&out), expected_hashes(case)["alpha.bin"]);
}

fn rar4_legacy_v15() {
    rar4_legacy("rar4-legacy-v15", 15);
}
fn rar4_legacy_v20() {
    rar4_legacy("rar4-legacy-v20", 20);
}
fn rar4_legacy_v26() {
    rar4_legacy("rar4-legacy-v26", 26);
}

// ---- RAR 5.0 encryption ---------------------------------------------------------------------

fn rar5_encrypted_data() {
    succeeds(
        "rar5-encrypted-data",
        Some(PASSWORD),
        Format::Rar5,
        &[alpha().enc(), beta().enc()],
    );
}

fn rar5_encrypted_blake2sp() {
    succeeds(
        "rar5-encrypted-blake2sp",
        Some(PASSWORD),
        Format::Rar5,
        &[big().blake().enc()],
    );
}

fn rar5_encrypted_multivolume() {
    assert_eq!(volume_paths("rar5-encrypted-multivolume").len(), 5);
    succeeds(
        "rar5-encrypted-multivolume",
        Some(PASSWORD),
        Format::Rar5,
        &[alpha().enc(), beta().enc()],
    );
}

fn rar5_encrypted_long_password() {
    // rar keeps the first 127 characters of a longer password and says so.
    let long = "0123456789".repeat(13);
    succeeds(
        "rar5-encrypted-long-password",
        Some(&long),
        Format::Rar5,
        &[beta().enc()],
    );
    for same in [&long[..127], &long[..127].repeat(2)] {
        let mut archive = open("rar5-encrypted-long-password", Some(same)).unwrap();
        archive.extract(0, &mut Vec::new()).unwrap();
    }
    let mut archive = open("rar5-encrypted-long-password", Some(&long[..126])).unwrap();
    assert!(matches!(
        archive.extract(0, &mut Vec::new()),
        Err(RarError::WrongPassword)
    ));
}

fn rar5_encrypted_unicode_password() {
    succeeds(
        "rar5-encrypted-unicode-password",
        Some(UNICODE_PASSWORD),
        Format::Rar5,
        &[beta().enc()],
    );
}

fn rar5_encrypted_headers() {
    succeeds(
        "rar5-encrypted-headers",
        Some(PASSWORD),
        Format::Rar5,
        &[alpha().enc(), beta().enc()],
    );
}

fn rar5_encrypted_headers_multivolume() {
    assert_eq!(volume_paths("rar5-encrypted-headers-multivolume").len(), 7);
    succeeds(
        "rar5-encrypted-headers-multivolume",
        Some(PASSWORD),
        Format::Rar5,
        &[alpha().enc(), beta().enc()],
    );
}

fn rar5_encrypted_headers_blake2sp() {
    succeeds(
        "rar5-encrypted-headers-blake2sp",
        Some(PASSWORD),
        Format::Rar5,
        &[big().blake().enc()],
    );
}

// ---- unsupported ----------------------------------------------------------------------------

fn rar4_encrypted_data() {
    let mut archive = open("rar4-encrypted-data", Some(PASSWORD)).unwrap();
    assert_listing(
        "rar4-encrypted-data",
        archive.entries(),
        &[alpha().enc(), beta().enc()],
    );
    for index in 0..2 {
        let mut out = Vec::new();
        assert!(matches!(
            archive.extract(index, &mut out),
            Err(RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Encryption
            })
        ));
        assert!(out.is_empty());
    }
    let oracle = expected_hashes("rar4-encrypted-data");
    assert_eq!(
        oracle.keys().map(String::as_str).collect::<Vec<_>>(),
        ["alpha.bin", "beta.txt"]
    );
}

fn rar4_encrypted_headers() {
    for password in [None, Some(PASSWORD)] {
        assert!(matches!(
            open_err("rar4-encrypted-headers", password),
            RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Encryption
            }
        ));
    }
}

fn rar5_symlink() {
    assert!(matches!(
        open_err("rar5-symlink", None),
        RarError::UnsupportedArchive {
            reason: Unsupported::Symlink
        }
    ));
}

fn rar4_symlink() {
    assert!(matches!(
        open_err("rar4-symlink", None),
        RarError::UnsupportedArchive {
            reason: Unsupported::Symlink
        }
    ));
}

// ---- path traversal -------------------------------------------------------------------------

fn rejects_name(case: &str, name: &str) {
    match open_err(case, None) {
        RarError::PathTraversal { name: got } => assert_eq!(got, name, "{case}"),
        other => panic!("{case}: {other:?}"),
    }
    // Volume order cannot hide it.
    let count = volume_paths(case).len();
    for order in orders(count) {
        assert!(matches!(
            open_in_order(case, &order, None),
            Err(RarError::PathTraversal { .. })
        ));
    }
}

fn rar5_traversal_parent() {
    rejects_name("rar5-traversal-parent", "../toppp.txt");
}
fn rar5_traversal_nested_parent() {
    rejects_name("rar5-traversal-nested-parent", "../../ab.txt");
}
fn rar5_traversal_embedded_parent() {
    rejects_name("rar5-traversal-embedded-parent", "a/../b/c.txt");
}
fn rar5_traversal_absolute() {
    rejects_name("rar5-traversal-absolute", "/tmp/evil.sh");
}
fn rar5_traversal_backslash_parent() {
    rejects_name("rar5-traversal-backslash-parent", "../evil2.txt");
}
fn rar5_traversal_drive() {
    rejects_name("rar5-traversal-drive", "C:/tempp.txt");
}
fn rar5_traversal_nul() {
    rejects_name("rar5-traversal-nul", "tree/to\0p.tx");
}
fn rar4_traversal_parent() {
    rejects_name("rar4-traversal-parent", "../toppp.txt");
}
fn rar4_traversal_nested_parent() {
    rejects_name("rar4-traversal-nested-parent", "../../ab.txt");
}
fn rar4_traversal_embedded_parent() {
    rejects_name("rar4-traversal-embedded-parent", "a/../b/c.txt");
}
fn rar4_traversal_absolute() {
    rejects_name("rar4-traversal-absolute", "/tmp/evil.sh");
}
fn rar4_traversal_backslash_parent() {
    rejects_name("rar4-traversal-backslash-parent", "../evil2.txt");
}
fn rar4_traversal_drive() {
    rejects_name("rar4-traversal-drive", "C:/tempp.txt");
}

// ---- damage ---------------------------------------------------------------------------------

/// Opens fine, but the first entry fails its checksum and the second is untouched.
fn flipped_data(case: &str, password: Option<&str>) {
    let mut archive = open(case, password).unwrap();
    let mut out = Vec::new();
    assert!(matches!(
        archive.extract(0, &mut out),
        Err(RarError::ChecksumMismatch { entry: 0 })
    ));
    assert_eq!(out.len(), 3000, "the bytes were streamed before the check");
    let mut out = Vec::new();
    archive.extract(1, &mut out).unwrap();
    assert_eq!(out.len(), 700);
}

fn rar5_damaged_flipped_data() {
    flipped_data("rar5-damaged-flipped-data", None);
}
fn rar4_damaged_flipped_data() {
    flipped_data("rar4-damaged-flipped-data", None);
}
fn rar5_damaged_encrypted_flipped_data() {
    flipped_data("rar5-damaged-encrypted-flipped-data", Some(PASSWORD));
}

fn rar5_damaged_flipped_header() {
    // Volume 2 of 5, which is index 1 in name order.
    assert!(matches!(
        open_err("rar5-damaged-flipped-header", None),
        RarError::Corrupt {
            volume: 1,
            reason: CorruptReason::HeaderCrc
        }
    ));
}

fn rar4_damaged_flipped_header() {
    // `.r00` sorts first.
    assert!(matches!(
        open_err("rar4-damaged-flipped-header", None),
        RarError::Corrupt {
            volume: 0,
            reason: CorruptReason::HeaderCrc
        }
    ));
}

fn rar5_damaged_encrypted_flipped_header() {
    assert!(matches!(
        open_err("rar5-damaged-encrypted-flipped-header", Some(PASSWORD)),
        RarError::Corrupt {
            volume: 0,
            reason: CorruptReason::HeaderCrc
        }
    ));
}

fn rar5_damaged_truncated_volume() {
    assert!(matches!(
        open_err("rar5-damaged-truncated-volume", None),
        RarError::Truncated { volume: 2 }
    ));
}

fn rar4_damaged_truncated_volume() {
    // `.r01` is second in name order.
    assert!(matches!(
        open_err("rar4-damaged-truncated-volume", None),
        RarError::Truncated { volume: 1 }
    ));
}

fn rar5_damaged_missing_first_volume() {
    assert!(matches!(
        open_err("rar5-damaged-missing-first-volume", None),
        RarError::MissingVolume { index: 0 }
    ));
}
fn rar5_damaged_missing_middle_volume() {
    assert!(matches!(
        open_err("rar5-damaged-missing-middle-volume", None),
        RarError::MissingVolume { index: 2 }
    ));
}
fn rar5_damaged_missing_last_volume() {
    assert!(matches!(
        open_err("rar5-damaged-missing-last-volume", None),
        RarError::MissingVolume { index: 4 }
    ));
}
fn rar4_damaged_missing_first_volume() {
    assert!(matches!(
        open_err("rar4-damaged-missing-first-volume", None),
        RarError::MissingVolume { index: 0 }
    ));
}
fn rar4_damaged_missing_middle_volume() {
    assert!(matches!(
        open_err("rar4-damaged-missing-middle-volume", None),
        RarError::MissingVolume { index: 1 }
    ));
}
fn rar4_damaged_missing_last_volume() {
    assert!(matches!(
        open_err("rar4-damaged-missing-last-volume", None),
        RarError::MissingVolume { index: 3 }
    ));
}

// ---- BLAKE2sp -------------------------------------------------------------------------------

fn blake2sp_vectors() {
    let text = fs::read_to_string(fixtures_dir().join("blake2sp-vectors/vectors.txt")).unwrap();
    let mut seen = 0;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let mut fields = line.split(' ');
        let kind = fields.next().unwrap();
        let len: usize = fields.next().unwrap().parse().unwrap();
        let digest = fields.next().unwrap();
        let data: Vec<u8> = match kind {
            "seq" => (0..len).map(|i| i as u8).collect(),
            "pat" => (0..len).map(|i| ((i * 7 + 3) % 251) as u8).collect(),
            other => panic!("vector kind {other}"),
        };
        let got: String = blake2sp(&data).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, digest, "{kind} {len}");
        seen += 1;
    }
    assert_eq!(seen, 262);
}

// ---- the registry ---------------------------------------------------------------------------

#[test]
fn every_fixture_directory_has_an_assertion() {
    let on_disk: BTreeSet<String> = fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_dir())
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    let registered: BTreeSet<String> = all_cases().map(|(name, _)| (*name).to_owned()).collect();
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
    assert_eq!(
        registered.len(),
        all_cases().count(),
        "a case is registered twice"
    );
}

#[test]
fn every_fixture_case() {
    let mut failed = Vec::new();
    for (name, case) in all_cases() {
        if std::panic::catch_unwind(*case).is_err() {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "failing fixture cases: {failed:?}");
}
