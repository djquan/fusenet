use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;

use crc32fast::Hasher as Crc32;
use md5::{Digest, Md5};
use rayon::prelude::*;

use crate::error::RepairError;
use crate::gf;
use crate::gf::kernel::{self, MulTable};
use crate::plan::RepairPlan;
use crate::set::{FileDescription, RecoverySet};

/// Input slices read before their contribution is added to every recovery row. More inputs per
/// round means fewer rounds of parallel work; fewer means a smaller buffer.
const BATCH: usize = 16;

/// Bytes of a row one parallel task owns. The task's slice of the row stays in cache while it
/// runs through the whole batch.
const BLOCK: usize = 32 * 1024;

/// Where repair reads and writes. The engine implements this over its work directory; tests
/// implement it over temporary files.
///
/// Every method is called from the thread that called [`RecoverySet::repair`], one handle at a
/// time and dropped before the next is opened, so repair never holds more than one descriptor
/// however many files the set has.
pub trait RepairStorage {
    /// A reader over a file or a recovery volume.
    type Reader: Read + Seek;
    /// A writer over a file being repaired.
    type Writer: Write + Seek;

    /// The file as it is now, good slices and bad ones alike, or `None` if it does not exist.
    /// Repair only reads the slices the damage report calls good, from the start of the file up
    /// to `file.length`.
    ///
    /// # Errors
    ///
    /// Any I/O error; it ends the repair.
    fn open_input(&mut self, file: &FileDescription) -> io::Result<Option<Self::Reader>>;

    /// The file to write into, at its final length: created if it does not exist, zero-extended
    /// if it is short and cut if it has bytes past `file.length`, with the bytes below that
    /// length left as they are. Repair opens a file once for every pass over the slices, so
    /// this must be safe to repeat.
    ///
    /// # Errors
    ///
    /// Any I/O error; it ends the repair.
    fn open_output(&mut self, file: &FileDescription) -> io::Result<Self::Writer>;

    /// The file that holds recovery volume `source`, the index [`RecoveryBlock::source`] gives.
    ///
    /// [`RecoveryBlock::source`]: crate::RecoveryBlock::source
    ///
    /// # Errors
    ///
    /// Any I/O error; it ends the repair.
    fn open_recovery(&mut self, source: usize) -> io::Result<Self::Reader>;
}

/// How much memory repair may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepairOptions {
    /// Bytes of each slice handled per pass. A pass reads this much of every input slice and of
    /// every recovery block used, and writes this much of every rebuilt slice.
    pub chunk_size: usize,
    /// Upper bound on the bytes of working buffers. When rebuilding many slices at once, the
    /// pass shrinks below `chunk_size` to fit; it never goes below 4 bytes.
    pub memory_limit: usize,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self {
            chunk_size: 1024 * 1024,
            memory_limit: 256 * 1024 * 1024,
        }
    }
}

/// What a repair did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepairStats {
    /// Slices rebuilt.
    pub slices_repaired: u32,
    /// Bytes written into files, not counting zero padding of short last slices.
    pub bytes_written: u64,
    /// Files opened for writing.
    pub files_touched: u32,
}

impl RecoverySet {
    /// Rebuilds every lost slice of `plan` and writes it into its file in place.
    ///
    /// The slices are rebuilt in passes over the same byte range of every slice, so memory is
    /// `options.memory_limit` at most however large the files are. Within a pass the work is
    /// spread over the rayon pool; run `repair` inside the pool you want it on. Each rebuilt
    /// slice is hashed as it is produced and compared with the checksum the set records for it.
    ///
    /// Repair writes straight into the damaged files, so an error part way leaves them partly
    /// repaired. Running verification and planning again picks up from there. Even on success,
    /// verify the files again before trusting them.
    ///
    /// # Errors
    ///
    /// [`RepairError::PlanMismatch`] if `plan` is not a plan for this set,
    /// [`RepairError::InputMissing`] if a file with good slices cannot be opened,
    /// [`RepairError::ChecksumMismatch`] if a rebuilt slice fails its checksum (the recovery
    /// data or an input slice was wrong), and [`RepairError::Io`] for any failure of `storage`.
    pub fn repair<S: RepairStorage>(
        &self,
        plan: &RepairPlan,
        storage: &mut S,
        options: &RepairOptions,
    ) -> Result<RepairStats, RepairError> {
        self.check_plan(plan)?;
        for output in plan.outputs.iter().filter(|o| o.lost.is_empty()) {
            storage.open_output(&self.files[output.file])?;
        }
        let mut stats = RepairStats {
            slices_repaired: plan.blocks_needed(),
            bytes_written: 0,
            files_touched: plan.files_to_write(),
        };
        if !plan.lost.is_empty() {
            Job::new(self, plan, options)?.run(storage, &mut stats)?;
        }
        Ok(stats)
    }

    /// A plan is only ever made from a set with this id, so this guards against a plan made for
    /// a set whose packets differed (conflicting copies of one id) or a plan that was cut up.
    fn check_plan(&self, plan: &RepairPlan) -> Result<(), RepairError> {
        let mismatch = || RepairError::PlanMismatch {
            plan: plan.set,
            set: self.id,
        };
        let slices_ok = plan.lost.iter().all(|l| {
            self.files
                .get(l.file)
                .is_some_and(|f| (l.slice as usize) < f.slices.len())
        });
        let outputs_ok = plan
            .outputs
            .iter()
            .all(|o| o.file < self.files.len() && o.lost.end <= plan.lost.len());
        let m = plan.lost.len();
        if plan.set != self.id
            || !slices_ok
            || !outputs_ok
            || (m > 0 && (plan.blocks.len() != m || plan.inverse.len() != m * m))
        {
            return Err(mismatch());
        }
        Ok(())
    }
}

/// The surviving slices of one file, with their constants.
struct Survivors {
    file: usize,
    /// Slice index within the file and constant, ascending.
    slices: Vec<(u32, u16)>,
}

/// One repair in progress: the buffers shared by all passes.
struct Job<'a> {
    set: &'a RecoverySet,
    plan: &'a RepairPlan,
    /// Slices to rebuild, and so recovery blocks in use.
    m: usize,
    /// Bytes per slice handled in one pass, at most.
    chunk: usize,
    /// Recovery volumes in use: the source and, for each block read from it, its row and offset.
    sources: Vec<(usize, Vec<(usize, u64)>)>,
    /// The exponent of each row.
    exponents: Vec<u64>,
    survivors: Vec<Survivors>,
    /// Row `t`: recovery block `t`, then with every surviving slice taken out.
    rows: Vec<u8>,
    /// Row `k`: lost slice `k` as rebuilt from the rows.
    rebuilt: Vec<u8>,
    /// Up to `BATCH` input slices, each `len` bytes of the pass.
    batch: Vec<u8>,
    batch_constants: [u16; BATCH],
    hashers: Vec<(Md5, Crc32)>,
}

impl<'a> Job<'a> {
    fn new(
        set: &'a RecoverySet,
        plan: &'a RepairPlan,
        options: &RepairOptions,
    ) -> Result<Self, RepairError> {
        let m = plan.lost.len();
        let chunk = chunk_len(set.slice_size, m, options);

        let mut sources: BTreeMap<usize, Vec<(usize, u64)>> = BTreeMap::new();
        for (row, block) in plan.blocks.iter().enumerate() {
            sources
                .entry(block.source)
                .or_default()
                .push((row, block.offset));
        }

        let constants = set.input_constants()?;
        let mut lost_of: Vec<Range<usize>> = vec![0..0; set.files.len()];
        for output in &plan.outputs {
            lost_of[output.file] = output.lost.clone();
        }
        let mut survivors = Vec::new();
        let mut base = 0;
        for (index, file) in set.files.iter().enumerate() {
            let lost = &plan.lost[lost_of[index].clone()];
            let mut next = 0;
            let mut slices = Vec::new();
            for slice in 0..file.slices.len() {
                if lost.get(next).is_some_and(|l| l.slice as usize == slice) {
                    next += 1;
                } else {
                    let slice32 = u32::try_from(slice).unwrap_or(u32::MAX);
                    slices.push((slice32, constants[base + slice]));
                }
            }
            if !slices.is_empty() {
                survivors.push(Survivors {
                    file: index,
                    slices,
                });
            }
            base += file.slices.len();
        }

        Ok(Self {
            set,
            plan,
            m,
            chunk,
            sources: sources.into_iter().collect(),
            exponents: plan.blocks.iter().map(|b| u64::from(b.exponent)).collect(),
            survivors,
            rows: vec![0; m * chunk],
            rebuilt: vec![0; m * chunk],
            batch: vec![0; BATCH * chunk],
            batch_constants: [0; BATCH],
            hashers: (0..m).map(|_| (Md5::new(), Crc32::new())).collect(),
        })
    }

    fn run<S: RepairStorage>(
        mut self,
        storage: &mut S,
        stats: &mut RepairStats,
    ) -> Result<(), RepairError> {
        let slice_size = self.set.slice_size;
        let mut offset = 0u64;
        while offset < slice_size {
            let len =
                usize::try_from(slice_size - offset).map_or(self.chunk, |l| l.min(self.chunk));
            self.read_recovery(storage, offset, len)?;
            self.take_out_survivors(storage, offset, len)?;
            self.solve(len);
            self.hash(len);
            self.write(storage, offset, len, stats)?;
            offset += len as u64;
        }
        self.check()
    }

    /// Row `t` becomes recovery block `t`'s bytes for this pass.
    fn read_recovery<S: RepairStorage>(
        &mut self,
        storage: &mut S,
        offset: u64,
        len: usize,
    ) -> Result<(), RepairError> {
        for (source, blocks) in &self.sources {
            let mut reader = storage.open_recovery(*source)?;
            for &(row, block_offset) in blocks {
                reader.seek(SeekFrom::Start(block_offset + offset))?;
                reader.read_exact(&mut self.rows[row * len..(row + 1) * len])?;
            }
        }
        Ok(())
    }

    /// Adds to every row the contribution of every surviving slice, which leaves the rows with
    /// only the lost slices in them: a block is the sum over all slices of `constant^exponent`
    /// times the slice, and adding a term a second time cancels it.
    fn take_out_survivors<S: RepairStorage>(
        &mut self,
        storage: &mut S,
        offset: u64,
        len: usize,
    ) -> Result<(), RepairError> {
        let slice_size = self.set.slice_size;
        let mut filled = 0;
        for survivors in &self.survivors {
            let file = &self.set.files[survivors.file];
            let mut reader: Option<S::Reader> = None;
            for &(slice, constant) in &survivors.slices {
                let start = u64::from(slice) * slice_size + offset;
                let real =
                    usize::try_from(file.length.saturating_sub(start)).map_or(len, |r| r.min(len));
                if real == 0 {
                    continue;
                }
                let reader = match &mut reader {
                    Some(reader) => reader,
                    empty => empty.insert(
                        storage
                            .open_input(file)?
                            .ok_or(RepairError::InputMissing(file.id))?,
                    ),
                };
                let into = &mut self.batch[filled * len..(filled + 1) * len];
                reader.seek(SeekFrom::Start(start))?;
                reader.read_exact(&mut into[..real])?;
                into[real..].fill(0);
                self.batch_constants[filled] = constant;
                filled += 1;
                if filled == BATCH {
                    add_batch(
                        &mut self.rows,
                        &self.batch,
                        &self.batch_constants,
                        &self.exponents,
                        len,
                        filled,
                    );
                    filled = 0;
                }
            }
        }
        if filled > 0 {
            add_batch(
                &mut self.rows,
                &self.batch,
                &self.batch_constants,
                &self.exponents,
                len,
                filled,
            );
        }
        Ok(())
    }

    /// Rebuilt row `k` is the sum over the rows of `inverse[k][t]` times row `t`.
    fn solve(&mut self, len: usize) {
        let (m, inverse, rows) = (self.m, &self.plan.inverse, &self.rows);
        self.rebuilt[..m * len]
            .par_chunks_mut(len)
            .enumerate()
            .for_each(|(k, row)| {
                let weights: Vec<MulTable> = inverse[k * m..(k + 1) * m]
                    .iter()
                    .map(|&w| MulTable::new(w))
                    .collect();
                row.par_chunks_mut(BLOCK).enumerate().for_each(|(b, dst)| {
                    dst.fill(0);
                    let from = b * BLOCK;
                    for (t, weight) in weights.iter().enumerate() {
                        let src = &rows[t * len + from..t * len + from + dst.len()];
                        kernel::mul_acc(dst, src, weight);
                    }
                });
            });
    }

    /// Feeds the rebuilt bytes, padding included, to the slices' checksums.
    fn hash(&mut self, len: usize) {
        self.hashers
            .par_iter_mut()
            .zip(self.rebuilt[..self.m * len].par_chunks(len))
            .for_each(|((md5, crc), row)| {
                md5.update(row);
                crc.update(row);
            });
    }

    fn write<S: RepairStorage>(
        &self,
        storage: &mut S,
        offset: u64,
        len: usize,
        stats: &mut RepairStats,
    ) -> Result<(), RepairError> {
        let slice_size = self.set.slice_size;
        for output in self.plan.outputs.iter().filter(|o| !o.lost.is_empty()) {
            let file = &self.set.files[output.file];
            let mut writer = storage.open_output(file)?;
            for k in output.lost.clone() {
                let start = u64::from(self.plan.lost[k].slice) * slice_size + offset;
                let real =
                    usize::try_from(file.length.saturating_sub(start)).map_or(len, |r| r.min(len));
                if real == 0 {
                    continue;
                }
                writer.seek(SeekFrom::Start(start))?;
                writer.write_all(&self.rebuilt[k * len..k * len + real])?;
                stats.bytes_written += real as u64;
            }
        }
        Ok(())
    }

    /// Every rebuilt slice must hash to what the set recorded for it.
    fn check(self) -> Result<(), RepairError> {
        for (lost, (md5, crc)) in self.plan.lost.iter().zip(self.hashers) {
            let file = &self.set.files[lost.file];
            let want = file.slices[lost.slice as usize];
            let md5: [u8; 16] = md5.finalize().into();
            if md5 != want.md5 || crc.finalize() != want.crc32 {
                return Err(RepairError::ChecksumMismatch {
                    file: file.id,
                    slice: lost.slice,
                });
            }
        }
        Ok(())
    }
}

/// How many bytes of each slice one pass handles, a multiple of 4 so that no word is split.
fn chunk_len(slice_size: u64, lost: usize, options: &RepairOptions) -> usize {
    let buffers = 2 * lost + BATCH;
    let fit = options.memory_limit / buffers;
    let slice = usize::try_from(slice_size).unwrap_or(usize::MAX);
    (options.chunk_size.min(fit).min(slice) & !3).max(4)
}

/// `row[t] += constant[i] ^ exponent[t] * input[i]` for the first `count` inputs of the batch,
/// every row on its own tasks.
fn add_batch(
    rows: &mut [u8],
    batch: &[u8],
    constants: &[u16; BATCH],
    exponents: &[u64],
    len: usize,
    count: usize,
) {
    rows[..exponents.len() * len]
        .par_chunks_mut(len)
        .zip(exponents)
        .for_each(|(row, &exponent)| {
            let weights: Vec<MulTable> = constants[..count]
                .iter()
                .map(|&c| MulTable::new(gf::pow(c, exponent)))
                .collect();
            row.par_chunks_mut(BLOCK).enumerate().for_each(|(b, dst)| {
                let from = b * BLOCK;
                for (input, weight) in weights.iter().enumerate() {
                    let src = &batch[input * len + from..input * len + from + dst.len()];
                    kernel::mul_acc(dst, src, weight);
                }
            });
        });
}
