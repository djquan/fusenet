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
