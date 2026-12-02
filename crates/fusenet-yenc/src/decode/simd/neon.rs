//! NEON kernel. NEON is part of the aarch64 baseline, so it needs no detection.
//!
//! The block is loaded deinterleaved: register `r`, lane `i` holds byte `4i + r`. That order
//! makes a byte mask cheap to turn into bits in input order, and makes "the previous byte" of
//! registers 1 to 3 simply the register before. The decoded bytes are zipped back into input
//! order before they are packed.

use core::arch::aarch64::{
    uint8x16_t, vbslq_u8, vceqq_u8, vcnt_u8, vcombine_u8, vcreate_u8, vdupq_n_u8, vextq_u8,
    vget_lane_u64, vgetq_lane_u64, vld1_u8, vld4q_u8, vqtbl1q_u8, vqtbx1q_u8, vreinterpret_u64_u8,
    vreinterpretq_u8_u16, vreinterpretq_u16_u8, vreinterpretq_u64_u8, vshrn_n_u16, vsriq_n_u8,
    vsubq_u8, vzip1q_u8, vzip1q_u16, vzip2q_u8, vzip2q_u16,
};

use super::{BLOCK, Carry, Classes, Run, Window, compact_indices, plan};

#[target_feature(enable = "neon")]
pub(super) fn decode(input: &[u8], out: &mut [u8], mut at: usize) -> Run {
    let mut carry = Carry::default();
    let mut prev_eq = vdupq_n_u8(0);
    let mut used = 0;
    // 0xFF at indices 10 (LF) and 13 (CR). A byte from 16 up misses the table and keeps the
    // `=` compare.
    let line_ends = vcombine_u8(vcreate_u8(0), vcreate_u8(0x0000_ff00_00ff_0000));
    for block in input.as_chunks::<BLOCK>().0 {
        let Some(mut window) = Window::at(out, at) else {
            break;
        };
        // SAFETY: `block` is a `[u8; 64]`, the 64 bytes this reads.
        let v = unsafe { vld4q_u8(block.as_ptr()) };
        let v = [v.0, v.1, v.2, v.3];
        let eq = v.map(|x| vceqq_u8(x, vdupq_n_u8(b'=')));
        let classes = Classes {
            eq: bits(eq),
            lf: bits(v.map(|x| vceqq_u8(x, vdupq_n_u8(b'\n')))),
            drop: bits(core::array::from_fn(|r| vqtbx1q_u8(eq[r], line_ends, v[r]))),
        };
        let Some((keep, next)) = plan(block, classes, carry) else {
            break;
        };
        let escaped = [vextq_u8::<15>(prev_eq, eq[3]), eq[0], eq[1], eq[2]];
        prev_eq = eq[3];
        let decoded: [uint8x16_t; 4] = core::array::from_fn(|r| {
            vsubq_u8(
                v[r],
                vbslq_u8(escaped[r], vdupq_n_u8(64 + 42), vdupq_n_u8(42)),
            )
        });
        let counts = vget_lane_u64::<0>(vreinterpret_u64_u8(vcnt_u8(vcreate_u8(keep))));
        for (k, bytes) in interleave(decoded).into_iter().enumerate() {
            let (low, high) = compact_indices((keep >> (16 * k)) as u16);
            // SAFETY: `low` and `high` are references to `u64`s, the 8 bytes each load reads.
            // Loading them as vectors keeps the indices out of the integer registers.
            let index = unsafe {
                vcombine_u8(
                    vld1_u8(core::ptr::from_ref(low).cast()),
                    vld1_u8(core::ptr::from_ref(high).cast()),
                )
            };
            let packed = vreinterpretq_u64_u8(vqtbl1q_u8(bytes, index));
            let count = |half: usize| usize::from((counts >> (16 * k + 8 * half)) as u8);
            window.put(vgetq_lane_u64::<0>(packed), count(0));
            window.put(vgetq_lane_u64::<1>(packed), count(1));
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

/// Bit `p` set when byte `p` of the block is 0xFF in the deinterleaved masks `m`.
///
/// Shift-insert packs the four registers' flags for lane `i` into one nibble (bit `r` from
/// register `r`), and the narrowing shift joins the nibbles of lanes `2k` and `2k + 1` into
/// byte `k`. Bit `4i + r` is then byte `4i + r`.
#[target_feature(enable = "neon")]
#[inline]
fn bits(m: [uint8x16_t; 4]) -> u64 {
    let low = vsriq_n_u8::<1>(m[1], m[0]);
    let high = vsriq_n_u8::<1>(m[3], m[2]);
    let both = vsriq_n_u8::<2>(high, low);
    let doubled = vsriq_n_u8::<4>(both, both);
    vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(
        doubled,
    ))))
}

/// Undoes the deinterleaving load: returns the block's bytes as four vectors in input order.
#[target_feature(enable = "neon")]
#[inline]
fn interleave(d: [uint8x16_t; 4]) -> [uint8x16_t; 4] {
    let pairs = [
        vzip1q_u8(d[0], d[1]),
        vzip1q_u8(d[2], d[3]),
        vzip2q_u8(d[0], d[1]),
        vzip2q_u8(d[2], d[3]),
    ]
    .map(|x| vreinterpretq_u16_u8(x));
    [
        vzip1q_u16(pairs[0], pairs[1]),
        vzip2q_u16(pairs[0], pairs[1]),
        vzip1q_u16(pairs[2], pairs[3]),
        vzip2q_u16(pairs[2], pairs[3]),
    ]
    .map(|x| vreinterpretq_u8_u16(x))
}
