//! Vector kernels for the data lines of an article.
//!
//! A kernel takes over from [`Decoder::decode_line`](super::Decoder) in `Mode::Line` and decodes
//! 64-byte blocks. For each block it builds one bit per byte for `=`, for LF, and for the bytes
//! to drop (`=`, CR, LF), then works out with integer operations which bytes are escaped, which
//! start a line, and which to keep:
//!
//! ```text
//! input    a = } b \r \n c d . . e
//! eq       . 1 . .  .  . . . . . .
//! escaped  . . 1 .  .  . . . . . .   eq << 1
//! start    . . . .  .  . 1 . . . .   lf << 1
//! keep     1 . 1 1  .  . 1 1 1 1 1   not drop
//! ```
//!
//! A block is decoded in vector registers only when that is provably what the scalar decoder
//! would do with it. Anything else (a `.`, `y` or CR at a line start, an escape of `=`, CR or
//! LF, more than two line starts in one block) makes the kernel stop before that block and hand
//! back to the scalar decoder, which handles dot unstuffing, keyword lines, the terminator and
//! errors. Line starts are about one byte in 130, so their bytes are checked one at a time
//! rather than classified for the whole block. The scalar decoder is the oracle;
//! `tests/kernels.rs` and the `yenc_decode` fuzz target hold the kernels to it.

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
    /// `=`, CR or LF.
    drop: u64,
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

/// The bytes of `block` to keep, or `None` when the block needs the scalar decoder.
#[inline(always)]
fn plan(block: &[u8; BLOCK], c: Classes, carry: Carry) -> Option<(u64, Carry)> {
    let escaped = (c.eq << 1) | carry.escape;
    let start = (c.lf << 1) | carry.start;
    let start_eq = start & c.eq;
    let after_start_eq = (start_eq << 1) | carry.start_eq;
    let check = start | after_start_eq;
    let special = |lane: Option<u32>| {
        lane.and_then(|lane| block.get(lane as usize))
            .is_some_and(|b| matches!(b, b'.' | b'y' | b'\r'))
    };
    let bad = (escaped & c.drop != 0)
        | (check.count_ones() > 2)
        | special((check != 0).then(|| check.trailing_zeros()))
        | special(check.checked_ilog2());
    if bad {
        return None;
    }
    let next = Carry {
        escape: c.eq >> 63,
        start: c.lf >> 63,
        start_eq: start_eq >> 63,
    };
    Some((!c.drop, next))
}

/// Where one block's kept bytes go: the 64 output bytes after the write position. Each block
/// is written as eight 8-byte stores, the `n`th starting after the bytes kept from the first
/// `n` halves, so no store starts past byte 56.
struct Window<'a> {
    out: &'a mut [u8; BLOCK],
    len: usize,
}

impl<'a> Window<'a> {
    /// `None` when fewer than 64 bytes are left, so the block goes to the scalar decoder.
    #[inline(always)]
    fn at(out: &'a mut [u8], at: usize) -> Option<Self> {
        let out = out.get_mut(at..)?.first_chunk_mut()?;
        Some(Self { out, len: 0 })
    }

    /// Writes all eight bytes of `bytes`, of which the first `kept` count.
    #[inline(always)]
    fn put(&mut self, bytes: u64, kept: usize) {
        // `len` is at most 56 here; `min` lets the compiler see the store is in bounds.
        let start = self.len.min(BLOCK - 8);
        if let Some(slot) = self.out.get_mut(start..start + 8) {
            slot.copy_from_slice(&bytes.to_le_bytes());
        }
        self.len += kept;
    }
}
