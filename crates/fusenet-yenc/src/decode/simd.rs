//! Vector kernels for the data lines of an article.
//!
//! A kernel takes over from [`Decoder::decode_line`](super::Decoder) in `Mode::Line` and decodes
//! 64-byte blocks. For each block it builds one bit per byte for `=`, LF, CR and the bytes that
//! matter only at a line start (`.` and `y`), then works out with integer operations which bytes
//! are escaped, which start a line, and which to drop:
//!
//! ```text
//! input    a = } b \r \n c d . . e
//! eq       . 1 . .  .  . . . . . .
//! escaped  . . 1 .  .  . . . . . .   eq << 1
//! start    . . . .  .  . 1 . . . .   lf << 1
//! keep     1 . 1 1  .  . 1 1 1 1 1   not (eq | cr | lf)
//! ```
//!
//! A block is decoded in vector registers only when that is provably what the scalar decoder
//! would do with it. Anything else (a `.`, `y` or CR at a line start, an escape of `=`, CR or
//! LF) makes the kernel stop before that block and hand back to the scalar decoder, which
//! handles dot unstuffing, keyword lines, the terminator and errors. The scalar decoder is the
//! oracle; `tests/kernels.rs` and the `yenc_kernels` fuzz target hold the kernels to it.

use super::{Kernel, Mode};

#[cfg(target_arch = "aarch64")]
mod neon;
#[cfg(target_arch = "x86_64")]
mod x86;

const BLOCK: usize = 64;

/// What a kernel did: input bytes used, the new write position, and the scalar mode to resume
/// in.
pub(super) struct Run {
    pub used: usize,
    pub at: usize,
    pub mode: Mode,
}

/// A decode kernel the running CPU supports. Only [`Engine::new`] makes one, after checking
/// the CPU, which is what makes calling the `target_feature` kernels sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Engine(Tier);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Scalar,
    #[cfg(target_arch = "aarch64")]
    Neon,
    #[cfg(target_arch = "x86_64")]
    Sse2,
    #[cfg(target_arch = "x86_64")]
    Ssse3,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

impl Engine {
    pub(super) fn new(kernel: Kernel) -> Option<Self> {
        let tier = match kernel {
            Kernel::Scalar => Tier::Scalar,
            #[cfg(all(target_arch = "aarch64", not(kani)))]
            Kernel::Neon => Tier::Neon,
            #[cfg(all(target_arch = "x86_64", not(kani)))]
            Kernel::Sse2 => Tier::Sse2,
            #[cfg(all(target_arch = "x86_64", not(kani)))]
            Kernel::Ssse3 if std::is_x86_feature_detected!("ssse3") => Tier::Ssse3,
            #[cfg(all(target_arch = "x86_64", not(kani)))]
            Kernel::Avx2 if std::is_x86_feature_detected!("avx2") => Tier::Avx2,
            _ => return None,
        };
        Some(Self(tier))
    }

    /// The fastest kernel this CPU supports. Under Kani it is always scalar: the proofs are
    /// about the scalar decoder, and the kernels are tied to it by differential tests.
    pub(super) fn best() -> Self {
        [Kernel::Avx2, Kernel::Ssse3, Kernel::Sse2, Kernel::Neon]
            .into_iter()
            .find_map(Self::new)
            .unwrap_or(Self(Tier::Scalar))
    }

    pub(super) fn kernel(self) -> Kernel {
        match self.0 {
            Tier::Scalar => Kernel::Scalar,
            #[cfg(target_arch = "aarch64")]
            Tier::Neon => Kernel::Neon,
            #[cfg(target_arch = "x86_64")]
            Tier::Sse2 => Kernel::Sse2,
            #[cfg(target_arch = "x86_64")]
            Tier::Ssse3 => Kernel::Ssse3,
            #[cfg(target_arch = "x86_64")]
            Tier::Avx2 => Kernel::Avx2,
        }
    }

    /// Decodes whole blocks of `input`, which starts in `Mode::Line`, writing from `out[at]`.
    /// It never writes past `out.len()`, but it may write past the bytes it reports. `None`
    /// for the scalar engine.
    #[inline]
    pub(super) fn decode(self, input: &[u8], out: &mut [u8], at: usize) -> Option<Run> {
        match self.0 {
            Tier::Scalar => None,
            // SAFETY: NEON is part of the aarch64 baseline.
            #[cfg(target_arch = "aarch64")]
            Tier::Neon => Some(unsafe { neon::decode(input, out, at) }),
            // SAFETY: SSE2 is part of the x86_64 baseline.
            #[cfg(target_arch = "x86_64")]
            Tier::Sse2 => Some(unsafe { x86::decode_sse2(input, out, at) }),
            // SAFETY: `Engine::new` made this tier only after `is_x86_feature_detected!`
            // reported SSSE3.
            #[cfg(target_arch = "x86_64")]
            Tier::Ssse3 => Some(unsafe { x86::decode_ssse3(input, out, at) }),
            // SAFETY: `Engine::new` made this tier only after `is_x86_feature_detected!`
            // reported AVX2.
            #[cfg(target_arch = "x86_64")]
            Tier::Avx2 => Some(unsafe { x86::decode_avx2(input, out, at) }),
        }
    }
}

/// One bit per byte of a block, bit `i` for byte `i`.
#[derive(Clone, Copy)]
struct Classes {
    eq: u64,
    lf: u64,
    cr: u64,
    /// `.` or `y`: harmless inside a line, special at its start.
    dot_or_y: u64,
}

/// What a block leaves for the next one: whether its last byte was an escape, a line end, or
/// an `=` that starts a line (which `y` would turn into a keyword line).
#[derive(Clone, Copy, Default)]
struct Carry {
    escape: u64,
    start: u64,
    start_eq: u64,
}

impl Carry {
    fn mode(self) -> Mode {
        if self.start_eq != 0 {
            Mode::Eq
        } else if self.escape != 0 {
            Mode::Escape
        } else if self.start != 0 {
            Mode::Start
        } else {
            Mode::Line
        }
    }
}

/// The bytes to keep, or `None` when the block needs the scalar decoder.
#[inline(always)]
fn plan(c: Classes, carry: Carry) -> Option<(u64, Carry)> {
    let drop = c.eq | c.lf | c.cr;
    let escaped = (c.eq << 1) | carry.escape;
    let start = (c.lf << 1) | carry.start;
    let start_eq = start & c.eq;
    let after_start_eq = (start_eq << 1) | carry.start_eq;
    let line_start_special = c.dot_or_y | c.cr;
    let bad = (escaped & drop) | ((start | after_start_eq) & line_start_special);
    if bad != 0 {
        return None;
    }
    let next = Carry {
        escape: c.eq >> 63,
        start: c.lf >> 63,
        start_eq: start_eq >> 63,
    };
    Some((!drop, next))
}

/// For each 8-bit keep mask, the indices of its set bits in order, one per byte, padded with
/// 0x80 (which a byte shuffle turns into zero).
static COMPACT: [u64; 256] = {
    let mut table = [0u64; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut entry = u64::MAX / 255 * 0x80;
        let mut kept = 0;
        let mut lane = 0;
        while lane < 8 {
            if mask >> lane & 1 == 1 {
                entry = (entry & !(0xff << (8 * kept))) | ((lane as u64) << (8 * kept));
                kept += 1;
            }
            lane += 1;
        }
        table[mask] = entry;
        mask += 1;
    }
    table
};

/// Shuffle indices that pack the kept bytes of a 16-byte vector into two runs: the low half's
/// in bytes 0..8 and the high half's in bytes 8..16.
#[inline(always)]
fn compact_indices(keep: u16) -> (u64, u64) {
    let [low, high] = keep.to_le_bytes();
    (
        COMPACT[usize::from(low)],
        COMPACT[usize::from(high)] + 0x0808_0808_0808_0808,
    )
}

/// Writes the first `kept` bytes of `bytes` at `out[*at]` and moves `at` past them. Writes all
/// eight bytes: the caller guarantees room for them.
#[inline(always)]
fn put(out: &mut [u8], at: &mut usize, bytes: u64, kept: u32) {
    if let Some(slot) = out.get_mut(*at..*at + 8) {
        slot.copy_from_slice(&bytes.to_le_bytes());
    }
    *at += kept as usize;
}

/// Whether a block written from `at` fits in `out`, keeping every byte.
#[inline(always)]
fn has_room(out: &[u8], at: usize) -> bool {
    out.len().saturating_sub(at) >= BLOCK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_table_lists_kept_lanes_in_order() {
        for (mask, entry) in COMPACT.iter().enumerate() {
            let entry = entry.to_le_bytes();
            let kept: Vec<u8> = (0..8u8).filter(|lane| mask >> lane & 1 == 1).collect();
            assert_eq!(&entry[..kept.len()], kept.as_slice());
            assert!(entry[kept.len()..].iter().all(|&b| b == 0x80));
        }
    }
}
