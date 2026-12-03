//! Password handling: the password check value, headers and data, wrong and missing passwords,
//! and encryption records that are out of range.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::fs::{self, File};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use fusenet_rar::{Archive, CorruptReason, OpenOptions, RarError, Unsupported, VolumeSet};
use support::*;

fn case_files(case: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rar")
        .join(case);
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap() != "expected.sha256")
        .collect();
    paths.sort();
    paths
}

fn options(password: Option<&str>) -> OpenOptions {
    OpenOptions {
        password: password.map(str::to_owned),
        ..OpenOptions::default()
    }
}

fn open(case: &str, password: Option<&str>) -> Result<Archive<VolumeSet<File>>, RarError> {
    let volumes = case_files(case)
        .iter()
        .map(|p| File::open(p).unwrap())
        .collect();
    open_set(volumes, &options(password))
}

fn extract(
    archive: &mut Archive<VolumeSet<File>>,
    index: usize,
) -> (Result<(), RarError>, Vec<u8>) {
    let mut out = Vec::new();
    let result = archive.extract(index, &mut out);
    (result, out)
}

#[test]
fn encrypted_data_without_a_password_lists_but_will_not_extract() {
    let mut archive = open("rar5-encrypted-data", None).unwrap();
    assert!(archive.entries().iter().all(|e| e.encrypted));
    let (result, out) = extract(&mut archive, 0);
    assert!(matches!(result, Err(RarError::PasswordRequired)));
    assert!(out.is_empty());
}

#[test]
fn wrong_password_is_reported_before_any_byte_is_written() {
    for case in [
        "rar5-encrypted-data",
        "rar5-encrypted-blake2sp",
        "rar5-encrypted-multivolume",
    ] {
        for wrong in ["wrong", "Secret", "secret ", "", "secre"] {
            let mut archive = open(case, Some(wrong)).unwrap();
            for index in 0..archive.entries().len() {
                let (result, out) = extract(&mut archive, index);
                assert!(
                    matches!(result, Err(RarError::WrongPassword)),
                    "{case} {wrong:?}: {result:?}"
                );
                assert!(
                    out.is_empty(),
                    "{case} {wrong:?}: wrote {} bytes",
                    out.len()
                );
            }
        }
    }
}

#[test]
fn right_password_after_a_wrong_one_on_the_same_archive_is_a_different_archive() {
    // Passwords are fixed at open; a second open with the right one works.
    assert!(open("rar5-encrypted-data", Some("wrong")).is_ok());
    let mut archive = open("rar5-encrypted-data", Some("secret")).unwrap();
    assert!(extract(&mut archive, 0).0.is_ok());
}

#[test]
fn unicode_password_is_exact() {
    let case = "rar5-encrypted-unicode-password";
    for wrong in [
        "passwort",
        "p\u{e4}ssw\u{f6}rd",
        "pa\u{308}ssw\u{f6}rd\u{2603}",
        "secret",
    ] {
        let mut archive = open(case, Some(wrong)).unwrap();
        assert!(
            matches!(extract(&mut archive, 0).0, Err(RarError::WrongPassword)),
            "{wrong:?}"
        );
    }
}

#[test]
fn a_password_given_to_a_plain_archive_is_ignored() {
    let mut archive = open("rar5-stored", Some("anything")).unwrap();
    assert!(extract(&mut archive, 0).0.is_ok());
}

#[test]
fn encrypted_headers_need_the_password_to_open() {
    for case in [
        "rar5-encrypted-headers",
        "rar5-encrypted-headers-multivolume",
        "rar5-encrypted-headers-blake2sp",
    ] {
        assert!(
            matches!(open(case, None), Err(RarError::PasswordRequired)),
            "{case}"
        );
        for wrong in ["wrong", "Secret", ""] {
            assert!(
                matches!(open(case, Some(wrong)), Err(RarError::WrongPassword)),
                "{case} {wrong:?}"
            );
        }
        assert!(open(case, Some("secret")).is_ok(), "{case}");
    }
}

/// The archive goes on with the keys the set derived while it put the volumes in order, and
/// those are for the set's password, not the archive's.
#[test]
fn an_archive_reads_encrypted_headers_with_its_own_password_not_the_sets() {
    let files = || {
        case_files("rar5-encrypted-headers-multivolume")
            .iter()
            .map(|p| File::open(p).unwrap())
            .collect::<Vec<_>>()
    };
    let set = VolumeSet::new(files(), Some("secret")).unwrap();
    assert!(matches!(
        Archive::open(set, &options(Some("wrong"))),
        Err(RarError::WrongPassword)
    ));
    let set = VolumeSet::new(files(), Some("secret")).unwrap();
    assert!(matches!(
        Archive::open(set, &options(None)),
        Err(RarError::PasswordRequired)
    ));
    let set = VolumeSet::new(files(), Some("secret")).unwrap();
    let mut archive = Archive::open(set, &options(Some("secret"))).unwrap();
    archive.list_all().unwrap();
    for index in 0..archive.entries().len() {
        assert!(extract(&mut archive, index).0.is_ok(), "{index}");
    }
}

// ---- records that cannot be honoured --------------------------------------------------------

/// A file encryption record: version, flags, KDF count, salt, IV, and an optional check value.
fn crypt_record(version: u64, flags: u64, kdf: u8, check: Option<[u8; 12]>) -> Vec<u8> {
    let mut data = vint(version);
    data.extend(vint(flags));
    data.push(kdf);
    data.extend([1u8; 16]);
    data.extend([2u8; 16]);
    if let Some(check) = check {
        data.extend(check);
    }
    record5(0x01, &data)
}

fn open_mem(
    bytes: Vec<u8>,
    password: Option<&str>,
) -> Result<Archive<VolumeSet<Cursor<Vec<u8>>>>, RarError> {
    open_set(vec![Cursor::new(bytes)], &options(password))
}

fn encrypted_file(record: Vec<u8>, data: &[u8], unpacked: u64) -> Vec<u8> {
    let mut file = File5::new("a", data);
    file.unpacked = Some(unpacked);
    file.extra = record;
    simple5(&[file])
}

#[test]
fn file_encryption_version_other_than_zero() {
    let bytes = encrypted_file(crypt_record(1, 0, 15, None), &[0; 16], 16);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::EncryptionVersion(1)
        })
    ));
}

/// Every entry has a salt of its own at the largest KDF count, which no archive rar writes has:
/// rar writes one salt per archive, at 2^15. The archive derives the keys of three entries,
/// as many as its key derivation budget holds at that count, and refuses the fourth as
/// unsupported, not as a wrong password, so a caller does not try it with other passwords.
#[test]
fn a_salt_per_entry_at_2_24_runs_out_of_key_derivation_work_at_the_fourth() {
    let data = [0u8; 16];
    let names: Vec<String> = (0..4).map(|i| format!("f{i}")).collect();
    let mut parts = vec![main5(None)];
    for (i, name) in (0u8..).zip(&names) {
        let mut crypt = vint(0);
        crypt.extend(vint(0x02));
        crypt.push(24);
        crypt.extend([i; 16]);
        crypt.extend([0u8; 16]);
        let mut file = File5::new(name, &data);
        file.extra = record5(1, &crypt);
        parts.push(file.build());
    }
    parts.push(end5(false));
    let mut archive = open_mem(archive5(&parts), Some("p")).unwrap();
    for index in 0..3 {
        // The data was never encrypted, so once decrypted it fails its checksum.
        assert!(
            matches!(
                archive.extract(index, &mut Vec::new()),
                Err(RarError::ChecksumMismatch { entry }) if entry == index
            ),
            "{index}"
        );
    }
    assert!(matches!(
        archive.extract(3, &mut Vec::new()),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::KdfBudget
        })
    ));
}

#[test]
fn kdf_count_above_the_limit() {
    let bytes = encrypted_file(crypt_record(0, 0, 25, None), &[0; 16], 16);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::KdfCount(25)
        })
    ));
    let bytes = encrypted_file(crypt_record(0, 0, 255, None), &[0; 16], 16);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::KdfCount(255)
        })
    ));
}

#[test]
fn encryption_record_cut_short() {
    let mut record = crypt_record(0, 0, 4, None);
    // Drop the last IV byte and shrink the record's size field to match.
    record.pop();
    record[0] -= 1;
    let bytes = encrypted_file(record, &[0; 16], 16);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::Corrupt {
            reason: CorruptReason::HeaderTooShort,
            ..
        })
    ));
}

#[test]
fn check_value_flag_without_the_bytes() {
    let bytes = encrypted_file(crypt_record(0, 1, 4, None), &[0; 16], 16);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::Corrupt {
            reason: CorruptReason::HeaderTooShort,
            ..
        })
    ));
}

#[test]
fn encrypted_compressed_data_must_be_whole_aes_blocks_too() {
    // Unlike stored data, compressed data has no size to compare with, so the multiple of 16
    // is the only check there is.
    let compressed = |data: &[u8]| {
        let mut file = File5::new("a", data);
        file.unpacked = Some(100);
        file.compression = 3 << 7;
        file.extra = crypt_record(0, 0, 4, None);
        simple5(&[file])
    };
    assert!(matches!(
        open_mem(compressed(&[0; 17]), Some("x")),
        Err(RarError::Corrupt {
            reason: CorruptReason::EncryptedBlockSize,
            ..
        })
    ));
    assert!(open_mem(compressed(&[0; 32]), Some("x")).is_ok());
}

#[test]
fn encrypted_data_must_be_whole_aes_blocks() {
    let bytes = encrypted_file(crypt_record(0, 0, 4, None), &[0; 17], 17);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::Corrupt {
            reason: CorruptReason::EncryptedBlockSize,
            ..
        })
    ));
}

#[test]
fn encrypted_padding_is_less_than_a_block() {
    // 32 packed bytes can hold 17 to 32 bytes of data, not 16.
    for (unpacked, ok) in [
        (32u64, true),
        (17, true),
        (16, false),
        (33, false),
        (0, false),
    ] {
        let bytes = encrypted_file(crypt_record(0, 0, 4, None), &[0; 32], unpacked);
        let result = open_mem(bytes, Some("x"));
        assert_eq!(
            result.is_ok(),
            ok,
            "unpacked {unpacked}: {:?}",
            result.err()
        );
    }
}

#[test]
fn extraction_with_a_low_kdf_count_and_no_check_value_fails_the_checksum() {
    // Key derivation succeeds for any password, so without a check value the only evidence of
    // a wrong password is the checksum.
    let bytes = encrypted_file(crypt_record(0, 0, 1, None), &[0x55; 32], 32);
    let mut archive = open_mem(bytes, Some("x")).unwrap();
    let mut out = Vec::new();
    assert!(matches!(
        archive.extract(0, &mut out),
        Err(RarError::ChecksumMismatch { entry: 0 })
    ));
    assert_eq!(out.len(), 32);
}

#[test]
fn inconsistent_check_value_is_ignored() {
    // A check value whose own sum is wrong says nothing about the password.
    let bytes = encrypted_file(crypt_record(0, 1, 1, Some([0; 12])), &[0x55; 32], 32);
    let mut archive = open_mem(bytes, Some("x")).unwrap();
    let mut out = Vec::new();
    assert!(matches!(
        archive.extract(0, &mut out),
        Err(RarError::ChecksumMismatch { .. })
    ));
}

#[test]
fn header_encryption_record_variants() {
    let record = |version: u64, flags: u64, kdf: u8, with_check: bool| {
        let mut fields = vint(version);
        fields.extend(vint(flags));
        fields.push(kdf);
        fields.extend([3u8; 16]);
        if with_check {
            fields.extend([0u8; 12]);
        }
        archive5(&[block5(4, 0, &fields, &[], None), vec![0; 32]])
    };
    // No password.
    assert!(matches!(
        open_mem(record(0, 0, 4, false), None),
        Err(RarError::PasswordRequired)
    ));
    // Unknown version.
    assert!(matches!(
        open_mem(record(1, 0, 4, false), Some("x")),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::EncryptionVersion(1)
        })
    ));
    // KDF count too large.
    assert!(matches!(
        open_mem(record(0, 0, 30, false), Some("x")),
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::KdfCount(30)
        })
    ));
    // Check value flagged but absent.
    assert!(matches!(
        open_mem(record(0, 1, 4, false), Some("x")),
        Err(RarError::Corrupt {
            reason: CorruptReason::HeaderTooShort,
            ..
        })
    ));
    // No check value: garbage where the first encrypted header should be reads as a wrong
    // password.
    assert!(matches!(
        open_mem(record(0, 0, 4, false), Some("x")),
        Err(RarError::WrongPassword)
    ));
    // A check value whose sum is inconsistent is ignored, which leads to the same place.
    assert!(matches!(
        open_mem(record(0, 1, 4, true), Some("x")),
        Err(RarError::WrongPassword)
    ));
}

#[test]
fn encryption_header_is_only_valid_first() {
    let mut fields = vint(0);
    fields.extend(vint(0));
    fields.push(4);
    fields.extend([3u8; 16]);
    let bytes = archive5(&[main5(None), block5(4, 0, &fields, &[], None)]);
    assert!(matches!(
        open_mem(bytes, Some("x")),
        Err(RarError::Corrupt {
            reason: CorruptReason::UnexpectedBlock,
            ..
        })
    ));
}

#[test]
fn encrypted_header_stream_cut_short() {
    // A valid encryption header followed by fewer bytes than one IV and block.
    let mut fields = vint(0);
    fields.extend(vint(0));
    fields.push(1);
    fields.extend([3u8; 16]);
    let bytes = archive5(&[block5(4, 0, &fields, &[], None), vec![0; 20]]);
    let result = open_mem(bytes, Some("x"));
    // With no check value this is indistinguishable from a wrong password.
    assert!(
        matches!(result, Err(RarError::WrongPassword)),
        "{:?}",
        result.err()
    );
}
