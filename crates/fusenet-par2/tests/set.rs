//! Building a `RecoverySet` from scans: merging, cross-reference checks, and rename-by-hash.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::Cursor;

use fusenet_par2::{
    Inconsistency, MAX_SLICE_SIZE, Par2Error, RecoverySet, Scan, first_16k_md5, scan,
};
use support::{Built, TYPE_FILE_DESC, TYPE_IFSC, TYPE_MAIN, TYPE_RECOVERY, bytes, md5, packet};

fn scan_bytes(data: &[u8]) -> Scan {
    scan(&mut Cursor::new(data)).unwrap()
}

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

fn reason(result: Result<RecoverySet, Par2Error>) -> Inconsistency {
    match result {
        Err(Par2Error::Inconsistent { reason }) => reason,
        other => panic!("expected an inconsistent set, got {other:?}"),
    }
}

/// An index whose Main packet body is replaced, keeping the set id of the packets around it.
fn index_with_main(built: &Built, main_body: &[u8]) -> Vec<u8> {
    let mut data = packet(built.set, &TYPE_MAIN, main_body);
    for f in &built.files {
        data.extend(built.description(f));
        data.extend(built.ifsc(f));
    }
    data
}

fn main_body(slice_size: u64, ids: &[[u8; 16]]) -> Vec<u8> {
    let mut body = slice_size.to_le_bytes().to_vec();
    body.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for id in ids {
        body.extend_from_slice(id);
    }
    body
}

#[test]
fn recovery_packets_alone_name_no_set() {
    let built = sample();
    let mut data = built.recovery(0, 1);
    data.extend(built.recovery(1, 2));
    let s = scan_bytes(&data);
    assert!(s.set_ids().is_empty());
    assert!(matches!(
        RecoverySet::from_scans([s]),
        Err(Par2Error::NoMainPacket)
    ));
}

#[test]
fn two_sets_are_reported_and_can_be_picked_apart() {
    let one = sample();
    let two = Built::new(512, &[("other.bin", bytes(50, 1500))]);
    let scans = || [scan_bytes(&one.volume(0, 2)), scan_bytes(&two.volume(0, 3))];
    let mut want = vec![one.set_id(), two.set_id()];
    want.sort_unstable();
    match RecoverySet::from_scans(scans()) {
        Err(Par2Error::MultipleRecoverySets(ids)) => assert_eq!(ids, want),
        other => panic!("{other:?}"),
    }

    let a = RecoverySet::from_scans_for(one.set_id(), scans()).unwrap();
    assert_eq!(a.files, one.expected_files());
    assert_eq!(a.recovery_blocks.len(), 2);
    let b = RecoverySet::from_scans_for(two.set_id(), scans()).unwrap();
    assert_eq!(b.files, two.expected_files());
    assert_eq!(b.recovery_blocks.len(), 3);

    let unknown = fusenet_par2::SetId::new([7; 16]);
    assert!(matches!(
        RecoverySet::from_scans_for(unknown, scans()),
        Err(Par2Error::NoMainPacket)
    ));
}

#[test]
fn packets_of_a_set_with_no_main_packet_are_ignored() {
    let built = sample();
    let orphan = Built::new(512, &[("orphan.bin", bytes(60, 900))]);
    let mut data = orphan.recovery(0, 9);
    data.extend(orphan.description(&orphan.files[0]));
    data.extend(orphan.ifsc(&orphan.files[0]));
    let set = RecoverySet::from_scans([scan_bytes(&built.index()), scan_bytes(&data)]).unwrap();
    assert_eq!(set.files, built.expected_files());
    assert!(set.recovery_blocks.is_empty());
}

#[test]
fn two_different_main_packets_with_one_set_id_conflict() {
    let built = sample();
    let ids: Vec<[u8; 16]> = built.files.iter().map(|f| f.id).collect();
    let mut data = built.index();
    data.extend(packet(built.set, &TYPE_MAIN, &main_body(2048, &ids)));
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::ConflictingMain
    );
}

#[test]
fn unusable_slice_sizes_are_rejected_before_anything_divides_by_them() {
    let built = sample();
    let ids: Vec<[u8; 16]> = built.files.iter().map(|f| f.id).collect();
    for size in [0, 1, 2, 3, 1022, MAX_SLICE_SIZE + 4, u64::MAX - 3, u64::MAX] {
        let data = index_with_main(&built, &main_body(size, &ids));
        assert_eq!(
            reason(RecoverySet::from_scans([scan_bytes(&data)])),
            Inconsistency::SliceSize(size),
            "size {size}"
        );
    }
}

#[test]
fn the_largest_supported_slice_size_is_accepted() {
    let built = Built::new(1024, &[("x.bin", bytes(5, 900))]);
    let ids: Vec<[u8; 16]> = built.files.iter().map(|f| f.id).collect();
    // The checksum packet describes 1024-byte slices; at this size one slice still covers the
    // 900-byte file, so only the padding differs and the set is structurally valid.
    let data = index_with_main(&built, &main_body(MAX_SLICE_SIZE, &ids));
    let set = RecoverySet::from_scans([scan_bytes(&data)]).unwrap();
    assert_eq!(set.slice_size, MAX_SLICE_SIZE);
}

#[test]
fn a_file_listed_twice_in_main_is_rejected() {
    let built = sample();
    let mut ids: Vec<[u8; 16]> = built.files.iter().map(|f| f.id).collect();
    ids.push(ids[0]);
    let data = index_with_main(&built, &main_body(1024, &ids));
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::DuplicateFileId(built.files[0].file_id())
    );
}

#[test]
fn main_order_is_kept_not_re_sorted() {
    let built = sample();
    let mut ids: Vec<[u8; 16]> = built.files.iter().map(|f| f.id).collect();
    ids.reverse();
    let data = index_with_main(&built, &main_body(1024, &ids));
    let set = RecoverySet::from_scans([scan_bytes(&data)]).unwrap();
    let got: Vec<_> = set.files.iter().map(|f| f.id).collect();
    let want: Vec<_> = ids
        .iter()
        .map(|id| fusenet_par2::FileId::new(*id))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn a_listed_file_with_no_description_or_no_checksums_is_rejected() {
    let built = sample();
    let victim = &built.files[1];

    let mut data = built.main();
    for f in &built.files {
        if f.id != victim.id {
            data.extend(built.description(f));
        }
        data.extend(built.ifsc(f));
    }
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::MissingDescription(victim.file_id())
    );

    let mut data = built.main();
    for f in &built.files {
        data.extend(built.description(f));
        if f.id != victim.id {
            data.extend(built.ifsc(f));
        }
    }
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::MissingChecksums(victim.file_id())
    );
}

#[test]
fn an_empty_file_needs_no_checksum_packet() {
    let built = Built::new(1024, &[("empty.dat", Vec::new()), ("x.bin", bytes(8, 100))]);
    let mut data = built.main();
    for f in &built.files {
        data.extend(built.description(f));
        if !f.data.is_empty() {
            data.extend(built.ifsc(f));
        }
    }
    let set = RecoverySet::from_scans([scan_bytes(&data)]).unwrap();
    assert_eq!(set.files, built.expected_files());
    assert_eq!(set.total_slices(), 1);
}

#[test]
fn the_slice_count_must_match_the_file_length() {
    let built = sample();
    let victim = &built.files[0];
    let mut extra = built.ifsc_body(victim);
    extra.extend_from_slice(&[0u8; 20]);
    let mut fewer = built.ifsc_body(victim);
    fewer.truncate(fewer.len() - 20);
    let slices = built.expected_files()[0].slices.len() as u64;
    for (body, found) in [(extra, slices + 1), (fewer, slices - 1)] {
        let mut data = built.main();
        for f in &built.files {
            data.extend(built.description(f));
            if f.id == victim.id {
                data.extend(packet(built.set, &TYPE_IFSC, &body));
            } else {
                data.extend(built.ifsc(f));
            }
        }
        assert_eq!(
            reason(RecoverySet::from_scans([scan_bytes(&data)])),
            Inconsistency::SliceCountMismatch {
                file: victim.file_id(),
                expected: slices,
                found
            }
        );
    }
}

#[test]
fn a_hostile_file_length_cannot_make_the_set_allocate_for_it() {
    let built = Built::new(4, &[("x.bin", bytes(8, 40))]);
    let f = &built.files[0];
    let mut body = f.id.to_vec();
    body.extend_from_slice(&md5(&f.data));
    body.extend_from_slice(&md5(&f.data));
    body.extend_from_slice(&u64::MAX.to_le_bytes());
    body.extend_from_slice(b"x.bin\0\0\0");
    let mut data = built.main();
    data.extend(packet(built.set, &TYPE_FILE_DESC, &body));
    data.extend(built.ifsc(f));
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::SliceCountMismatch {
            file: f.file_id(),
            expected: u64::MAX.div_ceil(4),
            found: 10
        }
    );
}

#[test]
fn different_packets_for_one_file_conflict() {
    let built = sample();
    let victim = &built.files[0];

    let mut renamed = victim.id.to_vec();
    renamed.extend_from_slice(&md5(&victim.data));
    renamed.extend_from_slice(&md5(&victim.data[..victim.data.len().min(16384)]));
    renamed.extend_from_slice(&(victim.data.len() as u64).to_le_bytes());
    renamed.extend_from_slice(b"other-name\0\0");
    let mut data = built.index();
    data.extend(packet(built.set, &TYPE_FILE_DESC, &renamed));
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::ConflictingDescription(victim.file_id())
    );

    let mut body = built.ifsc_body(victim);
    let last = body.len() - 1;
    body[last] ^= 1;
    let mut data = built.index();
    data.extend(packet(built.set, &TYPE_IFSC, &body));
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&data)])),
        Inconsistency::ConflictingChecksums(victim.file_id())
    );
}

#[test]
fn files_outside_the_recovery_set_are_ignored() {
    let extra = Built::new(1024, &[("not-recoverable.bin", bytes(70, 1500))]);
    let built = Built::with_non_recovery(
        1024,
        &[("a.bin", bytes(1, 2500)), ("b.txt", bytes(2, 700))],
        &[extra.files[0].id],
    );
    let mut data = built.index();
    // The extra file's packets carry the set id of the set they travel with.
    let f = &extra.files[0];
    let mut desc = f.id.to_vec();
    desc.extend_from_slice(&md5(&f.data));
    desc.extend_from_slice(&md5(&f.data));
    desc.extend_from_slice(&(f.data.len() as u64).to_le_bytes());
    desc.extend_from_slice(b"not-recoverable.bin\0");
    data.extend(packet(built.set, &TYPE_FILE_DESC, &desc));
    let set = RecoverySet::from_scans([scan_bytes(&data)]).unwrap();
    assert_eq!(set.files, built.expected_files());
}

#[test]
fn recovery_slices_of_another_size_are_dropped_when_the_set_is_built() {
    let built = sample();
    let mut odd = 9u32.to_le_bytes().to_vec();
    odd.resize(4 + 2048, 0);
    let mut data = built.index();
    data.extend(packet(built.set, &TYPE_RECOVERY, &odd));
    data.extend(built.recovery(2, 0));
    let set = RecoverySet::from_scans([scan_bytes(&data)]).unwrap();
    let exponents: Vec<u32> = set.recovery_blocks.iter().map(|b| b.exponent).collect();
    assert_eq!(exponents, vec![2]);
}

#[test]
fn identify_finds_a_renamed_file_by_its_head_hash_and_length() {
    let built = sample();
    let set = RecoverySet::from_scans([scan_bytes(&built.index())]).unwrap();
    for f in &built.files {
        let head = md5(&f.data[..f.data.len().min(16 * 1024)]);
        assert_eq!(set.identify(head, f.data.len() as u64), Some(f.file_id()));
        assert_eq!(set.identify(head, f.data.len() as u64 + 1), None);
        let mut other = head;
        other[0] ^= 1;
        assert_eq!(set.identify(other, f.data.len() as u64), None);
    }
}

#[test]
fn identify_hashes_only_the_first_16_kib() {
    let mut a = bytes(40, 40_000);
    let mut b = a.clone();
    b[30_000] ^= 1;
    a.truncate(40_000);
    let built = Built::new(4096, &[("a.bin", a.clone()), ("b.bin", b.clone())]);
    let set = RecoverySet::from_scans([scan_bytes(&built.index())]).unwrap();
    let head = first_16k_md5(Cursor::new(&a)).unwrap();
    assert_eq!(head, md5(&a[..16 * 1024]));
    assert_eq!(head, first_16k_md5(Cursor::new(&b)).unwrap());
    // Same head and same length: the head cannot tell them apart.
    assert_eq!(set.identify(head, 40_000), None);
    let both: Vec<_> = set.candidates(head, 40_000).collect();
    assert_eq!(
        both,
        built.files.iter().map(|f| f.file_id()).collect::<Vec<_>>()
    );
}

#[test]
fn identical_files_under_different_names_are_ambiguous_not_guessed() {
    let data = bytes(41, 3000);
    let built = Built::new(
        1024,
        &[("one.bin", data.clone()), ("two.bin", data.clone())],
    );
    let set = RecoverySet::from_scans([scan_bytes(&built.index())]).unwrap();
    let head = md5(&data);
    assert_eq!(set.identify(head, 3000), None);
    assert_eq!(set.candidates(head, 3000).count(), 2);
}

#[test]
fn a_file_shorter_than_16_kib_is_identified_by_its_whole_hash() {
    let data = bytes(42, 300);
    let built = Built::new(256, &[("short.bin", data.clone())]);
    let set = RecoverySet::from_scans([scan_bytes(&built.index())]).unwrap();
    let head = first_16k_md5(Cursor::new(&data)).unwrap();
    assert_eq!(head, md5(&data));
    assert_eq!(set.identify(head, 300), Some(built.files[0].file_id()));
}

#[test]
fn first_16k_md5_reads_at_most_16_kib() {
    struct Endless(u64);
    impl std::io::Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            for b in buf.iter_mut() {
                self.0 += 1;
                *b = (self.0 % 251) as u8;
            }
            Ok(buf.len())
        }
    }
    let got = first_16k_md5(Endless(0)).unwrap();
    let mut want = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(Endless(0), 16 * 1024), &mut want).unwrap();
    assert_eq!(got, md5(&want));
    assert_eq!(first_16k_md5(Cursor::new(Vec::new())).unwrap(), md5(&[]));
}

#[test]
fn file_lookup_by_id() {
    let built = sample();
    let set = RecoverySet::from_scans([scan_bytes(&built.index())]).unwrap();
    for f in &built.files {
        assert_eq!(set.file(f.file_id()).unwrap().name, f.name);
    }
    assert!(set.file(fusenet_par2::FileId::new([0; 16])).is_none());
    assert_eq!(set.total_slices(), 3 + 1 + 4);
}

#[test]
fn a_set_of_more_slices_than_the_format_numbers_is_refused() {
    let at_most = Built::new(4, &[("a.bin", bytes(4, 32_768 * 4))]);
    let set = RecoverySet::from_scans([scan_bytes(&at_most.index())]).unwrap();
    assert_eq!(set.total_slices(), 32_768);

    let over = Built::new(
        4,
        &[
            ("a.bin", bytes(5, 32_000 * 4)),
            ("b.bin", bytes(6, 769 * 4)),
        ],
    );
    assert_eq!(
        reason(RecoverySet::from_scans([scan_bytes(&over.index())])),
        Inconsistency::TooManySlices
    );
}
