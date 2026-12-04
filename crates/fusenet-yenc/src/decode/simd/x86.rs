//! x86_64 kernels. SSE2 is part of the baseline; SSSE3 adds a byte shuffle for packing the
//! kept bytes, AVX2 classifies 32 bytes per instruction, and AVX-512 classifies a whole block
//! into mask registers and packs it with one byte compress (VBMI2).

use core::arch::x86_64::{
    __m128i, __m256i, _mm_and_si128, _mm_cmpeq_epi8, _mm_cvtsi128_si64, _mm_loadu_si128,
    _mm_movemask_epi8, _mm_or_si128, _mm_set_epi64x, _mm_set1_epi8, _mm_shuffle_epi8,
    _mm_slli_si128, _mm_srli_si128, _mm_sub_epi8, _mm_unpackhi_epi64, _mm256_alignr_epi8,
    _mm256_and_si256, _mm256_castsi256_si128, _mm256_cmpeq_epi8, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256, _mm256_permute2x128_si256,
    _mm256_set1_epi8, _mm256_setzero_si256, _mm256_sub_epi8, _mm512_cmpeq_epi8_mask,
    _mm512_loadu_si512, _mm512_mask_sub_epi8, _mm512_maskz_compress_epi8, _mm512_set1_epi8,
    _mm512_storeu_si512, _mm512_sub_epi8,
};

use super::{BLOCK, Carry, Classes, Run, Window, compact_indices, plan};

#[target_feature(enable = "sse2")]
pub(super) fn decode_sse2(input: &[u8], out: &mut [u8], at: usize) -> Run {
    run16(input, out, at, |window, decoded, keep| {
        compact_sse2(window, decoded, keep);
    })
}

#[target_feature(enable = "ssse3")]
pub(super) fn decode_ssse3(input: &[u8], out: &mut [u8], at: usize) -> Run {
    run16(input, out, at, |window, decoded, keep| {
        compact_ssse3(window, decoded, keep);
    })
}

#[target_feature(enable = "avx2")]
pub(super) fn decode_avx2(input: &[u8], out: &mut [u8], mut at: usize) -> Run {
    let mut carry = Carry::default();
    let mut prev_eq = _mm256_setzero_si256();
    let mut used = 0;
    for block in input.as_chunks::<BLOCK>().0 {
        let Some(mut window) = Window::at(out, at) else {
            break;
        };
        let v: [__m256i; 2] = core::array::from_fn(|j| {
            // SAFETY: `block` is a `[u8; 64]` and `j` is 0 or 1, so the 32 bytes at `32 * j` are
            // inside it. The load has no alignment requirement.
            unsafe { _mm256_loadu_si256(block.as_ptr().add(32 * j).cast()) }
        });
        let eq = v.map(|x| _mm256_cmpeq_epi8(x, _mm256_set1_epi8(b'=' as i8)));
        let lf = v.map(|x| _mm256_cmpeq_epi8(x, _mm256_set1_epi8(b'\n' as i8)));
        let classes = Classes {
            eq: bits256(eq),
            lf: bits256(lf),
            drop: bits256(core::array::from_fn(|j| {
                let cr = _mm256_cmpeq_epi8(v[j], _mm256_set1_epi8(b'\r' as i8));
                _mm256_or_si256(_mm256_or_si256(eq[j], lf[j]), cr)
            })),
        };
        let Some((keep, next)) = plan(block, classes, carry) else {
            break;
        };
        for (j, (&bytes, &eq)) in v.iter().zip(&eq).enumerate() {
            // Shifts `eq` up one byte across the 128-bit lanes, pulling in `prev_eq`'s last.
            let escaped =
                _mm256_alignr_epi8::<15>(eq, _mm256_permute2x128_si256::<0x21>(prev_eq, eq));
            prev_eq = eq;
            let decoded = _mm256_sub_epi8(
                _mm256_sub_epi8(bytes, _mm256_set1_epi8(42)),
                _mm256_and_si256(escaped, _mm256_set1_epi8(64)),
            );
            let keep = keep >> (32 * j);
            compact_ssse3(&mut window, _mm256_castsi256_si128(decoded), keep as u16);
            compact_ssse3(
                &mut window,
                _mm256_extracti128_si256::<1>(decoded),
                (keep >> 16) as u16,
            );
        }
        at += window.len;
        carry = next;
        used += BLOCK;
    }
    Run {
        used,
        at,
        mode: carry.mode(),
    }
}

#[target_feature(enable = "avx512bw,avx512vbmi2")]
pub(super) fn decode_avx512(input: &[u8], out: &mut [u8], mut at: usize) -> Run {
    let mut carry = Carry::default();
    let mut used = 0;
    for block in input.as_chunks::<BLOCK>().0 {
        let Some(window) = Window::at(out, at) else {
            break;
        };
        // SAFETY: `block` is a `[u8; 64]`, the 64 bytes the load reads. It has no alignment
        // requirement.
        let v = unsafe { _mm512_loadu_si512(block.as_ptr().cast()) };
        let eq = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'=' as i8));
        let lf = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'\n' as i8));
        let cr = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b'\r' as i8));
        let classes = Classes {
            eq,
            lf,
            drop: eq | lf | cr,
        };
        let escaped = (eq << 1) | carry.escape;
        let Some((keep, next)) = plan(block, classes, carry) else {
            break;
        };
        let data = _mm512_sub_epi8(v, _mm512_set1_epi8(42));
        let decoded = _mm512_mask_sub_epi8(data, escaped, data, _mm512_set1_epi8(64));
        let packed = _mm512_maskz_compress_epi8(keep, decoded);
        // SAFETY: `window.out` is a `[u8; 64]`, the 64 bytes the store writes. It has no
        // alignment requirement.
        unsafe { _mm512_storeu_si512(window.out.as_mut_ptr().cast(), packed) };
        at += keep.count_ones() as usize;
        carry = next;
        used += BLOCK;
    }
    Run {
        used,
        at,
        mode: carry.mode(),
    }
}

/// The 16-byte kernel shared by SSE2 and SSSE3, which differ only in how they pack the kept
/// bytes of a vector.
#[target_feature(enable = "sse2")]
#[inline]
fn run16(
    input: &[u8],
    out: &mut [u8],
    mut at: usize,
    mut compact: impl FnMut(&mut Window, __m128i, u16),
) -> Run {
    let mut carry = Carry::default();
    let mut prev_eq = _mm_set1_epi8(0);
    let mut used = 0;
    for block in input.as_chunks::<BLOCK>().0 {
        let Some(mut window) = Window::at(out, at) else {
            break;
        };
        let v: [__m128i; 4] = core::array::from_fn(|j| {
            // SAFETY: `block` is a `[u8; 64]` and `j` is 0 to 3, so the 16 bytes at `16 * j` are
            // inside it. The load has no alignment requirement.
            unsafe { _mm_loadu_si128(block.as_ptr().add(16 * j).cast()) }
        });
        let eq = v.map(|x| _mm_cmpeq_epi8(x, _mm_set1_epi8(b'=' as i8)));
        let lf = v.map(|x| _mm_cmpeq_epi8(x, _mm_set1_epi8(b'\n' as i8)));
        let classes = Classes {
            eq: bits128(eq),
            lf: bits128(lf),
            drop: bits128(core::array::from_fn(|j| {
                let cr = _mm_cmpeq_epi8(v[j], _mm_set1_epi8(b'\r' as i8));
                _mm_or_si128(_mm_or_si128(eq[j], lf[j]), cr)
            })),
        };
        let Some((keep, next)) = plan(block, classes, carry) else {
            break;
        };
        for (j, (&bytes, &eq)) in v.iter().zip(&eq).enumerate() {
            let escaped = _mm_or_si128(_mm_slli_si128::<1>(eq), _mm_srli_si128::<15>(prev_eq));
            prev_eq = eq;
            let decoded = _mm_sub_epi8(
                _mm_sub_epi8(bytes, _mm_set1_epi8(42)),
                _mm_and_si128(escaped, _mm_set1_epi8(64)),
            );
            compact(&mut window, decoded, (keep >> (16 * j)) as u16);
        }
        at += window.len;
        carry = next;
        used += BLOCK;
    }
    Run {
        used,
        at,
        mode: carry.mode(),
    }
}

#[target_feature(enable = "sse2")]
#[inline]
fn bits128(m: [__m128i; 4]) -> u64 {
    m.iter().enumerate().fold(0, |acc, (j, &x)| {
        acc | u64::from(_mm_movemask_epi8(x) as u16) << (16 * j)
    })
}

#[target_feature(enable = "avx2")]
#[inline]
fn bits256(m: [__m256i; 2]) -> u64 {
    let [low, high] = m.map(|x| u64::from(_mm256_movemask_epi8(x) as u32));
    low | high << 32
}

#[target_feature(enable = "sse2")]
#[inline]
fn halves(v: __m128i) -> [u64; 2] {
    [
        _mm_cvtsi128_si64(v) as u64,
        _mm_cvtsi128_si64(_mm_unpackhi_epi64(v, v)) as u64,
    ]
}

/// Packs without a byte shuffle: whole halves when nothing is dropped, else byte by byte.
#[target_feature(enable = "sse2")]
#[inline]
fn compact_sse2(window: &mut Window, decoded: __m128i, keep: u16) {
    for (bytes, keep) in halves(decoded).into_iter().zip(keep.to_le_bytes()) {
        let mut packed = 0u64;
        let mut kept = 0;
        for (lane, byte) in bytes.to_le_bytes().into_iter().enumerate() {
            if keep >> lane & 1 == 1 {
                packed |= u64::from(byte) << (8 * kept);
                kept += 1;
            }
        }
        window.put(packed, kept);
    }
}

#[target_feature(enable = "ssse3")]
#[inline]
fn compact_ssse3(window: &mut Window, decoded: __m128i, keep: u16) {
    let (low, high) = compact_indices(keep);
    let packed = _mm_shuffle_epi8(decoded, _mm_set_epi64x(*high as i64, *low as i64));
    let [first, second] = halves(packed);
    let [low_keep, high_keep] = keep.to_le_bytes();
    window.put(first, low_keep.count_ones() as usize);
    window.put(second, high_keep.count_ones() as usize);
}
