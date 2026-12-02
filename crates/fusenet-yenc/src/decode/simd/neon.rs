//! NEON kernel. NEON is part of the aarch64 baseline, so it needs no detection.
//!
//! The block is loaded deinterleaved: register `r`, lane `i` holds byte `4i + r`. That order
//! makes a byte mask cheap to turn into bits in input order, and makes "the previous byte" of
//! registers 1 to 3 simply the register before.

use core::arch::aarch64::{
    uint8x16_t, uint8x16x4_t, vandq_u8, vceqq_u8, vcnt_u8, vcombine_u8, vcreate_u8, vdupq_n_u8,
    vextq_u8, vget_lane_u64, vld4q_u8, vqtbl4_u8, vqtbx1q_u8, vreinterpret_u64_u8,
    vreinterpretq_u16_u8, vshrn_n_u16, vsriq_n_u8, vsubq_u8,
};

use super::{BLOCK, Carry, Classes, Run, Window, plan};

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
                vsubq_u8(v[r], vdupq_n_u8(42)),
                vandq_u8(escaped[r], vdupq_n_u8(64)),
            )
        });
        let decoded = uint8x16x4_t(decoded[0], decoded[1], decoded[2], decoded[3]);
        let counts = vget_lane_u64::<0>(vreinterpret_u64_u8(vcnt_u8(vcreate_u8(keep))));
        for (group, table) in GATHER.iter().enumerate() {
            let shift = 8 * group;
            let index = vcreate_u8(table[usize::from((keep >> shift) as u8)]);
            let packed = vqtbl4_u8(decoded, index);
            window.put(
                vget_lane_u64::<0>(vreinterpret_u64_u8(packed)),
                usize::from((counts >> shift) as u8),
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

/// For each group of 8 input bytes and each 8-bit keep mask, the `vqtbl4` indices of the kept
/// bytes in order, padded with 0xFF (out of range, so zero). Byte `p` lives at index
/// `16 * (p % 4) + p / 4`.
static GATHER: [[u64; 256]; 8] = {
    let mut table = [[0u64; 256]; 8];
    let mut group = 0;
    while group < 8 {
        let mut mask = 0;
        while mask < 256 {
            let mut entry = u64::MAX;
            let mut kept = 0;
            let mut lane = 0;
            while lane < 8 {
                if mask >> lane & 1 == 1 {
                    let p = 8 * group + lane;
                    let index = (16 * (p % 4) + p / 4) as u64;
                    entry = (entry & !(0xff << (8 * kept))) | (index << (8 * kept));
                    kept += 1;
                }
                lane += 1;
            }
            table[group][mask] = entry;
            mask += 1;
        }
        group += 1;
    }
    table
};
