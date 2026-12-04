//! Vector kernels for [`mul_acc`](super::mul_acc), the multiply-accumulate that repair spends
//! nearly all of its time in. The scalar function stays the oracle: every kernel here must give
//! the bytes it gives, for every coefficient, length and alignment.
//!
//! The method is split-nibble lookup. Multiplying by a fixed `c` is linear over GF(2), so for a
//! word with nibbles `n3 n2 n1 n0`,
//!
//! ```text
//! c * w = T0[n0] ^ T1[n1] ^ T2[n2] ^ T3[n3]      where Tk[n] = c * (n << 4k)
//! ```
//!
//! Each `Tk` has 16 entries of 16 bits, kept as a table of low bytes and a table of high bytes,
//! so one byte shuffle (`tbl` on NEON, `pshufb` on x86) looks up 16 nibbles at once. A vector
//! of words is first split into a vector of low bytes and one of high bytes, eight lookups and
//! XORs give the product's two byte vectors, and they are interleaved back into words.
//!
//! ```text
//!   src words  ->  lo bytes, hi bytes  ->  n0 n1 (from lo), n2 n3 (from hi)
//!   product lo = Tl0[n0] ^ Tl1[n1] ^ Tl2[n2] ^ Tl3[n3]
//!   product hi = Th0[n0] ^ Th1[n1] ^ Th2[n2] ^ Th3[n3]
//!   dst words ^=  interleave(product lo, product hi)
//! ```
//!
//! Only the bulk of a slice goes through a vector kernel; the tail that does not fill a vector
//! goes through the scalar function.
//!
//! The GFNI kernel multiplies by matrix instead. `c * w` is a 16x16 bit matrix times `w`, which
//! is four 8x8 blocks, and `gf2p8affineqb` multiplies every byte of a vector by one 8x8 matrix:
//!
//! ```text
//!   product lo = A * lo ^ B * hi        A, B, C, D: the blocks of c's matrix
//!   product hi = C * lo ^ D * hi
//! ```
//!
//! A word's two bytes must sit in two vectors for that, at the same position. Repair keeps its
//! buffers in that order, the split layout ([`Kernel::split`]): every 128-byte block of 64 words
//! becomes 64 low bytes then 64 high bytes. Splitting a buffer once lets every multiply that
//! reads it skip the shuffles, and [`Kernel::mul_acc_many`] adds many sources into one
//! destination while it is in registers, so the destination is loaded and stored once for all
//! of them. Kernels without a split layout leave buffers as they are.

#![allow(unsafe_code)]

use std::sync::LazyLock;

use super::{POLY, mul_acc as scalar_mul_acc};

/// A coefficient prepared for split-nibble lookup and for the affine kernel.
pub(crate) struct MulTable {
    c: u16,
    /// `lo[k][n]` and `hi[k][n]` are the low and high byte of `c * (n << 4k)`.
    lo: [[u8; 16]; 4],
    hi: [[u8; 16]; 4],
    /// The blocks of `c`'s matrix, as [`affine`] gives them.
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    affine: [u64; 4],
}

/// The four 8x8 blocks of the bit matrix that multiplies a word by `c`, in the form
/// `gf2p8affineqb` reads: `[A, B, C, D]` with the product's low byte `A * lo ^ B * hi` and its
/// high byte `C * lo ^ D * hi`. Row `i` of a block is byte `7 - i` of its `u64`, and bit `j` of
/// that byte is the input bit it takes.
///
/// The blocks are linear in `c`, so they are the XOR of the blocks of `c`'s four nibbles, looked
/// up in a table built at compile time.
pub(crate) fn affine(c: u16) -> [u64; 4] {
    let mut out = [0u64; 4];
    for (k, table) in AFFINE_NIBBLES.iter().enumerate() {
        let entry = &table[usize::from((c >> (4 * k)) & 0xF)];
        for (o, e) in out.iter_mut().zip(entry) {
            *o ^= e;
        }
    }
    out
}

/// `AFFINE_NIBBLES[k][n]` is `affine(n << 4k)`.
static AFFINE_NIBBLES: [[[u64; 4]; 16]; 4] = {
    let mut tables = [[[0u64; 4]; 16]; 4];
    let mut k = 0;
    while k < 4 {
        let mut n = 0;
        while n < 16 {
            tables[k][n] = affine_by_columns((n as u16) << (4 * k));
            n += 1;
        }
        k += 1;
    }
    tables
};

/// [`affine`] from its definition: column `j` of the matrix is `c * x^j`.
const fn affine_by_columns(c: u16) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut column = c as u32;
    let mut j = 0;
    while j < 16 {
        let mut i = 0;
        while i < 16 {
            if (column >> i) & 1 != 0 {
                out[(i / 8) * 2 + j / 8] |= 1 << (8 * (7 - i % 8) + j % 8);
            }
            i += 1;
        }
        column <<= 1;
        if column & 0x1_0000 != 0 {
            column ^= POLY;
        }
        j += 1;
    }
    out
}

impl MulTable {
    pub(crate) fn new(c: u16) -> Self {
        // `basis[j] = c * x^j`, by doubling; every entry is a sum of up to four.
        let mut basis = [0u16; 16];
        let mut x = u32::from(c);
        for b in &mut basis {
            *b = x as u16;
            x <<= 1;
            if x & 0x1_0000 != 0 {
                x ^= POLY;
            }
        }
        let mut lo = [[0u8; 16]; 4];
        let mut hi = [[0u8; 16]; 4];
        for k in 0..4 {
            let mut entries = [0u16; 16];
            for n in 1..16usize {
                entries[n] = entries[n & (n - 1)] ^ basis[4 * k + n.trailing_zeros() as usize];
            }
            for (n, e) in entries.iter().enumerate() {
                [lo[k][n], hi[k][n]] = e.to_le_bytes();
            }
        }
        Self {
            c,
            lo,
            hi,
            affine: affine(c),
        }
    }
}

/// An instruction set this machine has been checked to support. Only this module can make one,
/// which is what makes calling a kernel through it safe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Kernel(Isa);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Isa {
    Scalar,
    #[cfg(target_feature = "neon")]
    Neon,
    #[cfg(target_arch = "x86_64")]
    Ssse3,
    #[cfg(target_arch = "x86_64")]
    Avx2,
    /// `gf2p8affineqb` on 512-bit vectors, with the split layout.
    #[cfg(target_arch = "x86_64")]
    Gfni,
}

static AVAILABLE: LazyLock<Vec<Kernel>> = LazyLock::new(Kernel::detect);

/// One more than the index in [`AVAILABLE`] of the kernel the fuzz targets and tests forced, or
/// 0 for the fastest.
#[cfg(feature = "fuzzing")]
static FORCED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Kernel {
    /// Every kernel this machine can run, slowest first. The scalar one is always there.
    pub(crate) fn available() -> &'static [Self] {
        &AVAILABLE
    }

    /// The kernel `mul_acc` uses: the fastest, unless a test forced another.
    pub(crate) fn selected() -> Self {
        let available = Self::available();
        #[cfg(feature = "fuzzing")]
        if let Some(&forced) = FORCED
            .load(std::sync::atomic::Ordering::Relaxed)
            .checked_sub(1)
            .and_then(|i| available.get(i))
        {
            return forced;
        }
        available.last().copied().unwrap_or(Self(Isa::Scalar))
    }

    /// Makes `mul_acc` use the kernel called `name` until the next call, or the fastest for
    /// `None`. Returns whether this machine has that kernel; if not, nothing changes.
    #[cfg(feature = "fuzzing")]
    pub(crate) fn force(name: Option<&str>) -> bool {
        let index = match name {
            None => Some(0),
            Some(name) => Self::available()
                .iter()
                .position(|k| k.name() == name)
                .map(|i| i + 1),
        };
        if let Some(index) = index {
            FORCED.store(index, std::sync::atomic::Ordering::Relaxed);
        }
        index.is_some()
    }

    fn detect() -> Vec<Self> {
        let mut kernels = vec![Self(Isa::Scalar)];
        #[cfg(target_feature = "neon")]
        kernels.push(Self(Isa::Neon));
        #[cfg(target_arch = "x86_64")]
        {
            if std::is_x86_feature_detected!("ssse3") {
                kernels.push(Self(Isa::Ssse3));
            }
            if std::is_x86_feature_detected!("avx2") {
                kernels.push(Self(Isa::Avx2));
            }
            if std::is_x86_feature_detected!("gfni") && std::is_x86_feature_detected!("avx512bw") {
                kernels.push(Self(Isa::Gfni));
            }
        }
        kernels
    }

    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn name(self) -> &'static str {
        match self.0 {
            Isa::Scalar => "scalar",
            #[cfg(target_feature = "neon")]
            Isa::Neon => "neon",
            #[cfg(target_arch = "x86_64")]
            Isa::Ssse3 => "ssse3",
            #[cfg(target_arch = "x86_64")]
            Isa::Avx2 => "avx2",
            #[cfg(target_arch = "x86_64")]
            Isa::Gfni => "gfni",
        }
    }

    /// `dst ^= c * src` with this kernel, under the same rules as the scalar function: only whole
    /// words of the shorter slice are used.
    pub(crate) fn mul_acc(self, dst: &mut [u8], src: &[u8], table: &MulTable) {
        if table.c == 0 {
            return;
        }
        let len = dst.len().min(src.len()) & !1;
        let (dst, src) = (&mut dst[..len], &src[..len]);
        let done = match self.0 {
            Isa::Scalar => 0,
            #[cfg(target_feature = "neon")]
            // SAFETY: the build enables `neon`, as every aarch64 target does.
            Isa::Neon => unsafe { neon::mul_acc(dst, src, table) },
            // SAFETY: `Kernel(Isa::Ssse3)` is only made after `ssse3` was detected.
            #[cfg(target_arch = "x86_64")]
            Isa::Ssse3 => unsafe { x86::mul_acc_ssse3(dst, src, table) },
            // SAFETY: `Kernel(Isa::Avx2)` is only made after `avx2` was detected.
            #[cfg(target_arch = "x86_64")]
            Isa::Avx2 => unsafe { x86::mul_acc_avx2(dst, src, table) },
            // SAFETY: `Kernel(Isa::Gfni)` is only made after `gfni` and `avx512bw` were detected.
            #[cfg(target_arch = "x86_64")]
            Isa::Gfni => unsafe { x86::mul_acc_gfni(dst, src, &table.affine) },
        };
        scalar_mul_acc(&mut dst[done..], &src[done..], table.c);
    }

    /// Puts `data`, little-endian words, in the layout [`Self::mul_acc_many`] reads: each whole
    /// 128-byte block becomes its 64 low bytes then its 64 high bytes, and a shorter tail stays
    /// as it is. Kernels without a split layout change nothing. [`Self::join`] undoes it.
    pub(crate) fn split(self, data: &mut [u8]) {
        match self.0 {
            // SAFETY: `Kernel(Isa::Gfni)` is only made after `avx512bw` was detected.
            #[cfg(target_arch = "x86_64")]
            Isa::Gfni => unsafe { x86::split(data) },
            _ => {}
        }
    }

    /// Undoes [`Self::split`].
    pub(crate) fn join(self, data: &mut [u8]) {
        match self.0 {
            // SAFETY: `Kernel(Isa::Gfni)` is only made after `avx512bw` was detected.
            #[cfg(target_arch = "x86_64")]
            Isa::Gfni => unsafe { x86::join(data) },
            _ => {}
        }
    }

    /// `dst ^= coefficients[j] * srcs[j]` summed over `j`, with `dst` and every source in this
    /// kernel's layout ([`Self::split`]) and all of one length. Only whole words of the shortest
    /// are used.
    pub(crate) fn mul_acc_many(self, dst: &mut [u8], srcs: &[&[u8]], coefficients: &[u16]) {
        let len = srcs.iter().map(|s| s.len()).fold(dst.len(), usize::min) & !1;
        let dst = &mut dst[..len];
        match self.0 {
            #[cfg(target_arch = "x86_64")]
            Isa::Gfni => {
                let mut done = 0;
                let mut group = Group::default();
                for (&src, &c) in srcs.iter().zip(coefficients) {
                    if c == 0 {
                        continue;
                    }
                    group.push(&src[..len], c);
                    if group.is_full() {
                        // SAFETY: `Kernel(Isa::Gfni)` is only made after `gfni` and `avx512bw`
                        // were detected.
                        done =
                            unsafe { x86::mul_acc_many_gfni(dst, group.srcs(), group.matrices()) };
                        group.clear();
                    }
                }
                if !group.is_empty() {
                    // SAFETY: as above.
                    done = unsafe { x86::mul_acc_many_gfni(dst, group.srcs(), group.matrices()) };
                }
                for (src, &c) in srcs.iter().zip(coefficients) {
                    scalar_mul_acc(&mut dst[done..], &src[done..len], c);
                }
            }
            _ => {
                for (src, &c) in srcs.iter().zip(coefficients) {
                    self.mul_acc(dst, src, &MulTable::new(c));
                }
            }
        }
    }
}

/// Sources handed to the affine kernel at once: each pass of it over the destination adds this
/// many.
#[cfg(target_arch = "x86_64")]
const GROUP: usize = 32;

/// Up to [`GROUP`] sources with their matrices.
#[cfg(target_arch = "x86_64")]
#[derive(Default)]
struct Group<'a> {
    srcs: [&'a [u8]; GROUP],
    matrices: [[u64; 4]; GROUP],
    len: usize,
}

#[cfg(target_arch = "x86_64")]
impl<'a> Group<'a> {
    fn push(&mut self, src: &'a [u8], c: u16) {
        self.srcs[self.len] = src;
        self.matrices[self.len] = affine(c);
        self.len += 1;
    }

    fn is_full(&self) -> bool {
        self.len == GROUP
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn srcs(&self) -> &[&'a [u8]] {
        &self.srcs[..self.len]
    }

    fn matrices(&self) -> &[[u64; 4]] {
        &self.matrices[..self.len]
    }
}

/// Runs every kernel this machine has on a copy of `dst` and panics, naming the kernel, if one
/// leaves other bytes than the scalar oracle; the bytes past the used length are compared too.
#[cfg(any(test, feature = "fuzzing"))]
pub(crate) fn assert_kernels_agree(dst: &[u8], src: &[u8], c: u16) {
    let mut want = dst.to_vec();
    scalar_mul_acc(&mut want, src, c);
    let table = MulTable::new(c);
    for &kernel in Kernel::available() {
        let mut got = dst.to_vec();
        kernel.mul_acc(&mut got, src, &table);
        assert!(
            got == want,
            "{} differs from scalar: c = {c:#x}, dst {} bytes, src {} bytes",
            kernel.name(),
            dst.len(),
            src.len()
        );
    }
    assert_many_agree(dst, &[src], &[c]);
}

/// Runs [`Kernel::mul_acc_many`] of every kernel on copies in its layout, split at the length it
/// uses (whole words of the shortest), and panics, naming the kernel, if joining the result
/// gives other bytes than adding each source with the scalar oracle in turn.
#[cfg(any(test, feature = "fuzzing"))]
pub(crate) fn assert_many_agree(dst: &[u8], srcs: &[&[u8]], coefficients: &[u16]) {
    let len = srcs.iter().map(|s| s.len()).fold(dst.len(), usize::min) & !1;
    let mut want = dst.to_vec();
    for (src, &c) in srcs.iter().zip(coefficients) {
        scalar_mul_acc(&mut want[..len], &src[..len], c);
    }
    for &kernel in Kernel::available() {
        let mut got = dst.to_vec();
        kernel.split(&mut got[..len]);
        let split: Vec<Vec<u8>> = srcs
            .iter()
            .map(|s| {
                let mut s = s[..len].to_vec();
                kernel.split(&mut s);
                s
            })
            .collect();
        let views: Vec<&[u8]> = split.iter().map(Vec::as_slice).collect();
        kernel.mul_acc_many(&mut got, &views, coefficients);
        kernel.join(&mut got[..len]);
        assert!(
            got == want,
            "{} mul_acc_many differs from scalar: {} sources, {len} bytes, coefficients {:x?}",
            kernel.name(),
            srcs.len(),
            &coefficients[..coefficients.len().min(8)]
        );
    }
}

/// Bytes of a block of the split layout; repair keeps its passes a multiple of it.
pub(crate) const SPLIT_BLOCK: usize = 128;

/// `dst ^= c * src` with the fastest kernel this machine has.
pub(crate) fn mul_acc(dst: &mut [u8], src: &[u8], table: &MulTable) {
    Kernel::selected().mul_acc(dst, src, table);
}

#[cfg(target_feature = "neon")]
mod neon {
    use std::arch::aarch64::{
        uint8x16_t, uint8x16x2_t, vandq_u8, vdupq_n_u8, veorq_u8, vld1q_u8, vld2q_u8, vqtbl1q_u8,
        vshrq_n_u8, vst2q_u8,
    };

    use super::MulTable;

    #[target_feature(enable = "neon")]
    fn table(bytes: &[u8; 16]) -> uint8x16_t {
        // SAFETY: `bytes` is 16 readable bytes, which is what `vld1q_u8` reads.
        unsafe { vld1q_u8(bytes.as_ptr()) }
    }

    /// Handles the whole 32-byte blocks and returns how many bytes that was. `vld2q_u8` splits
    /// 16 words into their low and high bytes as it loads, and `vst2q_u8` joins them again.
    #[target_feature(enable = "neon")]
    pub(super) fn mul_acc(dst: &mut [u8], src: &[u8], t: &MulTable) -> usize {
        let lo = t.lo.each_ref().map(|b| table(b));
        let hi = t.hi.each_ref().map(|b| table(b));
        let nibble = vdupq_n_u8(0x0F);
        let (dst_blocks, _) = dst.as_chunks_mut::<32>();
        let (src_blocks, _) = src.as_chunks::<32>();
        for (d, s) in dst_blocks.iter_mut().zip(src_blocks) {
            // SAFETY: `s` is 32 readable bytes, which is what `vld2q_u8` reads.
            let words = unsafe { vld2q_u8(s.as_ptr()) };
            let n = [
                vandq_u8(words.0, nibble),
                vshrq_n_u8::<4>(words.0),
                vandq_u8(words.1, nibble),
                vshrq_n_u8::<4>(words.1),
            ];
            let product_lo = veorq_u8(
                veorq_u8(vqtbl1q_u8(lo[0], n[0]), vqtbl1q_u8(lo[1], n[1])),
                veorq_u8(vqtbl1q_u8(lo[2], n[2]), vqtbl1q_u8(lo[3], n[3])),
            );
            let product_hi = veorq_u8(
                veorq_u8(vqtbl1q_u8(hi[0], n[0]), vqtbl1q_u8(hi[1], n[1])),
                veorq_u8(vqtbl1q_u8(hi[2], n[2]), vqtbl1q_u8(hi[3], n[3])),
            );
            // SAFETY: `d` is 32 readable bytes, which is what `vld2q_u8` reads.
            let acc = unsafe { vld2q_u8(d.as_ptr()) };
            let out = uint8x16x2_t(veorq_u8(acc.0, product_lo), veorq_u8(acc.1, product_hi));
            // SAFETY: `d` is 32 writable bytes, which is what `vst2q_u8` writes.
            unsafe { vst2q_u8(d.as_mut_ptr(), out) };
        }
        dst_blocks.len().min(src_blocks.len()) * 32
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::{
        __m128i, __m256i, __m512i, _mm_and_si128, _mm_loadu_si128, _mm_packus_epi16, _mm_set1_epi8,
        _mm_set1_epi16, _mm_shuffle_epi8, _mm_srli_epi16, _mm_storeu_si128, _mm_unpackhi_epi8,
        _mm_unpacklo_epi8, _mm_xor_si128, _mm256_and_si256, _mm256_broadcastsi128_si256,
        _mm256_loadu_si256, _mm256_packus_epi16, _mm256_set1_epi8, _mm256_set1_epi16,
        _mm256_shuffle_epi8, _mm256_srli_epi16, _mm256_storeu_si256, _mm256_unpackhi_epi8,
        _mm256_unpacklo_epi8, _mm256_xor_si256, _mm512_and_si512, _mm512_gf2p8affine_epi64_epi8,
        _mm512_loadu_si512, _mm512_packus_epi16, _mm512_set1_epi16, _mm512_set1_epi64,
        _mm512_srli_epi16, _mm512_storeu_si512, _mm512_ternarylogic_epi64, _mm512_unpackhi_epi8,
        _mm512_unpacklo_epi8, _mm512_xor_si512,
    };

    use super::MulTable;

    #[target_feature(enable = "sse2")]
    fn load128(bytes: &[u8; 16]) -> __m128i {
        // SAFETY: `bytes` is 16 readable bytes; the load has no alignment requirement.
        unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
    }

    /// Handles the whole 32-byte blocks and returns how many bytes that was. A block is two
    /// vectors of eight words; `packus` gathers their low and high bytes into one vector each,
    /// and `unpacklo`/`unpackhi` interleave the products back into words.
    #[target_feature(enable = "ssse3")]
    pub(super) fn mul_acc_ssse3(dst: &mut [u8], src: &[u8], t: &MulTable) -> usize {
        let lo = t.lo.each_ref().map(|b| load128(b));
        let hi = t.hi.each_ref().map(|b| load128(b));
        let nibble = _mm_set1_epi8(0x0F);
        let low_byte = _mm_set1_epi16(0x00FF);
        let (dst_blocks, _) = dst.as_chunks_mut::<32>();
        let (src_blocks, _) = src.as_chunks::<32>();
        for (d, s) in dst_blocks.iter_mut().zip(src_blocks) {
            let (s0, s1) = s.split_at(16);
            // SAFETY: each half of `s` is 16 readable bytes; the loads are unaligned.
            let (a, b) = unsafe {
                (
                    _mm_loadu_si128(s0.as_ptr().cast()),
                    _mm_loadu_si128(s1.as_ptr().cast()),
                )
            };
            let low = _mm_packus_epi16(_mm_and_si128(a, low_byte), _mm_and_si128(b, low_byte));
            let high = _mm_packus_epi16(_mm_srli_epi16::<8>(a), _mm_srli_epi16::<8>(b));
            let n = [
                _mm_and_si128(low, nibble),
                _mm_and_si128(_mm_srli_epi16::<4>(low), nibble),
                _mm_and_si128(high, nibble),
                _mm_and_si128(_mm_srli_epi16::<4>(high), nibble),
            ];
            let lookup = |table: &[__m128i; 4]| {
                _mm_xor_si128(
                    _mm_xor_si128(
                        _mm_shuffle_epi8(table[0], n[0]),
                        _mm_shuffle_epi8(table[1], n[1]),
                    ),
                    _mm_xor_si128(
                        _mm_shuffle_epi8(table[2], n[2]),
                        _mm_shuffle_epi8(table[3], n[3]),
                    ),
                )
            };
            let (product_lo, product_hi) = (lookup(&lo), lookup(&hi));
            let (d0, d1) = d.split_at_mut(16);
            // SAFETY: each half of `d` is 16 readable and writable bytes; the loads and stores
            // are unaligned.
            unsafe {
                let r0 = _mm_xor_si128(
                    _mm_loadu_si128(d0.as_ptr().cast()),
                    _mm_unpacklo_epi8(product_lo, product_hi),
                );
                let r1 = _mm_xor_si128(
                    _mm_loadu_si128(d1.as_ptr().cast()),
                    _mm_unpackhi_epi8(product_lo, product_hi),
                );
                _mm_storeu_si128(d0.as_mut_ptr().cast(), r0);
                _mm_storeu_si128(d1.as_mut_ptr().cast(), r1);
            }
        }
        dst_blocks.len().min(src_blocks.len()) * 32
    }

    /// The SSSE3 kernel on 64-byte blocks. `packus` and `unpack` work within each 128-bit lane,
    /// so they stay each other's inverse and the words come back in place; the tables are
    /// repeated in both lanes.
    #[target_feature(enable = "avx2")]
    pub(super) fn mul_acc_avx2(dst: &mut [u8], src: &[u8], t: &MulTable) -> usize {
        let broadcast = |bytes: &[u8; 16]| _mm256_broadcastsi128_si256(load128(bytes));
        let lo = t.lo.each_ref().map(broadcast);
        let hi = t.hi.each_ref().map(broadcast);
        let nibble = _mm256_set1_epi8(0x0F);
        let low_byte = _mm256_set1_epi16(0x00FF);
        let (dst_blocks, _) = dst.as_chunks_mut::<64>();
        let (src_blocks, _) = src.as_chunks::<64>();
        for (d, s) in dst_blocks.iter_mut().zip(src_blocks) {
            let (s0, s1) = s.split_at(32);
            // SAFETY: each half of `s` is 32 readable bytes; the loads are unaligned.
            let (a, b) = unsafe {
                (
                    _mm256_loadu_si256(s0.as_ptr().cast()),
                    _mm256_loadu_si256(s1.as_ptr().cast()),
                )
            };
            let low =
                _mm256_packus_epi16(_mm256_and_si256(a, low_byte), _mm256_and_si256(b, low_byte));
            let high = _mm256_packus_epi16(_mm256_srli_epi16::<8>(a), _mm256_srli_epi16::<8>(b));
            let n = [
                _mm256_and_si256(low, nibble),
                _mm256_and_si256(_mm256_srli_epi16::<4>(low), nibble),
                _mm256_and_si256(high, nibble),
                _mm256_and_si256(_mm256_srli_epi16::<4>(high), nibble),
            ];
            let lookup = |table: &[__m256i; 4]| {
                _mm256_xor_si256(
                    _mm256_xor_si256(
                        _mm256_shuffle_epi8(table[0], n[0]),
                        _mm256_shuffle_epi8(table[1], n[1]),
                    ),
                    _mm256_xor_si256(
                        _mm256_shuffle_epi8(table[2], n[2]),
                        _mm256_shuffle_epi8(table[3], n[3]),
                    ),
                )
            };
            let (product_lo, product_hi) = (lookup(&lo), lookup(&hi));
            let (d0, d1) = d.split_at_mut(32);
            // SAFETY: each half of `d` is 32 readable and writable bytes; the loads and stores
            // are unaligned.
            unsafe {
                let r0 = _mm256_xor_si256(
                    _mm256_loadu_si256(d0.as_ptr().cast()),
                    _mm256_unpacklo_epi8(product_lo, product_hi),
                );
                let r1 = _mm256_xor_si256(
                    _mm256_loadu_si256(d1.as_ptr().cast()),
                    _mm256_unpackhi_epi8(product_lo, product_hi),
                );
                _mm256_storeu_si256(d0.as_mut_ptr().cast(), r0);
                _mm256_storeu_si256(d1.as_mut_ptr().cast(), r1);
            }
        }
        dst_blocks.len().min(src_blocks.len()) * 64
    }

    #[target_feature(enable = "avx512f")]
    fn load512(bytes: &[u8; 64]) -> __m512i {
        // SAFETY: `bytes` is 64 readable bytes; the load has no alignment requirement.
        unsafe { _mm512_loadu_si512(bytes.as_ptr().cast()) }
    }

    #[target_feature(enable = "avx512f")]
    fn store512(bytes: &mut [u8; 64], v: __m512i) {
        // SAFETY: `bytes` is 64 writable bytes; the store has no alignment requirement.
        unsafe { _mm512_storeu_si512(bytes.as_mut_ptr().cast(), v) }
    }

    /// Two vectors of 32 words as one vector of their low bytes and one of their high bytes, in
    /// matching positions. `packus` works within each 128-bit lane, so the order is lane by lane,
    /// and [`join_words`] is its inverse.
    #[target_feature(enable = "avx512bw")]
    fn split_words(a: __m512i, b: __m512i) -> (__m512i, __m512i) {
        let low_byte = _mm512_set1_epi16(0x00FF);
        (
            _mm512_packus_epi16(_mm512_and_si512(a, low_byte), _mm512_and_si512(b, low_byte)),
            _mm512_packus_epi16(_mm512_srli_epi16::<8>(a), _mm512_srli_epi16::<8>(b)),
        )
    }

    #[target_feature(enable = "avx512bw")]
    fn join_words(lo: __m512i, hi: __m512i) -> (__m512i, __m512i) {
        (_mm512_unpacklo_epi8(lo, hi), _mm512_unpackhi_epi8(lo, hi))
    }

    /// The blocks of a coefficient's matrix, each repeated in every 64-bit lane.
    #[target_feature(enable = "avx512f")]
    fn matrices(affine: &[u64; 4]) -> [__m512i; 4] {
        affine.map(|m| _mm512_set1_epi64(m.cast_signed()))
    }

    /// The product of one split block (low bytes, high bytes) by the matrices `m`.
    #[target_feature(enable = "avx512bw,gfni")]
    fn product(lo: __m512i, hi: __m512i, m: &[__m512i; 4]) -> (__m512i, __m512i) {
        (
            _mm512_xor_si512(
                _mm512_gf2p8affine_epi64_epi8::<0>(lo, m[0]),
                _mm512_gf2p8affine_epi64_epi8::<0>(hi, m[1]),
            ),
            _mm512_xor_si512(
                _mm512_gf2p8affine_epi64_epi8::<0>(lo, m[2]),
                _mm512_gf2p8affine_epi64_epi8::<0>(hi, m[3]),
            ),
        )
    }

    /// `dst ^= c * src` on plain words, for the callers that multiply one source: each 128-byte
    /// block is split, multiplied and joined in registers. Returns the bytes handled.
    #[target_feature(enable = "avx512bw,gfni")]
    pub(super) fn mul_acc_gfni(dst: &mut [u8], src: &[u8], affine: &[u64; 4]) -> usize {
        let m = matrices(affine);
        let (dst_blocks, _) = dst.as_chunks_mut::<128>();
        let (src_blocks, _) = src.as_chunks::<128>();
        for (d, s) in dst_blocks.iter_mut().zip(src_blocks) {
            let (s, _) = s.as_chunks::<64>();
            let (lo, hi) = split_words(load512(&s[0]), load512(&s[1]));
            let (lo, hi) = product(lo, hi, &m);
            let (a, b) = join_words(lo, hi);
            let (d, _) = d.as_chunks_mut::<64>();
            let (r0, r1) = (
                _mm512_xor_si512(load512(&d[0]), a),
                _mm512_xor_si512(load512(&d[1]), b),
            );
            store512(&mut d[0], r0);
            store512(&mut d[1], r1);
        }
        dst_blocks.len().min(src_blocks.len()) * 128
    }

    /// Splits every whole 128-byte block of `data` into its low bytes then its high bytes.
    #[target_feature(enable = "avx512bw")]
    pub(super) fn split(data: &mut [u8]) {
        for block in data.as_chunks_mut::<128>().0 {
            let (halves, _) = block.as_chunks_mut::<64>();
            let (lo, hi) = split_words(load512(&halves[0]), load512(&halves[1]));
            store512(&mut halves[0], lo);
            store512(&mut halves[1], hi);
        }
    }

    /// Undoes [`split`].
    #[target_feature(enable = "avx512bw")]
    pub(super) fn join(data: &mut [u8]) {
        for block in data.as_chunks_mut::<128>().0 {
            let (halves, _) = block.as_chunks_mut::<64>();
            let (a, b) = join_words(load512(&halves[0]), load512(&halves[1]));
            store512(&mut halves[0], a);
            store512(&mut halves[1], b);
        }
    }

    /// `dst ^= sum of affine[j] * srcs[j]` over split blocks, every source as long as `dst`.
    /// A tile of `dst` stays in registers while every source is added into it. Returns the
    /// bytes handled: every whole 128-byte block.
    #[target_feature(enable = "avx512bw,gfni")]
    pub(super) fn mul_acc_many_gfni(dst: &mut [u8], srcs: &[&[u8]], affine: &[[u64; 4]]) -> usize {
        let blocks = dst.len() / 128;
        let mut at = 0;
        while at + TILE <= blocks {
            tile::<TILE>(dst, srcs, affine, at * 128);
            at += TILE;
        }
        while at < blocks {
            tile::<1>(dst, srcs, affine, at * 128);
            at += 1;
        }
        blocks * 128
    }

    /// Blocks of the destination held in registers at once: two accumulators each.
    const TILE: usize = 4;

    #[target_feature(enable = "avx512bw,gfni")]
    fn tile<const N: usize>(dst: &mut [u8], srcs: &[&[u8]], affine: &[[u64; 4]], at: usize) {
        let (out, _) = dst[at..at + 128 * N].as_chunks_mut::<128>();
        let mut acc = [[_mm512_set1_epi64(0); 2]; N];
        for (a, block) in acc.iter_mut().zip(out.iter()) {
            let (halves, _) = block.as_chunks::<64>();
            *a = [load512(&halves[0]), load512(&halves[1])];
        }
        for (src, affine) in srcs.iter().zip(affine) {
            let m = matrices(affine);
            let (blocks, _) = src[at..at + 128 * N].as_chunks::<128>();
            for (a, block) in acc.iter_mut().zip(blocks) {
                let (halves, _) = block.as_chunks::<64>();
                let (lo, hi) = (load512(&halves[0]), load512(&halves[1]));
                a[0] = _mm512_ternarylogic_epi64::<0x96>(
                    a[0],
                    _mm512_gf2p8affine_epi64_epi8::<0>(lo, m[0]),
                    _mm512_gf2p8affine_epi64_epi8::<0>(hi, m[1]),
                );
                a[1] = _mm512_ternarylogic_epi64::<0x96>(
                    a[1],
                    _mm512_gf2p8affine_epi64_epi8::<0>(lo, m[2]),
                    _mm512_gf2p8affine_epi64_epi8::<0>(hi, m[3]),
                );
            }
        }
        for (a, block) in acc.iter().zip(out.iter_mut()) {
            let (halves, _) = block.as_chunks_mut::<64>();
            store512(&mut halves[0], a[0]);
            store512(&mut halves[1], a[1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn bytes(&mut self, len: usize) -> Vec<u8> {
            (0..len).map(|_| (self.next() >> 24) as u8).collect()
        }
    }

    #[test]
    fn the_vector_kernels_are_there() {
        let names: Vec<_> = Kernel::available().iter().map(|k| k.name()).collect();
        println!(
            "kernels: {names:?}; selected: {}",
            Kernel::selected().name()
        );
        assert_eq!(names[0], "scalar");
        #[cfg(target_feature = "neon")]
        assert_eq!(names, ["scalar", "neon"]);
        assert_eq!(Some(&Kernel::selected().name()), names.last());
    }

    #[test]
    fn every_kernel_matches_scalar_for_every_coefficient() {
        let mut rng = Rng(0x5EED);
        for c in 0..=u16::MAX {
            // Lengths across the 32- and 64-byte blocks and their tails, odd ones included, and
            // an offset so the source starts anywhere.
            let len = rng.below(200);
            let skew = rng.below(16);
            let data = rng.bytes(len + skew);
            let extra = rng.below(4);
            let dst = rng.bytes(len + extra);
            assert_kernels_agree(&dst, &data[skew..], c);
        }
    }

    #[test]
    fn every_kernel_matches_scalar_on_long_and_mismatched_slices() {
        let mut rng = Rng(0xFACE);
        let coefficients = [1u16, 2, 3, 0x100B, 0x8000, 0xFFFF, 4107, 17132, 0x1234];
        for c in coefficients {
            for (dst_len, src_len) in [
                (0, 0),
                (1, 1),
                (2, 2),
                (31, 31),
                (32, 32),
                (33, 33),
                (63, 64),
                (64, 63),
                (65, 65),
                (96, 200),
                (200, 96),
                (4095, 4096),
                (32768, 32768),
                (100_001, 100_003),
            ] {
                assert_kernels_agree(&rng.bytes(dst_len), &rng.bytes(src_len), c);
            }
        }
    }

    #[test]
    fn every_kernel_maps_every_word() {
        // All 65536 words as the source, against coefficients that exercise each nibble table.
        let src: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
        let dst = Rng(0xD00D).bytes(src.len());
        for c in [1u16, 2, 0x10, 0x100, 0x1000, 0x8001, 0xFFFF, 0xBEEF] {
            assert_kernels_agree(&dst, &src, c);
        }
    }

    /// What `gf2p8affineqb` does to one byte, written out from Intel's definition.
    fn affine_byte(matrix: u64, x: u8) -> u8 {
        (0..8).fold(0, |out, i| {
            let row = (matrix >> (8 * (7 - i))) as u8;
            out | (((row & x).count_ones() & 1) as u8) << i
        })
    }

    #[test]
    fn the_affine_blocks_multiply_every_word_by_their_coefficient() {
        let mut rng = Rng(0xAFF1);
        for c in (0..=u16::MAX)
            .step_by(13)
            .chain([0, 1, 2, 0x8000, u16::MAX])
        {
            let [a, b, cc, d] = affine(c);
            for w in (0..64)
                .map(|_| rng.next() as u16)
                .chain([0, 1, 0xFF, 0x100, u16::MAX])
            {
                let [lo, hi] = w.to_le_bytes();
                let product = u16::from_le_bytes([
                    affine_byte(a, lo) ^ affine_byte(b, hi),
                    affine_byte(cc, lo) ^ affine_byte(d, hi),
                ]);
                assert_eq!(product, super::super::mul(c, w), "c = {c:#x}, w = {w:#x}");
            }
        }
    }

    #[test]
    fn the_affine_table_gives_every_coefficients_blocks() {
        for c in 0..=u16::MAX {
            assert_eq!(affine(c), affine_by_columns(c), "c = {c:#x}");
        }
    }

    #[test]
    fn split_then_join_gives_the_bytes_back_in_every_kernel() {
        let mut rng = Rng(0x5911);
        for len in [0, 1, 2, 64, 127, 128, 129, 256, 300, 4096, 4097] {
            let data = rng.bytes(len);
            for &kernel in Kernel::available() {
                let mut copy = data.clone();
                kernel.split(&mut copy);
                kernel.join(&mut copy);
                assert_eq!(copy, data, "{} at {len} bytes", kernel.name());
            }
        }
    }

    #[test]
    fn every_kernel_adds_many_sources_like_scalar() {
        let mut rng = Rng(0x3A11);
        // Lengths around the 128-byte block and the four-block tile, odd ones included; source
        // counts past the 32 that one pass of the affine kernel adds.
        for len in [
            0, 1, 2, 30, 127, 128, 130, 384, 511, 512, 513, 640, 1000, 4102,
        ] {
            for count in [0, 1, 2, 3, 16, 31, 32, 33, 65] {
                let extra = rng.below(3);
                let dst = rng.bytes(len + extra);
                let srcs: Vec<Vec<u8>> = (0..count).map(|_| rng.bytes(len)).collect();
                let views: Vec<&[u8]> = srcs.iter().map(Vec::as_slice).collect();
                let coefficients: Vec<u16> = (0..count)
                    .map(|i| match i % 7 {
                        0 => 0,
                        1 => 1,
                        _ => rng.next() as u16,
                    })
                    .collect();
                assert_many_agree(&dst, &views, &coefficients);
            }
        }
    }

    #[test]
    fn every_kernel_adds_many_sources_for_every_coefficient() {
        let mut rng = Rng(0xC0EF);
        let coefficients: Vec<u16> = (0..=u16::MAX).collect();
        for group in coefficients.chunks(24) {
            let len = 128 * (1 + rng.below(5)) + 2 * rng.below(64);
            let dst = rng.bytes(len);
            let srcs: Vec<Vec<u8>> = group.iter().map(|_| rng.bytes(len)).collect();
            let views: Vec<&[u8]> = srcs.iter().map(Vec::as_slice).collect();
            assert_many_agree(&dst, &views, group);
        }
    }

    #[test]
    fn mul_table_entries_are_the_products() {
        for c in (0..=u16::MAX).step_by(97).chain([u16::MAX]) {
            let table = MulTable::new(c);
            for k in 0..4 {
                for n in 0..16u16 {
                    let want = super::super::mul(c, n << (4 * k));
                    let got = u16::from_le_bytes([
                        table.lo[k][usize::from(n)],
                        table.hi[k][usize::from(n)],
                    ]);
                    assert_eq!(got, want, "c = {c:#x}, table {k}, nibble {n}");
                }
            }
        }
    }
}
