//! The first stage of decoding a block: its bits into literals and commands. It needs the bits
//! and the tables and nothing of the window, so blocks can go through it on other threads while
//! the window takes the commands of earlier blocks in order.

use super::bits::BitReader;
use super::filters::Kind;
use super::huffman::Table;
use super::window::SMALL_COPY;
use crate::error::CorruptReason;

/// Symbols of the literal/length alphabet.
const SYMBOL_FILTER: u16 = 256;
const SYMBOL_REPEAT_LAST: u16 = 257;
const SYMBOL_REPEAT_CACHED: std::ops::RangeInclusive<u16> = 258..=261;
const SYMBOL_MATCH: u16 = 262;

/// A batch ends after this many commands or literals, so the memory a block's commands take
/// is bounded however long the block is. A batch is about 112 KiB, and a decoder keeps about
/// seven; twice as large ones cost 0.8 MB more of a download's peak and saved no time.
const MAX_OPS: usize = 4096;
const MAX_LITERALS: usize = 16 * 1024;
/// Zero bytes after a batch's literals, so a short run can be copied as one fixed block.
pub(super) const LITERALS_PAD: usize = SMALL_COPY;

/// The tables a block's symbols are coded with.
pub(super) struct Tables {
    pub(super) literals: Table,
    pub(super) distances: Table,
    pub(super) low_distances: Table,
    pub(super) repeats: Table,
}

impl Tables {
    pub(super) fn new() -> Self {
        Self {
            literals: Table::new(),
            distances: Table::new(),
            low_distances: Table::new(),
            repeats: Table::new(),
        }
    }
}

/// What a symbol other than a literal asks of the window. The repeat cache and the filter
/// positions depend on earlier blocks, so they are the window's to resolve.
#[derive(Debug, Clone, Copy)]
pub(super) enum Command {
    /// Nothing: the op only carries literals.
    None,
    Match {
        len: u32,
        dist: u64,
    },
    RepeatLast,
    RepeatCached {
        index: u8,
        len: u32,
    },
    /// A filter over `len` bytes that start `offset` bytes after the current position.
    Filter {
        offset: u32,
        len: u32,
        kind: Kind,
    },
}

/// `literals` literal bytes, then `command`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Op {
    pub(super) literals: u32,
    pub(super) command: Command,
}

/// How a batch ends, when it is the last of its block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    /// Every bit of the block was used.
    Block,
    /// The next symbol could not be decoded.
    Corrupt(CorruptReason),
    /// The last code ran past the end of the block.
    Overran,
}

/// A run of a block's symbols, in order: `ops` take their literals from `literals` one after
/// another, and [`LITERALS_PAD`] zero bytes follow the last. `end` is `None` when the block
/// goes on in another batch.
#[derive(Debug, Default)]
pub(super) struct Batch {
    pub(super) literals: Vec<u8>,
    pub(super) ops: Vec<Op>,
    pub(super) end: Option<End>,
}

/// Decodes the next batch of `bits` into `batch`, which is cleared first.
pub(super) fn decode(bits: &mut BitReader, tables: &Tables, batch: &mut Batch) {
    batch.literals.clear();
    batch.ops.clear();
    let mut run_start = 0;
    batch.end = loop {
        if bits.at_end() {
            break Some(if bits.overran() {
                End::Overran
            } else {
                End::Block
            });
        }
        if batch.ops.len() == MAX_OPS || batch.literals.len() >= MAX_LITERALS {
            break None;
        }
        let Some(symbol) = tables.literals.decode(bits) else {
            break Some(End::Corrupt(CorruptReason::HuffmanCode));
        };
        if symbol < SYMBOL_FILTER {
            batch.literals.push(symbol as u8);
            continue;
        }
        match command(symbol, bits, tables) {
            Ok(command) => {
                batch.ops.push(Op {
                    literals: (batch.literals.len() - run_start) as u32,
                    command,
                });
                run_start = batch.literals.len();
            }
            Err(reason) => break Some(End::Corrupt(reason)),
        }
    };
    if batch.literals.len() > run_start {
        batch.ops.push(Op {
            literals: (batch.literals.len() - run_start) as u32,
            command: Command::None,
        });
    }
    batch.literals.extend_from_slice(&[0; LITERALS_PAD]);
}

fn command(symbol: u16, bits: &mut BitReader, tables: &Tables) -> Result<Command, CorruptReason> {
    Ok(match symbol {
        SYMBOL_FILTER => read_filter(bits)?,
        SYMBOL_REPEAT_LAST => Command::RepeatLast,
        s if SYMBOL_REPEAT_CACHED.contains(&s) => {
            let slot = tables
                .repeats
                .decode(bits)
                .ok_or(CorruptReason::HuffmanCode)?;
            Command::RepeatCached {
                index: (s - SYMBOL_REPEAT_CACHED.start()) as u8,
                len: read_length(slot, bits),
            }
        }
        _ => {
            let len = read_length(symbol - SYMBOL_MATCH, bits);
            let dist = read_distance(bits, tables)?;
            // Far matches are at least one to three bytes longer than their code says.
            let len = len
                + u32::from(dist > 0x100)
                + u32::from(dist > 0x2000)
                + u32::from(dist > 0x4_0000);
            Command::Match { len, dist }
        }
    })
}

fn read_distance(bits: &mut BitReader, tables: &Tables) -> Result<u64, CorruptReason> {
    let slot = tables
        .distances
        .decode(bits)
        .ok_or(CorruptReason::HuffmanCode)?;
    let slot = u32::from(slot);
    if slot < 4 {
        return Ok(1 + u64::from(slot));
    }
    let extra_bits = slot / 2 - 1;
    let mut dist = 1 + (u64::from(2 | (slot & 1)) << extra_bits);
    if extra_bits >= 4 {
        // The top bits come from the stream, the low four from a Huffman code.
        if extra_bits > 4 {
            dist += bits.read_wide(extra_bits - 4) << 4;
        }
        let low = tables
            .low_distances
            .decode(bits)
            .ok_or(CorruptReason::HuffmanCode)?;
        dist += u64::from(low);
    } else {
        dist += u64::from(bits.read(extra_bits));
    }
    Ok(dist)
}

fn read_filter(bits: &mut BitReader) -> Result<Command, CorruptReason> {
    let offset = read_filter_value(bits);
    let len = read_filter_value(bits);
    let kind = match bits.read(3) {
        0 => Kind::Delta {
            channels: bits.read(5) as u8 + 1,
        },
        1 => Kind::X86,
        2 => Kind::X86WithJumps,
        3 => Kind::Arm,
        _ => return Err(CorruptReason::BadFilter),
    };
    Ok(Command::Filter { offset, len, kind })
}

/// The length a length code stands for, with its extra bits.
fn read_length(code: u16, bits: &mut BitReader) -> u32 {
    let code = u32::from(code);
    if code < 8 {
        return 2 + code;
    }
    let extra_bits = code / 4 - 1;
    2 + ((4 | (code & 3)) << extra_bits) + bits.read(extra_bits)
}

/// A one-to-four byte little-endian number, preceded by its byte count minus one.
fn read_filter_value(bits: &mut BitReader) -> u32 {
    let count = bits.read(2) + 1;
    (0..count).fold(0, |value, i| value | (bits.read(8) << (8 * i)))
}
