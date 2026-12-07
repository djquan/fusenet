//! Throughput of `plan_repair` + `repair` on 256 MiB of input, in eight files of 32 MiB, for
//! three shapes of damage:
//!
//! - 13 of 256 slices of 1 MiB lost: a small repair, where reading the surviving slices costs
//!   more than the arithmetic.
//! - 13 of 4096 slices of 64 KiB: the same few rebuilt slices from many short ones.
//! - 64 of 1024 slices of 256 KiB: more rebuilt slices than this machine has threads, where the
//!   arithmetic costs most.
//!
//! The lost slices are spread over all files and zeroed before every run; recovery blocks with
//! exponents 0 to 3 past the lost count are available. Recovery data is made at start-up by the
//! test encoder, which the fixtures check against `par2`'s own recovery slices. The files live in
//! the temp directory and the OS serves them from its page cache, so the numbers are compute plus
//! system call cost, not disk speed. In `plan_and_repair` verification is not part of the timed
//! work: the damage report is built from the known damage and checked once against a real
//! verification, and the repaired files are checked at the end. `verify_plan_repair_verify`
//! adds a verification before and after, which is the work `par2 repair` does in one command.
//!
//! The arithmetic runs on the fastest GF(2^16) kernel this machine has (`benches/gf.rs` times
//! each one alone). Repair runs on a thread of its own pool, as the engine runs it on its
//! post-processing pool; the pool has a thread per logical CPU, or `RAYON_NUM_THREADS` (the
//! engine has one per physical core: 12 on the benchmark machine). Run it again with `RAYON_NUM_THREADS=1` for the
//! single-core figure.
//! `par2_repair_time.py` times `par2 repair` on the same shape, and `par2_turbo_compare.py`
//! compares a whole verify and repair with par2cmdline-turbo on a 10 GiB set.

#![allow(clippy::unwrap_used, clippy::panic)]

#[path = "../tests/support/mod.rs"]
mod support;

use std::fs::{self, OpenOptions};
use std::hint::black_box;
use std::io::{Seek, SeekFrom, Write};

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use fusenet_par2::{DamageReport, FileState, RepairOptions};
use support::bytes;
use support::storage::World;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;
const FILES: usize = 8;
const FILE_SIZE: usize = 32 * MIB;

/// A set of `FILES` files of `FILE_SIZE` bytes in slices of `slice`, `lost` of them damaged.
struct Shape {
    slice: usize,
    lost: usize,
}

impl Shape {
    fn slices(&self) -> usize {
        FILES * FILE_SIZE / self.slice
    }

    fn name(&self) -> String {
        format!("repair_256MiB_{}_of_{}_slices", self.lost, self.slices())
    }

    fn world(&self) -> World {
        let names: Vec<String> = (0..FILES).map(|i| format!("part{i}.bin")).collect();
        let files: Vec<(&str, Vec<u8>)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), bytes(1000 + i as u64, FILE_SIZE)))
            .collect();
        let exponents: Vec<u32> = (0..self.lost as u32 + 3).collect();
        World::new(self.slice as u64, &files, &exponents, 4)
    }

    /// The slices that get damaged, as indices over all files in Main order.
    fn damaged(&self) -> Vec<usize> {
        (0..self.lost)
            .map(|i| i * (self.slices() / self.lost) + 3)
            .collect()
    }

    fn damage(&self, world: &World) {
        let per_file = FILE_SIZE / self.slice;
        let zeros = vec![0u8; self.slice];
        for global in self.damaged() {
            let file = &world.built.files[global / per_file];
            let mut handle = OpenOptions::new()
                .write(true)
                .open(world.path(&file.name))
                .unwrap();
            handle
                .seek(SeekFrom::Start(((global % per_file) * self.slice) as u64))
                .unwrap();
            handle.write_all(&zeros).unwrap();
        }
    }

    /// The damage report that `damage` implies.
    fn report(&self, world: &World) -> DamageReport {
        let per_file = FILE_SIZE / self.slice;
        let mut bad: Vec<Vec<u32>> = vec![Vec::new(); FILES];
        for global in self.damaged() {
            bad[global / per_file].push((global % per_file) as u32);
        }
        DamageReport {
            files: world
                .built
                .files
                .iter()
                .zip(bad)
                .map(|(f, bad_slices)| {
                    let state = if bad_slices.is_empty() {
                        FileState::Complete
                    } else {
                        FileState::Damaged {
                            bad_slices,
                            oversize: false,
                        }
                    };
                    (f.file_id(), state)
                })
                .collect(),
            blocks_needed: self.lost as u32,
            blocks_available: self.lost as u32 + 3,
        }
    }
}

fn repair(c: &mut Criterion, shape: &Shape, whole_command: bool) {
    let world = shape.world();
    let report = shape.report(&world);
    shape.damage(&world);
    assert_eq!(
        world.report(),
        report,
        "the bench must repair the damage it names"
    );
    let options = RepairOptions::default();
    let pool = rayon::ThreadPoolBuilder::new().build().unwrap();

    let mut group = c.benchmark_group(shape.name());
    group.throughput(Throughput::Bytes((FILES * FILE_SIZE) as u64));
    group.sample_size(10);
    group.bench_function("plan_and_repair", |b| {
        b.iter_batched(
            || shape.damage(&world),
            |()| {
                let plan = world.set.plan_repair(&report).unwrap();
                let mut storage = world.storage();
                black_box(pool.install(|| world.set.repair(&plan, &mut storage, &options).unwrap()))
            },
            BatchSize::PerIteration,
        );
    });
    if whole_command {
        // What `par2 repair` does in one go: verify the damaged files, repair, verify again.
        group.bench_function("verify_plan_repair_verify", |b| {
            b.iter_batched(
                || shape.damage(&world),
                |()| {
                    let before = world.report();
                    let plan = world.set.plan_repair(&before).unwrap();
                    let mut storage = world.storage();
                    pool.install(|| world.set.repair(&plan, &mut storage, &options).unwrap());
                    black_box((before, world.report()))
                },
                BatchSize::PerIteration,
            );
        });
        group.throughput(Throughput::Elements(1));
        group.bench_function("plan_only", |b| {
            b.iter(|| black_box(world.set.plan_repair(&report).unwrap()));
        });
    }
    group.finish();

    // Once more outside the timing, which a filter may have skipped, to check what it writes.
    shape.damage(&world);
    let plan = world.set.plan_repair(&report).unwrap();
    world
        .set
        .repair(&plan, &mut world.storage(), &options)
        .unwrap();
    let after = world.report();
    assert_eq!(after.blocks_needed, 0, "the last repair left damage");
    for f in &world.built.files {
        assert!(fs::read(world.path(&f.name)).unwrap() == f.data);
    }
}

fn few_of_large_slices(c: &mut Criterion) {
    repair(
        c,
        &Shape {
            slice: MIB,
            lost: 13,
        },
        true,
    );
}

fn few_of_small_slices(c: &mut Criterion) {
    repair(
        c,
        &Shape {
            slice: 64 * KIB,
            lost: 13,
        },
        false,
    );
}

fn many_slices(c: &mut Criterion) {
    repair(
        c,
        &Shape {
            slice: 256 * KIB,
            lost: 64,
        },
        false,
    );
}

criterion_group!(
    benches,
    few_of_large_slices,
    few_of_small_slices,
    many_slices
);
criterion_main!(benches);
