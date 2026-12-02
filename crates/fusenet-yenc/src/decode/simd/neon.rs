//! NEON kernel. NEON is part of the aarch64 baseline, so it needs no detection.

use core::arch::aarch64::{
    uint8x16_t, vandq_u8, vceqq_u8, vcnt_u8, vcombine_u8, vcreate_u8, vdupq_n_u8, vextq_u8,
    vget_lane_u64, vgetq_lane_u64, vld1q_u8_x4, vorrq_u8, vpaddq_u8, vqtbl1q_u8,
    vreinterpret_u64_u8, vreinterpretq_u64_u8, vsubq_u8,
};

use super::{BLOCK, Carry, Classes, Run, compact_indices, has_room, plan, put};

#[target_feature(enable = "neon")]
pub(super) fn decode(input: &[u8], out: &mut [u8], mut at: usize) -> Run {
    let mut carry = Carry::default();
    let mut prev_eq = vdupq_n_u8(0);
    let mut used = 0;
    for block in input.as_chunks::<BLOCK>().0 {
        if !has_room(out, at) {
            break;
        }
        // SAFETY: `block` is a `[u8; 64]`, the four 16-byte vectors this reads.
        let v = unsafe { vld1q_u8_x4(block.as_ptr()) };
        let v = [v.0, v.1, v.2, v.3];
        let eq = v.map(|x| vceqq_u8(x, vdupq_n_u8(b'=')));
        let classes = Classes {
            eq: bits(eq),
            lf: bits(v.map(|x| vceqq_u8(x, vdupq_n_u8(b'\n')))),
            cr: bits(v.map(|x| vceqq_u8(x, vdupq_n_u8(b'\r')))),
            dot_or_y: bits(
                v.map(|x| vorrq_u8(vceqq_u8(x, vdupq_n_u8(b'.')), vceqq_u8(x, vdupq_n_u8(b'y')))),
            ),
        };
        let Some((keep, next)) = plan(classes, carry) else {
            break;
        };
        let counts = vget_lane_u64::<0>(vreinterpret_u64_u8(vcnt_u8(vcreate_u8(keep))));
        for (j, (&bytes, &eq)) in v.iter().zip(&eq).enumerate() {
            let escaped = vextq_u8::<15>(prev_eq, eq);
            prev_eq = eq;
            let decoded = vsubq_u8(
                vsubq_u8(bytes, vdupq_n_u8(42)),
                vandq_u8(escaped, vdupq_n_u8(64)),
            );
            let (low, high) = compact_indices((keep >> (16 * j)) as u16);
            let index = vcombine_u8(vcreate_u8(low), vcreate_u8(high));
            let packed = vreinterpretq_u64_u8(vqtbl1q_u8(decoded, index));
            let count = |half: usize| (counts >> (16 * j + 8 * half)) as u8;
            put(out, &mut at, vgetq_lane_u64::<0>(packed), count(0).into());
            put(out, &mut at, vgetq_lane_u64::<1>(packed), count(1).into());
        }
        carry = next;
        used += BLOCK;
    }
    Run {
        used,
        at,
        mode: carry.mode(),
    }
}

/// Bit `i` set when byte `i` of the four vectors is 0xFF.
#[target_feature(enable = "neon")]
#[inline]
fn bits(m: [uint8x16_t; 4]) -> u64 {
    let weights = vcombine_u8(
        vcreate_u8(0x8040_2010_0804_0201),
        vcreate_u8(0x8040_2010_0804_0201),
    );
    let [a, b, c, d] = m.map(|x| vandq_u8(x, weights));
    let sums = vpaddq_u8(vpaddq_u8(a, b), vpaddq_u8(c, d));
    vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpaddq_u8(sums, sums)))
}
