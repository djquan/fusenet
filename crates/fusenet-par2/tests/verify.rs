//! Verification: exact damage maps for synthetic damage, through the same `Read` and `Seek`
//! interface the engine uses.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use fusenet_par2::{
    DamageReport, FileHashes, FileId, FileState, FileStatus, Par2Error, RecoverySet, Scan,
    SliceBatch, SliceHasher, Source, scan,
};
use support::{Built, bytes};

fn scan_bytes(data: &[u8]) -> Scan {
    scan(&mut Cursor::new(data)).unwrap()
}

fn set_of(built: &Built, recovery: u32) -> RecoverySet {
    RecoverySet::from_scans([scan_bytes(&built.volume(0, recovery))]).unwrap()
}

fn damaged(bad: &[u32]) -> FileStatus {
    FileStatus::Damaged {
        bad_slices: bad.to_vec(),
        oversize: false,
    }
}

fn check(set: &RecoverySet, built: &Built, name: &str, data: &[u8]) -> FileStatus {
    set.verify_file(built.file(name).file_id(), Cursor::new(data))
        .unwrap()
}

/// Slice size 1000: a.bin has slices 0..=3 with a 500-byte tail.
fn sample() -> Built {
    Built::new(
        1000,
        &[
            ("a.bin", bytes(1, 3500)),
            ("b.txt", bytes(2, 700)),
            ("c.dat", bytes(3, 4000)),
        ],
    )
}

#[test]
fn intact_files_are_complete() {
    let built = sample();
    let set = set_of(&built, 0);
    for f in &built.files {
        assert_eq!(check(&set, &built, &f.name, &f.data), FileStatus::Complete);
    }
}

#[test]
fn one_flipped_byte_marks_exactly_its_slice() {
    let built = sample();
    let set = set_of(&built, 0);
    let a = &built.file("a.bin").data;
    for (offset, slice) in [(0, 0), (999, 0), (1000, 1), (2500, 2), (3499, 3), (3000, 3)] {
        let mut data = a.clone();
        data[offset] ^= 0x40;
        assert_eq!(
            check(&set, &built, "a.bin", &data),
            damaged(&[slice]),
            "offset {offset}"
        );
    }
}

#[test]
fn several_damaged_slices_are_all_reported_in_order() {
    let built = sample();
    let set = set_of(&built, 0);
    let mut data = built.file("c.dat").data.clone();
    data[3999] ^= 1;
    data[10] ^= 1;
    data[2000] ^= 1;
    assert_eq!(check(&set, &built, "c.dat", &data), damaged(&[0, 2, 3]));
}

#[test]
fn a_zeroed_range_damages_every_slice_it_touches() {
    let built = sample();
    let set = set_of(&built, 0);
    // What the assembler leaves for lost segments: the range stays zero.
    let mut data = built.file("c.dat").data.clone();
    data[900..2100].fill(0);
    assert_eq!(check(&set, &built, "c.dat", &data), damaged(&[0, 1, 2]));

    // A zeroed range inside one slice touches only it.
    let mut data = built.file("c.dat").data.clone();
    data[3100..3200].fill(0);
    assert_eq!(check(&set, &built, "c.dat", &data), damaged(&[3]));
}

#[test]
fn a_short_last_slice_is_checked_as_if_zero_padded() {
    let built = sample();
    let set = set_of(&built, 0);
    let a = &built.file("a.bin").data;
    assert_eq!(a.len() % 1000, 500);
    let mut data = a.clone();
    data[3499] ^= 1;
    assert_eq!(check(&set, &built, "a.bin", &data), damaged(&[3]));
    // The padding is not part of the file: a file with explicit zero bytes appended past the
    // real end has the right slice hashes but the wrong length.
    let mut data = a.clone();
    data.extend_from_slice(&[0u8; 500]);
    assert_eq!(
        check(&set, &built, "a.bin", &data),
        FileStatus::Damaged {
            bad_slices: vec![],
            oversize: true
        }
    );
}

#[test]
fn truncation_marks_the_cut_slice_and_everything_after() {
    let built = sample();
    let set = set_of(&built, 0);
    let c = &built.file("c.dat").data;
    assert_eq!(check(&set, &built, "c.dat", &c[..2500]), damaged(&[2, 3]));
    assert_eq!(check(&set, &built, "c.dat", &c[..2000]), damaged(&[2, 3]));
    assert_eq!(check(&set, &built, "c.dat", &c[..3999]), damaged(&[3]));
    assert_eq!(
        check(&set, &built, "c.dat", &c[..1]),
        damaged(&[0, 1, 2, 3])
    );
    assert_eq!(check(&set, &built, "c.dat", &[]), damaged(&[0, 1, 2, 3]));
    let a = &built.file("a.bin").data;
    assert_eq!(check(&set, &built, "a.bin", &a[..3499]), damaged(&[3]));
}

#[test]
fn a_truncated_file_whose_lost_tail_was_zeros_is_still_damaged() {
    let mut data = bytes(4, 2500);
    data[2000..].fill(0);
    let built = Built::new(1000, &[("z.bin", data.clone())]);
    let set = set_of(&built, 0);
    assert_eq!(check(&set, &built, "z.bin", &data), FileStatus::Complete);
    // Zero-padding the cut slice reproduces its hashes, but the bytes are not there.
    assert_eq!(check(&set, &built, "z.bin", &data[..2200]), damaged(&[2]));
}

#[test]
fn extra_bytes_are_reported_even_when_every_slice_matches() {
    let built = sample();
    let set = set_of(&built, 0);
    let mut data = built.file("c.dat").data.clone();
    data.push(7);
    assert_eq!(
        check(&set, &built, "c.dat", &data),
        FileStatus::Damaged {
            bad_slices: vec![],
            oversize: true
        }
    );
    data[5] ^= 1;
    assert_eq!(
        check(&set, &built, "c.dat", &data),
        FileStatus::Damaged {
            bad_slices: vec![0],
            oversize: true
        }
    );
}

#[test]
fn an_empty_described_file_is_complete_only_when_empty() {
    let built = Built::new(1000, &[("e.dat", Vec::new()), ("x.bin", bytes(5, 10))]);
    let mut data = built.main();
    for f in &built.files {
        data.extend(built.description(f));
        if !f.data.is_empty() {
            data.extend(built.ifsc(f));
        }
    }
    let set = RecoverySet::from_scans([scan_bytes(&data)]).unwrap();
    assert_eq!(check(&set, &built, "e.dat", &[]), FileStatus::Complete);
    assert_eq!(
        check(&set, &built, "e.dat", &[1]),
        FileStatus::Damaged {
            bad_slices: vec![],
            oversize: true
        }
    );
}

/// What reading `data` must find, from the bytes alone: a slice is bad when `data` ends before
/// its last byte or any of its bytes differ from `posted`'s.
fn by_bytes(posted: &[u8], data: &[u8], slice_size: usize) -> FileStatus {
    let bad: Vec<u32> = posted
        .chunks(slice_size)
        .enumerate()
        .filter(|(index, slice)| {
            let start = index * slice_size;
            data.get(start..start + slice.len()) != Some(*slice)
        })
        .map(|(index, _)| index as u32)
        .collect();
    let oversize = data.len() > posted.len();
    if bad.is_empty() && !oversize {
        FileStatus::Complete
    } else {
        FileStatus::Damaged {
            bad_slices: bad,
            oversize,
        }
    }
}

#[test]
fn files_of_many_batches_of_slices_are_judged_slice_by_slice_as_their_bytes_say() {
    let lanes = SliceBatch::lanes();
    // Slices narrower than, as wide as and wider than what one read takes of a lane, most not
    // multiples of 64, in files of a few batches of slices with a short last one.
    for slice_size in [4usize, 1000, 5000, 8192, 8196, 70_004] {
        let slices = 2 * lanes + 3;
        let length = (slices - 1) * slice_size + slice_size / 3 + 1;
        let posted = bytes(slice_size as u64, length);
        let built = Built::new(slice_size as u64, &[("m.bin", posted.clone())]);
        let set = set_of(&built, 0);
        assert_eq!(set.files[0].slices.len(), slices);
        let at = |slice: usize, within: usize| slice * slice_size + within;
        let flipped = |offsets: &[usize]| {
            let mut data = posted.clone();
            for &offset in offsets {
                data[offset] ^= 0x10;
            }
            data
        };
        let mut longer = posted.clone();
        longer.extend_from_slice(&[0; 3]);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("intact", posted.clone()),
            (
                "the first and last slice of each batch",
                flipped(&[
                    at(0, 0),
                    at(lanes - 1, slice_size - 1),
                    at(lanes, 0),
                    at(2 * lanes - 1, slice_size / 2),
                    at(2 * lanes, 1),
                    length - 1,
                ]),
            ),
            ("the last byte", flipped(&[length - 1])),
            (
                "cut inside the second batch",
                posted[..at(lanes + 2, 1)].to_vec(),
            ),
            ("cut at a slice's start", posted[..at(lanes, 0)].to_vec()),
            ("cut a byte short", posted[..length - 1].to_vec()),
            ("empty", Vec::new()),
            ("longer", longer),
            ("zeros", vec![0; length]),
        ];
        let id = built.file("m.bin").file_id();
        for (case, data) in &cases {
            let want = by_bytes(&posted, data, slice_size);
            assert_ne!(
                (case != &"intact", want == FileStatus::Complete),
                (true, true),
                "{case} damages something"
            );
            assert_eq!(
                set.verify_file(id, Cursor::new(data)).unwrap(),
                want,
                "{case}, slices of {slice_size}"
            );
            if slice_size <= 1000 {
                assert_eq!(
                    set.verify_file(id, Dribble(Cursor::new(data), false))
                        .unwrap(),
                    want,
                    "{case} read a byte at a time, slices of {slice_size}"
                );
            }
        }
    }
}

/// Hands out one byte per call, and an `Interrupted` error before each.
struct Dribble<R>(R, bool);

impl<R: Seek> Seek for Dribble<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

impl<R: Read> Read for Dribble<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.1 = !self.1;
        if self.1 {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = buf.len().min(1);
        self.0.read(&mut buf[..n])
    }
}

#[test]
fn short_reads_and_interruptions_do_not_change_the_result() {
    let built = sample();
    let set = set_of(&built, 0);
    let mut data = built.file("a.bin").data.clone();
    data[1500] ^= 1;
    let id = built.file("a.bin").file_id();
    let got = set
        .verify_file(id, Dribble(Cursor::new(data), false))
        .unwrap();
    assert_eq!(got, damaged(&[1]));
}

#[test]
fn slices_and_buffers_do_not_have_to_line_up() {
    // 1 MiB read buffer, 1.5 MiB slices: slices straddle buffer refills, and the 2 MiB file is
    // an exact multiple of the buffer.
    let data = bytes(9, 2 * 1024 * 1024);
    let built = Built::new(1_572_864, &[("big.bin", data.clone())]);
    let set = set_of(&built, 0);
    assert_eq!(check(&set, &built, "big.bin", &data), FileStatus::Complete);
    let mut hurt = data.clone();
    hurt[1_572_864] ^= 1;
    assert_eq!(check(&set, &built, "big.bin", &hurt), damaged(&[1]));
    hurt[1_572_863] ^= 1;
    assert_eq!(check(&set, &built, "big.bin", &hurt), damaged(&[0, 1]));
    let mut more = data.clone();
    more.push(0);
    assert_eq!(
        check(&set, &built, "big.bin", &more),
        FileStatus::Damaged {
            bad_slices: vec![],
            oversize: true
        }
    );
    assert_eq!(
        check(&set, &built, "big.bin", &data[..1_048_576]),
        damaged(&[0, 1])
    );
}

#[test]
fn the_smallest_slice_size_works() {
    let data = bytes(10, 103);
    let built = Built::new(4, &[("t.bin", data.clone())]);
    let set = set_of(&built, 0);
    assert_eq!(set.files[0].slices.len(), 26);
    assert_eq!(check(&set, &built, "t.bin", &data), FileStatus::Complete);
    let mut hurt = data.clone();
    hurt[102] ^= 1;
    hurt[0] ^= 1;
    assert_eq!(check(&set, &built, "t.bin", &hurt), damaged(&[0, 25]));
}

#[test]
fn read_errors_are_reported_not_swallowed() {
    /// Seeks over the file's bytes, and fails every read.
    struct Broken(Cursor<Vec<u8>>);
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("disk gone"))
        }
    }
    impl Seek for Broken {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }
    let built = sample();
    let set = set_of(&built, 0);
    for name in ["a.bin", "b.txt"] {
        let file = built.file(name);
        let broken = Broken(Cursor::new(file.data.clone()));
        assert!(
            matches!(
                set.verify_file(file.file_id(), broken),
                Err(Par2Error::Io(_))
            ),
            "{name}"
        );
    }
}

#[test]
fn verify_file_rejects_ids_outside_the_set() {
    let built = sample();
    let set = set_of(&built, 0);
    let stranger = FileId::new([1; 16]);
    assert!(matches!(
        set.verify_file(stranger, Cursor::new(Vec::new())),
        Err(Par2Error::UnknownFile(id)) if id == stranger
    ));
}

fn readers(
    built: &Built,
    entries: &[(&str, Option<Vec<u8>>)],
) -> Vec<(FileId, Option<Cursor<Vec<u8>>>)> {
    entries
        .iter()
        .map(|(name, data)| (built.file(name).file_id(), data.clone().map(Cursor::new)))
        .collect()
}

fn state<'a>(report: &'a DamageReport, built: &Built, name: &str) -> &'a FileState {
    let id = built.file(name).file_id();
    &report.files.iter().find(|(f, _)| *f == id).unwrap().1
}

#[test]
fn a_whole_set_report_has_exact_counts() {
    let built = sample();
    let set = set_of(&built, 6);
    let mut a = built.file("a.bin").data.clone();
    a[1200] ^= 1;
    a[3400] ^= 1;
    let report = set
        .verify(readers(
            &built,
            &[
                ("a.bin", Some(a)),
                ("b.txt", Some(built.file("b.txt").data.clone())),
                ("c.dat", None),
            ],
        ))
        .unwrap();
    assert_eq!(
        *state(&report, &built, "a.bin"),
        FileState::Damaged {
            bad_slices: vec![1, 3],
            oversize: false
        }
    );
    assert_eq!(*state(&report, &built, "b.txt"), FileState::Complete);
    assert_eq!(*state(&report, &built, "c.dat"), FileState::Missing);
    assert_eq!(report.blocks_needed, 2 + 4);
    assert_eq!(report.blocks_available, 6);
    assert!(report.repairable());
    let order: Vec<FileId> = report.files.iter().map(|(id, _)| *id).collect();
    assert_eq!(order, set.files.iter().map(|f| f.id).collect::<Vec<_>>());
}

#[test]
fn one_block_short_is_not_repairable() {
    let built = sample();
    let set = set_of(&built, 3);
    let report = set
        .verify(readers(
            &built,
            &[
                ("a.bin", Some(built.file("a.bin").data.clone())),
                ("b.txt", Some(built.file("b.txt").data.clone())),
                ("c.dat", Some(built.file("c.dat").data[..2100].to_vec())),
            ],
        ))
        .unwrap();
    assert_eq!(report.blocks_needed, 2);
    assert!(report.repairable());

    let set = set_of(&built, 1);
    let report = set
        .verify(readers(
            &built,
            &[
                ("a.bin", Some(built.file("a.bin").data.clone())),
                ("b.txt", Some(built.file("b.txt").data.clone())),
                ("c.dat", Some(built.file("c.dat").data[..2100].to_vec())),
            ],
        ))
        .unwrap();
    assert_eq!((report.blocks_needed, report.blocks_available), (2, 1));
    assert!(!report.repairable());
}

#[test]
fn blocks_whose_exponent_the_format_cannot_use_are_not_available() {
    let built = sample();
    let volume = built.volume_of(&[0, 65534, 65535, 70000, u32::MAX]);
    let set = RecoverySet::from_scans([scan_bytes(&volume)]).unwrap();
    let mut hurt = built.file("c.dat").data.clone();
    for at in [10, 1010, 2010] {
        hurt[at] ^= 1;
    }
    let report = set
        .verify(readers(
            &built,
            &[
                ("a.bin", Some(built.file("a.bin").data.clone())),
                ("b.txt", Some(built.file("b.txt").data.clone())),
                ("c.dat", Some(hurt)),
            ],
        ))
        .unwrap();
    assert_eq!((report.blocks_needed, report.blocks_available), (3, 2));
    assert!(!report.repairable());
    assert!(matches!(
        set.plan_repair(&report),
        Err(fusenet_par2::RepairError::Unrepairable {
            needed: 3,
            available: 2
        })
    ));
}

#[test]
fn files_the_caller_leaves_out_are_missing() {
    let built = sample();
    let set = set_of(&built, 0);
    let none: Vec<(FileId, Option<Cursor<Vec<u8>>>)> = Vec::new();
    let report = set.verify(none).unwrap();
    assert!(report.files.iter().all(|(_, s)| *s == FileState::Missing));
    assert_eq!(report.blocks_needed, set.total_slices());
    assert!(!report.repairable());
}

#[test]
fn a_complete_set_needs_nothing() {
    let built = sample();
    let set = set_of(&built, 0);
    let all: Vec<_> = built
        .files
        .iter()
        .map(|f| (f.file_id(), Some(Cursor::new(f.data.clone()))))
        .collect();
    let report = set.verify(all).unwrap();
    assert!(report.files.iter().all(|(_, s)| *s == FileState::Complete));
    assert_eq!(report.blocks_needed, 0);
    assert!(report.repairable());
}

#[test]
fn the_caller_list_is_checked() {
    let built = sample();
    let set = set_of(&built, 0);
    let stranger = FileId::new([9; 16]);
    let list = vec![(stranger, Some(Cursor::new(Vec::new())))];
    assert!(matches!(
        set.verify(list),
        Err(Par2Error::UnknownFile(id)) if id == stranger
    ));
    let id = built.file("a.bin").file_id();
    let list = vec![
        (id, Some(Cursor::new(Vec::new()))),
        (id, Some(Cursor::new(Vec::new()))),
    ];
    assert!(matches!(
        set.verify(list),
        Err(Par2Error::DuplicateFile(dup)) if dup == id
    ));
}

#[test]
fn an_unreadable_file_fails_the_whole_verification() {
    struct Flaky(Cursor<Vec<u8>>, bool);
    impl Read for Flaky {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.1 {
                return Err(io::Error::other("disk gone"));
            }
            self.0.read(buf)
        }
    }
    impl Seek for Flaky {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }
    let built = sample();
    let set = set_of(&built, 0);
    let list: Vec<_> = built
        .files
        .iter()
        .map(|f| {
            (
                f.file_id(),
                Some(Flaky(Cursor::new(f.data.clone()), f.name == "b.txt")),
            )
        })
        .collect();
    assert!(matches!(set.verify(list), Err(Par2Error::Io(_))));
}

#[test]
fn verify_with_opens_each_file_once_and_agrees_with_verify() {
    use std::sync::Mutex;

    let built = sample();
    let set = set_of(&built, 4);
    let mut a = built.file("a.bin").data.clone();
    a[1500] ^= 1;
    let mut contents = std::collections::HashMap::new();
    contents.insert("a.bin", Some(a));
    contents.insert("b.txt", Some(built.file("b.txt").data.clone()));
    contents.insert("c.dat", None);

    let opened = Mutex::new(Vec::new());
    let with = set
        .verify_with(|f| {
            opened.lock().unwrap().push(f.name.clone());
            Ok(contents[f.name.as_str()]
                .clone()
                .map_or(Source::Missing, |data| Source::Read(Cursor::new(data))))
        })
        .unwrap();
    let mut opened = opened.into_inner().unwrap();
    opened.sort();
    assert_eq!(opened, ["a.bin", "b.txt", "c.dat"]);

    let plain = set
        .verify(readers(
            &built,
            &[
                ("a.bin", contents["a.bin"].clone()),
                ("b.txt", contents["b.txt"].clone()),
                ("c.dat", None),
            ],
        ))
        .unwrap();
    assert_eq!(with, plain);
    assert_eq!(with.blocks_needed, 1 + 4);
}

#[test]
fn verify_with_fails_when_a_file_cannot_be_opened() {
    let built = sample();
    let set = set_of(&built, 0);
    let got = set.verify_with(|f| {
        if f.name == "b.txt" {
            Err::<Source<'_, Cursor<Vec<u8>>>, _>(io::Error::from(io::ErrorKind::PermissionDenied))
        } else {
            Ok(Source::Missing)
        }
    });
    assert!(matches!(got, Err(Par2Error::Io(e)) if e.kind() == io::ErrorKind::PermissionDenied));
}

/// Hashes of `data` cut into slices, each fed to its hasher `step` bytes at a time.
fn hashes_of(data: &[u8], slice_size: u64, step: usize) -> FileHashes {
    let slices = data
        .chunks(usize::try_from(slice_size).unwrap())
        .map(|slice| {
            let mut hasher = SliceHasher::default();
            for part in slice.chunks(step) {
                hasher.update(part);
            }
            hasher.finish(slice_size)
        })
        .collect();
    FileHashes {
        slice_size,
        length: data.len() as u64,
        slices,
    }
}

/// A file whose content must not be needed: reading it, or seeking in it, fails the test.
struct Unread;

impl Read for Unread {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("a file with hashes that fit was read");
    }
}

impl Seek for Unread {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        panic!("a file with hashes that fit was sought in");
    }
}

/// What a test gives verification to read, of one type whatever it is.
trait Input: Read + Seek {}

impl<T: Read + Seek> Input for T {}

#[test]
fn hashes_made_as_a_file_was_written_give_exactly_what_reading_it_gives() {
    let built = sample();
    let set = set_of(&built, 4);
    let a = built.file("a.bin").data.clone();
    let hurt = |at: &[usize]| {
        let mut data = a.clone();
        for &at in at {
            data[at] ^= 0x40;
        }
        data
    };
    let cases = [
        a.clone(),
        hurt(&[0]),
        hurt(&[999]),
        hurt(&[1000, 2999]),
        hurt(&[3499]),
        hurt(&[0, 1500, 3200]),
        vec![0; 3500],
    ];
    for (case, data) in cases.iter().enumerate() {
        for step in [1, 7, 1000, 4096] {
            let hashes = hashes_of(data, set.slice_size, step);
            let shortcut = set
                .verify_with(|f| {
                    Ok(match f.name.as_str() {
                        "a.bin" => Source::Hashed(&hashes, Box::new(Unread) as Box<dyn Input>),
                        name => Source::Read(Box::new(Cursor::new(built.file(name).data.clone()))),
                    })
                })
                .unwrap();
            let read = set
                .verify_with(|f| {
                    Ok(Source::Read(Cursor::new(match f.name.as_str() {
                        "a.bin" => data.clone(),
                        name => built.file(name).data.clone(),
                    })))
                })
                .unwrap();
            assert_eq!(shortcut, read, "case {case}, step {step}");
        }
    }
    assert_eq!(
        check(&set, &built, "a.bin", &cases[3]),
        damaged(&[1, 2]),
        "the cases damage what they mean to"
    );
}

#[test]
fn hashes_of_a_slice_shorter_than_the_slice_size_are_of_the_zero_padded_slice() {
    let built = sample();
    let set = set_of(&built, 0);
    let b = &built.file("b.txt").data;
    assert_eq!(b.len(), 700);
    assert_eq!(
        hashes_of(b, 1000, 64).slices,
        set.file(built.file("b.txt").file_id()).unwrap().slices
    );
    let empty = SliceHasher::default().finish(4);
    let mut zeros = SliceHasher::default();
    zeros.update(&[0; 4]);
    assert_eq!(empty, zeros.finish(4));
}

#[test]
fn hashes_never_stand_for_a_file_shorter_than_one_slice_so_it_is_read() {
    let built = sample();
    let set = set_of(&built, 0);
    let b = built.file("b.txt");
    let hashes = hashes_of(&b.data, set.slice_size, 64);
    let description = set.file(b.file_id()).unwrap();
    assert_eq!(hashes.slices, description.slices, "the hashes are right");
    assert!(!hashes.fit(set.slice_size, description));
    let mut hurt = b.data.clone();
    hurt[10] ^= 1;
    let report = set
        .verify_with(|f| {
            let data = if f.name == "b.txt" {
                hurt.clone()
            } else {
                built.file(&f.name).data.clone()
            };
            Ok(if f.name == "b.txt" {
                Source::Hashed(&hashes, Cursor::new(data))
            } else {
                Source::Read(Cursor::new(data))
            })
        })
        .unwrap();
    assert_eq!(
        state(&report, &built, "b.txt"),
        &FileState::Damaged {
            bad_slices: vec![0],
            oversize: false
        }
    );
}

#[test]
fn hashes_made_with_another_length_or_slice_size_are_passed_over_and_the_file_is_read() {
    let built = sample();
    let set = set_of(&built, 0);
    let intact = built.file("a.bin").data.clone();
    let mut hurt = intact.clone();
    hurt[1500] ^= 1;
    let longer = {
        let mut data = intact.clone();
        data.push(0);
        data
    };
    let misfits = [
        hashes_of(&intact[..3499], 1000, 1000),
        hashes_of(&longer, 1000, 1000),
        hashes_of(&intact, 500, 500),
        FileHashes {
            slices: hashes_of(&intact, 1000, 1000).slices[..3].to_vec(),
            ..hashes_of(&intact, 1000, 1000)
        },
    ];
    for (case, hashes) in misfits.iter().enumerate() {
        let report = set
            .verify_with(|f| {
                let data = if f.name == "a.bin" {
                    hurt.clone()
                } else {
                    built.file(&f.name).data.clone()
                };
                Ok(if f.name == "a.bin" {
                    Source::Hashed(hashes, Cursor::new(data))
                } else {
                    Source::Read(Cursor::new(data))
                })
            })
            .unwrap();
        assert_eq!(
            state(&report, &built, "a.bin"),
            &FileState::Damaged {
                bad_slices: vec![1],
                oversize: false
            },
            "case {case}"
        );
    }
}
