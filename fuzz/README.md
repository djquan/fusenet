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

## rar4_unpack

Drives the RAR 2.9 / 3.x decoder directly on arbitrary bytes, so LZ blocks, PPMd blocks and filters
are reachable without the container in the way. The first byte picks the dictionary (64 KiB
shifted left by its low three bits) and whether the rest is two entries, the second solid. Four
bytes give the first entry's unpacked size (cut to 4 MiB); a second entry takes its size from its
first three bytes. The target asserts that nothing is written past the declared size, that success
writes exactly that many bytes, and, for a quarter of the inputs, that feeding the packed stream a
few bytes at a time changes nothing. PPMd memory is held to 8 MiB (`Unpack3::with_ppmd_limit`) so a
model's allocation does not dominate; a header that asks for more is corrupt.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run rar4_unpack -- -max_total_time=3600 -rss_limit_mb=512 -max_len=32768
```

Seed the corpus from the RAR 4 fixtures (one seed per compressed entry, and two-entry seeds for
solid runs):

```sh
python3 -I fixtures/scripts/rar/make-fuzz-seeds.py . fuzz/corpus/rar4_unpack
```
