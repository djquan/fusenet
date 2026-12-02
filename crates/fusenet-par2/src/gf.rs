//! Arithmetic in GF(2^16) with the field polynomial 0x1100B, as the PAR2 spec defines recovery
//! data. This is the scalar reference: plain log and exp tables, no `unsafe`, no SIMD. Faster
//! kernels must agree with [`mul_acc`] on every input.
//!
//! Elements are `u16`; addition is XOR. Every nonzero element is a power of the generator 2, so
//! multiplication adds discrete logs and the exp table is doubled to skip the modulo.

use std::num::NonZeroU16;

const POLY: u32 = 0x1_100B;
const ORDER: usize = 65535;

/// The spec numbers input slice constants from 0, and there are only this many of them.
pub(crate) const MAX_INPUT_SLICES: usize = 32768;

struct Tables {
    log: [u16; ORDER + 1],
    exp: [u16; 2 * ORDER],
}

static TABLES: Tables = build_tables();

/// Exponents `n` in `1..65535` that are not divisible by 3, 5, 17 or 257: `2^n` has order 65535.
static INPUT_LOGS: [u16; MAX_INPUT_SLICES] = build_input_logs();

const fn build_tables() -> Tables {
    let mut log = [0u16; ORDER + 1];
    let mut exp = [0u16; 2 * ORDER];
    let mut x: u32 = 1;
    let mut i = 0;
    while i < ORDER {
        exp[i] = x as u16;
        exp[i + ORDER] = x as u16;
        log[x as usize] = i as u16;
        x <<= 1;
        if x & 0x1_0000 != 0 {
            x ^= POLY;
        }
        i += 1;
    }
    Tables { log, exp }
}

const fn build_input_logs() -> [u16; MAX_INPUT_SLICES] {
    let mut out = [0u16; MAX_INPUT_SLICES];
    let mut n = 1u32;
    let mut found = 0;
    while found < MAX_INPUT_SLICES && n < ORDER as u32 {
        if !n.is_multiple_of(3)
            && !n.is_multiple_of(5)
            && !n.is_multiple_of(17)
            && !n.is_multiple_of(257)
        {
            out[found] = n as u16;
            found += 1;
        }
        n += 1;
    }
    out
}

/// `a * b`.
#[must_use]
pub(crate) fn mul(a: u16, b: u16) -> u16 {
    if a == 0 || b == 0 {
        return 0;
    }
    TABLES.exp[usize::from(TABLES.log[usize::from(a)]) + usize::from(TABLES.log[usize::from(b)])]
}

/// `1 / a`. Zero has no inverse, so the type rules it out.
#[must_use]
pub(crate) fn inv(a: NonZeroU16) -> u16 {
    TABLES.exp[ORDER - usize::from(TABLES.log[usize::from(a.get())])]
}

/// `a / b`.
#[must_use]
pub(crate) fn div(a: u16, b: NonZeroU16) -> u16 {
    mul(a, inv(b))
}

/// `2^n`, with `n` taken modulo 65535.
fn exp2(n: u64) -> u16 {
    TABLES.exp[(n % ORDER as u64) as usize]
}

/// `base^exponent`, with `0^0 = 1`.
#[must_use]
pub(crate) fn pow(base: u16, exponent: u64) -> u16 {
    if base == 0 {
        return u16::from(exponent == 0);
    }
    let log = u64::from(TABLES.log[usize::from(base)]);
    exp2(log * (exponent % ORDER as u64))
}

/// The constant the spec assigns to input slice `index` (counted over all files in Main packet
/// order): the `index`-th power of two whose exponent is not divisible by 3, 5, 17 or 257.
/// `None` past the format's 32768 slices.
#[must_use]
pub(crate) fn input_constant(index: usize) -> Option<u16> {
    INPUT_LOGS.get(index).map(|&n| exp2(u64::from(n)))
}

/// `dst ^= c * src`, word by word, over little-endian 16-bit words (the byte order PAR2 stores
/// them in). Only whole words of the shorter slice are used.
pub(crate) fn mul_acc(dst: &mut [u8], src: &[u8], c: u16) {
    let (dst_words, _) = dst.as_chunks_mut::<2>();
    let (src_words, _) = src.as_chunks::<2>();
    match c {
        0 => {}
        1 => {
            for (d, s) in dst_words.iter_mut().zip(src_words) {
                d[0] ^= s[0];
                d[1] ^= s[1];
            }
        }
        _ => {
            let log_c = usize::from(TABLES.log[usize::from(c)]);
            for (d, s) in dst_words.iter_mut().zip(src_words) {
                let word = u16::from_le_bytes(*s);
                if word != 0 {
                    let product = TABLES.exp[usize::from(TABLES.log[usize::from(word)]) + log_c];
                    *d = (u16::from_le_bytes(*d) ^ product).to_le_bytes();
                }
            }
        }
    }
}

/// `dst ^= c * src` over native words, for the small matrices of the solver.
pub(crate) fn mul_acc_words(dst: &mut [u16], src: &[u16], c: u16) {
    match c {
        0 => {}
        1 => dst.iter_mut().zip(src).for_each(|(d, s)| *d ^= s),
        _ => {
            let log_c = usize::from(TABLES.log[usize::from(c)]);
            for (d, &s) in dst.iter_mut().zip(src) {
                if s != 0 {
                    *d ^= TABLES.exp[usize::from(TABLES.log[usize::from(s)]) + log_c];
                }
            }
        }
    }
}

pub(crate) mod kernel;
#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;

    /// Carry-less multiply, reduced by the field polynomial as it goes: the definition of the
    /// product, with no tables. The polynomial is written out so a wrong `POLY` cannot agree
    /// with itself.
    fn slow_mul(a: u16, b: u16) -> u16 {
        let (mut a, mut b, mut product) = (u32::from(a), u32::from(b), 0u32);
        while b != 0 {
            if b & 1 != 0 {
                product ^= a;
            }
            a <<= 1;
            if a & 0x1_0000 != 0 {
                a ^= 0x1_100B;
            }
            b >>= 1;
        }
        product as u16
    }

    fn slow_pow(base: u16, exponent: u64) -> u16 {
        (0..exponent).fold(1, |acc, _| slow_mul(acc, base))
    }

    /// Spread-out samples that include every awkward value: 0, 1, the generator, the polynomial's
    /// low bits, all-ones, and values around the byte boundary.
    fn samples() -> Vec<u16> {
        let mut v = vec![
            0, 1, 2, 3, 0xFF, 0x100, 0x101, 0x100B, 0x8000, 0x8001, 0xFFFF,
        ];
        v.extend((0..60u32).map(|i| (i.wrapping_mul(0x9E37) ^ (i << 11)) as u16));
        v
    }

    #[test]
    fn the_generator_has_order_65535() {
        assert_eq!(TABLES.exp[0], 1);
        assert_eq!(TABLES.exp[1], 2);
        assert_eq!(TABLES.exp[ORDER], 1);
        let mut seen = vec![false; ORDER + 1];
        for i in 0..ORDER {
            let x = usize::from(TABLES.exp[i]);
            assert_ne!(x, 0);
            assert!(!seen[x], "2^{i} repeats an earlier power");
            seen[x] = true;
            assert_eq!(usize::from(TABLES.log[x]), i);
        }
        assert!((1..ORDER).all(|i| TABLES.exp[i] != 1));
    }

    #[test]
    fn the_tables_are_the_slow_products_of_two() {
        let mut x = 1u16;
        for i in 0..ORDER {
            assert_eq!(TABLES.exp[i], x);
            x = slow_mul(x, 2);
        }
        assert_eq!(x, 1);
    }

    #[test]
    fn mul_matches_the_definition_for_every_left_operand() {
        let rights = samples();
        for a in 0..=u16::MAX {
            for &b in &rights {
                assert_eq!(mul(a, b), slow_mul(a, b), "{a:#x} * {b:#x}");
            }
        }
        for &a in &rights {
            for b in 0..=u16::MAX {
                assert_eq!(mul(a, b), slow_mul(a, b), "{a:#x} * {b:#x}");
            }
        }
    }

    /// Every pair, not a sample: 2^32 products against the definition, and every quotient of a
    /// product. Takes seconds in release and a long time in debug.
    #[test]
    #[ignore = "2^32 products; run with --release -- --ignored"]
    fn every_product_and_quotient_matches_the_definition() {
        use rayon::prelude::*;
        (0..=u16::MAX).into_par_iter().for_each(|a| {
            for b in 0..=u16::MAX {
                let product = mul(a, b);
                assert_eq!(product, slow_mul(a, b), "{a:#x} * {b:#x}");
                if let Some(divisor) = NonZeroU16::new(b) {
                    assert_eq!(div(product, divisor), a, "{product:#x} / {b:#x}");
                }
            }
        });
    }

    #[test]
    fn field_axioms_hold_on_samples() {
        let s = samples();
        for &a in &s {
            assert_eq!(mul(a, 1), a);
            assert_eq!(mul(a, 0), 0);
            assert_eq!(a ^ a, 0);
            for &b in &s {
                assert_eq!(mul(a, b), mul(b, a));
                for &c in &s {
                    assert_eq!(mul(mul(a, b), c), mul(a, mul(b, c)));
                    assert_eq!(mul(a, b ^ c), mul(a, b) ^ mul(a, c));
                }
            }
        }
    }

    fn nonzero(a: u16) -> NonZeroU16 {
        NonZeroU16::new(a).unwrap()
    }

    #[test]
    fn every_nonzero_element_has_an_inverse() {
        for a in 1..=u16::MAX {
            let i = inv(nonzero(a));
            assert_eq!(mul(a, i), 1, "{a:#x}");
            assert_eq!(inv(nonzero(i)), a);
        }
    }

    #[test]
    fn division_undoes_multiplication() {
        for &a in &samples() {
            for &b in samples().iter().filter(|&&b| b != 0) {
                assert_eq!(div(mul(a, b), nonzero(b)), a);
                assert_eq!(div(a, nonzero(b)), slow_mul(a, inv(nonzero(b))));
            }
        }
    }

    #[test]
    fn pow_matches_repeated_multiplication() {
        assert_eq!(pow(0, 0), 1);
        assert_eq!(pow(0, 1), 0);
        assert_eq!(pow(0, 65535), 0);
        for &a in &samples() {
            for e in [0, 1, 2, 3, 17, 255, 256, 1000] {
                assert_eq!(pow(a, e), slow_pow(a, e), "{a:#x}^{e}");
            }
        }
        for a in (1..=u16::MAX).step_by(251) {
            assert_eq!(pow(a, 65535), 1, "{a:#x}^65535");
            assert_eq!(pow(a, 65536), a);
            assert_eq!(pow(a, 3 * 65535 + 7), pow(a, 7));
        }
    }

    #[test]
    fn exp2_is_the_power_of_two() {
        assert_eq!(exp2(0), 1);
        assert_eq!(exp2(1), 2);
        assert_eq!(exp2(16), 0x100B);
        assert_eq!(exp2(65535), 1);
        assert_eq!(exp2(65535 + 3), 8);
    }

    #[test]
    fn the_first_input_constants_are_the_ones_the_spec_lists() {
        let constants: Vec<u16> = (0..11).map(|i| input_constant(i).unwrap()).collect();
        assert_eq!(
            constants,
            [2, 4, 16, 128, 256, 2048, 8192, 16384, 4107, 32856, 17132]
        );
    }

    #[test]
    fn input_constants_are_exactly_the_powers_of_two_of_order_65535() {
        // 65535 = 3 * 5 * 17 * 257, so 2^n has order 65535 exactly when no 2^(n * 65535 / p)
        // for a prime factor p brings it back to 1.
        let has_full_order = |n: u32| {
            [3u32, 5, 17, 257]
                .iter()
                .all(|p| pow(exp2(u64::from(n)), u64::from(65535 / p)) != 1)
        };
        let by_order: Vec<u16> = (1..ORDER as u32)
            .filter(|&n| has_full_order(n))
            .map(|n| n as u16)
            .collect();
        assert_eq!(by_order.len(), MAX_INPUT_SLICES);
        assert_eq!(by_order, INPUT_LOGS);
        assert_eq!(input_constant(MAX_INPUT_SLICES - 1), Some(exp2(65534)));
        assert_eq!(input_constant(MAX_INPUT_SLICES), None);
    }

    fn pseudo_bytes(seed: u32, len: usize) -> Vec<u8> {
        let mut state = seed | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 8) as u8
            })
            .collect()
    }

    fn words(bytes: &[u8]) -> Vec<u16> {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|w| u16::from_le_bytes(*w))
            .collect()
    }

    #[test]
    fn mul_acc_scales_every_little_endian_word_and_accumulates() {
        let mut src = pseudo_bytes(7, 4096);
        // Zero words must pass through, and so must 0xFFFF.
        src[10..14].fill(0);
        src[20..22].fill(0xFF);
        let start = pseudo_bytes(9, 4096);
        for c in [0u16, 1, 2, 3, 0x100B, 0xFFFF, 4107, 17132] {
            let mut dst = start.clone();
            mul_acc(&mut dst, &src, c);
            let (got, source, before) = (words(&dst), words(&src), words(&start));
            for i in 0..got.len() {
                assert_eq!(
                    got[i],
                    before[i] ^ slow_mul(c, source[i]),
                    "word {i}, c = {c:#x}"
                );
            }
        }
    }

    #[test]
    fn mul_acc_twice_cancels() {
        let src = pseudo_bytes(3, 1024);
        let start = pseudo_bytes(5, 1024);
        let mut dst = start.clone();
        mul_acc(&mut dst, &src, 0x1234);
        assert_ne!(dst, start);
        mul_acc(&mut dst, &src, 0x1234);
        assert_eq!(dst, start);
    }

    #[test]
    fn mul_acc_uses_only_whole_words_of_the_shorter_slice() {
        let src = [1u8, 0, 2, 0, 3, 0];
        for (c, want) in [(2u16, [2u8, 0, 4, 0, 0]), (1, [1, 0, 2, 0, 0])] {
            let mut dst = [0u8; 5];
            mul_acc(&mut dst, &src, c);
            assert_eq!(dst, want, "c = {c}");
        }
    }

    #[test]
    fn mul_acc_words_agrees_with_mul_acc() {
        let bytes = pseudo_bytes(11, 512);
        let source = words(&bytes);
        for c in [0u16, 1, 2, 0xABCD, 0xFFFF] {
            let mut by_words = vec![0u16; source.len()];
            mul_acc_words(&mut by_words, &source, c);
            let mut by_bytes = vec![0u8; bytes.len()];
            mul_acc(&mut by_bytes, &bytes, c);
            assert_eq!(by_words, words(&by_bytes), "c = {c:#x}");
        }
    }
}
