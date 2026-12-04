---
name: par2-gf
description: Formal check that the GF(2^16) arithmetic behind PAR2 repair is the field the spec defines, and the differential tests that tie the SIMD kernels to it. Use when a change touches crates/fusenet-par2/src/gf.rs (the tables, mul, inv, div, pow, mul_acc) or gf/kernel.rs (the NEON, SSSE3, AVX2 and GFNI kernels, the split layout, mul_acc_many), or after anyone edits the Kani harnesses in gf/proofs.rs.
---

# PAR2 GF(2^16) arithmetic (Kani)

**Property.** `mul`, `inv`, `div`, `pow` and `mul_acc` in `gf.rs` compute the operations of the field
GF(2)[x] / (x^16 + x^12 + x^3 + x + 1) (polynomial 0x1100B): they agree with a table-free reference
that multiplies carry-less and reduces by the polynomial as it goes. **Harm if it breaks.** Every
recovery slice that repair rebuilds would be wrong. The slice checksums catch that after the
bytes are written, so repair would fail where it should succeed, and a faulty table would also
make `par2`-made recovery data unusable (fixtures check the tables against `par2`'s own bytes).

Tool: Kani 0.68 (CBMC 6.11), because it runs on the real Rust and every input in the bound is
checked, not sampled.

## Run it

```sh
cargo kani -p fusenet-par2
```

About 30 minutes on an M4 Max (1793 s measured for the whole command; the table has each harness's time from a run of its own). Expect
`Complete - 11 successfully verified harnesses, 0 failures`. The proof is sound when it
passes, but it is slow: run one harness with `--harness <name>`, and run the whole suite only
when `gf.rs` changed. Never run two Kani jobs at once.

Also run the native checks that cover the full operand space, which Kani cannot afford:

```sh
cargo test -p fusenet-par2 --lib gf
cargo test --release -p fusenet-par2 --lib -- --ignored every_product   # all 2^32 products, ~5 s
cargo test -p fusenet-par2 --test repair_fixtures                      # tables against par2's bytes
```

## What is proved

The harnesses live in `crates/fusenet-par2/src/gf/proofs.rs`. The solver does not finish two
symbolic 16-bit operands against a 128K-entry table (one symbolic index against one lookup takes
about 2.5 minutes, and two nested lookups of a symbolic index did not finish in 10 minutes), so the proof
goes through the tables, each fact quantified over every index, and the operations are then
checked on every pair of bytes.

| Harness | Proves | Time |
|---|---|---|
| `exp_table_doubles_each_step` | `exp[0] = 1`; for every `i < 65535`, `exp[i] != 0` and `exp[i+1] = 2 * exp[i]` (so `exp[i] = 2^i`) | 177 s |
| `exp_table_repeats_after_the_order` | `exp[i + 65535] = exp[i]` for every `i < 65535`: the doubled half that `mul` indexes into | 142 s |
| `log_inverts_exp` | `log[exp[i]] = i` for every `i < 65535`, by enumeration (65535 concrete iterations; the cost is all unrolling) | 456 s |
| `zero_absorbs_every_product` | `mul(a, 0) = mul(0, a) = 0` for all 16-bit `a` | 3 s |
| `mul_of_two_bytes_matches_the_definition` | `mul(a, b) = definition(a, b)` for all 65536 pairs of bytes | 279 s |
| `the_inverse_of_a_byte_multiplies_to_one` | for every nonzero byte `a`, `a * inv(a) = 1` by `definition` and by `mul` | 32 s |
| `division_of_two_bytes_is_the_inverse_of_the_definition` | `definition(div(a, b), b) = a` for all bytes `a` and nonzero bytes `b` | 558 s |
| `pow_of_a_byte_matches_repeated_multiplication` | `pow(a, e)` for `e` 0 to 3 and every byte `a` equals repeated `definition` | 20 s |
| `pow_of_zero_is_zero_for_every_positive_exponent` | `pow(0, e) = 0` for every `e != 0` | 2 s |
| `mul_acc_scales_a_little_endian_word_by_a_byte_coefficient` | one word: `dst ^= c * src` for every byte `c` and byte `src` (as 16-bit words), any `dst` | 309 s |
| `mul_acc_by_zero_and_one_is_nothing_and_xor` | `c = 0` leaves `dst`, `c = 1` XORs the word, for any words | 3 s |

How the table lemmas give the general result. `exp[i] = 2^i` for `i < 131070` follows from the
first two harnesses. The third makes the 65535 values `exp[0..65535]` pairwise distinct and
nonzero, so they are all the nonzero elements: every nonzero `a` is `exp[log a]` and
`log a < 65535`, and the ring is a field. Then for nonzero `a`, `b`:

- `mul(a, b) = exp[log a + log b] = 2^(log a) * 2^(log b) = a * b`;
- `inv(a) = exp[65535 - log a]`, so `a * inv(a) = 2^65535 = 1`;
- `pow(a, e) = exp[(log a * e) mod 65535] = a^e`.

The one step that is not a harness is "powers of 2 add their exponents when multiplied", which
is the ring axioms of carry-less multiplication modulo a polynomial. The byte harnesses and the
2^32 native test check the operations themselves on the cases they cover.

## Assumptions and what is left out

- **Bound on the operations.** `mul`, `inv`, `div`, `pow` and `mul_acc` are checked directly on
  every byte operand (and `pow` for exponents 0 to 3). Beyond bytes the claim rests on the table
  lemmas and the native `every_product_and_quotient_matches_the_definition` test, which compares
  all 2^32 products and every quotient of a product with `definition`. That test is native, not a
  proof, but it is complete.
- `mul_acc` is proved for one word. The loop over words, the byte order and the odd-length rule
  (whole words of the shorter slice) are covered by the unit tests, the fixtures (repaired bytes
  equal `par2`'s) and the property tests.
- The polynomial is written out in `definition` as `0x1_100B`, not taken from `POLY`, so a wrong
  constant in `gf.rs` is a failure and not a self-consistent pass.
- `input_constant` (the spec's constants, powers of two whose exponent is not divisible by 3, 5,
  17 or 257) is not in the Kani proof: four `pow` calls per symbolic index do not finish. The unit
  tests check the spec's own list of the first eleven constants, that exactly 32768 exponents
  qualify, and that each constant has order exactly 65535 by testing `c^(65535/p) != 1` for every
  prime factor `p`.
- `log[0]` is unused and not checked; `mul` and `inv` never read it.
- Loop bounds come from `#[kani::unwind]`; Kani fails the harness if a bound is too small. The
  `definition` loop runs 16 times, hence `unwind(17)`.
- Tables are built at compile time by `build_tables`; the harnesses read the same `TABLES`
  static the code uses.

## Seen to fail

Each scratch break below was applied to the real code, caught (every failure came back within
30 seconds), and reverted:

| Break | Caught by |
|---|---|
| `gf.rs` `POLY` set to `0x1_100D` | `exp_table_doubles_each_step`: `assertion failed: TABLES.exp[i + 1] == definition(TABLES.exp[i], 2)` |
| `build_tables` stores `x ^ 1` in the doubled half of `exp` | `exp_table_repeats_after_the_order`: `assertion failed: TABLES.exp[i + ORDER] == TABLES.exp[i]` |
| `build_tables` stores `i + 1` as `log[x]` | `log_inverts_exp`: `assertion failed: ... TABLES.log[...TABLES.exp[i]] == i` |
| `mul` indexes `exp[log a + log b + 1]` | `mul_of_two_bytes_matches_the_definition`: `assertion failed: mul(a, b) == definition(a, b)` |
| `inv` indexes `exp[ORDER - 1 - log a]` | `the_inverse_of_a_byte_multiplies_to_one`: `assertion failed: definition(a.get(), i) == 1` |
| `pow` adds 1 to the exponent of the result | `pow_of_a_byte_matches_repeated_multiplication`: `assertion failed: pow(a, 0) == 1` |
| `mul_acc` reads words big-endian | `mul_acc_scales_a_little_endian_word_by_a_byte_coefficient`: `assertion failed: u16::from_le_bytes(dst) == ...` |

## Reading a result

- A harness fails with a counterexample: Kani prints the failing assertion and the values of
  the symbolic input. Compute `definition` for those values by hand and see which of table or
  operation disagrees. That is a real bug unless the failure is `unwinding assertion` (raise
  `#[kani::unwind]` for that harness) or CBMC reports out of memory (the harness is too large;
  shrink it, do not weaken the assertion).
- A harness that runs for more than the time in the table is stuck on the solver, not slow:
  nested lookups of a symbolic index are the usual cause. Make one operand a byte, or enumerate,
  as the existing harnesses do.
- `exp_table_doubles_each_step` failing means `build_tables` or the polynomial changed. Check the
  polynomial against the spec (0x0001100B) before anything else.

## When a change is intended

1. Edit `gf.rs` as needed.
2. Run the harnesses for what changed: the three table harnesses if `build_tables`, `POLY` or the
   table layout changed, the operation harnesses if `mul`, `inv`, `div`, `pow` or `mul_acc`
   changed. Run the native checks above.
3. If you add an operation, add a harness that compares it with `definition` over every byte,
   and extend `every_product_and_quotient_matches_the_definition`.
4. The SIMD kernels in `gf/kernel.rs` (NEON, SSSE3, AVX2, GFNI) are not covered by these
   harnesses. They are tied to the proved scalar `mul_acc` by differential tests, never by a
   second reference: `assert_kernels_agree` runs every kernel the machine has against `mul_acc`
   on the same bytes, through `mul_acc` and through the split layout and `mul_acc_many`
   (`assert_many_agree`), for all 65536 coefficients over random lengths and offsets, on every
   16-bit word, and on long and mismatched slices; `mul_acc_many` is also checked for source
   counts past one pass of the GFNI kernel; the GFNI matrices are checked against `mul` bit by
   bit and the split-nibble and affine tables entry by entry for every coefficient; the par2
   fixtures are repaired with each kernel forced in turn; and the `gf_kernels` fuzz target feeds
   them arbitrary inputs. A changed or new kernel
   must pass all three on every architecture it targets. On an Apple Silicon Mac the x86 kernels
   run under Rosetta 2 (`ROSETTA_ADVERTISE_AVX=1` is needed for AVX2 to be detected):

   ```sh
   cargo test -p fusenet-par2 --lib kernel
   cargo test -p fusenet-par2 --test repair_fixtures
   ROSETTA_ADVERTISE_AVX=1 cargo test -p fusenet-par2 --target x86_64-apple-darwin --lib kernel
   ROSETTA_ADVERTISE_AVX=1 cargo test -p fusenet-par2 --target x86_64-apple-darwin --test repair_fixtures
   ```
5. Once all harnesses and the native tests pass at the new commit, update the sync commit below
   to that commit.

## Coverage record

Last confirmed against: `b33b52556a77ea11423a92309d11bb02a5e0a6f4`

If any of these changed after that commit, rerun and recheck before trusting this skill:
`crates/fusenet-par2/src/gf.rs` (everything outside `mod tests`), `crates/fusenet-par2/src/gf/proofs.rs`.
A change to `crates/fusenet-par2/src/gf/kernel.rs` alone needs the differential runs in step 4,
not Kani.

```sh
git diff b33b52556a77ea11423a92309d11bb02a5e0a6f4 -- crates/fusenet-par2/src/gf.rs crates/fusenet-par2/src/gf/proofs.rs
```
