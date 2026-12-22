//! Hand-built archives that probe the header parsers: every error variant that is not a
//! fixture-level concern, size and bound checks, and field decoding.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;

use fusenet_rar::{
    Archive, Checksum, CorruptReason, EntryKind, Format, Method, OpenOptions, RarError,
    Unsupported, VolumeSet,
};
use support::*;

type Mem = VolumeSet<Cursor<Vec<u8>>>;

fn open(volumes: Vec<Vec<u8>>) -> Result<Archive<Mem>, RarError> {
    open_set(
        volumes.into_iter().map(Cursor::new).collect(),
        &OpenOptions::default(),
    )
}

fn open1(bytes: Vec<u8>) -> Result<Archive<Mem>, RarError> {
    open(vec![bytes])
}

fn err1(bytes: Vec<u8>) -> RarError {
    match open1(bytes) {
        Ok(_) => panic!("archive opened"),
        Err(e) => e,
    }
}

fn corrupt(e: &RarError) -> Option<CorruptReason> {
    match e {
        RarError::Corrupt { reason, .. } => Some(*reason),
        _ => None,
    }
}

fn extract_all(archive: &mut Archive<Mem>, index: usize) -> Result<Vec<u8>, RarError> {
    let mut out = Vec::new();
    archive.extract(index, &mut out).map(|()| out)
}

// ---- the builders themselves ----------------------------------------------------------------

#[test]
fn hand_built_rar5_archive_round_trips() {
    let bytes = simple5(&[File5::new("a.txt", b"hello"), File5::new("dir/b.txt", b"")]);
    let mut archive = open1(bytes).unwrap();
    assert_eq!(archive.format(), Format::Rar5);
    let entries = archive.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path.as_str(), "a.txt");
    assert_eq!(entries[1].path.as_str(), "dir/b.txt");
    assert_eq!(
        entries[0].checksum,
        Some(Checksum::Crc32(crc32fast::hash(b"hello")))
    );
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"hello");
    assert_eq!(extract_all(&mut archive, 1).unwrap(), b"");
}

#[test]
fn hand_built_rar4_archive_round_trips() {
    let bytes = simple4(&[File4::new("a.txt", b"hello"), File4::new("dir\\b.txt", b"")]);
    let mut archive = open1(bytes).unwrap();
    assert_eq!(archive.format(), Format::Rar4);
    assert_eq!(archive.entries()[1].path.as_str(), "dir/b.txt");
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"hello");
}

// ---- signature and framing ------------------------------------------------------------------

#[test]
fn input_that_is_not_rar() {
    assert!(matches!(err1(vec![]), RarError::NotRar));
    assert!(matches!(err1(b"Rar!".to_vec()), RarError::NotRar));
    assert!(matches!(err1(b"Rar!\x1A\x07".to_vec()), RarError::NotRar));
    assert!(matches!(
        err1(b"PK\x03\x04 not rar at all".to_vec()),
        RarError::NotRar
    ));
    assert!(matches!(
        err1(b"Rar!\x1A\x07\x02\x00".to_vec()),
        RarError::NotRar
    ));
    assert!(matches!(err1(vec![0; 4096]), RarError::NotRar));
}

#[test]
fn no_volumes_is_a_missing_first_volume() {
    assert!(matches!(
        open_set(Vec::<Cursor<Vec<u8>>>::new(), &OpenOptions::default()).map(|_| ()),
        Err(RarError::MissingVolume { index: 0 })
    ));
}

#[test]
fn signature_alone_has_no_main_header() {
    for sig in [SIG5.to_vec(), SIG4.to_vec()] {
        assert_eq!(corrupt(&err1(sig)), Some(CorruptReason::MissingMainHeader));
    }
}

#[test]
fn file_header_before_main_header() {
    let bytes = archive5(&[File5::new("a", b"x").build(), end5(false)]);
    assert_eq!(
        corrupt(&err1(bytes)),
        Some(CorruptReason::MissingMainHeader)
    );
    let bytes = archive4(&[File4::new("a", b"x").build(), end4(false, None)]);
    assert_eq!(
        corrupt(&err1(bytes)),
        Some(CorruptReason::MissingMainHeader)
    );
}

#[test]
fn second_main_header() {
    let bytes = archive5(&[main5(None), main5(None), end5(false)]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::UnexpectedBlock));
    let bytes = archive4(&[main4(0), main4(0), end4(false, None)]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::UnexpectedBlock));
}

#[test]
fn archive_without_end_header_is_accepted() {
    let mut bytes = simple5(&[File5::new("a", b"data")]);
    bytes.truncate(bytes.len() - end5(false).len());
    let mut archive = open1(bytes).unwrap();
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"data");

    let mut bytes = simple4(&[File4::new("a", b"data")]);
    bytes.truncate(bytes.len() - end4(false, None).len());
    let mut archive = open1(bytes).unwrap();
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"data");
}

#[test]
fn bytes_after_the_end_header_are_ignored() {
    let mut bytes = simple5(&[File5::new("a", b"data")]);
    bytes.extend_from_slice(&[0xFF; 100]);
    assert_eq!(open1(bytes).unwrap().entries().len(), 1);
    let mut bytes = simple4(&[File4::new("a", b"data")]);
    bytes.extend_from_slice(&[0xFF; 100]);
    assert_eq!(open1(bytes).unwrap().entries().len(), 1);
}

#[test]
fn unknown_block_types_are_skipped() {
    let unknown5 = block5(77, 0x04, &[1, 2, 3], &[], Some(b"payload"));
    let bytes = archive5(&[
        main5(None),
        unknown5,
        File5::new("a", b"data").build(),
        end5(false),
    ]);
    assert_eq!(open1(bytes).unwrap().entries().len(), 1);

    let mut other = vec![0x75];
    other.extend(0u16.to_le_bytes());
    other.extend(9u16.to_le_bytes());
    other.extend([1, 2]);
    let bytes = archive4(&[
        main4(0),
        finish4(&other),
        File4::new("a", b"data").build(),
        end4(false, None),
    ]);
    assert_eq!(open1(bytes).unwrap().entries().len(), 1);
}

// ---- RAR 5.0 header bounds ------------------------------------------------------------------

#[test]
fn rar5_header_size_beyond_the_volume_is_truncation_not_an_allocation() {
    // A three-byte size of 2 MiB - 1 on a volume of a few bytes.
    let mut bytes = SIG5.to_vec();
    bytes.extend([0, 0, 0, 0]);
    bytes.extend([0xFF, 0xFF, 0x7F]);
    bytes.extend([1, 2, 3]);
    assert!(matches!(err1(bytes), RarError::Truncated { volume: 0 }));
}

#[test]
fn rar5_header_size_vint_longer_than_three_bytes() {
    let mut bytes = SIG5.to_vec();
    bytes.extend([0, 0, 0, 0]);
    bytes.extend([0x80, 0x80, 0x80, 0x01]);
    bytes.extend([0; 16]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooLarge));
}

#[test]
fn rar5_header_size_too_small_to_hold_type_and_flags() {
    for size in [0u8, 1] {
        let mut bytes = SIG5.to_vec();
        bytes.extend([0, 0, 0, 0, size, 0, 0]);
        assert_eq!(
            corrupt(&err1(bytes)),
            Some(CorruptReason::HeaderTooShort),
            "size {size}"
        );
    }
}

#[test]
fn rar5_header_cut_in_the_crc_or_size() {
    for cut in 1..=4 {
        let mut bytes = SIG5.to_vec();
        bytes.extend(vec![0u8; cut]);
        assert!(
            matches!(err1(bytes), RarError::Truncated { volume: 0 }),
            "cut {cut}"
        );
    }
}

#[test]
fn rar5_header_crc_mismatch() {
    let mut bytes = simple5(&[File5::new("a", b"x")]);
    bytes[8] ^= 1;
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderCrc));
}

#[test]
fn rar5_every_byte_flip_in_headers_is_caught_or_harmless() {
    // Flipping any single byte must give an error or an archive that still opens; never a
    // panic. Most flips hit a CRC.
    let bytes = simple5(&[File5::new("name.txt", b"0123456789")]);
    for i in 8..bytes.len() {
        let mut copy = bytes.clone();
        copy[i] ^= 0xFF;
        if let Ok(mut archive) = open1(copy) {
            for index in 0..archive.entries().len() {
                let _ = extract_all(&mut archive, index);
            }
        }
    }
}

#[test]
fn rar5_vint_overflow_inside_a_header() {
    // A header whose type vint is eleven bytes long.
    let mut body = vec![0x80u8; 10];
    body.push(0x00);
    let bytes = archive5(&[assemble5(&body, &[])]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::VintOverflow));
}

#[test]
fn rar5_data_size_beyond_the_volume_is_truncation() {
    let mut file = File5::new("a", b"data");
    file.data = &[0; 4];
    let mut bytes = simple5(&[file]);
    // Drop the end header and half the data.
    bytes.truncate(bytes.len() - end5(false).len() - 2);
    assert!(matches!(err1(bytes), RarError::Truncated { volume: 0 }));
}

#[test]
fn rar5_data_size_that_overflows_the_offset() {
    let mut fields = vint(0);
    fields.extend(vint(0));
    fields.extend(vint(0));
    fields.extend(vint(0));
    fields.extend(vint(1));
    fields.extend(vint(1));
    fields.push(b'a');
    let mut body = vint(2);
    body.extend(vint(0x02));
    body.extend(vint(u64::MAX));
    body.extend(fields);
    let bytes = archive5(&[main5(None), assemble5(&body, &[])]);
    assert!(matches!(
        err1(bytes),
        RarError::Corrupt {
            reason: CorruptReason::FieldOutOfRange,
            ..
        } | RarError::Truncated { .. }
    ));
}

#[test]
fn rar5_extra_area_longer_than_the_header() {
    let mut body = vint(2);
    body.extend(vint(0x01));
    body.extend(vint(1000));
    let bytes = archive5(&[main5(None), assemble5(&body, &[])]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooShort));
}

#[test]
fn rar5_extra_record_longer_than_the_area() {
    let mut file = File5::new("a", b"x");
    file.extra = vint(50);
    file.extra.extend(vint(9));
    let bytes = simple5(&[file]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooShort));
}

#[test]
fn rar5_unknown_extra_records_are_skipped() {
    let mut file = File5::new("a", b"x");
    file.extra = record5(0x55, &[1, 2, 3, 4]);
    file.extra.extend(record5(0x03, &[0; 10]));
    assert_eq!(open1(simple5(&[file])).unwrap().entries().len(), 1);
}

// ---- RAR 5.0 names --------------------------------------------------------------------------

#[test]
fn rar5_name_longer_than_the_cap() {
    let long = "a".repeat(8193);
    let bytes = simple5(&[File5::new(&long, b"x")]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::NameTooLong));
    let ok = "a".repeat(8192);
    assert!(open1(simple5(&[File5::new(&ok, b"x")])).is_ok());
}

#[test]
fn rar5_name_longer_than_its_header() {
    let mut fields = vint(0x04);
    fields.extend(vint(1));
    fields.extend(vint(0));
    fields.extend(0u32.to_le_bytes());
    fields.extend(vint(0));
    fields.extend(vint(1));
    fields.extend(vint(500));
    fields.extend(b"short");
    let body = block5(2, 0, &fields, &[], Some(b"x"));
    let bytes = archive5(&[main5(None), body]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooShort));
}

#[test]
fn rar5_name_that_is_not_utf8() {
    let mut file = File5::new("a", b"x");
    file.name = &[0x61, 0xFF, 0xFE];
    assert_eq!(
        corrupt(&err1(simple5(&[file]))),
        Some(CorruptReason::InvalidName)
    );
}

#[test]
fn rar5_names_are_normalised_or_rejected() {
    for (name, expected) in [
        ("dir/", Some("dir")),
        ("a\\b", Some("a/b")),
        ("", None),
        ("/", None),
        ("a//b", None),
        ("./a", None),
        ("a/./b", None),
        ("a/..", None),
        ("..", None),
        ("c:foo", None),
        ("C:\\foo", None),
    ] {
        let result = open1(simple5(&[File5::new(name, b"")]));
        match (result, expected) {
            (Ok(archive), Some(path)) => assert_eq!(archive.entries()[0].path.as_str(), path),
            (Err(RarError::PathTraversal { .. }), None) => {}
            (other, _) => panic!("{name:?}: {:?}", other.map(|a| a.entries().len())),
        }
    }
}

// ---- RAR 5.0 entry fields -------------------------------------------------------------------

#[test]
fn rar5_compression_information_decoding() {
    // (compression information, expected method)
    let stored_with_dictionary = 5 << 10;
    let cases = [
        (0u64, Method::Stored),
        (stored_with_dictionary, Method::Stored),
        (
            3 << 7,
            Method::Compressed {
                version: 0,
                dictionary: 128 << 10,
            },
        ),
        (
            (3 << 7) | (5 << 10),
            Method::Compressed {
                version: 0,
                dictionary: 4 << 20,
            },
        ),
        (
            (1 << 7) | (15 << 10),
            Method::Compressed {
                version: 0,
                dictionary: 4 << 30,
            },
        ),
        (
            (5 << 7) | (23 << 10),
            Method::Compressed {
                version: 0,
                dictionary: 1 << 40,
            },
        ),
        // Algorithm version 1: a fraction of 16/32 of the base size is added.
        (
            1 | (3 << 7) | (4 << 10) | (16 << 15),
            Method::Compressed {
                version: 1,
                dictionary: 3 << 20,
            },
        ),
        // Version 1 with bit 21: the data is version 0.
        (
            1 | (3 << 7) | (4 << 10) | (1 << 20),
            Method::Compressed {
                version: 0,
                dictionary: 2 << 20,
            },
        ),
        (
            63 | (3 << 7),
            Method::Compressed {
                version: 63,
                dictionary: 128 << 10,
            },
        ),
    ];
    let uncapped = OpenOptions {
        dictionary_cap: u64::MAX,
        ..OpenOptions::default()
    };
    for (compression, method) in cases {
        let mut file = File5::new("a", b"x");
        file.compression = compression;
        let archive = open_set(vec![Cursor::new(simple5(&[file]))], &uncapped).unwrap();
        assert_eq!(archive.entries()[0].method, method, "{compression:#x}");
    }
}

#[test]
fn rar5_solid_flag() {
    let mut file = File5::new("a", b"x");
    file.compression = 0x40;
    let mut archive = open1(simple5(&[file])).unwrap();
    assert!(archive.entries()[0].solid);
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"x");
}

#[test]
fn rar5_directory_entry() {
    let mut file = File5::new("d", b"");
    file.file_flags = 0x01;
    file.crc = None;
    let mut archive = open1(simple5(&[file])).unwrap();
    assert_eq!(archive.entries()[0].kind, EntryKind::Directory);
    assert_eq!(archive.entries()[0].checksum, Some(Checksum::None));
    assert!(extract_all(&mut archive, 0).unwrap().is_empty());
}

#[test]
fn rar5_unknown_unpacked_size_is_unsupported() {
    let mut file = File5::new("a", b"x");
    file.file_flags = 0x08;
    assert!(matches!(
        err1(simple5(&[file])),
        RarError::UnsupportedArchive {
            reason: Unsupported::UnknownSize
        }
    ));
}

#[test]
fn rar5_no_checksum() {
    let mut file = File5::new("a", b"data");
    file.crc = None;
    let mut archive = open1(simple5(&[file])).unwrap();
    assert_eq!(archive.entries()[0].checksum, Some(Checksum::None));
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"data");
}

#[test]
fn rar5_wrong_crc_is_a_checksum_mismatch() {
    let mut file = File5::new("a", b"data");
    file.crc = Some(0xDEAD_BEEF);
    let mut archive = open1(simple5(&[file])).unwrap();
    assert!(matches!(
        extract_all(&mut archive, 0),
        Err(RarError::ChecksumMismatch { entry: 0 })
    ));
}

#[test]
fn rar5_blake2sp_record_wins_over_crc32() {
    let digest = fusenet_rar::blake2sp::blake2sp(b"data");
    let mut record = vint(0);
    record.extend(digest);
    let mut file = File5::new("a", b"data");
    file.extra = record5(0x02, &record);
    let mut archive = open1(simple5(&[file])).unwrap();
    assert_eq!(
        archive.entries()[0].checksum,
        Some(Checksum::Blake2sp(digest))
    );
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"data");
}

#[test]
fn rar5_wrong_blake2sp_is_a_checksum_mismatch() {
    let mut record = vint(0);
    record.extend([7u8; 32]);
    let mut file = File5::new("a", b"data");
    file.extra = record5(0x02, &record);
    let mut archive = open1(simple5(&[file])).unwrap();
    assert!(matches!(
        extract_all(&mut archive, 0),
        Err(RarError::ChecksumMismatch { entry: 0 })
    ));
}

#[test]
fn rar5_unknown_hash_type() {
    let mut record = vint(9);
    record.extend([0u8; 32]);
    let mut file = File5::new("a", b"data");
    file.extra = record5(0x02, &record);
    assert!(matches!(
        err1(simple5(&[file])),
        RarError::UnsupportedArchive {
            reason: Unsupported::HashType(9)
        }
    ));
}

#[test]
fn rar5_redirection_types() {
    for (kind, reason) in [
        (1, Unsupported::Symlink),
        (2, Unsupported::Symlink),
        (3, Unsupported::Symlink),
        (4, Unsupported::Hardlink),
        (5, Unsupported::FileCopy),
        (9, Unsupported::UnknownRedirection(9)),
    ] {
        let mut record = vint(kind);
        record.extend(vint(0));
        record.extend(vint(1));
        record.push(b't');
        let mut file = File5::new("a", b"");
        file.extra = record5(0x05, &record);
        match err1(simple5(&[file])) {
            RarError::UnsupportedArchive { reason: got } => assert_eq!(got, reason),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn rar5_stored_size_must_match_exactly() {
    let mut file = File5::new("a", b"0123456789");
    file.unpacked = Some(20);
    assert_eq!(
        corrupt(&err1(simple5(&[file]))),
        Some(CorruptReason::SizeMismatch)
    );
    let mut file = File5::new("a", b"0123456789");
    file.unpacked = Some(5);
    assert_eq!(
        corrupt(&err1(simple5(&[file]))),
        Some(CorruptReason::SizeMismatch)
    );
}

#[test]
fn rar5_huge_unpacked_size_does_not_allocate_or_overflow() {
    let mut file = File5::new("a", b"x");
    file.unpacked = Some(u64::MAX);
    assert_eq!(
        corrupt(&err1(simple5(&[file]))),
        Some(CorruptReason::SizeMismatch)
    );
    // A compressed entry may legitimately claim a large size; neither opening nor extracting
    // allocates for it beyond the declared dictionary, and the one packed byte is no block.
    let mut file = File5::new("a", b"x");
    file.unpacked = Some(u64::MAX);
    file.compression = 3 << 7;
    let mut archive = open1(simple5(&[file])).unwrap();
    assert_eq!(archive.entries()[0].unpacked_size, u64::MAX);
    let error = extract_all(&mut archive, 0).unwrap_err();
    assert_eq!(corrupt(&error), Some(CorruptReason::BlockTruncated));
}

// ---- RAR 5.0 volumes ------------------------------------------------------------------------

fn part5(number: Option<u64>, files: &[Vec<u8>], next: bool) -> Vec<u8> {
    let mut parts = vec![main5(number)];
    parts.extend(files.iter().cloned());
    parts.push(end5(next));
    archive5(&parts)
}

/// File parts that split `data` after `cut` bytes, with the CRC of the whole in the last.
fn split5(name: &str, data: &[u8], cut: usize) -> (Vec<u8>, Vec<u8>) {
    let mut first = File5::new(name, &data[..cut]);
    first.unpacked = Some(data.len() as u64);
    first.block_flags = 0x10;
    first.crc = Some(crc32fast::hash(&data[..cut]));
    let mut last = File5::new(name, &data[cut..]);
    last.unpacked = Some(data.len() as u64);
    last.block_flags = 0x08;
    last.crc = Some(crc32fast::hash(data));
    (first.build(), last.build())
}

#[test]
fn rar5_split_entry_across_two_volumes_in_either_order() {
    let data = b"0123456789abcdef";
    let (a, b) = split5("f", data, 6);
    let v0 = part5(None, &[a], true);
    let v1 = part5(Some(1), &[b], false);
    for volumes in [vec![v0.clone(), v1.clone()], vec![v1, v0]] {
        let mut archive = open(volumes).unwrap();
        assert_eq!(archive.entries().len(), 1);
        assert_eq!(archive.entries()[0].unpacked_size, 16);
        assert_eq!(extract_all(&mut archive, 0).unwrap(), data);
    }
}

/// A volume that hands out at most `most` bytes per read, as a file being written does.
struct Trickle {
    inner: Cursor<Vec<u8>>,
    most: usize,
}

impl std::io::Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.most);
        self.inner.read(&mut buf[..n])
    }
}

impl std::io::Seek for Trickle {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(to)
    }
}

/// A stored entry of several hundred KiB split over three volumes, each beside another entry,
/// with the parts cut at odd places, the way large stored posts are made.
fn three_volume_stored(data: &[u8]) -> Vec<Vec<u8>> {
    let (a, b) = (100_003, 400_007);
    let mut first = File5::new("f", &data[..a]);
    first.unpacked = Some(data.len() as u64);
    first.block_flags = 0x10;
    let mut middle = File5::new("f", &data[a..b]);
    middle.unpacked = Some(data.len() as u64);
    middle.block_flags = 0x18;
    let mut last = File5::new("f", &data[b..]);
    last.unpacked = Some(data.len() as u64);
    last.block_flags = 0x08;
    last.crc = Some(crc32fast::hash(data));
    vec![
        part5(
            None,
            &[File5::new("before", b"0123").build(), first.build()],
            true,
        ),
        part5(Some(1), &[middle.build()], true),
        part5(
            Some(2),
            &[last.build(), File5::new("after", b"xyz").build()],
            false,
        ),
    ]
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
}

#[test]
fn a_large_stored_entry_split_over_volumes_comes_out_whole_however_the_volumes_are_read() {
    let data = pattern(700_001);
    for most in [1, 4095, 65_536, 65_537, 300_000, usize::MAX] {
        let volumes = three_volume_stored(&data)
            .into_iter()
            .map(|bytes| Trickle {
                inner: Cursor::new(bytes),
                most,
            })
            .collect();
        let mut archive = open_set(volumes, &OpenOptions::default()).unwrap();
        let names: Vec<_> = archive.entries().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["before", "f", "after"]);
        for (index, expected) in [(0, &b"0123"[..]), (1, &data[..]), (2, &b"xyz"[..])] {
            let mut out = Vec::new();
            archive.extract(index, &mut out).unwrap();
            assert!(
                out == expected,
                "entry {index}, reads of at most {most} bytes"
            );
        }
    }
}

#[test]
fn a_large_stored_entry_whose_last_volume_is_cut_short_is_truncated_there() {
    let data = pattern(700_001);
    let mut volumes = three_volume_stored(&data);
    let last = &mut volumes[2];
    last.truncate(1000);
    // Handed over in order and opened without listing, so nothing reads the cut volume before
    // the extraction does.
    struct InOrder(Vec<Cursor<Vec<u8>>>);
    impl fusenet_rar::VolumeSource for InOrder {
        type Reader = Cursor<Vec<u8>>;
        fn volume(&mut self, number: u32) -> std::io::Result<Option<&mut Self::Reader>> {
            Ok(self.0.get_mut(number as usize))
        }
    }
    let source = InOrder(volumes.into_iter().map(Cursor::new).collect());
    let mut archive = Archive::open(source, &OpenOptions::default()).unwrap();
    let error = archive.extract(1, &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, RarError::Truncated { volume: 2 }),
        "{error:?}"
    );
}

#[test]
fn a_large_stored_entry_with_a_flipped_byte_fails_its_checksum() {
    let data = pattern(700_001);
    let mut volumes = three_volume_stored(&data);
    let middle = &mut volumes[1];
    let at = middle.len() / 2;
    middle[at] ^= 1;
    let mut archive = open(volumes).unwrap();
    assert!(matches!(
        extract_all(&mut archive, 1),
        Err(RarError::ChecksumMismatch { entry: 1 })
    ));
}

#[test]
fn rar5_continuation_with_nothing_to_continue() {
    let (_, b) = split5("f", b"0123456789", 4);
    let v0 = part5(None, &[b], false);
    assert_eq!(corrupt(&err1(v0)), Some(CorruptReason::BadSplit));
}

#[test]
fn rar5_entry_left_open_in_the_last_volume() {
    let (a, _) = split5("f", b"0123456789", 4);
    let v0 = part5(None, &[a], false);
    assert_eq!(corrupt(&err1(v0)), Some(CorruptReason::BadSplit));
}

/// The end header is what says whether another volume follows, so a volume of a set that ends
/// without one was cut short, and taking it as the last would drop the files of the volumes
/// after it, and of its own lost tail, from the listing without a word.
#[test]
fn rar5_volume_of_a_set_without_its_end_header_is_truncated() {
    let file = |name: &str| File5::new(name, b"data").build();
    // The first volume says it is a volume and gives no number.
    let first = |files: &[Vec<u8>], end: bool| {
        let mut parts = vec![block5(1, 0, &vint(0x01), &[], None)];
        parts.extend(files.iter().cloned());
        if end {
            parts.push(end5(true));
        }
        archive5(&parts)
    };
    let mut second = part5(Some(1), &[file("b")], false);
    let whole = open(vec![first(&[file("a")], true), second.clone()]).unwrap();
    assert_eq!(whole.entries().len(), 2);

    let cut = open(vec![first(&[file("a")], false), second.clone()]);
    assert!(
        matches!(cut, Err(RarError::Truncated { volume: 0 })),
        "{:?}",
        cut.map(|a| a.entries().len())
    );

    second.truncate(second.len() - end5(false).len());
    let cut = open(vec![first(&[file("a")], true), second]);
    assert!(
        matches!(cut, Err(RarError::Truncated { volume: 1 })),
        "{:?}",
        cut.map(|a| a.entries().len())
    );
}

#[test]
fn rar5_next_volume_flag_on_the_last_given_volume() {
    let (a, _) = split5("f", b"0123456789", 4);
    let v0 = part5(None, &[a], true);
    assert!(matches!(err1(v0), RarError::MissingVolume { index: 1 }));
}

#[test]
fn rar5_continuation_that_does_not_match_the_open_entry() {
    let data = b"0123456789";
    let (first, _) = split5("f", data, 4);
    let (_, other_name) = split5("g", data, 4);
    let v0 = part5(None, std::slice::from_ref(&first), true);
    let v1 = part5(Some(1), &[other_name], false);
    assert_eq!(
        corrupt(&open(vec![v0, v1]).err().unwrap()),
        Some(CorruptReason::BadSplit)
    );

    // Same name, different declared size.
    let mut tail = File5::new("f", &data[4..]);
    tail.unpacked = Some(99);
    tail.block_flags = 0x08;
    let v0 = part5(None, &[first], true);
    let v1 = part5(Some(1), &[tail.build()], false);
    assert_eq!(
        corrupt(&open(vec![v0, v1]).err().unwrap()),
        Some(CorruptReason::BadSplit)
    );
}

#[test]
fn rar5_new_entry_while_one_is_open() {
    let (a, _) = split5("f", b"0123456789", 4);
    let v0 = part5(None, &[a], true);
    let v1 = part5(Some(1), &[File5::new("g", b"x").build()], false);
    assert_eq!(
        corrupt(&open(vec![v0, v1]).err().unwrap()),
        Some(CorruptReason::BadSplit)
    );
}

/// The first volume holds every byte of the entry, and says it goes on in the next, which holds
/// another file. What the entry's checksum is was to be said there, so it is never taken as right,
/// however often it is asked for.
#[test]
fn rar5_entry_whose_last_part_never_comes_is_not_extracted() {
    let data = b"0123456789";
    let (all, _) = split5("f", data, data.len());
    let v0 = part5(None, &[all], true);
    let v1 = part5(Some(1), &[File5::new("g", b"x").build()], false);
    let set = VolumeSet::new(vec![Cursor::new(v0), Cursor::new(v1)], None).unwrap();
    let mut archive = Archive::open(set, &OpenOptions::default()).unwrap();
    for _ in 0..2 {
        assert_eq!(
            corrupt(&extract_all(&mut archive, 0).unwrap_err()),
            Some(CorruptReason::BadSplit)
        );
    }
}

#[test]
fn rar5_volume_numbers_must_be_unique_and_contiguous() {
    let v = |n| part5(n, &[File5::new("f", b"x").build()], false);
    // Two volumes both numbered 0.
    assert_eq!(
        corrupt(&open(vec![v(None), v(None)]).err().unwrap()),
        Some(CorruptReason::DuplicateVolume)
    );
    // Numbers 0 and 2: volume 1 is missing.
    assert!(matches!(
        open(vec![v(None), v(Some(2))]).err().unwrap(),
        RarError::MissingVolume { index: 1 }
    ));
    // Only number 3.
    assert!(matches!(
        open(vec![v(Some(3))]).err().unwrap(),
        RarError::MissingVolume { index: 0 }
    ));
    // A volume number that does not fit in 32 bits.
    assert_eq!(
        corrupt(&open(vec![v(Some(u64::from(u32::MAX) + 1))]).err().unwrap()),
        Some(CorruptReason::FieldOutOfRange)
    );
}

#[test]
fn rar4_and_rar5_volumes_do_not_mix() {
    let a = simple5(&[File5::new("f", b"x")]);
    let b = simple4(&[File4::new("f", b"x")]);
    assert_eq!(
        corrupt(&open(vec![a, b]).err().unwrap()),
        Some(CorruptReason::MixedFormats)
    );
}

// ---- RAR 4.x --------------------------------------------------------------------------------

#[test]
fn rar4_header_crc_mismatch() {
    let mut bytes = simple4(&[File4::new("a", b"x")]);
    bytes[SIG4.len() + 9] ^= 1;
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderCrc));
    let mut bytes = simple4(&[File4::new("a", b"x")]);
    let file_header = SIG4.len() + main4(0).len();
    bytes[file_header + 12] ^= 1;
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderCrc));
}

#[test]
fn rar4_header_sizes_are_checked() {
    // HEAD_SIZE below the 7 common bytes.
    let mut header = vec![0x75];
    header.extend(0u16.to_le_bytes());
    header.extend(3u16.to_le_bytes());
    let bytes = archive4(&[main4(0), finish4(&header)]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooShort));

    // HEAD_SIZE past the end of the volume.
    let mut header = vec![0x75];
    header.extend(0u16.to_le_bytes());
    header.extend(60_000u16.to_le_bytes());
    let bytes = archive4(&[main4(0), finish4(&header)]);
    assert!(matches!(err1(bytes), RarError::Truncated { volume: 0 }));

    // A main header too short for its reserved fields.
    let mut header = vec![0x73];
    header.extend(0u16.to_le_bytes());
    header.extend(9u16.to_le_bytes());
    header.extend([0, 0]);
    let bytes = archive4(&[finish4(&header)]);
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooShort));

    // Seven bytes of a block, no more.
    let mut bytes = SIG4.to_vec();
    bytes.extend([0, 0, 0x74, 0, 0x80, 0x30]);
    assert!(matches!(err1(bytes), RarError::Truncated { volume: 0 }));
}

#[test]
fn rar4_data_past_the_end_is_truncation() {
    let mut bytes = simple4(&[File4::new("a", b"0123456789")]);
    let cut = bytes.len() - end4(false, None).len() - 5;
    bytes.truncate(cut);
    assert!(matches!(err1(bytes), RarError::Truncated { volume: 0 }));
}

#[test]
fn rar4_large_file_sizes_use_the_high_words() {
    let mut file = File4::new("a", b"data");
    file.high = Some((0, 0));
    file.flags = 0;
    let mut archive = open1(simple4(&[file])).unwrap();
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"data");

    // A 4 GiB + 4 byte file whose data is far past the end of the volume.
    let mut file = File4::new("a", b"data");
    file.high = Some((1, 1));
    file.unpacked = Some(4);
    assert!(matches!(
        err1(simple4(&[file])),
        RarError::Truncated { volume: 0 }
    ));
}

#[test]
fn rar4_wrong_crc_is_a_checksum_mismatch() {
    let mut file = File4::new("a", b"data");
    file.crc = Some(1);
    let mut archive = open1(simple4(&[file])).unwrap();
    assert!(matches!(
        extract_all(&mut archive, 0),
        Err(RarError::ChecksumMismatch { entry: 0 })
    ));
}

#[test]
fn rar4_stored_size_must_match() {
    let mut file = File4::new("a", b"data");
    file.unpacked = Some(9);
    assert_eq!(
        corrupt(&err1(simple4(&[file]))),
        Some(CorruptReason::SizeMismatch)
    );
}

#[test]
fn rar4_directories_by_flag() {
    let mut file = File4::new("d", b"");
    file.flags = 0x00E0;
    let archive = open1(simple4(&[file])).unwrap();
    assert_eq!(archive.entries()[0].kind, EntryKind::Directory);
}

#[test]
fn rar4_dictionary_sizes() {
    for (bits, kib) in [
        (0u16, 64u64),
        (1, 128),
        (2, 256),
        (3, 512),
        (4, 1024),
        (5, 2048),
        (6, 4096),
    ] {
        let mut file = File4::new("a", b"x");
        file.method = 0x33;
        file.flags = bits << 5;
        let archive = open1(simple4(&[file])).unwrap();
        assert_eq!(
            archive.entries()[0].method,
            Method::Compressed {
                version: 29,
                dictionary: kib * 1024
            },
            "bits {bits}"
        );
    }
}

#[test]
fn rar4_symlinks_by_unix_mode() {
    let mut file = File4::new("l", b"target");
    file.host_os = 3;
    file.attributes = 0o120_777;
    assert!(matches!(
        err1(simple4(&[file])),
        RarError::UnsupportedArchive {
            reason: Unsupported::Symlink
        }
    ));
    // The same mode bits from a Windows host are only attributes.
    let mut file = File4::new("l", b"target");
    file.host_os = 2;
    file.attributes = 0o120_777;
    assert!(open1(simple4(&[file])).is_ok());
}

#[test]
fn rar4_encrypted_header_flags() {
    let bytes = archive4(&[main4(0x0080), end4(false, None)]);
    assert!(matches!(
        err1(bytes),
        RarError::UnsupportedArchive {
            reason: Unsupported::Rar4Encryption
        }
    ));
    let mut file = File4::new("a", b"x");
    file.flags = 0x0004;
    let mut archive = open1(simple4(&[file])).unwrap();
    assert!(archive.entries()[0].encrypted);
    assert!(matches!(
        extract_all(&mut archive, 0),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::Rar4Encryption
        })
    ));
}

// RAR 4.x names: the plain name, a zero byte, then the encoded form.
fn unicode_name4(plain: &[u8], encoded: &[u8]) -> Vec<u8> {
    let mut out = plain.to_vec();
    out.push(0);
    out.extend_from_slice(encoded);
    out
}

fn name4(raw: &[u8], flags: u16) -> Result<String, RarError> {
    let mut file = File4::new("x", b"");
    file.name = raw;
    file.flags = flags;
    open1(simple4(&[file])).map(|a| a.entries()[0].path.as_str().to_owned())
}

#[test]
fn rar4_name_encodings() {
    // Without the Unicode flag, UTF-8 is taken as is and other bytes are read as Latin-1.
    assert_eq!(name4("caf\u{e9}".as_bytes(), 0).unwrap(), "caf\u{e9}");
    assert_eq!(name4(b"caf\xE9", 0).unwrap(), "caf\u{e9}");
    // With the flag and no zero byte, the field is UTF-8.
    assert_eq!(
        name4("\u{65e5}\u{672c}".as_bytes(), 0x0200).unwrap(),
        "\u{65e5}\u{672c}"
    );

    // Opcode 0: one byte, high byte zero. Plain name is ignored.
    let raw = unicode_name4(b"ab", &[0x00, 0b0000_0000, b'a', b'b']);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "ab");
    // Opcode 1: byte under the shared high byte (0x30 0x42 = U+3042).
    let raw = unicode_name4(b"?", &[0x30, 0b0100_0000, 0x42]);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "\u{3042}");
    // Opcode 2: a little-endian unit.
    let raw = unicode_name4(b"?", &[0x00, 0b1000_0000, 0x42, 0x30]);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "\u{3042}");
    // Opcode 3: copy two characters from the plain name (length 0), no offset.
    let raw = unicode_name4(b"ab", &[0x00, 0b1100_0000, 0x00]);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "ab");
    // Opcode 3 with the high flag: copy `length + 2` plain characters, add 1, high byte 0x30.
    let raw = unicode_name4(b"ab", &[0x30, 0b1100_0000, 0x80, 0x01]);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "\u{3062}\u{3063}");
    // Four opcodes in one flag byte.
    let raw = unicode_name4(b"xx", &[0x00, 0b0000_0000, b'1', b'2', b'3', b'4']);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "1234");
    // The name stops at the first zero unit.
    let raw = unicode_name4(b"ab", &[0x00, 0b0000_0000, b'a', 0, b'b']);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "a");
}

#[test]
fn rar4_malformed_unicode_names() {
    // A copy past the end of the plain name.
    let raw = unicode_name4(b"a", &[0x00, 0b1100_0000, 0x05]);
    assert_eq!(
        corrupt(&name4(&raw, 0x0200).unwrap_err()),
        Some(CorruptReason::InvalidName)
    );
    // A lone surrogate.
    let raw = unicode_name4(b"?", &[0x00, 0b1000_0000, 0x00, 0xD8]);
    assert_eq!(
        corrupt(&name4(&raw, 0x0200).unwrap_err()),
        Some(CorruptReason::InvalidName)
    );
    // Streams that end in the middle of an opcode just end the name.
    let raw = unicode_name4(b"ab", &[0x00, 0b0000_0000, b'a']);
    assert_eq!(name4(&raw, 0x0200).unwrap(), "a");
    // An empty result is an empty name, which is refused.
    for encoded in [&[0x00, 0b1000_0000, b'a'][..], &[0x00], &[]] {
        let raw = unicode_name4(b"ab", encoded);
        assert!(matches!(
            name4(&raw, 0x0200),
            Err(RarError::PathTraversal { name }) if name.is_empty()
        ));
    }
}

#[test]
fn rar4_name_longer_than_the_cap() {
    let long = vec![b'a'; 8193];
    assert_eq!(
        corrupt(&name4(&long, 0).unwrap_err()),
        Some(CorruptReason::NameTooLong)
    );
    let mut file = File4::new("x", b"");
    let ok = vec![b'a'; 8192];
    file.name = &ok;
    assert!(open1(simple4(&[file])).is_ok());
}

#[test]
fn rar4_name_longer_than_its_header() {
    let mut bytes = simple4(&[File4::new("abcd", b"")]);
    // Raise NAME_SIZE (offset 26 in the file header) and fix the CRC.
    let at = SIG4.len() + main4(0).len();
    bytes[at + 26] = 200;
    let header_len = usize::from(u16::from_le_bytes([bytes[at + 5], bytes[at + 6]]));
    let crc = crc32fast::hash(&bytes[at + 2..at + header_len]) as u16;
    bytes[at..at + 2].copy_from_slice(&crc.to_le_bytes());
    assert_eq!(corrupt(&err1(bytes)), Some(CorruptReason::HeaderTooShort));
}

#[test]
fn rar4_volume_numbers() {
    let file = |name: &str, split: u16| {
        let mut f = File4::new(name, b"data");
        f.flags = split;
        f.build()
    };
    let vol = |main_flags: u16, number: Option<u16>, next: bool| {
        archive4(&[main4(main_flags), file("f", 0), end4(next, number)])
    };
    // A single archive with no volume flag is volume 0.
    assert!(open1(vol(0, None, false)).is_ok());
    // First-volume flag without a number is volume 0.
    assert!(open1(vol(0x0101, None, false)).is_ok());
    // A volume that is neither flagged first nor numbered cannot be placed.
    assert!(matches!(
        err1(vol(0x0001, None, false)),
        RarError::UnsupportedArchive {
            reason: Unsupported::Rar4VolumeNumberMissing
        }
    ));
    // The first-volume flag with a nonzero number contradicts itself.
    assert_eq!(
        corrupt(&err1(vol(0x0101, Some(3), false))),
        Some(CorruptReason::FieldOutOfRange)
    );
    // Numbers 0 and 2 leave a gap.
    assert!(matches!(
        open(vec![
            vol(0x0101, Some(0), true),
            vol(0x0001, Some(2), false)
        ])
        .err()
        .unwrap(),
        RarError::MissingVolume { index: 1 }
    ));
    // The next-volume flag with no next volume.
    assert!(matches!(
        err1(vol(0x0101, Some(0), true)),
        RarError::MissingVolume { index: 1 }
    ));
}

/// As in RAR 5, a first volume that ends without its end header was cut short. A later RAR 4
/// volume says its number only in its end header, so without one it cannot be placed at all.
#[test]
fn rar4_first_volume_without_its_end_header_is_truncated() {
    let file = |name: &str| File4::new(name, b"data").build();
    let second = archive4(&[main4(0x0001), file("b"), end4(false, Some(1))]);
    let whole = open(vec![
        archive4(&[main4(0x0101), file("a"), end4(true, Some(0))]),
        second.clone(),
    ])
    .unwrap();
    assert_eq!(whole.entries().len(), 2);

    let cut = open(vec![archive4(&[main4(0x0101), file("a")]), second]);
    assert!(
        matches!(cut, Err(RarError::Truncated { volume: 0 })),
        "{:?}",
        cut.map(|a| a.entries().len())
    );
}

#[test]
fn rar4_split_entry_across_volumes() {
    let data = b"0123456789abcdef";
    let part = |bytes: &[u8], flags: u16, crc: u32| {
        let mut f = File4::new("f", bytes);
        f.flags = flags;
        f.crc = Some(crc);
        f.unpacked = Some(data.len() as u32);
        f.build()
    };
    let v0 = archive4(&[
        main4(0x0101),
        part(&data[..6], 0x0002, 0),
        end4(true, Some(0)),
    ]);
    let v1 = archive4(&[
        main4(0x0001),
        part(&data[6..], 0x0001, crc32fast::hash(data)),
        end4(false, Some(1)),
    ]);
    for volumes in [vec![v0.clone(), v1.clone()], vec![v1, v0]] {
        let mut archive = open(volumes).unwrap();
        assert_eq!(archive.entries().len(), 1);
        assert_eq!(extract_all(&mut archive, 0).unwrap(), data);
    }
}

// ---- extraction bounds ----------------------------------------------------------------------

#[test]
fn extract_with_a_bad_index() {
    let mut archive = open1(simple5(&[File5::new("a", b"x")])).unwrap();
    assert!(matches!(
        extract_all(&mut archive, 1),
        Err(RarError::NoSuchEntry { index: 1 })
    ));
    assert!(matches!(
        extract_all(&mut archive, usize::MAX),
        Err(RarError::NoSuchEntry { .. })
    ));
}

#[test]
fn a_failing_writer_is_an_io_error() {
    struct Broken;
    impl std::io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut archive = open1(simple5(&[File5::new("a", b"data")])).unwrap();
    assert!(matches!(
        archive.extract(0, &mut Broken),
        Err(RarError::Io(_))
    ));
}

#[test]
fn extraction_never_writes_more_than_the_unpacked_size() {
    // An encrypted-style padded stream is the only way packed data may exceed the unpacked
    // size, and that is covered by the encrypted fixtures; for stored data the open check
    // refuses any difference, so output length always equals the declared size.
    let data = vec![0xABu8; 200_000];
    let mut archive = open1(simple5(&[File5::new("big", &data)])).unwrap();
    let out = extract_all(&mut archive, 0).unwrap();
    assert_eq!(out.len(), 200_000);
}

#[test]
fn volumes_are_independent_readers() {
    // Seeking on one volume never disturbs another: extract entries out of order from a
    // two-volume archive held in memory, twice.
    let (a, b) = split5("f", b"0123456789", 4);
    let v0 = part5(None, &[File5::new("g", b"second").build(), a], true);
    let v1 = part5(Some(1), &[b], false);
    let mut archive = open(vec![v1, v0]).unwrap();
    assert_eq!(extract_all(&mut archive, 1).unwrap(), b"0123456789");
    assert_eq!(extract_all(&mut archive, 0).unwrap(), b"second");
    assert_eq!(extract_all(&mut archive, 1).unwrap(), b"0123456789");
}

// ---- limits -----------------------------------------------------------------------------------

/// An empty file's header is 16 bytes, and listing keeps a few hundred bytes for every entry,
/// so a volume of nothing but such headers would make listing take many times its size. An
/// archive lists at most 2^20 entries, far more than any post holds, and the one after is
/// unsupported.
#[test]
fn an_archive_lists_at_most_2_20_entries() {
    let cap = 1 << 20;
    let header = File5 {
        crc: None,
        ..File5::new("a", b"")
    }
    .build();
    assert_eq!(header.len(), 16);
    let mut bytes = SIG5.to_vec();
    bytes.extend(main5(None));
    bytes.reserve(header.len() * (cap + 1) + 16);
    for _ in 0..=cap {
        bytes.extend_from_slice(&header);
    }
    bytes.extend(end5(false));
    let set = VolumeSet::new(vec![Cursor::new(bytes)], None).unwrap();
    let mut archive = Archive::open(set, &OpenOptions::default()).unwrap();
    assert!(matches!(
        archive.list_all(),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::TooManyEntries
        })
    ));
    assert_eq!(archive.entries().len(), cap);
}
