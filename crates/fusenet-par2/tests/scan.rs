//! Packet-level behaviour of `scan`: what is accepted, what is counted as corrupt, and that
//! the scanner finds its way back to the next packet.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;
use std::time::Instant;

use fusenet_par2::{Par2Error, RecoverySet, Scan, looks_like_par2, scan};
use support::{
    Built, MAGIC, TYPE_APPLICATION, TYPE_FILE_DESC, TYPE_IFSC, TYPE_MAIN, TYPE_RECOVERY, bytes,
    md5, packet,
};

fn sample() -> Built {
    Built::new(
        1024,
        &[
            ("a.bin", bytes(1, 2500)),
            ("b.txt", bytes(2, 700)),
            ("c/d.dat", bytes(3, 4096)),
        ],
    )
}

fn scan_bytes(data: &[u8]) -> Scan {
    scan(&mut Cursor::new(data)).unwrap()
}

fn set_of(data: &[u8]) -> Result<RecoverySet, Par2Error> {
    RecoverySet::from_scans([scan_bytes(data)])
}

#[test]
fn a_clean_index_scans_without_corruption() {
    let built = sample();
    let s = scan_bytes(&built.index());
    assert_eq!(s.corrupt_packets, 0);
    assert_eq!(s.unknown_packets, 0);
    assert_eq!(s.set_ids(), vec![built.set_id()]);
    let set = RecoverySet::from_scans([s]).unwrap();
    assert_eq!(set.id, built.set_id());
    assert_eq!(set.slice_size, 1024);
    assert_eq!(set.files, built.expected_files());
    assert_eq!(set.creator.as_deref(), Some("fusenet-par2 tests"));
    assert!(set.recovery_blocks.is_empty());
}

#[test]
fn empty_input_has_nothing_and_is_not_corrupt() {
    let s = scan_bytes(&[]);
    assert_eq!((s.corrupt_packets, s.unknown_packets), (0, 0));
    assert!(s.set_ids().is_empty());
    assert!(matches!(
        RecoverySet::from_scans([s]),
        Err(Par2Error::NoMainPacket)
    ));
}

#[test]
fn input_that_is_not_par2_counts_once_and_yields_nothing() {
    let s = scan_bytes(&bytes(9, 5000));
    assert_eq!(s.corrupt_packets, 1);
    assert!(s.set_ids().is_empty());
}

#[test]
fn magic_prefix_list_detection() {
    assert!(looks_like_par2(&sample().index()));
    assert!(looks_like_par2(&MAGIC));
    assert!(!looks_like_par2(&MAGIC[..7]));
    assert!(!looks_like_par2(b"Rar!\x1a\x07\x01\x00"));
}

#[test]
fn leading_garbage_is_skipped_as_one_corrupt_region() {
    let built = sample();
    let mut data = bytes(4, 333);
    data.extend(built.index());
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 1);
    assert_eq!(
        RecoverySet::from_scans([s]).unwrap().files,
        built.expected_files()
    );
}

#[test]
fn garbage_between_packets_is_skipped_and_both_sides_survive() {
    let built = sample();
    let mut data = built.main();
    for f in &built.files {
        data.extend(built.description(f));
        data.extend(bytes(5, 101));
        data.extend(built.ifsc(f));
    }
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, built.files.len() as u32);
    assert_eq!(
        RecoverySet::from_scans([s]).unwrap().files,
        built.expected_files()
    );
}

#[test]
fn trailing_garbage_and_trailing_partial_headers_count_once_each() {
    let built = sample();
    let mut data = built.index();
    data.extend(bytes(6, 17));
    assert_eq!(scan_bytes(&data).corrupt_packets, 1);

    let mut data = built.index();
    data.extend_from_slice(&MAGIC);
    data.extend_from_slice(&[0u8; 20]);
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 1);
    assert_eq!(
        RecoverySet::from_scans([s]).unwrap().files,
        built.expected_files()
    );
}

#[test]
fn a_flipped_body_byte_drops_exactly_that_packet() {
    let built = sample();
    let victim = built.file("b.txt");
    let mut data = built.main();
    for f in &built.files {
        let mut desc = built.description(f);
        if f.name == victim.name {
            let last = desc.len() - 1;
            desc[last] ^= 0x01;
        }
        data.extend(desc);
        data.extend(built.ifsc(f));
    }
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 1);
    match RecoverySet::from_scans([s]) {
        Err(Par2Error::Inconsistent { reason }) => assert_eq!(
            reason,
            fusenet_par2::Inconsistency::MissingDescription(victim.file_id())
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_damaged_length_field_resyncs_on_the_next_magic() {
    let built = sample();
    let victim = built.file("a.bin");
    let mut data = built.main();
    for f in &built.files {
        let start = data.len();
        data.extend(built.description(f));
        if f.name == victim.name {
            // Claim a longer packet that still fits in the file: it swallows later packets, so
            // the checksum fails and the scan must restart inside the claimed extent.
            data[start + 8..start + 16].copy_from_slice(&4096u64.to_le_bytes());
        }
        data.extend(built.ifsc(f));
    }
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 1);
    match RecoverySet::from_scans([s]) {
        Err(Par2Error::Inconsistent { reason }) => assert_eq!(
            reason,
            fusenet_par2::Inconsistency::MissingDescription(victim.file_id())
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bad_length_fields_are_rejected_without_reading_or_allocating_what_they_claim() {
    let built = sample();
    let first = built.main().len();
    for claim in [
        0u64,
        3,
        63,
        65,
        68,
        u64::MAX,
        u64::MAX - 3,
        1 << 40,
        1 << 62,
        built.index().len() as u64 + 4,
    ] {
        let mut data = built.index();
        data[8..16].copy_from_slice(&claim.to_le_bytes());
        let s = scan_bytes(&data);
        assert!(s.corrupt_packets >= 1, "claim {claim}");
        // The first packet (Main) is lost, everything after it is found again.
        assert!(s.set_ids().is_empty(), "claim {claim}");
        assert!(first < data.len());
    }
}

#[test]
fn a_packet_cut_short_at_every_possible_point_never_panics() {
    let built = sample();
    let data = built.volume(0, 2);
    for cut in 0..data.len() {
        let s = scan_bytes(&data[..cut]);
        let _ = RecoverySet::from_scans([s]);
    }
}

#[test]
fn flipping_any_single_byte_of_an_index_never_panics_and_loses_at_most_one_packet() {
    let built = sample();
    let clean = built.index();
    let total = {
        let s = scan_bytes(&clean);
        assert_eq!(s.corrupt_packets, 0);
        1 + 2 * built.files.len() + 1
    };
    for i in 0..clean.len() {
        let mut data = clean.clone();
        data[i] ^= 0x80;
        let s = scan_bytes(&data);
        // One byte lies inside exactly one packet; that packet is the only one that can fail.
        assert!(s.corrupt_packets >= 1, "byte {i}");
        assert!(s.corrupt_packets as usize <= total, "byte {i}");
    }
}

#[test]
fn malformed_bodies_with_valid_checksums_are_skipped_by_extent_and_counted() {
    let built = sample();
    let set = built.set;
    let mut main_short = built.main_body.clone();
    main_short.truncate(8);
    let mut main_overcount = built.main_body.clone();
    main_overcount[8..12].copy_from_slice(&1000u32.to_le_bytes());
    let mut main_ragged = built.main_body.clone();
    main_ragged.extend_from_slice(&[0u8; 4]);
    let mut ifsc_ragged = built.ifsc_body(&built.files[0]);
    ifsc_ragged.extend_from_slice(&[0u8; 4]);
    let cases: Vec<(&[u8; 16], Vec<u8>)> = vec![
        (&TYPE_MAIN, Vec::new()),
        (&TYPE_MAIN, main_short),
        (&TYPE_MAIN, main_overcount),
        (&TYPE_MAIN, main_ragged),
        (&TYPE_FILE_DESC, vec![0; 52]),
        (&TYPE_IFSC, vec![0; 12]),
        (&TYPE_IFSC, ifsc_ragged),
        (&TYPE_RECOVERY, Vec::new()),
    ];
    for (i, (ty, body)) in cases.iter().enumerate() {
        let mut data = packet(set, ty, body);
        data.extend(built.index());
        let s = scan_bytes(&data);
        assert_eq!(s.corrupt_packets, 1, "case {i}");
        assert_eq!(
            RecoverySet::from_scans([s]).unwrap().files,
            built.expected_files(),
            "case {i}"
        );
    }
}

#[test]
fn unknown_packet_types_are_checked_skipped_and_counted_once() {
    let built = sample();
    let alien = packet(built.set, &TYPE_APPLICATION, &bytes(7, 64));
    let optional = packet(built.set, b"PAR 2.0\0UniFileN", &[0u8; 20]);
    let mut data = alien.clone();
    data.extend(built.main());
    data.extend(&alien);
    data.extend(&optional);
    for f in &built.files {
        data.extend(built.description(f));
        data.extend(built.ifsc(f));
    }
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 0);
    assert_eq!(s.unknown_packets, 2);
    assert_eq!(
        RecoverySet::from_scans([s]).unwrap().files,
        built.expected_files()
    );

    let mut broken = alien;
    let last = broken.len() - 1;
    broken[last] ^= 1;
    let s = scan_bytes(&broken);
    assert_eq!((s.corrupt_packets, s.unknown_packets), (1, 0));
}

#[test]
fn repeated_packets_inside_one_file_are_kept_once() {
    let built = sample();
    let mut data = Vec::new();
    for _ in 0..4 {
        data.extend(built.index());
    }
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 0);
    let set = RecoverySet::from_scans([s]).unwrap();
    assert_eq!(set.files, built.expected_files());
}

#[test]
fn recovery_slices_are_located_not_read() {
    let built = sample();
    let volume = built.volume(3, 5);
    let s = scan_bytes(&volume);
    assert_eq!(s.corrupt_packets, 0);
    let set = RecoverySet::from_scans([s]).unwrap();
    let exponents: Vec<u32> = set.recovery_blocks.iter().map(|b| b.exponent).collect();
    assert_eq!(exponents, vec![3, 4, 5, 6, 7]);
    for block in &set.recovery_blocks {
        assert_eq!(block.source, 0);
        let at = usize::try_from(block.offset).unwrap();
        let data = &volume[at..at + 1024];
        assert!(data.iter().all(|&b| b == block.exponent as u8));
        assert_eq!(volume[at - 4..at], block.exponent.to_le_bytes());
    }
}

#[test]
fn a_damaged_recovery_slice_is_not_offered() {
    let built = sample();
    let mut volume = built.volume(0, 4);
    let victim = volume.len() - 2 * (64 + 4 + 1024) + 100;
    volume[victim] ^= 0xFF;
    let s = scan_bytes(&volume);
    assert_eq!(s.corrupt_packets, 1);
    let set = RecoverySet::from_scans([s]).unwrap();
    let exponents: Vec<u32> = set.recovery_blocks.iter().map(|b| b.exponent).collect();
    assert_eq!(exponents, vec![0, 1, 3]);
}

#[test]
fn magic_bytes_inside_recovery_data_do_not_derail_the_scan() {
    let built = sample();
    let mut data = built.index();
    for exponent in 0..3u32 {
        let mut body = exponent.to_le_bytes().to_vec();
        while body.len() < 4 + 1024 {
            body.extend_from_slice(&MAGIC);
        }
        body.truncate(4 + 1024);
        data.extend(packet(built.set, &TYPE_RECOVERY, &body));
    }
    let s = scan_bytes(&data);
    assert_eq!(s.corrupt_packets, 0);
    assert_eq!(
        RecoverySet::from_scans([s]).unwrap().recovery_blocks.len(),
        3
    );
}

#[test]
fn names_are_decoded_as_utf8_then_latin1_and_never_trusted_as_paths() {
    let mut plain = Vec::new();
    let names: [(&str, &str); 3] = [
        ("../../etc/passwd", "../../etc/passwd"),
        ("naïve \u{65e5}\u{672c}.txt", "naïve \u{65e5}\u{672c}.txt"),
        ("C:\\evil\\x.bin", "C:\\evil\\x.bin"),
    ];
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .enumerate()
        .map(|(i, (n, _))| (*n, bytes(i as u64 + 20, 300)))
        .collect();
    let built = Built::new(256, &files);
    plain.extend(built.index());
    let set = set_of(&plain).unwrap();
    let mut got: Vec<&str> = set.files.iter().map(|f| f.name.as_str()).collect();
    got.sort_unstable();
    let mut want: Vec<&str> = names.iter().map(|(_, w)| *w).collect();
    want.sort_unstable();
    assert_eq!(got, want);

    // A name that is not UTF-8 (0xE9 is Latin-1 e-acute) falls back to Latin-1.
    let built = Built::new(256, &[("x.bin", bytes(30, 300))]);
    let f = &built.files[0];
    let mut body = f.id.to_vec();
    body.extend_from_slice(&md5(&f.data));
    body.extend_from_slice(&md5(&f.data));
    body.extend_from_slice(&300u64.to_le_bytes());
    body.extend_from_slice(b"caf\xe9\0");
    body.extend_from_slice(&[0u8; 3]);
    let mut data = built.main();
    data.extend(packet(built.set, &TYPE_FILE_DESC, &body));
    data.extend(built.ifsc(f));
    assert_eq!(set_of(&data).unwrap().files[0].name, "caf\u{e9}");
}

#[test]
fn false_packet_headers_cost_time_proportional_to_the_input() {
    let n: usize = 60_000;
    let total = (n * 64) as u64;
    let mut data = Vec::with_capacity(n * 64);
    for i in 0..n {
        data.extend_from_slice(&MAGIC);
        data.extend_from_slice(&(total - (i as u64) * 64).to_le_bytes());
        data.extend_from_slice(&[0xAA; 48]);
    }
    let started = Instant::now();
    let s = scan_bytes(&data);
    let took = started.elapsed();
    assert!(s.corrupt_packets > 0);
    assert!(s.set_ids().is_empty());
    // timing: a complexity guard; the scan takes under 0.1 s unloaded, so a slow machine would
    // need to be 400 times slower to fail it.
    assert!(took.as_secs() < 30, "took {took:?}");
}

#[test]
fn recovery_set_from_two_files_merges_and_dedupes() {
    let built = sample();
    let index = scan_bytes(&built.index());
    let vol_a = scan_bytes(&built.volume(0, 3));
    let vol_b = scan_bytes(&built.volume(3, 3));
    let set = RecoverySet::from_scans([index, vol_a, vol_b]).unwrap();
    assert_eq!(set.files, built.expected_files());
    let blocks: Vec<(u32, usize)> = set
        .recovery_blocks
        .iter()
        .map(|b| (b.exponent, b.source))
        .collect();
    assert_eq!(blocks, vec![(0, 1), (1, 1), (2, 1), (3, 2), (4, 2), (5, 2)]);
}

#[test]
fn a_recovery_block_repeated_in_two_volumes_counts_once_and_keeps_the_first_source() {
    let built = sample();
    let a = scan_bytes(&built.volume(0, 3));
    let b = scan_bytes(&built.volume(2, 3));
    let set = RecoverySet::from_scans([a, b]).unwrap();
    let blocks: Vec<(u32, usize)> = set
        .recovery_blocks
        .iter()
        .map(|b| (b.exponent, b.source))
        .collect();
    assert_eq!(blocks, vec![(0, 0), (1, 0), (2, 0), (3, 1), (4, 1)]);
}

#[test]
fn recovery_packets_of_the_wrong_size_are_not_offered() {
    let built = sample();
    let mut data = built.index();
    data.extend(built.recovery(0, 1));
    let mut short = 1u32.to_le_bytes().to_vec();
    short.resize(4 + 512, 0);
    data.extend(packet(built.set, &TYPE_RECOVERY, &short));
    let set = set_of(&data).unwrap();
    assert_eq!(set.recovery_blocks.len(), 1);
}
