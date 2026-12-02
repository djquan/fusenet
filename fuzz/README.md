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

## rar_open

Opens arbitrary bytes as a single RAR volume and extracts every entry, asserting that nothing
is written past an entry's `unpacked_size`. Even-length inputs also pass a password, so encrypted
headers and data are reachable. Each input runs twice: as given, and with every header CRC
rewritten (RAR 4 and RAR 5 framing), because a mutated header otherwise dies at its checksum
and the field parsers never see it.

Raw inputs can pick any PBKDF2 count up to 2^24, which costs seconds under ASAN, so expect a
few slow units in a long run.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run rar_open -- -max_total_time=300 -rss_limit_mb=512 -max_len=131072
```

Seed the corpus from the fixtures (the volumes of every case except the BLAKE2sp vectors):

```sh
mkdir -p fuzz/corpus/rar_open
for d in fixtures/rar/*/; do
  c=$(basename "$d"); [ "$c" = blake2sp-vectors ] && continue
  for f in "$d"*; do
    b=$(basename "$f"); [ "$b" = expected.sha256 ] && continue
    cp "$f" "fuzz/corpus/rar_open/$c--$b"
  done
done
```

## par2_scan

Scans arbitrary bytes as one PAR2 file, merges the scan into a recovery set, and when that works
checks the invariants the engine relies on: slice counts match file lengths, every recovery block
lies inside the input, `identify` and `candidates` agree, and `verify_file` runs over the input as
file content. Each input runs twice: as given, and with the MD5 of every packet that is framed well
enough to find recomputed, because a mutated packet otherwise dies at its checksum before the body
parsers see it.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run par2_scan -- -max_total_time=300 -rss_limit_mb=512 -max_len=65536
```

Seed the corpus from the fixtures (the PAR2 files of every case):

```sh
mkdir -p fuzz/corpus/par2_scan
for d in fixtures/par2/*/; do
  c=$(basename "$d")
  for f in "$d"*; do
    [ -f "$f" ] && [ "$(head -c 4 "$f")" = PAR2 ] && cp "$f" "fuzz/corpus/par2_scan/$c--$(basename "$f")"
  done
done
```

## rar5_unpack

Drives the RAR 5.0 decompressor with arbitrary packed bytes. The first six bytes of the input
are parameters (dictionary 128 KiB to 1 MiB, algorithm version 0 or 1, method, declared
unpacked size up to 16 MiB, and whether the rest is split into two entries of one solid chain);
the target wraps the packed bytes in a valid archive, with correct header CRCs and no data
checksum, so every input reaches the decoder. It extracts both entries in order, then extracts
only the second from a fresh archive, which decodes the first into a sink. The writer refuses
bytes past 32 MiB so a few bytes of long matches cannot run for minutes.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run rar5_unpack -- -max_total_time=3600 -rss_limit_mb=512 -max_len=262144
```

Seed it from the fixtures (the first entry of every plain RAR 5.0 volume that is compressed and
at most 16 MiB):

```sh
python3 -I fuzz/seed_rar5_unpack.py fixtures/rar fuzz/corpus/rar5_unpack
```

The hand-written `rar5-bad-*` fixtures make good seeds for the error paths; the script includes
them. A run executes about 500 inputs a second under ASAN, most of it zero-filling the decoder's
256 KiB minimum window for each entry.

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
