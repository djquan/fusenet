# fusenet-yenc

A yEnc decoder fused with NNTP framing, and the matching encoder. It does no IO. The decoder takes a `BODY` response chunk by chunk as it comes off the socket: it removes dot stuffing, finds the `\r\n.\r\n` terminator, checks the `=ybegin`, `=ypart` and `=yend` lines and the CRC32, and writes the decoded bytes into a buffer you give it. One pass over the bytes does all of it.

## Entry points

| Item | Role |
| --- | --- |
| `Decoder::new()` | A decoder that uses the fastest `Kernel` this CPU supports |
| `Decoder::feed(input, out)` | Decodes as much of `input` as it can into `out` and returns a `Feed`: bytes consumed, and `Status::NeedMore` or `Status::Done(Part)` |
| `Decoder::with_window(max_part)` | Writes a part through a window the caller drains, so no buffer holds the whole part. The engine uses this |
| `Part`, `Crc` | The part's name, file size, position in the file, length, and `Crc::Verified` or `Crc::NotProvided` |
| `Kernel` | `Scalar`, `Neon`, `Sse2`, `Ssse3`, `Avx2`, `Avx512`. `Kernel::is_supported()` checks this CPU; `Decoder::with_kernel` picks one |
| `encode_article(data, &EncodeOptions)` | A complete `BODY` payload, dot-stuffed and terminated |

## Example

```rust
use fusenet_yenc::{Crc, Decoder, EncodeOptions, Status, encode_article};

fn main() -> Result<(), fusenet_yenc::DecodeError> {
    let data = b"hello, usenet";
    let article = encode_article(
        data,
        &EncodeOptions {
            name: b"hello.txt",
            file_size: data.len() as u64,
            ..EncodeOptions::default()
        },
    );

    let mut decoder = Decoder::new();
    let mut out = vec![0; 1024];
    let feed = decoder.feed(&article, &mut out)?;
    let Status::Done(part) = feed.status else {
        unreachable!("the encoder wrote the terminator");
    };
    assert_eq!(&out[..part.len], data);
    assert_eq!(part.name, b"hello.txt");
    assert!(matches!(part.crc, Crc::Verified(_)));
    Ok(())
}
```

This example runs as a doctest (`cargo test -p fusenet-yenc --doc`).

## Tests

- `tests/roundtrip.rs` checks with proptest that the decoder gives back whatever the encoder wrote, for arbitrary bytes, names, line lengths and chunk splits, and probes hostile input.
- `tests/kernels.rs` runs every kernel this CPU supports against the scalar decoder on the same bytes, splits and output sizes. A kernel the CPU lacks is skipped, so run it on a machine with AVX-512 to test that kernel.
- `tests/fixtures.rs` decodes the articles in [`fixtures/yenc/`](../../fixtures/yenc/), made by the node `yencode` reference encoder. `tests/exhaustive.rs`, `tests/decode.rs` and `tests/encode.rs` cover the rest.
- `benches/decode.rs` times each kernel this CPU supports on a 700 KiB article, CRC32 included.
- The `yenc_decode` fuzz target runs arbitrary streams through the scalar decoder and every vector kernel and fails on any difference ([`fuzz/README.md`](../../fuzz/README.md)).
- The [`yenc-roundtrip`](../../.claude/skills/yenc-roundtrip/SKILL.md) skill proves the round trip with Kani for bounded inputs. The harnesses are in `src/decode/proofs.rs`.

## Safety

- The decoder never writes past `out`. A part that declares more bytes than `out` holds fails with `DecodeError::OutputTooSmall` before any data is written.
- A keyword line longer than `MAX_KEYWORD_LINE` (2048 bytes) is refused.
- A part is `Done` only when the terminator was seen and its size agrees with its keyword lines. A CRC32 the article declares must match (`DecodeError::CrcMismatch`); an article without one ends with `Crc::NotProvided`.
- The vector kernels are the only `unsafe` code in the crate, in `src/decode/simd.rs` and `src/decode/simd/`. They run only after runtime CPU feature detection, and hand any block they are not sure of back to the scalar decoder, which is the reference.
