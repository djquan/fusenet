---
name: yenc-roundtrip
description: Formal check that fusenet-yenc decodes whatever its encoder writes. Use when a change touches crates/fusenet-yenc/src/encode.rs, decode.rs, header.rs or crc.rs, or after anyone edits the Kani harnesses in decode/proofs.rs.
---

# yEnc round trip (Kani)

**Property.** `Decoder::feed` on `encode_article(x)` returns `x` with a verified CRC and consumes
the whole article. Proved for every `x` of 0 to 16, 255, 256, 65535 or 768000 bytes (every byte
value) at line lengths 1, 3 and 128, fed in pieces at the boundaries `encode_article` writes; the
data lines alone are proved for every length and every line length. In one piece, the proof
covers inputs of 0 or 1 bytes at line lengths 1 to 3. **Harm if it breaks.** The engine would write corrupt bytes to disk, or reject good
articles and refetch them from another server for nothing.

Tool: Kani 0.68 (CBMC 6.11), because it runs on the real Rust and every input in the bound is
checked, not sampled. The model checker route (TLA+) fits ordering questions; this is a question
about one function pair.

## Run it

```sh
cargo kani -Z stubbing -p fusenet-yenc
```

Needs `cargo kani` ([Kani's install guide](https://model-checking.github.io/kani/install-guide.html)). About 21 minutes on an M4 Max
(1279 s measured with fuzzers running beside it, peak 8.3 GB). Expect
`Complete - 31 successfully verified harnesses, 0 failures`. Run
a single harness with `--harness <name>`. Never run two Kani jobs at once: the larger harnesses
reach several GB each, and `data_lines_round_trip_*` runs out of memory above 25 GB if its bound
is raised to two bytes.

Also run the native checks that cover what Kani cannot afford:

```sh
cargo test -p fusenet-yenc --test exhaustive --test roundtrip
```

## What is proved

The harnesses live in `crates/fusenet-yenc/src/decode/proofs.rs`. One harness over the whole
article does not finish, so the proof chains three sections through the decoder state each one
leaves behind (the module comment has the diagram):

| Harness | Proves | Covers |
|---|---|---|
| `head_leaves_the_data_state_len_{0,1}_line_*` | A fresh decoder fed `write_head` output is in the data phase with the right header (name `a`, size, range) | `Decoder::run`, `keyword_line`, `header::parse_begin`, `write_head` |
| `data_lines_round_trip_1_line_{1,2,3}` | From that state, `write_lines(x)` decodes to exactly `x` for all 256 bytes, with the decoder back at a line start and every byte hashed | `Decoder::run`, `decode_line`, `emit`, `sync_crc`, `write_lines` |
| `data_lines_cannot_start_a_keyword_or_terminator_{1,2}` | `write_lines` never writes `=y` or a lone `.` at a line start, for inputs up to 2 bytes | `write_lines` |
| `tail_completes_the_article_len_{0,1}` | From the post-data state, `write_tail` finishes the article with `Done`, the right length, range and a verified CRC | `keyword_line`, `header::parse_end`, `verify`, `finish_article`, `write_tail` |
| `head_and_tail_len_{2..16,255,256,65535,768000}` | The `head_` property at line lengths 1, 3 and 128, and the `tail_` property, at that size | as the `head_` and `tail_` rows |
| `a_data_byte_round_trips_at_any_column_of_any_line_length` | Induction step: from the decoder state that matches the encoder's column (line start at 0, inside a line after), the bytes `write_byte` writes for any byte, at any column of any line length, decode to that byte at the next position, touch no other byte of `out`, and leave the state matching the returned column | `Decoder::run`, `start_line`, `decode_line`, `emit`, `sync_crc`, `write_byte` |
| `the_last_line_break_returns_to_a_line_start` | Induction end: `end_lines` at any column takes the decoder to a line start and decodes nothing | `Decoder::run`, `end_lines` |

The two `cannot_start` harnesses justify two stubs in the one-piece data-lines harness
(`keyword_line` and `finish_article` are assumed unreachable there). The induction harnesses stub
the same two paths with functions that fail the proof if reached, so they need no lemma. If you
change how `write_byte` escapes or doubles characters, both must keep passing.

How the induction gives any length: `after_head` is the state at column 0 (the base); each byte
`write_lines` writes goes through `write_byte`, whose harness takes the column-matched state to
the next one with the byte at its position; `end_lines` closes the last line. The size enters only
through the head and tail, which is why those are proved per size.

## Assumptions and what is left out

- Scalar kernel only. Under `cfg(kani)` `Decoder::new` always picks `Kernel::Scalar`, and
  `assert_same_state` checks it. The vector kernels in `src/decode/simd/` (NEON, SSE2, SSSE3,
  AVX2, AVX-512) are out of reach: CBMC does not model the intrinsics, and a 64-byte block is far past
  the input bound Kani can afford. They are tied to this proved scalar decoder by differential
  tests instead: `cargo test -p fusenet-yenc --test kernels` (every kernel the CPU runs, feed
  by feed against scalar) and the `yenc_decode` fuzz target, which compares the same way. On
  an Apple Silicon Mac, run the x86 kernels under Rosetta with
  `ROSETTA_ADVERTISE_AVX=1 cargo test -p fusenet-yenc --target x86_64-apple-darwin --test kernels`;
  without the variable Rosetta hides AVX2 and that kernel goes untested.
- Feeding in pieces. The induction feeds each byte's output as its own chunk, and the chain feeds
  head, data and tail separately. That one feed of the whole article gives the same is assumed,
  not proved: the decoder keeps all its state in `Decoder` and reads each byte once, and the
  proptests and the fuzz target compare chunked and whole decoding. The one-piece harness proves
  it only for one byte; two bytes ran out of memory at 25 GB, so `tests/exhaustive.rs`
  enumerates every input up to 2 bytes and every 3-byte input over 11 critical and ordinary
  values, at line lengths 1 to 4.
- Sizes and line lengths in the head and tail. A symbolic size (up to 9) ran past 55 minutes and
  15 GB, and a symbolic line length (up to 999) past 10 minutes, because the solver forks on every
  decimal digit. So the head and tail are proved per size, at line lengths 1, 3 and 128 (the
  decoder skips `line=`, so other values differ only in the digits it skips).
- The step harness takes write positions 0 to 3 in a buffer of up to 4 bytes. The decoder treats
  every position alike (it compares the position with the limit and the buffer length only).
- Single-part articles named `a`. Multi-part headers, long names and multi-line data are covered
  by `tests/roundtrip.rs` (proptest), `tests/fixtures.rs` and the `yenc_decode` fuzz target.
- CRC: under `cfg(kani)`, `crc.rs` swaps `crc32fast` for a constant. The proof assumes the same
  bytes give the same CRC. That the decoder hashes exactly the bytes it writes is checked by the
  proptests, which compare against `crc32fast::hash`, and by the reference fixtures.
- Keyword-line buffer: 64 bytes under `cfg(kani)`, 2048 in production (`MAX_KEYWORD_LINE`).
  Overlong-line handling is tested natively only.
- The article is fed as three chunks (head, data lines, tail). Other chunk splits are covered by
  the proptests and the fuzz target, which compares chunked and whole-article decoding.
- Loop bounds come from `#[kani::unwind]`; Kani fails the harness if a bound is too small.

## Seen to fail

Each scratch break below was applied to the real code, caught, and reverted:

| Break | Caught by |
|---|---|
| `encode.rs` stops escaping `=` | `data_lines_round_trip_1_line_1`: `data lines rejected` |
| `encode.rs` stops doubling a leading `.` | `data_lines_cannot_start_a_keyword_or_terminator_1`: `assertion failed: !lone_dot` |
| `decode.rs` `ESCAPE_OFFSET` set to `64 + 41` | `data_lines_round_trip_1_line_1`: `assertion failed: out == data` |
| `encode.rs` stops escaping `=` (in `write_byte`) | `a_data_byte_round_trips_at_any_column_of_any_line_length`: `data byte rejected`, `out[at] == ...`, `actual.mode == expected.mode` |
| `encode.rs` stops doubling a leading `.` | `a_data_byte_round_trips_at_any_column_of_any_line_length`: `a data byte ended the article` |
| `decode.rs` `ESCAPE_OFFSET` set to `64 + 41` | `a_data_byte_round_trips_at_any_column_of_any_line_length`: `out[at] == ...` |

## Reading a result

- A harness fails with a counterexample: Kani prints the failing assertion and the values of
  the symbolic input. Read the byte value, run `encode_article` on it by hand, and see which
  of encoder or decoder disagrees. That is a real bug unless the failure is `unwinding
  assertion` (raise `#[kani::unwind]` for that harness) or CBMC reports out of memory (the
  harness is too large; shrink it, do not weaken the assertion).
- `assert_same_state` failing in a `head_` or `data_lines_` harness means the decoder's private
  state changed shape. Decide whether the decoder is wrong or the intended state changed; if the
  latter, update `after_head` and `after_data` to match and say why.
- `kani::cover!` lines must stay `SATISFIED`; `UNSATISFIABLE` means a harness became vacuous.

## When a change is intended

1. Edit `encode.rs`, `decode.rs`, `header.rs` or `crc.rs` as needed.
2. Run the command above. If a harness fails because the behavior changed on purpose, update
   the harness and the table above in the same change, and keep the assertion strength.
3. If you add a decoder field, add it to `assert_same_state`. If you add a byte class the
   encoder escapes or doubles, check the `cannot_start` lemma still holds.
4. Raise the input bound only if memory allows; otherwise extend `tests/exhaustive.rs`.
5. Once all harnesses and the exhaustive tests pass at the new commit, update the sync commit
   below to that commit.

## Coverage record

Last confirmed against: `5f3e0b1646498ba351353b0a47506fb77b6da576`

If any of these changed after that commit, rerun and recheck before trusting this skill:
`crates/fusenet-yenc/src/decode.rs`, `crates/fusenet-yenc/src/decode/proofs.rs`,
`crates/fusenet-yenc/src/encode.rs` (`write_head`, `write_lines`, `write_byte`, `end_lines`, `write_tail`),
`crates/fusenet-yenc/src/header.rs`, `crates/fusenet-yenc/src/crc.rs`. A change confined to
`crates/fusenet-yenc/src/decode/simd*` needs the differential tests above, not a Kani rerun.

```sh
git diff 5f3e0b1646498ba351353b0a47506fb77b6da576 -- crates/fusenet-yenc/src
```
