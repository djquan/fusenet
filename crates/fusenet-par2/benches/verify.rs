//! Throughput of `scan` and of verification over generated data.
//!
//! The data is a deterministic stream held in memory, so the numbers are hashing speed (CRC32 +
//! MD5 per slice), not disk speed. `file` repeats the single-file case through a real file in
//! the temp directory, which the OS serves from its page cache.

#![allow(clippy::unwrap_used, clippy::panic)]

#[path = "../tests/support/mod.rs"]
mod support;

use std::fs::File;
use std::hint::black_box;
use std::io::Cursor;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fusenet_par2::{FileId, FileState, FileStatus, RecoverySet, scan};
use md5::{Digest, Md5};
use support::{Built, bytes};

const MIB: usize = 1024 * 1024;

fn set_for(built: &Built) -> RecoverySet {
    let index = scan(&mut Cursor::new(built.index())).unwrap();
    RecoverySet::from_scans([index]).unwrap()
}

fn verify_single_file(c: &mut Criterion) {
    let data = bytes(1, 64 * MIB);
    let built = Built::new(MIB as u64, &[("big.bin", data.clone())]);
    let set = set_for(&built);
    let id = built.files[0].file_id();
    assert_eq!(
        set.verify_file(id, Cursor::new(&data[..])).unwrap(),
        FileStatus::Complete
    );

    let mut group = c.benchmark_group("verify_file_64MiB_1MiB_slices");
    group.throughput(Throughput::Bytes(data.len() as u64));
    group.sample_size(20);
    group.bench_function("memory", |b| {
        b.iter(|| black_box(set.verify_file(id, Cursor::new(&data[..])).unwrap()));
    });

    let path = std::env::temp_dir().join(format!("fusenet-par2-bench-{}", std::process::id()));
    std::fs::write(&path, &data).unwrap();
    group.bench_function("file", |b| {
        b.iter(|| black_box(set.verify_file(id, File::open(&path).unwrap()).unwrap()));
    });
    std::fs::remove_file(&path).unwrap();
    group.finish();
}

fn inputs(built: &Built) -> Vec<(FileId, Option<Cursor<&[u8]>>)> {
    built
        .files
        .iter()
        .map(|f| (f.file_id(), Some(Cursor::new(&f.data[..]))))
        .collect()
}

fn verify_many_files(c: &mut Criterion) {
    let named: Vec<(String, Vec<u8>)> = (0..8u64)
        .map(|i| (format!("part{i}.bin"), bytes(100 + i, 8 * MIB)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = named.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
    let built = Built::new(MIB as u64, &refs);
    let set = set_for(&built);
    let report = set.verify(inputs(&built)).unwrap();
    assert_eq!(report.blocks_needed, 0);
    assert!(report.files.iter().all(|(_, s)| *s == FileState::Complete));

    let mut group = c.benchmark_group("verify_8_files_64MiB_1MiB_slices");
    group.throughput(Throughput::Bytes(64 * MIB as u64));
    group.sample_size(20);
    group.bench_function("memory_parallel", |b| {
        b.iter(|| black_box(set.verify(inputs(&built)).unwrap()));
    });
    group.finish();
}

fn scan_recovery_volume(c: &mut Criterion) {
    let built = Built::new(MIB as u64, &[("small.bin", bytes(2, 3 * MIB))]);
    let volume = built.volume(0, 64);
    let scanned = scan(&mut Cursor::new(&volume[..])).unwrap();
    assert_eq!(scanned.corrupt_packets, 0);
    assert_eq!(
        RecoverySet::from_scans([scanned])
            .unwrap()
            .recovery_blocks
            .len(),
        64
    );
    let mut group = c.benchmark_group("scan_64_recovery_packets_of_1MiB");
    group.throughput(Throughput::Bytes(volume.len() as u64));
    group.sample_size(20);
    group.bench_function("memory", |b| {
        b.iter(|| black_box(scan(&mut Cursor::new(&volume[..])).unwrap()));
    });
    group.finish();
}

/// What the hashes alone cost on one thread: the ceiling for the single-file numbers above.
fn hash_ceiling(c: &mut Criterion) {
    let data = bytes(3, 64 * MIB);
    let mut group = c.benchmark_group("ceiling_64MiB_one_thread");
    group.throughput(Throughput::Bytes(data.len() as u64));
    group.sample_size(20);
    group.bench_function("md5", |b| {
        b.iter(|| {
            let mut md5 = Md5::new();
            for chunk in data.chunks(MIB) {
                md5.update(chunk);
            }
            black_box(md5.finalize())
        });
    });
    group.bench_function("crc32", |b| b.iter(|| black_box(crc32fast::hash(&data))));
    group.finish();
}

criterion_group!(
    benches,
    verify_single_file,
    verify_many_files,
    scan_recovery_volume,
    hash_ceiling
);
criterion_main!(benches);
