//! An archive reads its volumes as it reaches them: which volumes it asks a source for and when,
//! what it can do with the volumes it has while the rest are still to come, and what it says
//! when the next one never arrives. The volumes are real fixtures; the sources are real
//! implementations of [`VolumeSource`] that hand them out as a download would.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use fusenet_rar::{
    Archive, Checksum, CorruptReason, EntryKind, Method, OpenOptions, RarError, VolumeSource,
};
use sha2::{Digest, Sha256};
use support::*;

fn case_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rar")
        .join(case)
}

/// The volumes of a fixture whose names sort in volume order.
fn volumes(case: &str) -> Vec<Vec<u8>> {
    let mut paths: Vec<_> = fs::read_dir(case_dir(case))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap() != "expected.sha256")
        .collect();
    paths.sort();
    paths.iter().map(|p| fs::read(p).unwrap()).collect()
}

fn expected(case: &str) -> BTreeMap<String, String> {
    fs::read_to_string(case_dir(case).join("expected.sha256"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, name) = line.split_once("  ").unwrap();
            (name.to_owned(), hash.to_owned())
        })
        .collect()
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn cap_free() -> OpenOptions {
    OpenOptions {
        dictionary_cap: u64::MAX,
        ..OpenOptions::default()
    }
}

/// Hands out the volumes it was given and remembers every request.
struct Recording {
    volumes: Vec<Cursor<Vec<u8>>>,
    asked: Rc<RefCell<Vec<u32>>>,
}

impl Recording {
    fn new(volumes: Vec<Vec<u8>>) -> (Self, Rc<RefCell<Vec<u32>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let source = Self {
            volumes: volumes.into_iter().map(Cursor::new).collect(),
            asked: Rc::clone(&asked),
        };
        (source, asked)
    }
}

impl VolumeSource for Recording {
    type Reader = Cursor<Vec<u8>>;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        self.asked.borrow_mut().push(number);
        Ok(self.volumes.get_mut(number as usize))
    }
}

/// The highest volume number asked for so far.
fn furthest(asked: &Rc<RefCell<Vec<u32>>>) -> Option<u32> {
    asked.borrow().iter().copied().max()
}

fn extract_to_vec<S: VolumeSource>(archive: &mut Archive<S>, index: usize) -> Vec<u8> {
    let mut out = Vec::new();
    archive.extract(index, &mut out).unwrap();
    out
}

/// A source whose volumes come from another thread, one at a time. It says which volume it is
/// waiting for before it waits, so a test can know the archive has used everything it has.
struct Arrivals {
    coming: mpsc::Receiver<Vec<u8>>,
    have: Vec<Cursor<Vec<u8>>>,
    waiting_for: mpsc::Sender<u32>,
}

impl VolumeSource for Arrivals {
    type Reader = Cursor<Vec<u8>>;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        while self.have.len() <= number as usize {
            let _ = self.waiting_for.send(number);
            match self.coming.recv() {
                Ok(bytes) => self.have.push(Cursor::new(bytes)),
                Err(_) => return Ok(None),
            }
        }
        Ok(self.have.get_mut(number as usize))
    }
}

/// Counts what is written and keeps it.
struct Counting {
    seen: Arc<AtomicU64>,
    kept: Vec<u8>,
}

impl Write for Counting {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.kept.extend_from_slice(buf);
        self.seen.fetch_add(buf.len() as u64, Ordering::SeqCst);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn arrivals() -> (mpsc::Sender<Vec<u8>>, mpsc::Receiver<u32>, Arrivals) {
    let (send, coming) = mpsc::channel();
    let (waiting_for, waited) = mpsc::channel();
    (
        send,
        waited,
        Arrivals {
            coming,
            have: Vec::new(),
            waiting_for,
        },
    )
}

/// Waits until the archive says it needs volume `number`.
fn until_waiting_for(waited: &mpsc::Receiver<u32>, number: u32) {
    loop {
        let Ok(asked) = waited.recv() else {
            panic!("the archive stopped before it needed volume {number}");
        };
        if asked == number {
            return;
        }
    }
}

#[test]
fn opening_reads_volume_0_as_far_as_its_first_entry_and_nothing_else() {
    let (source, asked) = Recording::new(volumes("rar5-stored-multivolume"));
    let archive = Archive::open(source, &OpenOptions::default()).unwrap();
    assert!(asked.borrow().iter().all(|&number| number == 0));
    assert_eq!(archive.volumes_read(), 0, "volume 0's end is not read");
    assert_eq!(archive.entries().len(), 1, "alpha.bin starts in volume 0");
}

#[test]
fn an_entry_is_listed_by_its_first_part_and_has_its_checksum_when_its_last_part_is_read() {
    let (source, asked) = Recording::new(volumes("rar5-stored-multivolume"));
    let mut archive = Archive::open(source, &OpenOptions::default()).unwrap();
    let alpha = archive.entry(0).unwrap().unwrap();
    assert_eq!(alpha.path.as_str(), "alpha.bin");
    assert_eq!(alpha.unpacked_size, 3000);
    assert_eq!(alpha.checksum, None, "its last part is in volume 3");
    assert_eq!(furthest(&asked), Some(0));

    let out = extract_to_vec(&mut archive, 0);
    assert_eq!(
        sha256_hex(&out),
        expected("rar5-stored-multivolume")["alpha.bin"]
    );
    let alpha = &archive.entries()[0];
    assert!(matches!(alpha.checksum, Some(Checksum::Crc32(_))));
    assert_eq!(
        furthest(&asked),
        Some(3),
        "volume 4 holds only beta.txt's end"
    );
}

#[test]
fn listing_the_next_entry_reads_only_as_far_as_its_header() {
    let (source, asked) = Recording::new(volumes("rar5-stored-multivolume"));
    let mut archive = Archive::open(source, &OpenOptions::default()).unwrap();
    // beta.txt's first part is in volume 3.
    let beta = archive.entry(1).unwrap().unwrap();
    assert_eq!(beta.path.as_str(), "beta.txt");
    assert_eq!(furthest(&asked), Some(3));
    assert_eq!(
        archive.volumes_read(),
        3,
        "volume 3 is read only as far as beta.txt"
    );
    assert!(
        archive.entry(2).unwrap().is_none(),
        "volume 4 lists nothing new"
    );
    assert_eq!(archive.volumes_read(), 5);
}

#[test]
fn a_stored_entry_is_written_volume_by_volume_as_the_volumes_come() {
    let case = "rar5-stored-multivolume";
    let all = volumes(case);
    let (send, waited, source) = arrivals();
    let seen = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&seen);
    let worker = thread::spawn(move || {
        let mut archive = Archive::open(source, &OpenOptions::default()).unwrap();
        let mut out = Counting {
            seen: counter,
            kept: Vec::new(),
        };
        archive.extract(0, &mut out).unwrap();
        out.kept
    });

    // alpha.bin's parts are 883, 882, 882 and 353 bytes; the last is in volume 3.
    let mut written = 0;
    for (volume, size) in [883, 882, 882].into_iter().enumerate() {
        send.send(all[volume].clone()).unwrap();
        until_waiting_for(&waited, volume as u32 + 1);
        written += size;
        assert_eq!(
            seen.load(Ordering::SeqCst),
            written,
            "volume {volume} is all there is, so the archive wrote all of it and then waited"
        );
    }
    send.send(all[3].clone()).unwrap();
    let out = worker.join().unwrap();
    assert_eq!(sha256_hex(&out), expected(case)["alpha.bin"]);
    assert!(
        waited.try_iter().all(|asked| asked <= 3),
        "alpha.bin ends in volume 3, so volume 4 is not needed"
    );
}

#[test]
fn a_compressed_entry_asks_for_the_next_volume_only_when_the_decoder_has_used_the_last() {
    let case = "rar5-compressed-multivolume";
    let all = volumes(case);
    let (send, waited, source) = arrivals();
    let worker = thread::spawn(move || {
        let mut archive = Archive::open(source, &cap_free()).unwrap();
        let out = extract_to_vec(&mut archive, 0);
        (out, archive.volumes_read())
    });
    send.send(all[0].clone()).unwrap();
    until_waiting_for(&waited, 1);
    send.send(all[1].clone()).unwrap();
    let (out, read) = worker.join().unwrap();
    assert_eq!(sha256_hex(&out), expected(case)["words.txt"]);
    assert_eq!(
        read, 1,
        "volume 1 is read only as far as the entry's last part"
    );
}

/// How many bytes of each volume are there, shared between a test and the [`Growing`] readers
/// that wait for them, and where a reader waits.
#[derive(Default)]
struct Written {
    bytes: Mutex<Vec<usize>>,
    grew: Condvar,
    waiting_at: Mutex<Option<(usize, usize)>>,
}

impl Written {
    fn set(&self, volume: usize, bytes: usize) {
        self.bytes.lock().unwrap()[volume] = bytes;
        self.grew.notify_all();
    }
}

/// A volume as a download writes it: its length is known, a read past what is written so far
/// waits for more, and what is written comes in uneven pieces, as articles land.
struct Growing {
    data: Vec<u8>,
    volume: usize,
    written: Arc<Written>,
    pos: u64,
}

impl Read for Growing {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let pos = usize::try_from(self.pos).unwrap();
        if pos >= self.data.len() {
            return Ok(0);
        }
        let mut bytes = self.written.bytes.lock().unwrap();
        while bytes[self.volume] <= pos {
            *self.written.waiting_at.lock().unwrap() = Some((self.volume, pos));
            bytes = self.written.grew.wait(bytes).unwrap();
        }
        let piece = 1 + (pos * 7919) % 97;
        let n = out.len().min(bytes[self.volume] - pos).min(piece);
        drop(bytes);
        out[..n].copy_from_slice(&self.data[pos..pos + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Growing {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(at) => at,
            SeekFrom::End(back) => self.data.len() as u64 - back.unsigned_abs(),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by).unwrap(),
        };
        Ok(self.pos)
    }
}

struct GrowingSet(Vec<Growing>);

impl VolumeSource for GrowingSet {
    type Reader = Growing;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Growing>> {
        Ok(self.0.get_mut(number as usize))
    }
}

/// Extracts entry 0 of `case`, whose volumes are all there but the last `held` bytes of each.
/// Once the archive waits for the first byte held back of volume 0, which it must within a
/// few seconds, the test lets the rest in. Returns how much the archive had written by then,
/// and the whole entry.
fn extract_with_tails_held(case: &str, held: usize, options: OpenOptions) -> (u64, Vec<u8>) {
    let all = volumes(case);
    let written = Arc::new(Written {
        bytes: Mutex::new(all.iter().map(|v| v.len() - held).collect()),
        ..Written::default()
    });
    let source = GrowingSet(
        all.iter()
            .enumerate()
            .map(|(volume, data)| Growing {
                data: data.clone(),
                volume,
                written: Arc::clone(&written),
                pos: 0,
            })
            .collect(),
    );
    let seen = Arc::new(AtomicU64::new(0));
    let worker = thread::spawn({
        let seen = Arc::clone(&seen);
        move || {
            let mut archive = Archive::open(source, &options).unwrap();
            let mut out = Counting {
                seen,
                kept: Vec::new(),
            };
            archive.extract(0, &mut out).unwrap();
            out.kept
        }
    });
    // Long enough that only a worker that never reaches the end of the data trips it.
    let deadline = Instant::now() + Duration::from_secs(60);
    let end_of_data = all[0].len() - held;
    while *written.waiting_at.lock().unwrap() != Some((0, end_of_data)) {
        assert!(
            Instant::now() < deadline,
            "the archive waits at {:?}",
            written.waiting_at.lock().unwrap()
        );
        thread::sleep(Duration::from_millis(2));
    }
    let early = seen.load(Ordering::SeqCst);
    for (volume, data) in all.iter().enumerate() {
        written.set(volume, data.len());
    }
    (early, worker.join().unwrap())
}

#[test]
fn the_data_of_a_volume_is_read_before_the_rest_of_the_volume_is_there() {
    // alpha.bin's first part is the 883 bytes of data in volume 0. What follows it, the
    // end-of-archive header that says another volume follows and 73 bytes of padding, is held
    // back.
    let case = "rar5-stored-multivolume";
    let (early, out) = extract_with_tails_held(case, 81, cap_free());
    assert_eq!(
        early, 883,
        "the first part was written while the volume's end was missing"
    );
    assert_eq!(sha256_hex(&out), expected(case)["alpha.bin"]);

    // A RAR 4 volume says its number only in its last header, the 20 bytes held here.
    for case in [
        "rar4-stored-multivolume-part-naming",
        "rar4-ppmd-multivolume",
    ] {
        let (_, out) = extract_with_tails_held(case, 20, cap_free());
        let (_, hash) = expected(case).into_iter().next().unwrap();
        assert_eq!(sha256_hex(&out), hash, "{case}");
    }
}

#[test]
fn encrypted_data_that_comes_in_pieces_of_any_length_is_decrypted_right() {
    // AES works on 16-byte blocks; the pieces are of every length up to 97 bytes, and what is
    // held back of each volume ends in the middle of its data.
    let options = OpenOptions {
        password: Some("secret".to_owned()),
        ..cap_free()
    };
    for case in [
        "rar5-encrypted-multivolume",
        "rar5-compressed-encrypted-multivolume",
    ] {
        let (_, out) = extract_with_tails_held(case, 200, options.clone());
        let (_, hash) = expected(case).into_iter().next().unwrap();
        assert_eq!(sha256_hex(&out), hash, "{case}");
    }
}

#[test]
fn every_entry_of_a_solid_set_comes_out_right_when_the_volumes_are_read_in_order_as_needed() {
    for case in ["rar5-solid-multivolume", "rar4-lz-solid-multivolume"] {
        let oracle = expected(case);
        let (source, asked) = Recording::new(volumes(case));
        let mut archive = Archive::open(source, &cap_free()).unwrap();
        let mut index = 0;
        let mut seen = BTreeMap::new();
        while let Some(entry) = archive.entry(index).unwrap() {
            let name = entry.path.as_str().to_owned();
            let kind = entry.kind;
            let out = extract_to_vec(&mut archive, index);
            if kind == EntryKind::File {
                seen.insert(name, sha256_hex(&out));
            }
            index += 1;
        }
        assert_eq!(seen, oracle, "{case}");
        let firsts: Vec<u32> = {
            let mut firsts = Vec::new();
            for &n in asked.borrow().iter() {
                if firsts.last().is_none_or(|&last| n > last) {
                    firsts.push(n);
                }
            }
            firsts
        };
        let count = u32::try_from(volumes(case).len()).unwrap();
        assert_eq!(firsts, (0..count).collect::<Vec<_>>(), "{case}");
    }
}

#[test]
fn a_volume_that_never_comes_ends_the_entry_that_needs_it_and_nothing_else_is_read_after() {
    let all = volumes("rar5-stored-multivolume");
    let (source, asked) = Recording::new(all[..3].to_vec());
    let mut archive = Archive::open(source, &OpenOptions::default()).unwrap();
    let mut out = Vec::new();
    let error = archive.extract(0, &mut out).unwrap_err();
    assert!(
        matches!(error, RarError::MissingVolume { index: 3 }),
        "{error:?}"
    );
    assert_eq!(out.len(), 883 + 882 + 882, "what the volumes it had held");
    let after_failure = asked.borrow().len();
    assert!(matches!(
        archive.entry(1),
        Err(RarError::MissingVolume { index: 3 })
    ));
    assert!(matches!(
        archive.list_all(),
        Err(RarError::MissingVolume { index: 3 })
    ));
    assert_eq!(
        asked.borrow().len(),
        after_failure,
        "a set that has failed is not asked again"
    );
}

#[test]
fn a_source_that_cannot_produce_a_volume_is_an_io_error() {
    struct Broken;
    impl VolumeSource for Broken {
        type Reader = Cursor<Vec<u8>>;
        fn volume(&mut self, _: u32) -> io::Result<Option<&mut Self::Reader>> {
            Err(io::Error::other("the disk went away"))
        }
    }
    let error = Archive::open(Broken, &OpenOptions::default())
        .err()
        .unwrap();
    assert!(matches!(error, RarError::Io(_)), "{error:?}");
}

/// Hands out volume `instead` when volume `wanted` is asked for.
struct Swapped {
    volumes: Vec<Cursor<Vec<u8>>>,
    wanted: u32,
    instead: usize,
}

impl VolumeSource for Swapped {
    type Reader = Cursor<Vec<u8>>;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        let at = if number == self.wanted {
            self.instead
        } else {
            number as usize
        };
        Ok(self.volumes.get_mut(at))
    }
}

#[test]
fn a_volume_is_taken_for_what_its_header_says_and_not_for_what_the_source_called_it() {
    let all: Vec<Cursor<Vec<u8>>> = volumes("rar5-stored-multivolume")
        .into_iter()
        .map(Cursor::new)
        .collect();
    let later = Swapped {
        volumes: all.clone(),
        wanted: 1,
        instead: 2,
    };
    let mut archive = Archive::open(later, &OpenOptions::default()).unwrap();
    assert!(matches!(
        archive.entry(1),
        Err(RarError::MissingVolume { index: 1 })
    ));

    let earlier = Swapped {
        volumes: all,
        wanted: 2,
        instead: 1,
    };
    let mut archive = Archive::open(earlier, &OpenOptions::default()).unwrap();
    assert!(matches!(
        archive.entry(1),
        Err(RarError::Corrupt {
            volume: 2,
            reason: CorruptReason::DuplicateVolume
        })
    ));
}

#[test]
fn a_set_that_does_not_begin_with_volume_0_is_missing_it() {
    let all = volumes("rar5-stored-multivolume");
    let (source, _) = Recording::new(all[1..].to_vec());
    let error = Archive::open(source, &OpenOptions::default())
        .err()
        .unwrap();
    assert!(
        matches!(error, RarError::MissingVolume { index: 0 }),
        "{error:?}"
    );
}

#[test]
fn asking_for_an_entry_past_the_end_reads_the_rest_of_the_set_first() {
    let (source, asked) = Recording::new(volumes("rar5-stored-multivolume"));
    let mut archive = Archive::open(source, &OpenOptions::default()).unwrap();
    let error = archive.extract(7, &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, RarError::NoSuchEntry { index: 7 }),
        "{error:?}"
    );
    assert_eq!(archive.volumes_read(), 5);
    assert_eq!(furthest(&asked), Some(4));
}

#[test]
fn a_set_listed_whole_has_every_checksum_and_the_same_entries_as_one_read_as_it_goes() {
    for case in [
        "rar5-stored-multivolume",
        "rar5-solid-multivolume",
        "rar4-lz-multivolume",
    ] {
        let paths: Vec<_> = {
            let mut paths: Vec<_> = fs::read_dir(case_dir(case))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.file_name().unwrap() != "expected.sha256")
                .collect();
            paths.sort();
            paths
        };
        let readers = || {
            paths
                .iter()
                .map(|p| Cursor::new(fs::read(p).unwrap()))
                .collect::<Vec<_>>()
        };
        let options = cap_free();
        let mut whole = open_set(readers(), &options).unwrap();
        assert!(
            whole.entries().iter().all(|e| e.checksum.is_some()),
            "{case}"
        );

        let set = fusenet_rar::VolumeSet::new(readers(), None).unwrap();
        let mut gradual = Archive::open(set, &options).unwrap();
        for index in 0..whole.entries().len() {
            let a = extract_to_vec(&mut whole, index);
            let b = extract_to_vec(&mut gradual, index);
            assert_eq!(a, b, "{case} entry {index}");
        }
        assert_eq!(gradual.entries(), whole.entries(), "{case}");
    }
}

/// One volume per file block of a single-volume RAR 5 archive: entries do not split, but the
/// archive reads them as the volumes of a set.
fn one_entry_per_volume(bytes: &[u8]) -> Vec<Vec<u8>> {
    let files: Vec<Vec<u8>> = blocks5(bytes)
        .into_iter()
        .filter(|(kind, _)| *kind == 2)
        .map(|(_, block)| block)
        .collect();
    let last = files.len() - 1;
    files
        .into_iter()
        .enumerate()
        .map(|(number, block)| {
            let mut volume = SIG5.to_vec();
            volume.extend(main5((number > 0).then_some(number as u64)));
            volume.extend(block);
            volume.extend(end5(number < last));
            volume
        })
        .collect()
}

/// `block`, a RAR 5 file header block, with the dictionary size of its compression field
/// changed to `128 KiB << shift`. The field keeps its length, and the CRC is made again.
fn with_dictionary(block: &[u8], shift: u64) -> Vec<u8> {
    fn read_vint(bytes: &[u8], at: &mut usize) -> u64 {
        let mut value = 0u64;
        let mut position = 0;
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 0x7f) << position;
            if byte & 0x80 == 0 {
                return value;
            }
            position += 7;
        }
    }
    let mut at = 4;
    let size = read_vint(block, &mut at) as usize;
    let header_end = at + size;
    let _kind = read_vint(block, &mut at);
    let flags = read_vint(block, &mut at);
    if flags & 1 != 0 {
        read_vint(block, &mut at);
    }
    if flags & 2 != 0 {
        read_vint(block, &mut at);
    }
    let file_flags = read_vint(block, &mut at);
    read_vint(block, &mut at);
    read_vint(block, &mut at);
    if file_flags & 2 != 0 {
        at += 4;
    }
    if file_flags & 4 != 0 {
        at += 4;
    }
    let from = at;
    let compression = read_vint(block, &mut at);
    let to = at;
    let changed = (compression & !(0x1F << 10)) | (shift << 10);
    let encoded = vint(changed);
    assert_eq!(encoded.len(), to - from, "the field changed length");
    let mut patched = block.to_vec();
    patched[from..to].copy_from_slice(&encoded);
    let crc = crc32fast::hash(&patched[4..header_end]);
    patched[..4].copy_from_slice(&crc.to_le_bytes());
    patched
}

#[test]
fn a_solid_entry_that_needs_a_bigger_dictionary_than_the_chain_read_so_far_fails_and_nothing_is_decoded_again()
 {
    let case = "rar5-solid-mixed";
    let single = fs::read(case_dir(case).join("archive.rar")).unwrap();
    // The first entry, 150,000 bytes, says its dictionary is 256 KiB, as an archive whose
    // entries were packed with different settings would. The others say 4 MiB.
    let files: Vec<Vec<u8>> = blocks5(&single)
        .into_iter()
        .filter(|(kind, _)| *kind == 2)
        .map(|(_, block)| block)
        .collect();
    let mut changed = SIG5.to_vec();
    changed.extend(main5(None));
    changed.extend(with_dictionary(&files[0], 1));
    for block in &files[1..] {
        changed.extend(block);
    }
    changed.extend(end5(false));

    let mut whole = open_set(vec![Cursor::new(changed.clone())], &cap_free()).unwrap();
    let dictionaries: Vec<u64> = whole
        .entries()
        .iter()
        .map(|e| match e.method {
            Method::Compressed { dictionary, .. } => dictionary,
            Method::Stored => 0,
        })
        .collect();
    assert_eq!(dictionaries[0], 256 * 1024);
    assert!(dictionaries[1..].iter().all(|&d| d == 4 << 20));
    let eager: Vec<Vec<u8>> = (0..whole.entries().len())
        .map(|index| extract_to_vec(&mut whole, index))
        .collect();

    for (name, hash) in expected(case) {
        let index = whole
            .entries()
            .iter()
            .position(|e| e.path.as_str() == name)
            .unwrap();
        assert_eq!(sha256_hex(&eager[index]), hash, "{name}");
    }

    // Read as it arrives, the chain was started with the first entry's 256 KiB: the second
    // entry cannot be decoded without decoding the first again in a larger window, which an
    // archive of such entries would make quadratic. It fails instead, and the caller unpacks
    // the set once it is listed whole.
    let volumes = one_entry_per_volume(&changed);
    let reached = (volumes[0].len() + volumes[1].len()) as u64;
    let (source, read) = Counted::new(volumes);
    let mut archive = Archive::open(source, &cap_free()).unwrap();
    assert_eq!(extract_to_vec(&mut archive, 0), eager[0]);
    let outgrown = archive.extract(1, &mut Vec::new());
    assert!(
        read.get() <= reached,
        "{} bytes read of the {reached} the two volumes hold",
        read.get()
    );
    assert!(outgrown.is_err(), "{outgrown:?}");
}

#[test]
fn decoding_the_entries_a_solid_entry_depends_on_stops_at_a_writer_that_refuses_to_go_on() {
    let single = fs::read(case_dir("rar5-solid-m5").join("archive.rar")).unwrap();
    let volumes = one_entry_per_volume(&single);
    assert_eq!(volumes.len(), 3);
    let first = volumes[0].len() as u64;
    let (source, read) = Counted::new(volumes);
    let mut archive = Archive::open(source, &cap_free()).unwrap();
    archive.list_all().unwrap();
    let listed = read.get();
    let refused = archive.extract(2, &mut Refusing);
    assert!(refused.is_err(), "{refused:?}");
    assert!(
        read.get() - listed < first,
        "{} bytes of data read before the refusal, the first entry is {first}",
        read.get() - listed
    );
}

/// Hands out the volumes it was given and counts the bytes read from them.
struct Counted {
    volumes: Vec<CountedReader>,
}

struct CountedReader {
    inner: Cursor<Vec<u8>>,
    read: Rc<Cell<u64>>,
}

impl Counted {
    fn new(volumes: Vec<Vec<u8>>) -> (Self, Rc<Cell<u64>>) {
        let read = Rc::new(Cell::new(0));
        let volumes = volumes
            .into_iter()
            .map(|bytes| CountedReader {
                inner: Cursor::new(bytes),
                read: Rc::clone(&read),
            })
            .collect();
        (Self { volumes }, read)
    }
}

impl VolumeSource for Counted {
    type Reader = CountedReader;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        Ok(self.volumes.get_mut(number as usize))
    }
}

impl Read for CountedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get() + n as u64);
        Ok(n)
    }
}

impl Seek for CountedReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}

/// A writer that refuses every write, as one does that has been told to stop.
struct Refusing;

impl Write for Refusing {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("stopped"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
