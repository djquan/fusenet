//! Decodes the articles under `fixtures/yenc`, which a reference encoder (node `yencode`)
//! produced, and checks the output is byte-identical to the input file.
//!
//! `CASES` is the registry: `every_fixture_directory_has_an_assertion` fails when a directory
//! has no entry, so a new fixture cannot go unchecked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use fusenet_yenc::{Crc, Decoder, Part, Status};

const CHUNK_SIZES: &[usize] = &[usize::MAX, 1, 7, 4096];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/yenc")
}

fn read(case: &str, file: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join(case).join(file)).unwrap()
}

/// Decodes at every chunk size, asserts they agree, and returns the part and its data.
fn decode(article: &[u8], capacity: usize) -> (Part, Vec<u8>) {
    let mut results = Vec::new();
    for &chunk in CHUNK_SIZES {
        let mut decoder = Decoder::new();
        let mut out = vec![0u8; capacity];
        let mut done = None;
        for piece in article.chunks(chunk) {
            let feed = decoder.feed(piece, &mut out).unwrap();
            if let Status::Done(part) = feed.status {
                assert_eq!(feed.consumed, piece.len(), "nothing follows the terminator");
                done = Some(part);
                break;
            }
        }
        let part = done.expect("terminator not found");
        out.truncate(part.len);
        results.push((part, out));
    }
    let first = results.swap_remove(0);
    assert!(results.iter().all(|r| *r == first), "chunk sizes disagree");
    first
}

fn single_part(case: &str, name: &[u8]) {
    let input = read(case, "input.bin");
    let article = read(case, "article.yenc");
    let (part, data) = decode(&article, input.len());
    assert_eq!(data, input);
    assert_eq!(part.name, name);
    assert_eq!(part.file_size, input.len() as u64);
    assert_eq!((part.begin, part.end), (1, input.len() as u64));
    assert_eq!((part.part, part.total), (None, None));
    assert_eq!(part.crc, Crc::Verified(crc32fast::hash(&input)));
}

fn single_part_small() {
    single_part("single-part-small", b"small.bin");
}

fn all_byte_values() {
    let input = read("all-byte-values", "input.bin");
    assert_eq!(input.len(), 512);
    single_part("all-byte-values", b"all.bin");
}

fn name_spaces_non_ascii() {
    // The article's name has a leading and a trailing space; the decoder cuts them.
    single_part(
        "name-spaces-non-ascii",
        "my r\u{e9}sum\u{e9} = final \u{2605} name=x.bin".as_bytes(),
    );
}

fn leading_dots() {
    single_part("leading-dots", b"dots.bin");
}

/// The generator documented in `fixtures/README.md`: splitmix64, little-endian.
fn splitmix(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        out.extend_from_slice(&z.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn multipart_3_parts() {
    const SIZE: usize = 2 * 1024 * 1024;
    const PART: usize = 700_000;
    let file = splitmix(2, SIZE);
    let mut joined = Vec::new();
    for number in 1..=3u32 {
        let article = read("multipart-3-parts", &format!("part{number}.yenc"));
        let (part, data) = decode(&article, PART);
        let begin = (number as usize - 1) * PART;
        let end = (begin + PART).min(SIZE);
        assert_eq!(data, file[begin..end], "part {number}");
        assert_eq!(part.name, b"multipart.bin");
        assert_eq!(part.file_size, SIZE as u64);
        assert_eq!((part.part, part.total), (Some(number), Some(3)));
        assert_eq!((part.begin, part.end), (begin as u64 + 1, end as u64));
        assert_eq!(part.crc, Crc::Verified(crc32fast::hash(&data)));
        joined.extend_from_slice(&data);
    }
    assert_eq!(joined, file);

    let last = read("multipart-3-parts", "part3.yenc");
    let text = String::from_utf8_lossy(&last);
    let declared = text.split(" crc32=").nth(1).unwrap().get(..8).unwrap();
    assert_eq!(
        u32::from_str_radix(declared, 16).unwrap(),
        crc32fast::hash(&joined)
    );
}

type Check = fn();

const CASES: &[(&str, Check)] = &[
    ("all-byte-values", all_byte_values),
    ("leading-dots", leading_dots),
    ("multipart-3-parts", multipart_3_parts),
    ("name-spaces-non-ascii", name_spaces_non_ascii),
    ("single-part-small", single_part_small),
];

#[test]
fn reference_fixtures_decode_byte_identical() {
    for (name, check) in CASES {
        eprintln!("fixture {name}");
        check();
    }
}

#[test]
fn every_fixture_directory_has_an_assertion() {
    let mut on_disk: Vec<String> = fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    on_disk.sort();
    let registered: Vec<&str> = CASES.iter().map(|(name, _)| *name).collect();
    assert_eq!(on_disk, registered);
}

#[test]
fn a_flipped_byte_in_a_fixture_is_caught() {
    let mut article = read("single-part-small", "article.yenc");
    let middle = article.len() / 2;
    article[middle] ^= 0x01;
    let mut decoder = Decoder::new();
    let mut out = vec![0u8; 5000];
    assert!(decoder.feed(&article, &mut out).is_err());
}
