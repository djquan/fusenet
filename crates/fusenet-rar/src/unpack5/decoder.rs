//! The RAR 5.0 block decoder: block headers, Huffman tables, the window's side of the LZ
//! commands, and filter scheduling.
//!
//! The calling thread reads blocks a few ahead with their tables, and hands each but the first
//! to [`helpers`](super::helpers), which turn its bits into commands. It applies the commands
//! to the window in block order, so the output, and the first error, are what a decoder that
//! did everything in turn would give.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::thread;

use super::bits::{BitReader, PAD};
use super::filters::{self, Filter, Kind};
use super::helpers::{self, Helpers};
use super::huffman::Table;
use super::symbols::{self, Batch, Command, End, Tables};
use super::window::Window;
use crate::error::{CorruptReason, RarError};

/// Alphabet sizes: code lengths, literals and lengths, distance slots, low distance bits, and
/// lengths of repeated distances.
const BC: usize = 20;
const NC: usize = 306;
const LDC: usize = 16;
const RC: usize = 44;
/// Distance slots. A distance needs at most 32 bits, which 64 slots cover; entries of algorithm
/// version 1 (RAR 7.0 and newer, which writes it for dictionaries above 4 GiB) have 16 more
/// for the distances beyond that.
const DC: usize = 64;
const DC_EXTENDED: usize = 80;
const MAX_TABLE_LEN: usize = NC + DC_EXTENDED + LDC + RC;

/// The smallest window RAR decodes with, whatever dictionary the header declares: `unrar`
/// reaches back and accepts filter ranges up to 256 KiB even in a 128 KiB archive.
const MIN_WINDOW: usize = 256 * 1024;
const MAX_FILTER_LEN: usize = 0x40_0000;
const MAX_PENDING_FILTERS: usize = 8192;
/// Decoded bytes are written out in pieces of at most this size, so the window never holds
/// more than that much unwritten data.
const MAX_FLUSH: u64 = 1 << 20;
/// Blocks read ahead of the one being applied: one for each helper to decode and one more each
/// to start on. Fewer when they are long, so that hostile 16 MiB blocks cannot pile up.
const BLOCKS_AHEAD: usize = 2 * helpers::HELPERS;
const BYTES_AHEAD: usize = 4 << 20;

fn corrupt(reason: CorruptReason) -> RarError {
    RarError::Corrupt { volume: 0, reason }
}

/// How many filters of each kind, how many blocks without tables, and how many blocks decoded
/// on a helper thread a decoder has met. Corpus tests use it to prove that the fixtures
/// exercise what their names promise.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Coverage {
    pub(crate) delta: u64,
    pub(crate) x86: u64,
    pub(crate) x86_with_jumps: u64,
    pub(crate) arm: u64,
    pub(crate) blocks_without_tables: u64,
    pub(crate) blocks_on_helpers: u64,
}

#[cfg(test)]
impl Coverage {
    pub(crate) fn add(&mut self, other: Self) {
        self.delta += other.delta;
        self.x86 += other.x86;
        self.x86_with_jumps += other.x86_with_jumps;
        self.arm += other.arm;
        self.blocks_without_tables += other.blocks_without_tables;
        self.blocks_on_helpers += other.blocks_on_helpers;
    }
}

/// A RAR 5.0 decompressor for one archive, or one solid chain of entries.
pub(crate) struct Unpack5 {
    limit: usize,
    /// Number of distance slots.
    distance_slots: usize,
    window: Window,
    code_lengths: Table,
    /// The tables of the last block that had them; `None` until one has.
    tables: Option<Arc<Tables>>,
    dist_cache: [u64; 4],
    last_len: usize,
    filters: VecDeque<Filter>,
    /// The batch that blocks decoded on the calling thread go through.
    batch: Batch,
    filter_data: Vec<u8>,
    filter_scratch: Vec<u8>,
    #[cfg(test)]
    pub(crate) coverage: Coverage,
}

/// Progress through the entry being decoded. Positions are offsets from the entry's start.
struct Run {
    size: u64,
    /// Bytes decoded into the window.
    produced: u64,
    /// Bytes written out.
    flushed: u64,
    /// The window position of the entry's first byte.
    base: u64,
    /// The position at which a filter may be complete or enough data is waiting to be written.
    next_event: u64,
    flush_at: u64,
    last_filter_end: u64,
}

struct BlockHeader {
    size: usize,
    bit_size: u8,
    tables: bool,
    last: bool,
}

/// What reading the packed stream gave, in stream order.
enum Ahead {
    /// A block to decode on the calling thread.
    Here {
        bits: BitReader,
        tables: Arc<Tables>,
        last: bool,
    },
    /// A block a helper decodes, and where its batches come.
    Helper {
        batches: Receiver<Batch>,
        last: bool,
    },
    /// The stream ended where a block header would start.
    End,
    /// Reading failed. It is reported only if nothing before it fails.
    Failed(RarError),
}

impl Unpack5 {
    /// A decoder for entries whose dictionary is `dictionary_size` bytes and whose algorithm
    /// version is `version` (0 or 1). Nothing is allocated until an entry is unpacked, and
    /// then only as much as the entry needs.
    pub(crate) fn new(dictionary_size: u64, version: u8) -> Self {
        let limit = usize::try_from(dictionary_size)
            .unwrap_or(usize::MAX)
            .max(MIN_WINDOW);
        Self {
            limit,
            distance_slots: if version >= 1 { DC_EXTENDED } else { DC },
            window: Window::new(limit),
            code_lengths: Table::new(),
            tables: None,
            dist_cache: [0; 4],
            last_len: 0,
            filters: VecDeque::new(),
            batch: Batch::default(),
            filter_data: Vec::new(),
            filter_scratch: Vec::new(),
            #[cfg(test)]
            coverage: Coverage::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn window_allocated(&self) -> usize {
        self.window.allocated()
    }

    /// What the decoder has met since the last call.
    #[cfg(test)]
    pub(crate) fn take_coverage(&mut self) -> Coverage {
        std::mem::take(&mut self.coverage)
    }

    /// Decodes one entry, writing exactly `unpacked_size` bytes to `out`.
    ///
    /// `packed` yields the entry's packed bytes, which are read up to the block marked last;
    /// anything after it is ignored. Blocks are read a few ahead of the one being written, and
    /// an entry of more than one block is decoded on [`helpers::HELPERS`] threads besides the
    /// calling one, which end before this returns.
    /// With `solid` false the window, tables and repeat state are reset first; with it true
    /// they continue from the previous entry. A failed call leaves the decoder unusable for
    /// further solid entries.
    ///
    /// Corruption is reported as [`RarError::Corrupt`] with volume 0: the decoder reads a
    /// byte stream and cannot tell which volume the bad bytes came from.
    pub(crate) fn unpack(
        &mut self,
        packed: &mut dyn Read,
        unpacked_size: u64,
        solid: bool,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        if !solid {
            self.reset();
        }
        self.filters.clear();
        if unpacked_size == 0 {
            return Ok(());
        }
        self.window
            .reserve(unpacked_size)
            .map_err(|_| RarError::Io(io::ErrorKind::OutOfMemory.into()))?;
        let mut run = Run {
            size: unpacked_size,
            produced: 0,
            flushed: 0,
            base: self.window.total(),
            next_event: 0,
            flush_at: (self.limit as u64 / 2).min(MAX_FLUSH),
            last_filter_end: 0,
        };
        self.schedule(&mut run);
        let (jobs, shared) = helpers::queue();
        thread::scope(|scope| {
            let mut helpers = Helpers::new(scope, &shared, jobs);
            self.decode_blocks(packed, &mut run, out, &mut helpers)
        })?;
        if run.produced != run.size {
            return Err(corrupt(CorruptReason::OutputShort));
        }
        self.service(&mut run, out)?;
        if !self.filters.is_empty() || run.flushed != run.size {
            return Err(corrupt(CorruptReason::BadFilter));
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.window.reset();
        self.tables = None;
        self.dist_cache = [0; 4];
        self.last_len = 0;
    }

    /// Reads and applies blocks up to the one marked last, or to the end of the stream.
    ///
    /// The blocks run to the one marked last, even when the data is complete before it: rar
    /// ends a file with a block that only carries the tables the next solid entry's first
    /// block, which has none of its own, will use.
    fn decode_blocks(
        &mut self,
        packed: &mut dyn Read,
        run: &mut Run,
        out: &mut dyn Write,
        helpers: &mut Helpers<'_, '_>,
    ) -> Result<(), RarError> {
        let mut ahead: VecDeque<(Ahead, usize)> = VecDeque::new();
        let mut bytes_ahead = 0;
        let mut reading = true;
        loop {
            while reading
                && (ahead.is_empty() || (ahead.len() < BLOCKS_AHEAD && bytes_ahead < BYTES_AHEAD))
            {
                let (block, size) = self.read_ahead(packed, ahead.is_empty(), helpers);
                reading = matches!(
                    block,
                    Ahead::Here { last: false, .. } | Ahead::Helper { last: false, .. }
                );
                bytes_ahead += size;
                ahead.push_back((block, size));
            }
            let Some((block, size)) = ahead.pop_front() else {
                return Ok(());
            };
            bytes_ahead -= size;
            let last = match block {
                Ahead::Here {
                    mut bits,
                    tables,
                    last,
                } => {
                    let mut batch = std::mem::take(&mut self.batch);
                    let applied = loop {
                        symbols::decode(&mut bits, &tables, &mut batch);
                        match self.apply(&batch, run, out) {
                            Ok(false) => {}
                            done => break done,
                        }
                    };
                    self.batch = batch;
                    applied?;
                    last
                }
                Ahead::Helper { batches, last } => {
                    loop {
                        // A helper drops a block's channel before its last batch only if it
                        // panicked, which the scope raises again when it ends.
                        let batch = batches.recv().map_err(|_| {
                            RarError::Io(io::Error::other("a decoder thread failed"))
                        })?;
                        let applied = self.apply(&batch, run, out);
                        helpers.recycle(batch);
                        if applied? {
                            break;
                        }
                    }
                    last
                }
                // A stream that ends where a block header would start is whole only if the
                // data is.
                Ahead::End if run.produced == run.size => return Ok(()),
                Ahead::End => return Err(corrupt(CorruptReason::BlockTruncated)),
                Ahead::Failed(error) => return Err(error),
            };
            if last {
                return Ok(());
            }
        }
    }

    /// Reads the next block and its tables, and hands the block to a helper unless `here`.
    /// Returns it with its packed size.
    fn read_ahead(
        &mut self,
        packed: &mut dyn Read,
        here: bool,
        helpers: &mut Helpers<'_, '_>,
    ) -> (Ahead, usize) {
        let header = match read_header(packed) {
            Ok(Some(header)) => header,
            Ok(None) => return (Ahead::End, 0),
            Err(error) => return (Ahead::Failed(error), 0),
        };
        let mut bits = match read_block(packed, &header) {
            Ok(bits) => bits,
            Err(error) => return (Ahead::Failed(error), 0),
        };
        if header.tables {
            if let Err(error) = self.read_tables(&mut bits) {
                return (Ahead::Failed(error), 0);
            }
        } else {
            #[cfg(test)]
            {
                self.coverage.blocks_without_tables += u64::from(self.tables.is_some());
            }
        }
        let Some(tables) = self.tables.clone() else {
            return (Ahead::Failed(corrupt(CorruptReason::MissingTables)), 0);
        };
        let last = header.last;
        if here {
            return (Ahead::Here { bits, tables, last }, header.size);
        }
        match helpers.decode(bits, tables) {
            Ok(batches) => {
                #[cfg(test)]
                {
                    self.coverage.blocks_on_helpers += 1;
                }
                (Ahead::Helper { batches, last }, header.size)
            }
            Err((bits, tables)) => (Ahead::Here { bits, tables, last }, header.size),
        }
    }

    /// Applies a batch to the window, writing out what can be written on the way. True once
    /// the block is done.
    ///
    /// The window is serviced before each symbol that finds an event due, as a decoder that
    /// took one symbol at a time would, so the same bytes reach the same filters.
    fn apply(
        &mut self,
        batch: &Batch,
        run: &mut Run,
        out: &mut dyn Write,
    ) -> Result<bool, RarError> {
        let mut literals = &batch.literals[..];
        for op in &batch.ops {
            let len = op.literals as usize;
            self.put_literals(literals, len, run, out)?;
            literals = &literals[len..];
            if !matches!(op.command, Command::None) {
                if run.produced >= run.next_event {
                    self.service(run, out)?;
                }
                self.command(op.command, run)?;
            }
        }
        match batch.end {
            None => Ok(false),
            Some(End::Block) => Ok(true),
            Some(End::Corrupt(reason)) => {
                if run.produced >= run.next_event {
                    self.service(run, out)?;
                }
                Err(corrupt(reason))
            }
            Some(End::Overran) => Err(corrupt(CorruptReason::BlockTruncated)),
        }
    }

    /// Puts the first `len` bytes of `literals`, which holds [`symbols::LITERALS_PAD`] more.
    fn put_literals(
        &mut self,
        mut literals: &[u8],
        mut len: usize,
        run: &mut Run,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        while len > 0 {
            if run.produced >= run.next_event {
                self.service(run, out)?;
            }
            if run.produced >= run.size {
                return Err(corrupt(CorruptReason::OutputOverrun));
            }
            let room = (run.next_event - run.produced).min(run.size - run.produced);
            let now = len.min(room as usize);
            self.window.put(literals, now);
            run.produced += now as u64;
            literals = &literals[now..];
            len -= now;
        }
        Ok(())
    }

    fn command(&mut self, command: Command, run: &mut Run) -> Result<(), RarError> {
        match command {
            Command::None => Ok(()),
            Command::Filter { offset, len, kind } => self.add_filter(offset, len, kind, run),
            Command::RepeatLast => {
                if self.last_len != 0 {
                    self.copy(self.last_len, self.dist_cache[0], run)?;
                }
                Ok(())
            }
            Command::RepeatCached { index, len } => {
                let index = usize::from(index);
                let dist = self.dist_cache[index];
                self.dist_cache.copy_within(0..index, 1);
                self.dist_cache[0] = dist;
                self.last_len = len as usize;
                self.copy(len as usize, dist, run)
            }
            Command::Match { len, dist } => {
                self.dist_cache.copy_within(0..3, 1);
                self.dist_cache[0] = dist;
                self.last_len = len as usize;
                self.copy(len as usize, dist, run)
            }
        }
    }

    fn copy(&mut self, len: usize, dist: u64, run: &mut Run) -> Result<(), RarError> {
        if len as u64 > run.size - run.produced {
            return Err(corrupt(CorruptReason::OutputOverrun));
        }
        if dist == 0 || dist > self.window.max_distance() as u64 {
            return Err(corrupt(CorruptReason::BackReference));
        }
        self.window.copy_match(dist as usize, len);
        run.produced += len as u64;
        Ok(())
    }

    fn add_filter(
        &mut self,
        offset: u32,
        len: u32,
        kind: Kind,
        run: &mut Run,
    ) -> Result<(), RarError> {
        let len = len as usize;
        let start = run.produced + u64::from(offset);
        let end = start + len as u64;
        // A range must lie inside the entry, after the previous filter, and be shorter than the
        // window so it can wait there until it is complete.
        let acceptable = len <= MAX_FILTER_LEN
            && len < self.limit
            && start >= run.last_filter_end
            && end <= run.size
            && self.filters.len() < MAX_PENDING_FILTERS;
        if !acceptable {
            return Err(corrupt(CorruptReason::BadFilter));
        }
        run.last_filter_end = end;
        self.filters.push_back(Filter { kind, start, len });
        self.schedule(run);
        Ok(())
    }

    /// Writes out what can be written: all decoded data up to the first waiting filter, and
    /// every filter whose range is complete.
    fn service(&mut self, run: &mut Run, out: &mut dyn Write) -> Result<(), RarError> {
        while let Some(&filter) = self.filters.front() {
            if run.produced < filter.start + filter.len as u64 {
                break;
            }
            self.flush_to(run, filter.start, out)?;
            self.filter_data.clear();
            self.window
                .read_into(run.base + filter.start, filter.len, &mut self.filter_data);
            filters::apply(
                filter.kind,
                filter.start,
                &mut self.filter_data,
                &mut self.filter_scratch,
            );
            out.write_all(&self.filter_data)?;
            run.flushed = filter.start + filter.len as u64;
            #[cfg(test)]
            match filter.kind {
                Kind::Delta { .. } => self.coverage.delta += 1,
                Kind::X86 => self.coverage.x86 += 1,
                Kind::X86WithJumps => self.coverage.x86_with_jumps += 1,
                Kind::Arm => self.coverage.arm += 1,
            }
            self.filters.pop_front();
        }
        let upto = self
            .filters
            .front()
            .map_or(run.produced, |f| f.start.min(run.produced));
        self.flush_to(run, upto, out)?;
        self.schedule(run);
        Ok(())
    }

    fn flush_to(&mut self, run: &mut Run, upto: u64, out: &mut dyn Write) -> Result<(), RarError> {
        if upto > run.flushed {
            self.window
                .write_to(run.base + run.flushed, (upto - run.flushed) as usize, out)?;
            run.flushed = upto;
        }
        Ok(())
    }

    /// Decides when the decode loop has to call [`service`](Self::service) next.
    fn schedule(&self, run: &mut Run) {
        let flush = run.flushed + run.flush_at;
        run.next_event = match self.filters.front() {
            // Data after the filter's start cannot be written yet, so the next thing that can
            // happen is the filter completing.
            Some(f) if run.flushed >= f.start => f.start + f.len as u64,
            Some(f) => (f.start + f.len as u64).min(flush),
            None => flush,
        };
    }

    /// Reads the tables at the start of a block. Until they are whole and valid the decoder
    /// has none.
    fn read_tables(&mut self, bits: &mut BitReader) -> Result<(), RarError> {
        let previous = self.tables.take();
        let truncated = |bits: &BitReader| {
            bits.overran()
                .then(|| corrupt(CorruptReason::BlockTruncated))
        };

        // The code lengths of the code-length alphabet come as nibbles, with zero runs.
        let mut lengths = [0u8; BC];
        let mut i = 0;
        while i < BC {
            let value = bits.read(4) as u8;
            if value != 15 {
                lengths[i] = value;
                i += 1;
            } else {
                let count = bits.read(4) as usize;
                if count == 0 {
                    lengths[i] = 15;
                    i += 1;
                } else {
                    i = (i + count + 2).min(BC);
                }
            }
            if let Some(e) = truncated(bits) {
                return Err(e);
            }
        }
        if !self.code_lengths.build(&lengths) {
            return Err(corrupt(CorruptReason::HuffmanTable));
        }

        let table_len = NC + self.distance_slots + LDC + RC;
        let mut lengths = [0u8; MAX_TABLE_LEN];
        let mut i = 0;
        while i < table_len {
            let code = self
                .code_lengths
                .decode(bits)
                .ok_or_else(|| corrupt(CorruptReason::HuffmanTable))?;
            match code {
                0..=15 => {
                    lengths[i] = code as u8;
                    i += 1;
                }
                _ => {
                    let count = if code & 1 == 0 {
                        3 + bits.read(3)
                    } else {
                        11 + bits.read(7)
                    } as usize;
                    let end = (i + count).min(table_len);
                    if code < 18 {
                        // Repeat the previous length.
                        let Some(previous) = i.checked_sub(1).map(|p| lengths[p]) else {
                            return Err(corrupt(CorruptReason::HuffmanTable));
                        };
                        lengths[i..end].fill(previous);
                    }
                    i = end;
                }
            }
            if let Some(e) = truncated(bits) {
                return Err(e);
            }
        }

        let (literals, rest) = lengths[..table_len].split_at(NC);
        let (distances, rest) = rest.split_at(self.distance_slots);
        let (low_distances, repeats) = rest.split_at(LDC);
        // Helpers may still be decoding with the previous tables; those are reused only if not.
        let mut tables = previous
            .and_then(Arc::into_inner)
            .unwrap_or_else(Tables::new);
        let built = tables.literals.build(literals)
            && tables.distances.build(distances)
            && tables.low_distances.build(low_distances)
            && tables.repeats.build(repeats);
        if !built {
            return Err(corrupt(CorruptReason::HuffmanTable));
        }
        self.tables = Some(Arc::new(tables));
        Ok(())
    }
}

/// Reads the two-byte block header and its size field. `None` when the stream ends before the
/// first byte of a header, which is how a stream looks that omits the block marked last.
fn read_header(packed: &mut dyn Read) -> Result<Option<BlockHeader>, RarError> {
    let mut head = [0u8; 2];
    if packed.read(&mut head[..1])? == 0 {
        return Ok(None);
    }
    read_exact(packed, &mut head[1..])?;
    let [flags, checksum] = head;
    let size_bytes = usize::from((flags >> 3) & 7) + 1;
    if size_bytes > 3 {
        return Err(corrupt(CorruptReason::BlockHeader));
    }
    let mut raw = [0u8; 3];
    read_exact(packed, &mut raw[..size_bytes])?;
    if 0x5A ^ flags ^ raw[0] ^ raw[1] ^ raw[2] != checksum {
        return Err(corrupt(CorruptReason::BlockHeader));
    }
    Ok(Some(BlockHeader {
        size: u32::from_le_bytes([raw[0], raw[1], raw[2], 0]) as usize,
        bit_size: (flags & 7) + 1,
        tables: flags & 0x80 != 0,
        last: flags & 0x40 != 0,
    }))
}

fn read_block(packed: &mut dyn Read, header: &BlockHeader) -> Result<BitReader, RarError> {
    let mut data = Vec::new();
    let got = (&mut *packed)
        .take(header.size as u64)
        .read_to_end(&mut data)?;
    if got != header.size {
        return Err(corrupt(CorruptReason::BlockTruncated));
    }
    data.extend_from_slice(&[0; PAD]);
    // The last byte holds `bit_size` valid bits.
    let end = header
        .size
        .checked_sub(1)
        .map_or(0, |whole| whole * 8 + usize::from(header.bit_size));
    Ok(BitReader::new(data, end))
}

fn read_exact(packed: &mut dyn Read, buf: &mut [u8]) -> Result<(), RarError> {
    packed.read_exact(buf).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            corrupt(CorruptReason::BlockTruncated)
        } else {
            RarError::Io(e)
        }
    })
}
