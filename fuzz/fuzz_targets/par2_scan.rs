#![no_main]

use std::io::{self, Cursor};

use fusenet_par2::{
    DamageReport, FileDescription, FileState, Kept, ReadAt, RecoverySet, RepairOptions,
    RepairStorage, scan, scan_keeping,
};
use libfuzzer_sys::fuzz_target;
use md5::{Digest, Md5};

const MAGIC: &[u8; 8] = b"PAR2\0PKT";

/// Bytes whose reader checks that what it is told of is inside them.
struct Told(Vec<u8>);

impl ReadAt for Told {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.0[..].read_exact_at(buf, offset)
    }

    fn will_read(&self, offset: u64, len: u64) {
        assert!(
            offset
                .checked_add(len)
                .is_some_and(|end| end <= self.0.len() as u64)
        );
    }

    fn has_read(&self, offset: u64, len: u64) {
        assert!(
            offset
                .checked_add(len)
                .is_some_and(|end| end <= self.0.len() as u64)
        );
    }
}

/// Input files that read as zeros, and the fuzz input as the one recovery volume.
struct Zeros<'a>(&'a [u8]);

impl RepairStorage for Zeros<'_> {
    type Reader = Told;
    type Writer = Cursor<Vec<u8>>;

    fn open_input(&mut self, file: &FileDescription) -> io::Result<Option<Self::Reader>> {
        let length = usize::try_from(file.length).unwrap_or(0);
        Ok(Some(Told(vec![0; length])))
    }

    fn open_output(&mut self, file: &FileDescription) -> io::Result<Self::Writer> {
        let length = usize::try_from(file.length).unwrap_or(0);
        Ok(Cursor::new(vec![0; length]))
    }

    fn open_recovery(&mut self, _source: usize) -> io::Result<Self::Reader> {
        Ok(Told(self.0.to_vec()))
    }
}

/// Plans and runs repairs of the first few slices, or of every slice of a small set, as if they
/// were lost. The recovery data is whatever the input holds, so the rebuilt slices rarely match
/// their checksums; the invariants are that nothing panics and a plan agrees with its report.
fn exercise_repair(set: &RecoverySet, data: &[u8]) {
    let mut first_slices = 0u32;
    let few: Vec<_> = set
        .files
        .iter()
        .map(|f| {
            let take = f.slices.len().min(3 - first_slices as usize);
            first_slices += take as u32;
            let bad_slices = (0..take as u32).collect();
            (
                f.id,
                FileState::Damaged {
                    bad_slices,
                    oversize: false,
                },
            )
        })
        .collect();
    let all: Vec<_> = set
        .files
        .iter()
        .map(|f| (f.id, FileState::Missing))
        .collect();
    let reports = [
        DamageReport {
            files: few,
            blocks_needed: first_slices,
            blocks_available: 0,
        },
        DamageReport {
            files: all,
            blocks_needed: set.total_slices(),
            blocks_available: 0,
        },
    ];
    let small =
        set.slice_size <= 1 << 16 && set.files.iter().map(|f| f.length).sum::<u64>() <= 1 << 20;
    for report in &reports {
        if report.blocks_needed > 8 {
            continue;
        }
        let Ok(plan) = set.plan_repair(report) else {
            continue;
        };
        assert_eq!(plan.blocks_needed(), report.blocks_needed);
        assert_eq!(plan.blocks_used().len() as u32, plan.blocks_needed());
        assert!(plan.blocks_used().iter().all(|b| b.exponent < 65535));
        assert!(
            plan.blocks_used()
                .windows(2)
                .all(|w| w[0].exponent < w[1].exponent)
        );
        if small {
            let options = RepairOptions {
                chunk_size: 1000,
                memory_limit: 1 << 20,
                read_ahead: match data.len() % 4 {
                    0 => 0,
                    1 => u64::MAX,
                    _ => (data.len() as u64 % 97) * 1000,
                },
            };
            if let Ok(stats) = set.repair(&plan, &mut Zeros(data), &options) {
                assert_eq!(stats.slices_repaired, plan.blocks_needed());
            }
        }
    }
}

/// Scans, merges and verifies `data`, checking the invariants the engine relies on.
fn exercise(data: &[u8]) {
    let Ok(scan) = scan(&mut Cursor::new(data)) else {
        return;
    };
    assert!(scan.corrupt_packets as usize <= data.len());
    // Two files that share what they keep describe the set that they describe on their own.
    let cut = data.len() / 2;
    for (one, two) in [(data, data), data.split_at(cut)] {
        let kept = Kept::default();
        let shared = [one, two].map(|file| scan_keeping(&mut Cursor::new(file), &kept).unwrap());
        let alone = [one, two].map(|file| fusenet_par2::scan(&mut Cursor::new(file)).unwrap());
        let (shared, alone) = (
            RecoverySet::from_scans(shared),
            RecoverySet::from_scans(alone),
        );
        let said = |set: Result<RecoverySet, fusenet_par2::Par2Error>| {
            set.map(|s| {
                format!(
                    "{:?} {} {:?} {:?} {:?}",
                    s.id, s.slice_size, s.files, s.recovery_blocks, s.creator
                )
            })
            .map_err(|error| format!("{error:?}"))
        };
        assert_eq!(said(shared), said(alone));
    }
    // Twice, so the merge path that dedupes repeated packets runs on every input.
    let Ok(set) = RecoverySet::from_scans([scan.clone(), scan]) else {
        return;
    };
    assert!(set.slice_size >= 4 && set.slice_size.is_multiple_of(4));
    for file in &set.files {
        assert_eq!(
            file.slices.len() as u64,
            file.length.div_ceil(set.slice_size)
        );
        assert_eq!(set.file(file.id).map(|f| f.id), Some(file.id));
        let candidates = set.candidates(file.hash_16k, file.length).count();
        assert!(candidates >= 1);
        assert_eq!(
            set.identify(file.hash_16k, file.length).is_some(),
            candidates == 1
        );
    }
    for block in &set.recovery_blocks {
        assert_eq!(block.source, 0);
        assert!(block.offset + set.slice_size <= data.len() as u64);
    }
    for file in set.files.iter().take(4) {
        let _ = set.verify_file(file.id, Cursor::new(data));
    }
    exercise_repair(&set, data);
}

/// Recomputes the MD5 of every packet that is framed well enough to find, so mutated inputs get
/// past the checksum and reach the body parsers.
fn fix_hashes(buf: &mut [u8]) {
    let mut pos = 0;
    while let Some(found) = buf[pos..].windows(MAGIC.len()).position(|w| w == MAGIC) {
        let start = pos + found;
        pos = start + 1;
        let Some(header) = buf.get(start..start + 64) else {
            return;
        };
        let length = u64::from_le_bytes(header[8..16].try_into().unwrap_or([0; 8]));
        let Ok(length) = usize::try_from(length) else {
            continue;
        };
        if length < 64 || !length.is_multiple_of(4) || length > buf.len() - start {
            continue;
        }
        let digest = Md5::digest(&buf[start + 32..start + length]);
        buf[start + 16..start + 32].copy_from_slice(&digest);
        pos = start + length;
    }
}

fuzz_target!(|data: &[u8]| {
    exercise(data);
    let mut fixed = data.to_vec();
    fix_hashes(&mut fixed);
    if fixed != data {
        exercise(&fixed);
    }
});
