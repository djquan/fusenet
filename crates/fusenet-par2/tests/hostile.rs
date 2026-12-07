//! Inputs sized or shaped to hurt: floods, huge claims and unreadable readers.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fusenet_par2::{
    FileId, FileState, FileStatus, Inconsistency, MAX_SLICE_SIZE, Par2Error, RecoverySet, scan,
};
use md5::{Digest, Md5};
use support::{
    Built, TYPE_APPLICATION, TYPE_FILE_DESC, TYPE_IFSC, TYPE_MAIN, bytes, md5, packet, padded_name,
};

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
    // timing: a complexity guard; the test takes about 0.1 s unloaded and a quadratic scan
    // minutes, so a slow machine would need to be 180 times slower to fail it.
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

/// The checksum entry, MD5 then CRC32, of a slice holding `bytes` padded with zeros to
/// `slice_size`, as the spec defines it.
fn padded_checksum(bytes: &[u8], slice_size: u64) -> [u8; 20] {
    let zeros = vec![0u8; 1 << 20];
    let mut md5 = Md5::new();
    let mut crc = crc32fast::Hasher::new();
    md5.update(bytes);
    crc.update(bytes);
    let mut left = slice_size - bytes.len() as u64;
    while left > 0 {
        let n = usize::try_from(left.min(zeros.len() as u64)).unwrap();
        md5.update(&zeros[..n]);
        crc.update(&zeros[..n]);
        left -= n as u64;
    }
    let mut entry = [0u8; 20];
    entry[..16].copy_from_slice(&md5.finalize());
    entry[16..].copy_from_slice(&crc.finalize().to_le_bytes());
    entry
}

/// What a set says of a file no longer than one slice: its length, the MD5 of the whole file
/// and its slice's checksum entry. An honest set takes the last two from the same bytes.
type OneSlice = (u64, [u8; 16], [u8; 20]);

/// A set in slices of `slice_size` that describes `files`, with their ids in order.
fn one_slice_files(slice_size: u64, files: &[OneSlice]) -> (RecoverySet, Vec<FileId>) {
    let ids: Vec<[u8; 16]> = (0..files.len() as u32)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..4].copy_from_slice(&i.to_le_bytes());
            id
        })
        .collect();
    let mut main = slice_size.to_le_bytes().to_vec();
    main.extend_from_slice(&(files.len() as u32).to_le_bytes());
    ids.iter().for_each(|id| main.extend_from_slice(id));
    let set = md5(&main);
    let mut data = packet(set, &TYPE_MAIN, &main);
    for (i, (id, (length, hash, checksum))) in ids.iter().zip(files).enumerate() {
        let mut description = id.to_vec();
        description.extend_from_slice(hash);
        description.extend_from_slice(&[0; 16]);
        description.extend_from_slice(&length.to_le_bytes());
        description.extend_from_slice(&padded_name(&format!("f{i}")));
        data.extend(packet(set, &TYPE_FILE_DESC, &description));
        let mut checksums = id.to_vec();
        checksums.extend_from_slice(checksum);
        data.extend(packet(set, &TYPE_IFSC, &checksums));
    }
    let s = scan(&mut Cursor::new(&data)).unwrap();
    (
        RecoverySet::from_scans([s]).unwrap(),
        ids.into_iter().map(FileId::new).collect(),
    )
}

#[test]
fn thousands_of_tiny_files_in_the_largest_slices_are_checked_by_their_bytes_not_their_padding() {
    // A 2 MB index. Hashing every file's padding would hash 8192 times 256 MiB: hours of work.
    let described = vec![(4, md5(b"abcd"), padded_checksum(b"abcd", MAX_SLICE_SIZE)); 8192];
    let (set, ids) = one_slice_files(MAX_SLICE_SIZE, &described);
    let damaged = |bad_slices: Vec<u32>, oversize| FileState::Damaged {
        bad_slices,
        oversize,
    };
    let on_disk: [(&[u8], FileState); 4] = [
        (b"abcd", FileState::Complete),
        (b"abce", damaged(vec![0], false)),
        (b"abc", damaged(vec![0], false)),
        (b"abcde", damaged(vec![], true)),
    ];
    let files = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, Some(Cursor::new(on_disk[i % 4].0.to_vec()))))
        .collect();
    let (done, report) = mpsc::channel();
    std::thread::spawn(move || done.send(set.verify(files)));
    let report = report
        .recv_timeout(Duration::from_secs(60))
        .unwrap_or_else(|_| panic!("verification took over a minute"))
        .unwrap();
    for (i, (id, state)) in report.files.iter().enumerate() {
        assert_eq!((id, state), (&ids[i], &on_disk[i % 4].1), "file {i}");
    }
    assert_eq!(report.blocks_needed, 8192 / 2);
}

#[test]
fn a_file_shorter_than_a_slice_is_intact_only_when_its_hash_and_its_slice_checksum_agree() {
    let slice = 1024;
    let honest = |bytes: &[u8]| -> OneSlice {
        (
            bytes.len() as u64,
            md5(bytes),
            padded_checksum(bytes, slice),
        )
    };
    let contradicted = |hash_of: &[u8], slice_of: &[u8]| -> OneSlice {
        (4, md5(hash_of), padded_checksum(slice_of, slice))
    };
    let cases: [(&str, OneSlice, &[u8], bool); 5] = [
        ("honest, intact", honest(b"abcd"), b"abcd", true),
        ("honest, damaged", honest(b"abcd"), b"abce", false),
        (
            "the slice checksum is of other bytes",
            contradicted(b"abcd", b"abce"),
            b"abcd",
            false,
        ),
        (
            "the hash is of other bytes",
            contradicted(b"abce", b"abcd"),
            b"abcd",
            false,
        ),
        (
            "each is of other bytes",
            contradicted(b"abce", b"abcf"),
            b"abcd",
            false,
        ),
    ];
    for (case, described, on_disk, intact) in cases {
        let (set, ids) = one_slice_files(slice, &[described]);
        let status = set.verify_file(ids[0], Cursor::new(on_disk)).unwrap();
        assert_eq!(status == FileStatus::Complete, intact, "{case}: {status:?}");
    }
}

#[test]
fn a_file_of_several_slices_is_checked_by_its_slices_whatever_its_whole_hash_says() {
    let data = bytes(5, 1500);
    let built = Built::new(1024, &[("a.bin", data.clone())]);
    let file = &built.files[0];
    let mut description = file.id.to_vec();
    description.extend_from_slice(&md5(b"other bytes"));
    description.extend_from_slice(&md5(&data));
    description.extend_from_slice(&(data.len() as u64).to_le_bytes());
    description.extend_from_slice(&padded_name(&file.name));
    let mut index = built.main();
    index.extend(packet(built.set, &TYPE_FILE_DESC, &description));
    index.extend(built.ifsc(file));
    let set = RecoverySet::from_scans([scan(&mut Cursor::new(&index)).unwrap()]).unwrap();
    let status = set.verify_file(file.file_id(), Cursor::new(&data)).unwrap();
    assert_eq!(status, FileStatus::Complete);
}
