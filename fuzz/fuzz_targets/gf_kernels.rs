#![no_main]

use libfuzzer_sys::fuzz_target;

// Input: a coefficient (2 bytes), a split byte, then data. The data is cut into a destination
// and a source at a point the split byte picks, so lengths, odd ones and mismatched ones
// included, and alignments vary with the input. Every kernel must leave the bytes the scalar
// oracle leaves.
fuzz_target!(|data: &[u8]| {
    let [c0, c1, split, rest @ ..] = data else {
        return;
    };
    let c = u16::from_le_bytes([*c0, *c1]);
    let at = if rest.is_empty() {
        0
    } else {
        usize::from(*split) * rest.len() / 255
    };
    let (dst, src) = rest.split_at(at.min(rest.len()));
    fusenet_par2::fuzzing::assert_kernels_agree(dst, src, c);
    fusenet_par2::fuzzing::assert_kernels_agree(src, dst, c);
});
