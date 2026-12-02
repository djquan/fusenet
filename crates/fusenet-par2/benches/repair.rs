//! Throughput of `plan_repair` + `repair` on 256 MiB of input with 5% of the slices damaged.
//!
//! The set is eight files of 32 MiB with 1 MiB slices (256 slices); 13 slices, spread over all
//! files, are zeroed before every run and 16 recovery blocks (exponents 0 to 15) are available.
//! Recovery data is made at start-up by the test encoder, which the fixtures check against
//! `par2`'s own recovery slices. The files live in the temp directory and the OS serves them
//! from its page cache, so the numbers are compute plus system call cost, not disk speed.
//! In `plan_and_repair` verification is not part of the timed work: the damage report is built
//! from the known damage and checked once against a real verification, and the repaired files are
//! checked at the end. `verify_plan_repair_verify` adds a verification before and after, which is
//! the work `par2 repair` does in one command.
//!
//! The arithmetic runs on the fastest GF(2^16) kernel this machine has (`benches/gf.rs` times
//! each one alone). Run it again with `RAYON_NUM_THREADS=1` for the single-core figure.
//! `par2_repair_time.py` times `par2 repair` on the same shape, and `par2_turbo_compare.py`
//! compares a whole verify and repair with par2cmdline-turbo on a 10 GiB set.

#![allow(clippy::unwrap_used, clippy::panic)]

#[path = "../tests/support/mod.rs"]
mod support;

use std::fs;
use std::hint::black_box;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use fusenet_par2::{DamageReport, FileState, RepairOptions};
use support::bytes;
use support::storage::World;

const MIB: usize = 1024 * 1024;
const FILES: usize = 8;
const FILE_SIZE: usize = 32 * MIB;
const SLICES: usize = FILES * FILE_SIZE / MIB;
const DAMAGED: usize = 13;
const BLOCKS: u32 = 16;

fn world() -> World {
    let names: Vec<String> = (0..FILES).map(|i| format!("part{i}.bin")).collect();
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), bytes(1000 + i as u64, FILE_SIZE)))
        .collect();
    let exponents: Vec<u32> = (0..BLOCKS).collect();
    World::new(MIB as u64, &files, &exponents, 4)
}

/// The slices that get damaged, as indices over all files in Main order.
fn damaged_slices() -> Vec<usize> {
    (0..DAMAGED).map(|i| i * (SLICES / DAMAGED) + 3).collect()
}

fn damage(world: &World) {
    let per_file = FILE_SIZE / MIB;
    for global in damaged_slices() {
        let file = &world.built.files[global / per_file];
        let at = (global % per_file) * MIB;
        let path = world.path(&file.name);
        let mut data = fs::read(&path).unwrap();
        data[at..at + MIB].fill(0);
        fs::write(path, data).unwrap();
    }
}

/// The damage report that `damage` implies.
fn expected_report(world: &World) -> DamageReport {
    let per_file = FILE_SIZE / MIB;
    let mut bad: Vec<Vec<u32>> = vec![Vec::new(); FILES];
    for global in damaged_slices() {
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
        blocks_needed: DAMAGED as u32,
        blocks_available: BLOCKS,
    }
}

fn repair_256mib(c: &mut Criterion) {
    let world = world();
    let report = expected_report(&world);
    damage(&world);
    assert_eq!(
        world.report(),
        report,
        "the bench must repair the damage it names"
    );
    let options = RepairOptions::default();

    let mut group = c.benchmark_group("repair_256MiB_13_of_256_slices");
    group.throughput(Throughput::Bytes((FILES * FILE_SIZE) as u64));
    group.sample_size(10);
    group.bench_function("plan_and_repair", |b| {
        b.iter_batched(
            || damage(&world),
            |()| {
                let plan = world.set.plan_repair(&report).unwrap();
                let mut storage = world.storage();
                black_box(world.set.repair(&plan, &mut storage, &options).unwrap())
            },
            BatchSize::PerIteration,
        );
    });
    // What `par2 repair` does in one go: verify the damaged files, repair, verify again.
    group.bench_function("verify_plan_repair_verify", |b| {
        b.iter_batched(
            || damage(&world),
            |()| {
                let before = world.report();
                let plan = world.set.plan_repair(&before).unwrap();
                let mut storage = world.storage();
                world.set.repair(&plan, &mut storage, &options).unwrap();
                black_box((before, world.report()))
            },
            BatchSize::PerIteration,
        );
    });
    group.throughput(Throughput::Elements(1));
    group.bench_function("plan_only", |b| {
        b.iter(|| black_box(world.set.plan_repair(&report).unwrap()));
    });
    group.finish();

    let after = world.report();
    assert_eq!(after.blocks_needed, 0, "the last repair left damage");
    for f in &world.built.files {
        assert!(fs::read(world.path(&f.name)).unwrap() == f.data);
    }
}

criterion_group!(benches, repair_256mib);
criterion_main!(benches);
