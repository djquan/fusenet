use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::Range;

use crc32fast::Hasher as Crc32;
use md5::{Digest, Md5};
use rayon::prelude::*;

use crate::error::RepairError;
use crate::gf;
use crate::gf::kernel::{Kernel, SPLIT_BLOCK};
use crate::plan::RepairPlan;
use crate::set::{FileDescription, RecoverySet};

/// Input slices read before their contribution is added to every recovery row. Each row is
/// loaded and stored once per batch, so more inputs per batch means less memory traffic per
/// multiply; fewer means a smaller buffer.
const BATCH: usize = 64;

/// Bytes of all rows' stripes the solve reads at once. They are the sources of every rebuilt
/// stripe, so they should fit in a core's L2.
const SOLVE_SOURCES: usize = 512 * 1024;

/// Fewest bytes of every row in a stripe of the solve, however many rows there are.
const SOLVE_STRIPE: usize = 1024;

/// Bytes of a row one task of a batch's sum takes when there are few rows: a multiple of the
/// layout's block.
const ADD_PIECE: usize = 8 * 1024;

/// Bytes of rows and batches a pass aims for. Every batch is added into every row, so the rows
/// should stay in the last-level cache rather than go to memory and back once per batch;
/// measured on the 724-slice repair of a 10 GB set, 6 MiB took a fifth less CPU than 16 MiB and
/// a third less than 48 MiB.
const WORKING_SET: usize = 6 * 1024 * 1024;

/// Bytes of each slice a pass handles at least, unless the memory limit or the slice is smaller.
/// Every pass works out every row's weights again, so very short passes spend more on that than
/// on the arithmetic.
const MIN_CHUNK: usize = 4096;

/// Where repair reads and writes. The engine implements this over its work directory; tests
/// implement it over temporary files.
///
/// Every method is called from the thread that called [`RecoverySet::repair`]. Repair holds one
/// writer or recovery volume at a time, dropped before the next is opened, and the readers of
/// the input files one batch of slices comes from, at most 64; the pool's threads read those
/// side by side.
pub trait RepairStorage {
    /// A reader over a file or a recovery volume.
    type Reader: ReadAt + Sync;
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

/// A file read at any offset through a shared handle, so that several threads read it at once.
pub trait ReadAt {
    /// Fills `buf` with the bytes from `offset` on.
    ///
    /// # Errors
    ///
    /// Any I/O error, and [`io::ErrorKind::UnexpectedEof`] if the file ends first.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;

    /// Hears that the `len` bytes from `offset` on will be read, a little at a time, over the
    /// passes to come, so that a reader over a disk can have them fetched in one go. Called only
    /// with [`RepairOptions::read_ahead`]. It does nothing by default.
    fn will_read(&self, offset: u64, len: u64) {
        let _ = (offset, len);
    }

    /// Hears that the passes are through with a stretch [`will_read`](Self::will_read) told of,
    /// and that another of the file is told of next. What the system cached of it is in the way
    /// of that one. It does nothing by default.
    fn has_read(&self, offset: u64, len: u64) {
        let _ = (offset, len);
    }
}

/// What readers are told of a slice before the first pass of a stretch.
#[derive(Clone, Copy)]
struct Stretch {
    /// Bytes before the pass's place in the slice that the last stretch read.
    behind: u64,
    /// Bytes from there on that this one reads.
    ahead: u64,
}

impl Stretch {
    /// Tells `reader` of the stretch at `at`, with `left` bytes of the slice from there on.
    fn tell<R: ReadAt>(self, reader: &R, at: u64, left: u64) {
        if self.behind > 0 {
            reader.has_read(at - self.behind, self.behind);
        }
        reader.will_read(at, self.ahead.min(left));
    }
}

impl ReadAt for [u8] {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let bytes = usize::try_from(offset)
            .ok()
            .and_then(|start| self.get(start..)?.get(..buf.len()))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(bytes);
        Ok(())
    }
}

impl ReadAt for Vec<u8> {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.as_slice().read_exact_at(buf, offset)
    }
}

impl ReadAt for File {
    #[cfg(unix)]
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buf, offset)
    }

    #[cfg(windows)]
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match self.seek_read(buf, offset) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => {
                    buf = &mut buf[read..];
                    offset += read as u64;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

/// How much memory repair may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepairOptions {
    /// Most bytes of each slice handled per pass. A pass reads this much of every input slice
    /// and of every recovery block used, and writes this much of every rebuilt slice. Repair
    /// takes less when the buffers for this much would outgrow a cache, which costs more time
    /// than the extra passes.
    pub chunk_size: usize,
    /// Upper bound on the bytes of working buffers. When rebuilding many slices at once, the
    /// pass shrinks below `chunk_size` to fit; it never goes below 4 bytes.
    pub memory_limit: usize,
    /// Bytes the system can cache of what the coming passes read, or 0 to say nothing ahead. A
    /// pass reads a few KiB of every slice of the set, which on a hard disk is a seek for each,
    /// so without this a repair of a set that is not in the cache seeks as many times as there
    /// are slices in every one of hundreds of passes. With it, the first of every so many passes
    /// tells each reader the stretch of each slice that those passes read
    /// ([`ReadAt::will_read`]), never more than this many bytes in all.
    pub read_ahead: u64,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self {
            chunk_size: 1024 * 1024,
            memory_limit: 256 * 1024 * 1024,
            read_ahead: 0,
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
    /// The kernel of the whole job: the rows and batches are in its layout.
    kernel: Kernel,
    /// Slices to rebuild, and so recovery blocks in use.
    m: usize,
    /// Bytes per slice handled in one pass, at most.
    chunk: usize,
    /// Bytes per slice that readers are told of at once: a multiple of `chunk`, or 0 for none.
    ahead: u64,
    /// Recovery volumes in use: the source and, for each block read from it, its row and offset.
    sources: Vec<(usize, Vec<(usize, u64)>)>,
    /// The exponent of each row.
    exponents: Vec<u64>,
    survivors: Vec<Survivors>,
    /// Row `t`: recovery block `t`, then with every surviving slice taken out; after the solve,
    /// lost slice `t`. In the kernel's layout until the solve is done.
    rows: Vec<u8>,
    /// Two batches: the pool adds one into the rows while the next is read into the other.
    batches: [Batch; 2],
    /// One stripe of every rebuilt row, while the solve still reads the rows it replaces.
    stripes: Vec<u8>,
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
        let read = survivors.iter().map(|s| s.slices.len()).sum::<usize>() + 2 * m;
        let passes = options.read_ahead / read as u64 / chunk as u64;

        Ok(Self {
            set,
            plan,
            kernel: Kernel::selected(),
            m,
            chunk,
            ahead: if passes > 1 { passes * chunk as u64 } else { 0 },
            sources: sources.into_iter().collect(),
            exponents: plan.blocks.iter().map(|b| u64::from(b.exponent)).collect(),
            survivors,
            rows: vec![0; m * chunk],
            batches: [Batch::new(chunk), Batch::new(chunk)],
            stripes: vec![0; m * solve_width(m).min(chunk)],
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
            self.tell_of_lost(storage, offset)?;
            self.read_recovery(storage, offset, len)?;
            self.layout(len, Kernel::split);
            self.take_out_survivors(storage, offset, len)?;
            self.solve(len);
            self.layout(len, Kernel::join);
            self.hash(len);
            self.write(storage, offset, len, stats)?;
            offset += len as u64;
        }
        self.check()
    }

    /// What the readers are told before the pass at `offset`, if it is the first of a stretch.
    fn stretch_at(&self, offset: u64) -> Option<Stretch> {
        (self.ahead > 0 && offset.is_multiple_of(self.ahead)).then_some(Stretch {
            behind: if offset > 0 { self.ahead } else { 0 },
            ahead: self.ahead,
        })
    }

    /// The lost slices are not read, but a write that ends within a page has the system read the
    /// rest of that page first, one seek for every slice it rebuilds in every pass.
    fn tell_of_lost<S: RepairStorage>(
        &self,
        storage: &mut S,
        offset: u64,
    ) -> Result<(), RepairError> {
        let Some(stretch) = self.stretch_at(offset) else {
            return Ok(());
        };
        let slice_size = self.set.slice_size;
        for output in self.plan.outputs.iter().filter(|o| !o.lost.is_empty()) {
            let file = &self.set.files[output.file];
            let Some(reader) = storage.open_input(file)? else {
                continue;
            };
            for lost in &self.plan.lost[output.lost.clone()] {
                let start = u64::from(lost.slice) * slice_size + offset;
                if let Some(in_file) = file.length.checked_sub(start) {
                    stretch.tell(&reader, start, in_file.min(slice_size - offset));
                }
            }
        }
        Ok(())
    }

    /// Row `t` becomes recovery block `t`'s bytes for this pass.
    fn read_recovery<S: RepairStorage>(
        &mut self,
        storage: &mut S,
        offset: u64,
        len: usize,
    ) -> Result<(), RepairError> {
        let stretch = self.stretch_at(offset);
        let left = self.set.slice_size - offset;
        for (source, blocks) in &self.sources {
            let reader = storage.open_recovery(*source)?;
            for &(_, block_offset) in blocks {
                if let Some(stretch) = stretch {
                    stretch.tell(&reader, block_offset + offset, left);
                }
            }
            for &(row, block_offset) in blocks {
                reader.read_exact_at(
                    &mut self.rows[row * len..(row + 1) * len],
                    block_offset + offset,
                )?;
            }
        }
        Ok(())
    }

    /// Puts every row in or out of the kernel's layout.
    fn layout(&mut self, len: usize, change: fn(Kernel, &mut [u8])) {
        let kernel = self.kernel;
        self.rows[..self.m * len]
            .par_chunks_mut(len)
            .for_each(|row| change(kernel, row));
    }

    /// Adds to every row the contribution of every surviving slice, which leaves the rows with
    /// only the lost slices in them: a block is the sum over all slices of `constant^exponent`
    /// times the slice, and adding a term a second time cancels it.
    ///
    /// Reading is sequential and on this thread, so it overlaps the arithmetic: while the pool
    /// adds batch `i`, this thread reads batch `i + 1` into the other buffer.
    fn take_out_survivors<S: RepairStorage>(
        &mut self,
        storage: &mut S,
        offset: u64,
        len: usize,
    ) -> Result<(), RepairError> {
        let mut feed = Feed {
            set: self.set,
            kernel: self.kernel,
            survivors: &self.survivors,
            next: (0, 0),
            readers: Vec::new(),
            offset,
            len,
            stretch: self.stretch_at(offset),
        };
        let [first, second] = &mut self.batches;
        let (mut current, mut next) = (first, second);
        feed.fill(storage, current)?;
        while current.count > 0 {
            let (rows, exponents, kernel) = (&mut self.rows, &self.exponents, self.kernel);
            let adding = &*current;
            rayon::in_place_scope(|scope| {
                scope.spawn(|_| add_batch(kernel, rows, adding, exponents, len));
                feed.fill(storage, next)
            })?;
            std::mem::swap(&mut current, &mut next);
        }
        Ok(())
    }

    /// Rebuilt row `k` is the sum over the rows of `inverse[k][t]` times row `t`. Every rebuilt
    /// stripe needs every row's stripe, so a stripe of all rebuilt rows is made in `stripes`
    /// and then copied over the rows. Stripes start at multiples of the layout's block, so each
    /// is in the kernel's layout on its own.
    fn solve(&mut self, len: usize) {
        let (m, kernel, inverse) = (self.m, self.kernel, &self.plan.inverse);
        let width = solve_width(m).min(len);
        let mut from = 0;
        while from < len {
            let w = width.min(len - from);
            let sources: Vec<&[u8]> = self.rows[..m * len]
                .chunks(len)
                .map(|row| &row[from..from + w])
                .collect();
            self.stripes[..m * w]
                .par_chunks_mut(w)
                .zip(inverse.par_chunks(m))
                .for_each(|(out, weights)| {
                    out.fill(0);
                    kernel.mul_acc_many(out, &sources, weights);
                });
            for (row, stripe) in self.rows[..m * len]
                .chunks_mut(len)
                .zip(self.stripes.chunks(w))
            {
                row[from..from + w].copy_from_slice(stripe);
            }
            from += w;
        }
    }

    /// Feeds the rebuilt bytes, padding included, to the slices' checksums.
    fn hash(&mut self, len: usize) {
        self.hashers
            .par_iter_mut()
            .zip(self.rows[..self.m * len].par_chunks(len))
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
                writer.write_all(&self.rows[k * len..k * len + real])?;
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

/// Up to `BATCH` surviving slices, `len` bytes of each for the pass, with their constants.
struct Batch {
    data: Vec<u8>,
    constants: [u16; BATCH],
    count: usize,
}

impl Batch {
    fn new(chunk: usize) -> Self {
        Self {
            data: vec![0; BATCH * chunk],
            constants: [0; BATCH],
            count: 0,
        }
    }
}

/// Reads the surviving slices of one pass in order, a batch at a time.
struct Feed<'a, R> {
    set: &'a RecoverySet,
    kernel: Kernel,
    survivors: &'a [Survivors],
    /// The survivor entry and the slice within it to read next.
    next: (usize, usize),
    /// The open files of the batch being filled, by survivor entry. The last one stays open for
    /// the next batch.
    readers: Vec<(usize, R)>,
    offset: u64,
    len: usize,
    /// What each reader is told of a slice before this pass reads it.
    stretch: Option<Stretch>,
}

impl<R: ReadAt + Sync> Feed<'_, R> {
    /// Fills `batch` with the next slices; `batch.count` is 0 once every slice was read.
    ///
    /// The files are opened on this thread and the slices read on the pool, each into its place
    /// in the batch and put in the kernel's layout there.
    fn fill<S: RepairStorage<Reader = R>>(
        &mut self,
        storage: &mut S,
        batch: &mut Batch,
    ) -> Result<(), RepairError> {
        let (len, slice_size) = (self.len, self.set.slice_size);
        let last = self.readers.pop();
        self.readers.clear();
        self.readers.extend(last);
        let mut reads = [(0, 0, 0); BATCH];
        batch.count = 0;
        while batch.count < BATCH {
            let Some(survivors) = self.survivors.get(self.next.0) else {
                break;
            };
            let Some(&(slice, constant)) = survivors.slices.get(self.next.1) else {
                self.next = (self.next.0 + 1, 0);
                continue;
            };
            let entry = self.next.0;
            self.next.1 += 1;
            let file = &self.set.files[survivors.file];
            let start = u64::from(slice) * slice_size + self.offset;
            let real =
                usize::try_from(file.length.saturating_sub(start)).map_or(len, |r| r.min(len));
            if real == 0 {
                continue;
            }
            if self.readers.last().is_none_or(|(open, _)| *open != entry) {
                let reader = storage
                    .open_input(file)?
                    .ok_or(RepairError::InputMissing(file.id))?;
                self.readers.push((entry, reader));
            }
            if let (Some(stretch), Some((_, reader))) = (self.stretch, self.readers.last()) {
                let left = (slice_size - self.offset).min(file.length - start);
                stretch.tell(reader, start, left);
            }
            reads[batch.count] = (self.readers.len() - 1, start, real);
            batch.constants[batch.count] = constant;
            batch.count += 1;
        }
        let (readers, kernel) = (&self.readers, self.kernel);
        batch.data[..batch.count * len]
            .par_chunks_mut(len)
            .zip(&reads[..batch.count])
            .try_for_each(|(into, &(reader, start, real))| {
                readers[reader].1.read_exact_at(&mut into[..real], start)?;
                into[real..].fill(0);
                kernel.split(into);
                Ok::<_, io::Error>(())
            })?;
        Ok(())
    }
}

/// How many bytes of each slice one pass handles: a multiple of the layout's block, so that
/// only the last pass has a tail outside it, or a multiple of 4 below that so that no word is
/// split.
///
/// A pass holds `lost` rows and `2 * BATCH` batch inputs of the chunk, and a solve stripe of up
/// to [`solve_width`] bytes of every row.
fn chunk_len(slice_size: u64, lost: usize, options: &RepairOptions) -> usize {
    let buffers = lost + 2 * BATCH;
    let stripe = solve_width(lost);
    let wanted = (WORKING_SET / buffers).max(MIN_CHUNK);
    let fit = if options.memory_limit / (buffers + lost) <= stripe {
        options.memory_limit / (buffers + lost)
    } else {
        (options.memory_limit - lost * stripe) / buffers
    };
    let slice = usize::try_from(slice_size).unwrap_or(usize::MAX);
    let chunk = options.chunk_size.min(wanted).min(fit).min(slice);
    if chunk >= SPLIT_BLOCK {
        chunk / SPLIT_BLOCK * SPLIT_BLOCK
    } else {
        (chunk & !3).max(4)
    }
}

/// Bytes of every row in one stripe of the solve: as many as keep the stripes of all `lost` rows
/// within `SOLVE_SOURCES`, a multiple of the layout's block. Each stripe is a round of the pool,
/// so a few rows are solved in a few wide stripes rather than in many narrow ones.
fn solve_width(lost: usize) -> usize {
    (SOLVE_SOURCES / lost.max(1) / SPLIT_BLOCK * SPLIT_BLOCK).max(SOLVE_STRIPE)
}

/// `row[t] += constant[i] ^ exponent[t] * input[i]` for the inputs of the batch, a row at a time
/// on each task, so the batch stays in the task's cache while its rows go by. With fewer rows
/// than twice the pool's threads, each row is cut into pieces the pool can share, so that 13
/// rows on 12 threads do not take two rounds of a whole row.
fn add_batch(kernel: Kernel, rows: &mut [u8], batch: &Batch, exponents: &[u64], len: usize) {
    let inputs: Vec<&[u8]> = batch.data.chunks(len).take(batch.count).collect();
    let whole_rows = exponents.len() >= 2 * rayon::current_num_threads() || len <= ADD_PIECE;
    rows[..exponents.len() * len]
        .par_chunks_mut(len)
        .zip(exponents)
        .for_each(|(row, &exponent)| {
            let mut weights = [0u16; BATCH];
            for (w, &c) in weights.iter_mut().zip(&batch.constants[..batch.count]) {
                *w = gf::pow(c, exponent);
            }
            let weights = &weights[..batch.count];
            if whole_rows {
                kernel.mul_acc_many(row, &inputs, weights);
                return;
            }
            row.par_chunks_mut(ADD_PIECE)
                .enumerate()
                .for_each(|(i, piece)| {
                    let from = i * ADD_PIECE;
                    let sources: Vec<&[u8]> = inputs.iter().map(|input| &input[from..]).collect();
                    kernel.mul_acc_many(piece, &sources, weights);
                });
        });
}
