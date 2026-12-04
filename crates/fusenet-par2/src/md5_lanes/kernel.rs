//! The MD5 compression for each instruction set, and the choice between them.
//!
//! The compression is written once, as a loop over lanes whose iterations share nothing, and the
//! compiler vectorises it for whatever instruction set the function it lands in may use: the
//! target's baseline (SSE2 on x86-64, NEON on aarch64) with 8 lanes, AVX2 with 16 and AVX-512
//! with 32. The only `unsafe` here calls a function compiled for AVX2 or AVX-512 once this
//! machine has been checked to have it. The md-5 crate stays the oracle: every kernel must give
//! its digests, for every lane count and length.
//!
//! ```text
//!   m[j][l]      word j of lane l's block
//!   state[w][l]  word w of lane l's state
//!   iteration i of the loop: lanes i and i + L/2, through all 64 steps
//! ```
//!
//! Each iteration runs two lanes side by side, so the vector code has two chains to overlap. The
//! lane index must stay a plain `i + x * L/2` for the compiler to see consecutive lanes: reading
//! it from an array of lane numbers left the loop scalar.

#![allow(unsafe_code)]

use std::sync::LazyLock;

/// The most lanes a kernel runs.
pub(crate) const MAX_LANES: usize = 32;
/// Lanes each iteration of the compression loop runs side by side.
const CHAINS: usize = 2;

pub(crate) type State = [[u32; MAX_LANES]; 4];
pub(crate) type Block = [[u32; MAX_LANES]; 16];

#[rustfmt::skip]
const K: [u32; 64] = [
    0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613,
    0xfd46_9501, 0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193,
    0xa679_438e, 0x49b4_0821, 0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d,
    0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8, 0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed,
    0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a, 0xfffa_3942, 0x8771_f681, 0x6d9d_6122,
    0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70, 0x289b_7ec6, 0xeaa1_27fa,
    0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665, 0xf429_2244,
    0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
    0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb,
    0xeb86_d391,
];

/// An instruction set this machine has been checked to support. Only this module can make one,
/// which is what makes calling a kernel through it safe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Kernel(Isa);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Isa {
    Baseline,
    #[cfg(target_arch = "x86_64")]
    Avx2,
    #[cfg(target_arch = "x86_64")]
    Avx512,
}

static AVAILABLE: LazyLock<Vec<Kernel>> = LazyLock::new(Kernel::detect);

impl Kernel {
    /// Every kernel this machine can run, slowest first. The baseline one is always there.
    pub(crate) fn available() -> &'static [Self] {
        &AVAILABLE
    }

    /// The fastest.
    pub(crate) fn selected() -> Self {
        Self::available()
            .last()
            .copied()
            .unwrap_or(Self(Isa::Baseline))
    }

    fn detect() -> Vec<Self> {
        let mut kernels = vec![Self(Isa::Baseline)];
        #[cfg(target_arch = "x86_64")]
        {
            if std::is_x86_feature_detected!("avx2") {
                kernels.push(Self(Isa::Avx2));
            }
            if std::is_x86_feature_detected!("avx512f") && std::is_x86_feature_detected!("avx512vl")
            {
                kernels.push(Self(Isa::Avx512));
            }
        }
        kernels
    }

    /// Messages the kernel hashes at once.
    pub(crate) fn lanes(self) -> usize {
        match self.0 {
            Isa::Baseline => 8,
            #[cfg(target_arch = "x86_64")]
            Isa::Avx2 => 16,
            #[cfg(target_arch = "x86_64")]
            Isa::Avx512 => 32,
        }
    }

    /// Runs one block of each of the first [`Self::lanes`] lanes through their state.
    pub(crate) fn compress(self, state: &mut State, m: &Block) {
        match self.0 {
            Isa::Baseline => baseline(state, m),
            // SAFETY: a `Kernel` with this instruction set exists only if `detect` found it.
            #[cfg(target_arch = "x86_64")]
            Isa::Avx2 => unsafe { x86::avx2(state, m) },
            // SAFETY: as above.
            #[cfg(target_arch = "x86_64")]
            Isa::Avx512 => unsafe { x86::avx512(state, m) },
        }
    }
}

#[inline(never)]
fn baseline(state: &mut State, m: &Block) {
    compress::<8>(state, m);
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::{Block, State, compress};

    #[inline(never)]
    #[target_feature(enable = "avx2")]
    pub(super) fn avx2(state: &mut State, m: &Block) {
        compress::<16>(state, m);
    }

    #[inline(never)]
    #[target_feature(enable = "avx512f,avx512vl")]
    pub(super) fn avx512(state: &mut State, m: &Block) {
        compress::<32>(state, m);
    }
}

#[inline(always)]
fn step(a: u32, b: u32, mixed: u32, word: u32, k: u32, shift: u32) -> u32 {
    b.wrapping_add(
        a.wrapping_add(mixed)
            .wrapping_add(word)
            .wrapping_add(k)
            .rotate_left(shift),
    )
}

/// The MD5 compression (RFC 1321, section 3.4) of one block in each of lanes `0..L`.
#[inline(always)]
fn compress<const L: usize>(state: &mut State, m: &Block) {
    let span = L / CHAINS;
    for i in 0..span {
        let lane = |x: usize| i + x * span;
        let [mut a, mut b, mut c, mut d]: [[u32; CHAINS]; 4] =
            std::array::from_fn(|w| std::array::from_fn(|x| state[w][lane(x)]));
        macro_rules! round {
            ($mix:expr, $first:expr, $word:expr, $shifts:expr) => {
                for quad in 0..4 {
                    let n = $first + 4 * quad;
                    for x in 0..CHAINS {
                        let mixed = $mix(b[x], c[x], d[x]);
                        a[x] = step(a[x], b[x], mixed, m[$word(n)][lane(x)], K[n], $shifts[0]);
                    }
                    for x in 0..CHAINS {
                        let mixed = $mix(a[x], b[x], c[x]);
                        let word = m[$word(n + 1)][lane(x)];
                        d[x] = step(d[x], a[x], mixed, word, K[n + 1], $shifts[1]);
                    }
                    for x in 0..CHAINS {
                        let mixed = $mix(d[x], a[x], b[x]);
                        let word = m[$word(n + 2)][lane(x)];
                        c[x] = step(c[x], d[x], mixed, word, K[n + 2], $shifts[2]);
                    }
                    for x in 0..CHAINS {
                        let mixed = $mix(c[x], d[x], a[x]);
                        let word = m[$word(n + 3)][lane(x)];
                        b[x] = step(b[x], c[x], mixed, word, K[n + 3], $shifts[3]);
                    }
                }
            };
        }
        round!(
            |x: u32, y: u32, z: u32| z ^ (x & (y ^ z)),
            0,
            |n: usize| n,
            [7, 12, 17, 22]
        );
        round!(
            |x: u32, y: u32, z: u32| y ^ (z & (x ^ y)),
            16,
            |n: usize| (5 * n + 1) % 16,
            [5, 9, 14, 20]
        );
        round!(
            |x: u32, y: u32, z: u32| x ^ y ^ z,
            32,
            |n: usize| (3 * n + 5) % 16,
            [4, 11, 16, 23]
        );
        round!(
            |x: u32, y: u32, z: u32| y ^ (x | !z),
            48,
            |n: usize| (7 * n) % 16,
            [6, 10, 15, 21]
        );
        for (w, value) in [a, b, c, d].iter().enumerate() {
            for x in 0..CHAINS {
                state[w][lane(x)] = state[w][lane(x)].wrapping_add(value[x]);
            }
        }
    }
}
