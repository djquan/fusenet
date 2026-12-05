//! Repair over real files: damage a set on disk, plan, repair, and compare with what was there.
//! The recovery data comes from the independent encoder in `support::encoder`.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::fs::{self, File};
use std::io::{self, ErrorKind};

use fusenet_par2::{
    FileDescription, FileState, RecoverySet, RepairError, RepairOptions, RepairStats, RepairStorage,
};
use support::bytes;
use support::storage::{DirStorage, World};

fn repair(world: &World, options: &RepairOptions) -> Result<RepairStats, RepairError> {
    let plan = world.set.plan_repair(&world.report())?;
    let mut storage = world.storage();
    world.set.repair(&plan, &mut storage, options)
}

/// Every file is on disk with the original bytes, and verification agrees.
fn assert_restored(world: &World) {
    for f in &world.built.files {
        assert_eq!(fs::read(world.path(&f.name)).unwrap(), f.data, "{}", f.name);
    }
    let report = world.report();
    assert_eq!(report.blocks_needed, 0);
    assert!(report.files.iter().all(|(_, s)| *s == FileState::Complete));
}

fn flip(world: &World, name: &str, at: usize) {
    let path = world.path(name);
    let mut data = fs::read(&path).unwrap();
    data[at] ^= 0x5A;
    fs::write(path, data).unwrap();
}

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("a.bin", bytes(1, 10_000)),
        ("sub/b.bin", bytes(2, 3_001)),
        ("c.bin", bytes(3, 16_384)),
        ("d.bin", bytes(4, 90)),
    ]
}

/// Slice size 1024: a.bin has 10 slices, b 3, c 16, d 1.
fn world(exponents: &[u32], volumes: usize) -> World {
    World::new(1024, &files(), exponents, volumes)
}

#[test]
fn one_bad_slice_is_rebuilt_from_one_block() {
    let w = world(&[0, 1, 2], 1);
    flip(&w, "a.bin", 4000);
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_restored(&w);
    assert_eq!(
        stats,
        RepairStats {
            slices_repaired: 1,
            bytes_written: 1024,
            files_touched: 1
        }
    );
}

#[test]
fn damage_exactly_at_the_recovery_limit_is_repaired() {
    let w = world(&[0, 1, 2, 3, 4], 2);
    for (name, at) in [
        ("a.bin", 5),
        ("a.bin", 9999),
        ("c.bin", 8192),
        ("sub/b.bin", 3000),
        ("d.bin", 89),
    ] {
        flip(&w, name, at);
    }
    assert_eq!(w.report().blocks_needed, 5);
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.slices_repaired, 5);
    assert_restored(&w);
}

#[test]
fn one_past_the_limit_fails_before_anything_is_touched() {
    let w = world(&[0, 1, 2, 3, 4], 2);
    for at in [5, 1030, 2060, 3090, 4120, 5150] {
        flip(&w, "a.bin", at);
    }
    let before = fs::read(w.path("a.bin")).unwrap();
    let err = repair(&w, &RepairOptions::default()).unwrap_err();
    assert!(matches!(
        err,
        RepairError::Unrepairable {
            needed: 6,
            available: 5
        }
    ));
    assert_eq!(fs::read(w.path("a.bin")).unwrap(), before);
}

#[test]
fn a_missing_file_is_recreated_in_its_directory() {
    let w = world(&[0, 1, 2, 3, 4], 1);
    fs::remove_file(w.path("sub/b.bin")).unwrap();
    fs::remove_dir(w.path("sub")).unwrap();
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_restored(&w);
    assert_eq!(stats.slices_repaired, 3);
    assert_eq!(stats.bytes_written, 3001);
}

#[test]
fn a_missing_empty_file_is_created_empty() {
    let w = World::new(
        64,
        &[("full.bin", bytes(1, 200)), ("empty.bin", Vec::new())],
        &[0, 1],
        1,
    );
    fs::remove_file(w.path("empty.bin")).unwrap();
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.slices_repaired, 0);
    assert_eq!(stats.files_touched, 1);
    assert_restored(&w);
}

#[test]
fn the_short_last_slice_is_rebuilt_at_its_real_length() {
    let w = world(&[0], 1);
    // d.bin is 90 bytes in one 1024-byte slice; c.bin's and a.bin's last slices are short too.
    fs::write(w.path("d.bin"), vec![0u8; 90]).unwrap();
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.bytes_written, 90);
    assert_restored(&w);

    flip(&w, "a.bin", 9999);
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.bytes_written, 10_000 - 9 * 1024);
    assert_restored(&w);
}

#[test]
fn a_truncated_file_is_regrown_and_an_oversize_one_cut() {
    let w = world(&[0, 1, 2, 3, 4, 5], 1);
    let a = fs::read(w.path("a.bin")).unwrap();
    fs::write(w.path("a.bin"), &a[..4500]).unwrap();
    let c = fs::read(w.path("c.bin")).unwrap();
    fs::write(w.path("c.bin"), [&c[..], &[7u8; 300]].concat()).unwrap();
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.slices_repaired, 6);
    assert_eq!(stats.files_touched, 2);
    assert_restored(&w);
}

#[test]
fn trailing_bytes_alone_are_cut_without_reading_a_recovery_volume() {
    let w = world(&[0, 1], 2);
    let c = fs::read(w.path("c.bin")).unwrap();
    fs::write(w.path("c.bin"), [&c[..], &[1u8; 10]].concat()).unwrap();
    let plan = w.set.plan_repair(&w.report()).unwrap();
    assert_eq!(plan.blocks_needed(), 0);
    let mut storage = w.storage();
    let stats = w
        .set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap();
    assert_eq!(stats.slices_repaired, 0);
    assert_eq!(stats.bytes_written, 0);
    assert!(storage.volumes_opened.is_empty());
    assert!(storage.inputs_opened.is_empty());
    assert_restored(&w);
}

#[test]
fn only_the_volumes_holding_the_chosen_blocks_are_opened() {
    // Five blocks over five volumes, one each; losing two slices needs exponents 0 and 1.
    let w = world(&[0, 1, 2, 3, 4], 5);
    flip(&w, "a.bin", 100);
    flip(&w, "c.bin", 100);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    let mut storage = w.storage();
    w.set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap();
    let mut opened = storage.volumes_opened.clone();
    opened.dedup();
    let sources: Vec<usize> = plan.blocks_used().iter().map(|b| b.source).collect();
    assert_eq!(sources.len(), 2);
    assert!(opened.iter().all(|s| sources.contains(s)));
    assert_restored(&w);
}

#[test]
fn the_result_does_not_depend_on_the_chunk_size_or_the_memory_limit() {
    for (chunk, memory) in [
        (4, usize::MAX),
        (8, usize::MAX),
        (12, usize::MAX),
        (100, usize::MAX),
        (1000, usize::MAX),
        (1024, usize::MAX),
        (1 << 20, usize::MAX),
        (1 << 20, 1),
        (1 << 20, 6 * 1024),
    ] {
        let w = world(&[0, 1, 2, 3, 4, 5], 2);
        flip(&w, "a.bin", 3000);
        flip(&w, "c.bin", 15_000);
        flip(&w, "d.bin", 17);
        fs::remove_file(w.path("sub/b.bin")).unwrap();
        let options = RepairOptions {
            chunk_size: chunk,
            memory_limit: memory,
        };
        let stats = repair(&w, &options).unwrap();
        assert_eq!(stats.slices_repaired, 6, "chunk {chunk}, memory {memory}");
        assert_restored(&w);
    }
}

#[test]
fn many_surviving_slices_span_several_batches_and_blocks() {
    // 40 slices of 70000 bytes: more than one batch of survivors, and rows longer than one
    // parallel block.
    let big: Vec<(&str, Vec<u8>)> = vec![
        ("one.bin", bytes(10, 70_000 * 25 + 1234)),
        ("two.bin", bytes(11, 70_000 * 14)),
    ];
    let w = World::new(70_000, &big, &[0, 1, 2], 1);
    flip(&w, "one.bin", 70_000 * 3 + 5);
    flip(&w, "one.bin", 70_000 * 25 + 1233);
    flip(&w, "two.bin", 70_000 * 13 + 69_999);
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.slices_repaired, 3);
    assert_restored(&w);
}

#[test]
fn many_lost_slices_are_rebuilt_in_stripes_narrower_than_a_pass() {
    // 20 of 60 slices of 70000 bytes lost: a pass covers more of each slice than one stripe of
    // the solve, so every pass has a whole stripe and a shorter last one.
    let big: Vec<(&str, Vec<u8>)> = vec![
        ("one.bin", bytes(12, 70_000 * 35 + 4321)),
        ("two.bin", bytes(13, 70_000 * 24)),
    ];
    let exponents: Vec<u32> = (0..22).collect();
    let w = World::new(70_000, &big, &exponents, 2);
    for slice in (0..60).step_by(3) {
        let (name, at) = if slice < 36 {
            ("one.bin", slice * 70_000)
        } else {
            ("two.bin", (slice - 36) * 70_000)
        };
        flip(&w, name, at + 69_999.min(slice * 1000));
    }
    let stats = repair(&w, &RepairOptions::default()).unwrap();
    assert_eq!(stats.slices_repaired, 20);
    assert_restored(&w);
}

#[test]
fn blocks_with_high_and_scattered_exponents_repair_too() {
    for exponents in [
        vec![100, 101, 102],
        vec![65534, 65533, 65532],
        vec![3, 4000, 65000],
        vec![7, 8, 60_000, 12],
    ] {
        let w = world(&exponents, 1);
        flip(&w, "a.bin", 2000);
        flip(&w, "c.bin", 9000);
        flip(&w, "d.bin", 3);
        repair(&w, &RepairOptions::default()).unwrap();
        assert_restored(&w);
    }
}

#[test]
fn a_dependent_first_choice_still_repairs_with_the_next_block() {
    // Slices 2 and 3 of a.bin: exponents 0 and 21845 are dependent for them.
    let w = world(&[0, 21845, 1], 1);
    flip(&w, "a.bin", 2 * 1024 + 7);
    flip(&w, "a.bin", 3 * 1024 + 7);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    let used: Vec<u32> = plan.blocks_used().iter().map(|b| b.exponent).collect();
    assert_eq!(used, [0, 1]);
    let mut storage = w.storage();
    w.set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap();
    assert_restored(&w);
}

#[test]
fn repair_is_idempotent_and_a_second_plan_is_empty() {
    let w = world(&[0, 1, 2], 1);
    flip(&w, "c.bin", 5000);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    let mut storage = w.storage();
    for _ in 0..2 {
        w.set
            .repair(&plan, &mut storage, &RepairOptions::default())
            .unwrap();
        assert_restored(&w);
    }
    assert_eq!(w.set.plan_repair(&w.report()).unwrap().blocks_needed(), 0);
}

#[test]
fn recovery_data_that_does_not_belong_is_caught_by_the_slice_checksums() {
    let w = world(&[0, 1, 2], 1);
    // Rewrite recovery slice 0 with other bytes and a valid packet MD5: the scan accepts it.
    let data = bytes(99, 1024);
    let packet = w.built.recovery_with_data(0, &data);
    let mut volume = w.built.index();
    volume.extend(packet);
    fs::write(&w.volumes[0], volume).unwrap();
    let scans = vec![fusenet_par2::scan(&mut fs::File::open(&w.volumes[0]).unwrap()).unwrap()];
    let set = RecoverySet::from_scans(scans).unwrap();
    assert_eq!(set.recovery_blocks.len(), 1);

    flip(&w, "a.bin", 100);
    let report = w.report();
    let plan = set.plan_repair(&report).unwrap();
    let mut storage = w.storage();
    let err = set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap_err();
    match err {
        RepairError::ChecksumMismatch { file, slice } => {
            let a = w.built.file("a.bin");
            assert_eq!(file, a.file_id());
            assert_eq!(slice, 0);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_plan_for_another_set_is_refused() {
    let w = world(&[0, 1], 1);
    let other = World::new(64, &[("x.bin", bytes(5, 500))], &[0, 1], 1);
    flip(&other, "x.bin", 3);
    let plan = other.set.plan_repair(&other.report()).unwrap();
    let mut storage = w.storage();
    let err = w
        .set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap_err();
    assert!(matches!(err, RepairError::PlanMismatch { .. }), "{err:?}");
}

#[test]
fn a_good_file_that_vanishes_after_planning_is_named() {
    let w = world(&[0, 1, 2], 1);
    flip(&w, "a.bin", 100);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    fs::remove_file(w.path("c.bin")).unwrap();
    let mut storage = w.storage();
    let err = w
        .set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap_err();
    match err {
        RepairError::InputMissing(id) => assert_eq!(id, w.built.file("c.bin").file_id()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_recovery_volume_that_vanishes_after_planning_is_an_io_error() {
    let w = world(&[0, 1, 2], 1);
    flip(&w, "a.bin", 100);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    fs::remove_file(&w.volumes[0]).unwrap();
    let mut storage = w.storage();
    let err = w
        .set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap_err();
    assert!(
        matches!(&err, RepairError::Io(e) if e.kind() == ErrorKind::NotFound),
        "{err:?}"
    );
}

#[test]
fn a_volume_cut_short_after_planning_is_an_io_error() {
    let w = world(&[0], 1);
    flip(&w, "a.bin", 100);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    let volume = fs::read(&w.volumes[0]).unwrap();
    fs::write(&w.volumes[0], &volume[..volume.len() - 600]).unwrap();
    let mut storage = w.storage();
    let err = w
        .set
        .repair(&plan, &mut storage, &RepairOptions::default())
        .unwrap_err();
    assert!(
        matches!(&err, RepairError::Io(e) if e.kind() == ErrorKind::UnexpectedEof),
        "{err:?}"
    );
}

/// The world's files and volumes read into memory when repair opens them; output goes to disk.
struct InMemory(DirStorage);

impl RepairStorage for InMemory {
    type Reader = Vec<u8>;
    type Writer = File;

    fn open_input(&mut self, file: &FileDescription) -> io::Result<Option<Vec<u8>>> {
        match fs::read(self.0.root.join(&file.name)) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn open_output(&mut self, file: &FileDescription) -> io::Result<File> {
        self.0.open_output(file)
    }

    fn open_recovery(&mut self, source: usize) -> io::Result<Vec<u8>> {
        fs::read(&self.0.volumes[source])
    }
}

#[test]
fn repair_reads_files_and_volumes_held_in_memory() {
    let w = world(&[0, 1, 2, 3, 4], 2);
    flip(&w, "a.bin", 5);
    flip(&w, "c.bin", 8192);
    fs::remove_file(w.path("d.bin")).unwrap();
    let plan = w.set.plan_repair(&w.report()).unwrap();
    let stats = w
        .set
        .repair(&plan, &mut InMemory(w.storage()), &RepairOptions::default())
        .unwrap();
    assert_eq!(stats.slices_repaired, 3);
    assert_restored(&w);
}

#[test]
fn a_volume_in_memory_cut_short_after_planning_is_an_io_error() {
    let w = world(&[0], 1);
    flip(&w, "a.bin", 100);
    let plan = w.set.plan_repair(&w.report()).unwrap();
    let volume = fs::read(&w.volumes[0]).unwrap();
    fs::write(&w.volumes[0], &volume[..volume.len() - 600]).unwrap();
    let err = w
        .set
        .repair(&plan, &mut InMemory(w.storage()), &RepairOptions::default())
        .unwrap_err();
    assert!(
        matches!(&err, RepairError::Io(e) if e.kind() == ErrorKind::UnexpectedEof),
        "{err:?}"
    );
}
