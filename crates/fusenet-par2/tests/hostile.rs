//! Inputs sized or shaped to hurt: floods, huge claims and unreadable readers.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;
use std::time::Instant;

use fusenet_par2::{FileId, Inconsistency, Par2Error, RecoverySet, scan};
use support::{Built, TYPE_APPLICATION, TYPE_FILE_DESC, TYPE_MAIN, bytes, md5, packet};

#[test]
fn a_main_packet_listing_200k_files_with_nothing_behind_them_is_rejected_quickly() {
    let n = 200_000u32;
    let mut body = 4096u64.to_le_bytes().to_vec();
    body.extend_from_slice(&n.to_le_bytes());
    for i in 0..n {
        let mut id = [0u8; 16];
        id[..4].copy_from_slice(&i.to_le_bytes());
        body.extend_from_slice(&id);
    }
    let set = md5(&body);
    let data = packet(set, &TYPE_MAIN, &body);
    let started = Instant::now();
    let s = scan(&mut Cursor::new(&data)).unwrap();
    let got = RecoverySet::from_scans([s]);
    match got {
        Err(Par2Error::Inconsistent {
            reason: Inconsistency::MissingDescription(id),
        }) => assert_eq!(id, FileId::new([0; 16])),
        other => panic!("{other:?}"),
    }
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn a_flood_of_repeated_tiny_packets_is_kept_once() {
    let one = packet([1; 16], &TYPE_APPLICATION, &[7u8; 4]);
    let mut data = Vec::new();
    for _ in 0..100_000 {
        data.extend_from_slice(&one);
    }
    let s = scan(&mut Cursor::new(&data)).unwrap();
    assert_eq!((s.corrupt_packets, s.unknown_packets), (0, 1));
}

#[test]
fn a_flood_of_distinct_tiny_packets_is_counted_not_stored() {
    let mut data = Vec::new();
    for i in 0..50_000u32 {
        data.extend(packet([1; 16], &TYPE_APPLICATION, &i.to_le_bytes()));
    }
    let s = scan(&mut Cursor::new(&data)).unwrap();
    assert_eq!((s.corrupt_packets, s.unknown_packets), (0, 50_000));
}

#[test]
fn a_four_mebibyte_file_name_is_data_like_any_other() {
    let name = "n".repeat(4 * 1024 * 1024);
    let built = Built::new(256, &[(name.as_str(), bytes(3, 300))]);
    let s = scan(&mut Cursor::new(built.index())).unwrap();
    assert_eq!(s.corrupt_packets, 0);
    let set = RecoverySet::from_scans([s]).unwrap();
    assert_eq!(set.files[0].name.len(), 4 * 1024 * 1024);
}

#[test]
fn packets_that_must_fit_in_memory_are_capped_even_when_their_checksum_is_right() {
    let body = vec![0u8; 70 * 1024 * 1024];
    let data = packet([2; 16], &TYPE_FILE_DESC, &body);
    let s = scan(&mut Cursor::new(&data)).unwrap();
    assert!(s.corrupt_packets >= 1);
    assert!(s.set_ids().is_empty());
}

#[test]
fn an_unknown_packet_is_not_capped_because_it_is_never_held() {
    let body = vec![0u8; 70 * 1024 * 1024];
    let data = packet([2; 16], &TYPE_APPLICATION, &body);
    let s = scan(&mut Cursor::new(&data)).unwrap();
    assert_eq!((s.corrupt_packets, s.unknown_packets), (0, 1));
}

#[cfg(unix)]
#[test]
fn an_unreadable_input_is_an_io_error_not_a_panic() {
    let mut dir = std::fs::File::open(std::env::temp_dir()).unwrap();
    assert!(matches!(scan(&mut dir), Err(Par2Error::Io(_))));
}
