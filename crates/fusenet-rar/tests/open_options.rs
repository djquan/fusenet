//! `OpenOptions`: the password, and the dictionary cap that protects the host's memory.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::fs::File;
use std::io::Cursor;
use std::path::Path;

use fusenet_rar::{
    Archive, DEFAULT_DICTIONARY_CAP, Method, OpenOptions, RarError, Unsupported, VolumeSet,
};
use support::*;

/// The compression-info field of a method 3 entry whose dictionary is `128 KiB << shift`.
fn compression(shift: u64) -> u64 {
    (shift << 10) | (3 << 7)
}

/// A one-entry archive whose entry claims `compression` and carries one byte of packed data.
/// Opening reads no packed data, so the bytes need not decode.
fn archive_with(compression: u64) -> Vec<u8> {
    let mut file = File5::new("f.bin", b"x");
    file.compression = compression;
    file.unpacked = Some(1);
    simple5(&[file])
}

fn open(
    bytes: Vec<u8>,
    options: &OpenOptions,
) -> Result<Archive<VolumeSet<Cursor<Vec<u8>>>>, RarError> {
    open_set(vec![Cursor::new(bytes)], options)
}

fn refused(result: Result<Archive<VolumeSet<Cursor<Vec<u8>>>>, RarError>) -> bool {
    matches!(
        result,
        Err(RarError::UnsupportedArchive {
            reason: Unsupported::DictionaryTooLarge
        })
    )
}

#[test]
fn the_default_cap_is_one_gibibyte() {
    assert_eq!(DEFAULT_DICTIONARY_CAP, 1 << 30);
    let options = OpenOptions::default();
    assert_eq!(options.dictionary_cap, 1 << 30);
    assert_eq!(options.password, None);
}

#[test]
fn a_dictionary_at_the_cap_opens_and_one_above_it_is_refused() {
    // 128 KiB << 13 is 1 GiB, << 14 is 2 GiB.
    let at_cap = open(archive_with(compression(13)), &OpenOptions::default()).unwrap();
    assert!(matches!(
        at_cap.entries()[0].method,
        Method::Compressed {
            dictionary: 0x4000_0000,
            ..
        }
    ));
    assert!(refused(open(
        archive_with(compression(14)),
        &OpenOptions::default()
    )));
}

#[test]
fn a_custom_cap_moves_the_line() {
    let eight_mib = OpenOptions {
        dictionary_cap: 8 << 20,
        ..OpenOptions::default()
    };
    // 128 KiB << 6 is 8 MiB.
    assert!(open(archive_with(compression(6)), &eight_mib).is_ok());
    assert!(refused(open(archive_with(compression(7)), &eight_mib)));

    let large = OpenOptions {
        dictionary_cap: 4 << 30,
        ..OpenOptions::default()
    };
    assert!(open(archive_with(compression(14)), &large).is_ok());
}

#[test]
fn open_applies_the_default_cap() {
    let result = open(archive_with(compression(14)), &OpenOptions::default());
    assert!(refused(result));
}

#[test]
fn stored_entries_ignore_the_dictionary_field() {
    // Method bits 0: the dictionary bits are meaningless for stored data.
    let bytes = archive_with(30 << 10);
    let options = OpenOptions {
        dictionary_cap: 1,
        ..OpenOptions::default()
    };
    assert!(open(bytes, &options).is_ok());
}

#[test]
fn every_entry_is_checked_not_only_the_first() {
    let small = {
        let mut f = File5::new("a.bin", b"x");
        f.compression = compression(0);
        f.unpacked = Some(1);
        f
    };
    let big = {
        let mut f = File5::new("b.bin", b"x");
        f.compression = compression(14);
        f.unpacked = Some(1);
        f
    };
    assert!(refused(open(
        simple5(&[small, big]),
        &OpenOptions::default()
    )));
}

#[test]
fn debug_output_hides_the_password() {
    let options = OpenOptions {
        password: Some("hunter2".to_owned()),
        ..OpenOptions::default()
    };
    let shown = format!("{options:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("dictionary_cap"));
}

#[test]
fn the_password_in_the_options_decrypts() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rar/rar5-encrypted-data/archive.rar");
    let options = OpenOptions {
        password: Some("secret".to_owned()),
        ..OpenOptions::default()
    };
    let mut archive = open_set(vec![File::open(&path).unwrap()], &options).unwrap();
    let mut out = Vec::new();
    archive.extract(0, &mut out).unwrap();
    assert_eq!(out.len(), 3000);

    let missing = open_set(vec![File::open(&path).unwrap()], &OpenOptions::default())
        .unwrap()
        .extract(0, &mut Vec::new());
    assert!(matches!(missing, Err(RarError::PasswordRequired)));
}
