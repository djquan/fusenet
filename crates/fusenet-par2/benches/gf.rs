//! Single-thread throughput of each GF(2^16) multiply-accumulate kernel on this machine, in bytes
//! of source per second: `mul_acc` at sizes that sit in L1, in L2 and in memory, and
//! `mul_acc_many` adding a batch of sources into one destination, the call repair makes for every
//! row and batch (a few KiB of each, all in L2).

#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fusenet_par2::fuzzing::{kernels, mul_acc_many_with, mul_acc_with};

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn mul_acc(c: &mut Criterion) {
    for len in [16 * 1024, 256 * 1024, 64 * 1024 * 1024] {
        let src = bytes(1, len);
        let mut dst = bytes(2, len);
        let mut group = c.benchmark_group(format!("mul_acc_{}KiB", len / 1024));
        group.throughput(Throughput::Bytes(len as u64));
        for kernel in kernels() {
            group.bench_function(kernel, |b| {
                b.iter(|| assert!(mul_acc_with(kernel, black_box(&mut dst), &src, 0xBEEF)));
            });
        }
        group.finish();
    }
}

/// Many sources into one destination, the way repair adds a batch of slices into each row: the
/// sources sit in L2 and the destination is read and written once per call.
fn mul_acc_many(c: &mut Criterion) {
    for (count, len) in [(16, 16 * 1024), (32, 16 * 1024), (32, 4 * 1024)] {
        let srcs: Vec<Vec<u8>> = (0..count).map(|i| bytes(10 + i as u64, len)).collect();
        let views: Vec<&[u8]> = srcs.iter().map(Vec::as_slice).collect();
        let coefficients: Vec<u16> = (0..count).map(|i| 0xBEEF ^ (i as u16 * 77)).collect();
        let mut dst = bytes(2, len);
        let mut group = c.benchmark_group(format!("mul_acc_many_{count}x{}KiB", len / 1024));
        group.throughput(Throughput::Bytes((count * len) as u64));
        for kernel in kernels() {
            group.bench_function(kernel, |b| {
                b.iter(|| {
                    assert!(mul_acc_many_with(
                        kernel,
                        black_box(&mut dst),
                        &views,
                        &coefficients
                    ));
                });
            });
        }
        group.finish();
    }
}

criterion_group!(benches, mul_acc, mul_acc_many);
criterion_main!(benches);
