# Fuzz targets

Needs nightly Rust and `cargo-fuzz`. Run from the repository root:

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run nzb_parse -- -max_total_time=600 -rss_limit_mb=512
```

AddressSanitizer's default 256 MB quarantine of freed memory alone pushes the process past
`-rss_limit_mb=512`, so shrink it. Leak detection is off because libFuzzer's own timer thread
is reported as a leak on macOS.

The corpus is gitignored. Seed it from the fixtures first:

```sh
mkdir -p fuzz/corpus/nzb_parse
for f in fixtures/nzb/*/*; do cp "$f" "fuzz/corpus/nzb_parse/$(basename "$(dirname "$f")").nzb"; done
```

## yenc_decode

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run yenc_decode -- -max_total_time=300 -rss_limit_mb=512
```

The first 10 bytes of each input are control bytes: two for the output capacity (little-endian
`u16`), eight for chunk sizes (each plus one, cycled). The rest is the NNTP stream. The target
decodes it chunked and in one feed, and fails on a panic, on `consumed` past the input, or if the
two outcomes differ.

Seed the corpus from the small fixtures (the 10 control bytes ask for a 4 KiB buffer and chunks
of 1 to 129 bytes):

```sh
mkdir -p fuzz/corpus/yenc_decode
for f in fixtures/yenc/single-part-small fixtures/yenc/all-byte-values fixtures/yenc/name-spaces-non-ascii fixtures/yenc/leading-dots; do
  { printf '\x00\x10\x00\x01\x07\x40\x03\x80\x11\x20'; cat "$f/article.yenc"; } > "fuzz/corpus/yenc_decode/$(basename "$f")"
done
```
