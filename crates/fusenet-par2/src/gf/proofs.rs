//! Kani proof harnesses for the GF(2^16) tables and operations. Run with
//! `cargo kani -p fusenet-par2` (about 30 minutes on an M4 Max; see the `par2-gf` skill).
//!
//! The claim: `mul`, `inv`, `div`, `pow` and `mul_acc` compute the operations of the field
//! GF(2)[x] / (0x1100B), that is, they agree with `definition`, a carry-less multiply that
//! reduces by the polynomial as it goes and uses no table. The solver, the repair engine and
//! every SIMD kernel built later stand on that.
//!
//! Two symbolic 16-bit operands against a 128K-entry table do not finish (one operand against
//! one lookup already takes about two and a half minutes), so the proof goes through the tables,
//! with each fact quantified over every index:
//!
//! 1. `exp[0] = 1`, `exp[i] != 0` and `exp[i + 1] = 2 * exp[i]` for `i < 65535`, so `exp[i] = 2^i`.
//! 2. `exp[i + 65535] = exp[i]`: the doubled half that `mul` relies on to skip a modulo, so
//!    `exp[i] = 2^i` up to `i = 131069`.
//! 3. `log[exp[i]] = i` for `i < 65535`. The 65535 powers are therefore distinct and nonzero, so
//!    they are all of the nonzero elements: every nonzero `a` is `2^log[a]`, `log[a] < 65535`, and
//!    the ring is a field. (Checked by enumeration: two nested lookups of a symbolic index do not
//!    finish.)
//!
//! With those, for nonzero `a` and `b`, `mul(a, b) = exp[log a + log b] = 2^(log a) * 2^(log b) =
//! a * b`, `inv(a) = exp[65535 - log a] = 2^(65535 - log a)` so `a * inv(a) = 2^65535 = 1`, and
//! `pow(a, e) = exp[(log a * e) mod 65535] = a^e`. The step "powers of 2 add their exponents when
//! multiplied" rests on the ring axioms of `definition`, which carry-less multiplication modulo a
//! polynomial satisfies; it is not a harness. The native test
//! `every_product_and_quotient_matches_the_definition` checks all 2^32 products directly.
//!
//! The harnesses at the end check each operation against `definition` directly, over every pair
//! of bytes (65536 cases), which the solver does finish. `mul_acc` is checked for a word.

use std::num::NonZeroU16;

use super::{ORDER, TABLES, div, inv, mul, mul_acc, pow};

/// The definition of the product: carry-less multiplication, reduced by the polynomial
/// x^16 + x^12 + x^3 + x + 1 as it goes. No tables, and the polynomial is written out here, not
/// taken from `super::POLY`, so a wrong constant in the code cannot make the two agree.
fn definition(a: u16, b: u16) -> u16 {
    let (mut a, mut b, mut product) = (u32::from(a), u32::from(b), 0u32);
    for _ in 0..16 {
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

fn nonzero(a: u16) -> NonZeroU16 {
    kani::assume(a != 0);
    let Some(a) = NonZeroU16::new(a) else {
        panic!("assumed nonzero");
    };
    a
}

// The tables ---------------------------------------------------------------------------------

#[kani::proof]
#[kani::unwind(17)]
fn exp_table_doubles_each_step() {
    assert_eq!(TABLES.exp[0], 1);
    let i: u16 = kani::any();
    kani::assume(usize::from(i) < ORDER);
    let i = usize::from(i);
    assert_ne!(TABLES.exp[i], 0);
    assert_eq!(TABLES.exp[i + 1], definition(TABLES.exp[i], 2));
}

#[kani::proof]
fn exp_table_repeats_after_the_order() {
    let i: u16 = kani::any();
    kani::assume(usize::from(i) < ORDER);
    let i = usize::from(i);
    assert_eq!(TABLES.exp[i + ORDER], TABLES.exp[i]);
}

/// By enumeration: the loop runs 65535 times with concrete values, so the solver has nothing to
/// decide and the cost is all in unrolling (about 8 minutes).
#[kani::proof]
#[kani::unwind(65537)]
fn log_inverts_exp() {
    let mut i = 0;
    while i < ORDER {
        assert_eq!(usize::from(TABLES.log[usize::from(TABLES.exp[i])]), i);
        i += 1;
    }
}

// The operations -----------------------------------------------------------------------------

#[kani::proof]
fn zero_absorbs_every_product() {
    let a: u16 = kani::any();
    assert_eq!(mul(a, 0), 0);
    assert_eq!(mul(0, a), 0);
}

#[kani::proof]
#[kani::unwind(17)]
fn mul_of_two_bytes_matches_the_definition() {
    let (a, b): (u8, u8) = (kani::any(), kani::any());
    let (a, b) = (u16::from(a), u16::from(b));
    assert_eq!(mul(a, b), definition(a, b));
}

#[kani::proof]
#[kani::unwind(17)]
fn the_inverse_of_a_byte_multiplies_to_one() {
    let a: u8 = kani::any();
    let a = nonzero(u16::from(a));
    let i = inv(a);
    assert_eq!(definition(a.get(), i), 1);
    assert_eq!(mul(a.get(), i), 1);
}

#[kani::proof]
#[kani::unwind(17)]
fn division_of_two_bytes_is_the_inverse_of_the_definition() {
    let (a, b): (u8, u8) = (kani::any(), kani::any());
    let b = nonzero(u16::from(b));
    let quotient = div(u16::from(a), b);
    assert_eq!(definition(quotient, b.get()), u16::from(a));
}

#[kani::proof]
#[kani::unwind(17)]
fn pow_of_a_byte_matches_repeated_multiplication() {
    let a: u8 = kani::any();
    let a = u16::from(a);
    assert_eq!(pow(a, 0), 1);
    assert_eq!(pow(a, 1), a);
    assert_eq!(pow(a, 2), definition(a, a));
    assert_eq!(pow(a, 3), definition(definition(a, a), a));
}

#[kani::proof]
fn pow_of_zero_is_zero_for_every_positive_exponent() {
    let e: u64 = kani::any();
    kani::assume(e != 0);
    assert_eq!(pow(0, e), 0);
}

// The kernel ---------------------------------------------------------------------------------

#[kani::proof]
#[kani::unwind(17)]
fn mul_acc_scales_a_little_endian_word_by_a_byte_coefficient() {
    let c: u8 = kani::any();
    let src: u8 = kani::any();
    let before: [u8; 2] = kani::any();
    let c = u16::from(c);
    let src = u16::from(src);
    let mut dst = before;
    mul_acc(&mut dst, &src.to_le_bytes(), c);
    assert_eq!(
        u16::from_le_bytes(dst),
        u16::from_le_bytes(before) ^ definition(c, src)
    );
}

#[kani::proof]
#[kani::unwind(3)]
fn mul_acc_by_zero_and_one_is_nothing_and_xor() {
    let src: [u8; 2] = kani::any();
    let before: [u8; 2] = kani::any();
    let mut dst = before;
    mul_acc(&mut dst, &src, 0);
    assert_eq!(dst, before);
    mul_acc(&mut dst, &src, 1);
    assert_eq!(
        u16::from_le_bytes(dst),
        u16::from_le_bytes(before) ^ u16::from_le_bytes(src)
    );
}
