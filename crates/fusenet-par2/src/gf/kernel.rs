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

#![allow(unsafe_code)]

use std::sync::LazyLock;

use super::{POLY, mul_acc as scalar_mul_acc};

/// A coefficient prepared for split-nibble lookup.
#[derive(Clone)]
pub(crate) struct MulTable {
    c: u16,
    /// `lo[k][n]` and `hi[k][n]` are the low and high byte of `c * (n << 4k)`.
    lo: [[u8; 16]; 4],
    hi: [[u8; 16]; 4],
}

impl MulTable {
    pub(crate) fn new(c: u16) -> Self {
        // `basis[j] = c * x^j`, by doubling; every entry is a sum of four of them.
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
        Self { c, lo, hi }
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
        };
        scalar_mul_acc(&mut dst[done..], &src[done..], table.c);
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
}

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
        __m128i, __m256i, _mm_and_si128, _mm_loadu_si128, _mm_packus_epi16, _mm_set1_epi8,
        _mm_set1_epi16, _mm_shuffle_epi8, _mm_srli_epi16, _mm_storeu_si128, _mm_unpackhi_epi8,
        _mm_unpacklo_epi8, _mm_xor_si128, _mm256_and_si256, _mm256_broadcastsi128_si256,
        _mm256_loadu_si256, _mm256_packus_epi16, _mm256_set1_epi8, _mm256_set1_epi16,
        _mm256_shuffle_epi8, _mm256_srli_epi16, _mm256_storeu_si256, _mm256_unpackhi_epi8,
        _mm256_unpacklo_epi8, _mm256_xor_si256,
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
