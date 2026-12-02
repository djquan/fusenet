//! Throughput of RAR 5.0 decompression, in bytes of output per second.
//!
//! Each iteration opens the archive from memory and extracts every entry to a counting sink, so
//! the number covers what `Archive::extract` does: reading the packed bytes, decoding, running
//! the filters and checking CRC32. The archives are the checked-in fixtures; nothing is made at
//! bench time because `rar` is not available in CI.
//!
//! `pages-64MiB` is the one to read as a ceiling: 64 MiB made of 4 KiB pages picked from a set
//! of 256, which `rar` stores as 256 literal pages and 16384 matches, so decoding is mostly
//! `memmove`. `text` and `x86` are the usual case: about 3 symbols per 10 bytes of output.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::hint::black_box;
use std::io::{self, Cursor, Write};
use std::path::Path;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fusenet_rar::{Archive, OpenOptions, VolumeSet};

struct Count(u64);

impl Write for Count {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn volumes(case: &str) -> Vec<Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rar")
        .join(case);
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap() != "expected.sha256")
        .collect();
    paths.sort();
    paths.iter().map(|p| fs::read(p).unwrap()).collect()
}

fn extract_all(volumes: &[Vec<u8>]) -> u64 {
    let readers = volumes.iter().map(|v| Cursor::new(&v[..])).collect();
    let mut archive = Archive::open(
        VolumeSet::new(readers, None).unwrap(),
        &OpenOptions::default(),
    )
    .unwrap();
    archive.list_all().unwrap();
    let mut sink = Count(0);
    for index in 0..archive.entries().len() {
        archive.extract(index, &mut sink).unwrap();
    }
    sink.0
}

fn unpack(c: &mut Criterion) {
    let mut group = c.benchmark_group("unpack5");
    group.sample_size(20);
    for (name, case) in [
        ("pages-64MiB", "rar5-bench-64m"),
        ("text", "rar5-method-3"),
        ("text-m1", "rar5-method-1"),
        ("x86-e8e9", "rar5-filter-x86"),
        ("audio-delta", "rar5-filter-delta-audio"),
        ("solid-mixed", "rar5-solid-mixed"),
    ] {
        let volumes = volumes(case);
        let size = extract_all(&volumes);
        group.throughput(Throughput::Bytes(size));
        group.bench_function(name, |b| b.iter(|| black_box(extract_all(&volumes))));
    }
    group.finish();
}

criterion_group!(benches, unpack);
criterion_main!(benches);
