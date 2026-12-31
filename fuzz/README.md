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

## Last long run

2026-12-02, M4 Max (16 cores), shared with other work (load average from 9 to over 200 during the
first wave). Each target ran for one hour in libFuzzer fork mode with two workers
(`-fork=2 -ignore_crashes=1`), from the corpora seeded as below and the `-max_len` each section
gives, with `ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`. `cov` and `ft` are libFuzzer's
final edge and feature counts.

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `nzb_parse` | 35,389,380 | 2604 | 13260 | 2714 | 0 |
| `yenc_decode` | 90,335,195 | 755 | 3107 | 987 | 0 |
| `nntp_response` | 8,938,221 | 2536 | 9568 | 1075 | 1, the target's real clock (see below) |
| `nntp_response`, rerun (`-jobs=2`) | 16,608,609 | 2558 | 9751 | 756 | 0 |
| `nntp_response`, paused clock, 30 minutes (`-jobs=2`) | 10,271,837 | 2729 | 10172 | 1263 | 0 |
| `par2_scan` | 3,496,295 | 3129 | 12657 | 1156 | 0 |
| `gf_kernels` | 615,636,389 | 329 | 627 | 79 | 0 |
| `rar_open` | 1,840,851 | 4022 | 17632 | 1688 | 1, in the target's CRC repair |
| `rar_open`, 15 minutes after the fix | 650,889 | 4048 | 18378 | 1505 | 0 |
| `rar4_unpack` | 1,821,575 | 1858 | 9121 | 871 | 10, one PPMd bug |
| `rar4_unpack`, after the fix | 1,574,543 | 1919 | 9914 | 836 | 0 |
| `rar5_unpack` | 3,531,782 | 1057 | 3881 | 384 | 0 |
| `journal_replay` | 37,311,376 | 942 | 4591 | 869 | 0 |

The x86_64 kernels ran under Rosetta 2 for ten minutes each, built with
`cargo +nightly fuzz build --target x86_64-apple-darwin` (needs `rustup target add
x86_64-apple-darwin --toolchain nightly`) and run with `ROSETTA_ADVERTISE_AVX=1`, under which
the x86_64 build detects SSE2, SSSE3 and AVX2 (without it, AVX2 is not detected). libFuzzer and
AddressSanitizer work there unchanged.

| Target (x86_64, Rosetta) | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `yenc_decode` | 2,021,306 | 583 | 2305 | 590 | 0 |
| `gf_kernels` | 31,303,896 | 344 | 924 | 111 | 0 |

What the crashes were:

- `rar4_unpack`: a PPMd symbol that failed part way left a half-updated model marked ready, and a
  following solid entry without a model reset walked it out of its arena. Fixed in
  `unpack3/ppmd.rs` (the model is dropped when a symbol fails); regression test
  `a_ppmd_model_cut_off_mid_symbol_is_not_continued`. All ten inputs were this bug.
- `rar_open`: the target's own RAR 5 CRC repair computed `pos + 4` with overflow after a header
  whose data size reached past `usize`. The crate was not involved.
- `nntp_response`: one input crashed in a fork-mode child, whose log fork mode deletes. The
  target ran both sessions on the real clock with a 5 s idle timeout, and the input uses a 1-byte
  pipe, so the cut session makes thousands of reads; a stall of the process during one of them
  timed it out in that session only. Stopping the process for 6 s (`SIGSTOP`) during replays
  failed it every time, with a timeout in the cut session against a clean whole session; stops of
  2 s never did. The crate was not involved. The target now runs on a paused clock (see
  `nntp_response` below); the same input survives twelve 6 s stops. The last row is a plain
  `-jobs=2` run of the fixed target, 2026-12-02, load average from 41 down to 4.

Short runs of the Newznab targets, 2026-12-05, on a Framework 13 (24 threads, a 27 W charger, other
work running), one worker, 300 seconds each with `ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`,
from the corpora seeded as below and kept from a first 300 second run of the same targets on the
code before the last change to `read_feed` (a cut inside a tag is `Truncated`). These are smoke
runs, not long ones:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `newznab_rss` | 1,351,239 | 3349 | 15811 | 2770 | 0 |
| `newznab_caps` | 4,035,235 | 2738 | 11840 | 2647 | 0 |

Short runs of the import targets, 2026-12-06, on the same machine, one worker, 300 seconds each with
`ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`, from the corpora seeded as below. These too are smoke runs, not long
ones:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `sabnzbd_ini` (`-max_len=65536`) | 307,865 | 2550 | 10103 | 1584 | 0 |
| `prowlarr_backup` (`-max_len=300000`) | 717,426 | 3632 | 12872 | 1489 | 0 |

Short runs of the series targets, 2026-12-08, on the same machine (a load average of about 2 from other work), both at once
with one worker each, 300 seconds each with `ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`, from the corpora seeded as
below and grown by earlier runs. `release_title` found a crash in its first minute (a range that covered an episode the
list already had listed it twice, `S01E02E1-5`), fixed with a regression test in `crates/fusenet-tv/tests/release.rs`; the
run below is of the fixed code. These too are smoke runs, not long ones:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `release_title` (`-max_len=1100`) | 13,833,851 | 1028 | 4237 | 1568 | 0 |
| `tvmaze_show` (`-max_len=200000`) | 2,116,102 | 3169 | 12992 | 2875 | 0 |

Short runs of the targets that read hostile formats, 2026-12-12, on the same machine (other builds running), one
worker each and up to six at once, 300 seconds each with `ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0` and the
`-max_len` each section gives (`nzb_parse` 262144), from corpora seeded as below. `nzb_parse`, `newznab_rss`,
`newznab_caps`, `tvmaze_show` and `prowlarr_backup` ran again after that day's changes to their code; the table has
those runs, `tvmaze_show`'s from the corpus with Sherlock's specials. `release_title` and `sabnzbd_ini` give the counts of
libFuzzer's last line before its final stats. None found a crash. These too are smoke runs, not long ones:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `nzb_parse` | 1,722,773 | 2385 | 11245 | 1796 | 0 |
| `yenc_decode` | 568,293 | 726 | 2918 | 668 | 0 |
| `nntp_response` | 119,794 | 2645 | 9466 | 778 | 0 |
| `par2_scan` | 34,525 | 3299 | 12042 | 875 | 0 |
| `rar_open` | 8,057 | 4484 | 15292 | 576 | 0 |
| `newznab_rss` | 912,726 | 3263 | 15327 | 2558 | 0 |
| `newznab_caps` | 3,569,389 | 2869 | 12029 | 2659 | 0 |
| `sabnzbd_ini` | 134,137 | 2511 | 9820 | 1322 | 0 |
| `prowlarr_backup` | 572,133 | 3992 | 14474 | 1363 | 0 |
| `release_title` | 8,692,691 | 1103 | 4409 | 1773 | 0 |
| `tvmaze_show` | 809,141 | 3295 | 12759 | 2104 | 0 |

`release_title` ran again on 2026-12-21, after it was given the names of daily shows and anime, for 600 seconds from the
names of `tests/release.rs` and `tests/numbering.rs`: 2,580,244 runs, no crash. The runs before it found two, both a read past
the end of a name (`E00-` at its end), which `a_range_with_nothing_after_its_dash_is_read_to_the_end` holds.

Short runs of the movie targets, 2026-12-21, on the same machine with builds running, one worker each, 300 seconds each,
from corpora seeded as below. Neither found a crash:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `movie_title` | 869,085 | 1452 | 5962 | 2214 | 0 |
| `tmdb_movie` | 13,909,785 | 2645 | 8856 | 3028 | 0 |

What the fuzzers did not reach, the review of 2026-12-12 found by hand: a Prowlarr backup whose schema computes a column
on read or has thousands of entries, values of megabytes in it, a TVmaze search that embeds episodes, and a feed or NZB
that says it is UTF-8 with one byte that is not. Each has a regression test in its crate.

Short runs, 2026-12-21, on the same machine (other builds running), one worker each and all five at once, 900 seconds
each with `ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`, `-rss_limit_mb=1024` and the `-max_len` each section gives,
from corpora seeded as below, on the code of `b78c15e0`. Smoke runs, not long ones:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `yenc_decode` (`-max_len=4096`, windows included) | 696,659 | 844 | 3330 | 826 | 0 |
| `rar5_unpack` | 80,286 | 1666 | 5697 | 424 | 0 |
| `rar4_unpack` | 24,146 | 1675 | 8185 | 657 | 0 |
| `par2_scan` | 97,241 | 3356 | 12611 | 983 | 0 |
| `rar_open` | 23,620 | 4626 | 16867 | 873 | 0 |

Long runs of the TV and calendar targets, 2026-12-22, on the same machine (builds and tests of other work running, a load
average of 25 to 45), one worker each and four at once, 2,100 seconds each with
`ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`, `-rss_limit_mb=1024`, `-timeout=5` and the `-max_len` each section
gives. The two name targets were seeded with every string of the tests of `fusenet-tv` and `fusenet-server`, about 8,000,
and the others as below. None found a crash, and no input took over a second but one of `calendar_feed`, which replays in 21 to
38 ms:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `release_title` | 5,163,999 | 4489 | 19825 | 5531 | 0 |
| `movie_title` | 1,991,510 | 1593 | 7585 | 2958 | 0 |
| `tvmaze_show` | 6,572,206 | 5193 | 21367 | 4760 | 0 |
| `tmdb_movie` | 14,481,068 | 2720 | 9632 | 2987 | 0 |
| `calendar_feed` | 561,495 | 754 | 4949 | 506 | 0 |

`tvmaze_show` and `tmdb_movie` ran for 300 seconds more after an address and an IMDb id were given a longest length: 1,265,643
and 5,359,607 runs, no crash.

Runs of the targets whose code changed since they last ran, 2026-12-22, on the same machine (builds and tests of other work
running, a load average of 10 to 25), one worker each and all six at once, 1,200 seconds each with
`ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`, `-rss_limit_mb=1024`, `-timeout=10` and the `-max_len` each section
gives, from the corpora of the earlier runs. None found a crash. `newznab_rss` ran after a size of 0 was dropped from an
item, which its first run of the day had found changed when the feed was written and read again:

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---|
| `newznab_rss` | 1,888,728 | 3532 | 19092 | 4447 | 0 |
| `newznab_caps` | 5,634,487 | 2961 | 12806 | 2994 | 0 |
| `nntp_response` | 342,384 | 2735 | 10123 | 781 | 0 |
| `rar_open` | 28,200 | 4661 | 16968 | 927 | 0 |
| `sabnzbd_ini` | 211,302 | 2504 | 9858 | 1185 | 0 |
| `prowlarr_backup` | 1,305,742 | 4121 | 15274 | 1568 | 0 |

### Download and recovery checks (2026-12-28 and 29)

Each target ran for 5,400 seconds on Linux with one worker, the documented
seeds and maximum input sizes, `ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0`
and `-rss_limit_mb=512`. The first two runs used `-verbosity=0`. For those
rows the execution counts come from the timed run and the coverage, features
and corpus counts from a separate `-runs=0` replay of the resulting inputs.

| Target | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---:|
| `nzb_parse` | 10,592,554 | 2718 | 13435 | 2404 | 0 |
| `journal_replay` | 3,567,878 | 993 | 4837 | 773 | 0 |
| `nntp_response` | 1,434,099 | 2620 | 9784 | 1052 | 0 |
| `newznab_rss` | 7,137,515 | 3538 | 18203 | 4486 | 0 |
| `release_title` | 12,626,940 | 4554 | 21124 | 6206 | 0 |
| `movie_title` | 3,982,430 | 1651 | 8261 | 3418 | 0 |
| `newznab_caps` | 27,294,718 | 3277 | 14083 | 4108 | 0 |
| `tvmaze_show` | 14,481,366 | 5722 | 23709 | 6241 | 0 |
| `tmdb_movie` | 103,281,090 | 3497 | 12098 | 4560 | 0 |
| `calendar_feed` | 1,341,785 | 754 | 5043 | 697 | 0 |

### Calendar, release names and catalog responses (2026-12-30)

At `2f1d8f75` each target ran for 9,000 seconds on Linux with one worker,
two targets at a time. The runs used the starting inputs described below,
`ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0` and `-rss_limit_mb=512`.
The counts come from the final libFuzzer report for each run.

| Target | Seed | Max bytes | Execs | cov | ft | Corpus | Crashes |
|---|---:|---:|---:|---:|---:|---:|---:|
| `calendar_feed` | 301 | 4,096 | 1,612,248 | 754 | 5087 | 759 | 0 |
| `tvmaze_show` | 302 | 200,000 | 40,864,572 | 6119 | 26555 | 7540 | 0 |
| `release_title` | 303 | 1,100 | 36,830,260 | 4571 | 21679 | 6582 | 0 |
| `movie_title` | 304 | 1,100 | 6,274,977 | 1655 | 8377 | 3557 | 0 |
| `newznab_rss` | 305 | 65,536 | 14,324,340 | 3744 | 21007 | 5679 | 0 |
| `tmdb_movie` | 306 | 65,536 | 167,020,586 | 3508 | 12219 | 4649 | 0 |

## rar_open

Opens arbitrary bytes as a single RAR volume and extracts every entry, asserting that nothing
is written past an entry's `unpacked_size`. Even-length inputs also pass a password, so encrypted
headers and data are reachable. Each input runs twice: as given, and with every header CRC
rewritten (RAR 4 and RAR 5 framing), because a mutated header otherwise dies at its checksum
and the field parsers never see it. Each run reads the volume twice, at once and a few bytes at
a time as a volume being downloaded gives them, and asserts that every entry ends the same way
with the same bytes.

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
file content. It also plans repairs of the first slices (and of every slice of a set of at most
eight) as if they were lost, and runs them against zero-filled inputs with the fuzz input as the
recovery volume; the plan must agree with its report and nothing may panic. Each input runs twice: as given, and with the MD5 of every packet that is framed well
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

## gf_kernels

Runs the GF(2^16) multiply-accumulate `dst ^= c * src` through every kernel the machine has
(scalar, NEON on aarch64, SSSE3 and AVX2 on x86_64 when detected) and fails if any leaves other
bytes than the scalar oracle. The first two bytes of the input are the coefficient, the third
picks where the rest is cut into destination and source, so lengths, odd and mismatched ones
included, and alignments vary. Each input also runs with the two halves swapped. Under Rosetta 2,
set `ROSETTA_ADVERTISE_AVX=1` or the AVX2 kernel is not detected. No corpus is needed.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run gf_kernels -- -max_total_time=600 -rss_limit_mb=512 -max_len=4096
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
decodes it with the scalar decoder chunked and in one feed, then chunked with every vector kernel
the CPU supports (NEON on aarch64; SSE2, SSSE3 and AVX2 on x86_64 as detected). It fails on a
panic, on `consumed` past the input, or if any outcome differs from the scalar one, including the
output bytes written before a size mismatch.

Every kernel, the scalar one too, also decodes the stream through a window (`Decoder::with_window`), as the engine does:
the last two control bytes pick a window of 1 to 766 bytes and how often it is drained before it is full. The drained
bytes and the outcome must be the scalar decoder's.

Seed the corpus from the small fixtures (the 10 control bytes ask for a 4 KiB buffer and chunks
of 1 to 129 bytes):

```sh
mkdir -p fuzz/corpus/yenc_decode
for f in fixtures/yenc/single-part-small fixtures/yenc/all-byte-values fixtures/yenc/name-spaces-non-ascii fixtures/yenc/leading-dots; do
  { printf '\x00\x10\x00\x01\x07\x40\x03\x80\x11\x20'; cat "$f/article.yenc"; } > "fuzz/corpus/yenc_decode/$(basename "$f")"
done
```

## nntp_response

Plays arbitrary bytes as an NNTP server to the client, over an in-memory pipe, and runs one
request after another on the connection: the handshake, `BODY` into a sink that only finds the
terminator, `BODY` into the real yEnc decoder, `STAT`, `GROUP`, `DATE` and `QUIT`. It fails on a
panic, or if what the requests come to depends on how the stream is cut into reads: every input
runs once through a pipe of 1 to 4096 bytes and once through a 1 MiB pipe, and the outcomes must
be identical.

The runtime's clock is paused, so time moves only when every task waits, and then straight to the
next deadline. The client's 5 s idle timeout therefore fires exactly when it waits for bytes that
will never come, however slowly the process runs. By default the server closes the pipe after the
input, so any wait is a bug and the target fails if the clock moved at all. When the server holds
the pipe open instead, the client's next read times out at that point in the protocol, the same
way in both runs.

The first 3 bytes are control: two pick the pipe size (little-endian `u16`), and the low three
bits of the third say whether the client logs in, whether it offers a group for the `412` retry,
and whether the server holds the pipe open after the input.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run nntp_response -- -max_total_time=300 -rss_limit_mb=512 -max_len=65536
```

Seed the corpus with whole sessions built from the yEnc fixtures (a greeting, a login, two bodies
and the single-line replies), one `412` retry, and one body the server stops sending part way:

```sh
mkdir -p fuzz/corpus/nntp_response
for f in fixtures/yenc/single-part-small fixtures/yenc/all-byte-values fixtures/yenc/name-spaces-non-ascii fixtures/yenc/leading-dots; do
  { printf '\x40\x00\x03'; printf '200 ready\r\n381 pw\r\n281 ok\r\n222 0 <a@b> body\r\n'
    cat "$f/article.yenc"; printf '222 0 <a@b> body\r\n'; cat "$f/article.yenc"
    printf '223 0 <a@b>\r\n211 0 0 0 alt.test\r\n111 20260101000000\r\n205 bye\r\n'
  } > "fuzz/corpus/nntp_response/$(basename "$f")"
done
printf '\x00\x00\x02200 hi\r\n412 no group\r\n211 1 1 1 alt.test\r\n430 gone\r\n430 gone\r\n430 gone\r\n' \
  > fuzz/corpus/nntp_response/group-retry
printf '\x10\x00\x04200 hi\r\n222 0 <a@b> body\r\nhalf a li' > fuzz/corpus/nntp_response/held-mid-body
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

## journal_replay

Replays arbitrary bytes as the engine's resume journal (`crates/fusenet/src/journal.rs`, reached
through the hidden `fuzzing` feature of `fusenet`). The first byte picks 0 to 4 NZB files and two
bytes per file give its segment count (below 2048). The rest is replayed three ways: as records
after a valid header, as given; the same with the CRC of every record that is framed well enough
to find recomputed; and as a script of records (some deliberately senseless for the NZB) that the
target encodes and compares with a model of replay, whole, cut at one point and with one bit
flipped. It fails on a panic, or if replay reads past the first record that is torn, fails its
CRC or makes no sense, if cutting the journal anywhere gives anything but the replay of the whole
records before the cut, if a record appended after the valid prefix is not read, or if the replay
holds more than the input and the segment counts allow.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run journal_replay -- -max_total_time=600 -rss_limit_mb=512 -max_len=4096
```

One seed is enough: a short record script over two files.

```sh
mkdir -p fuzz/corpus/journal_replay
printf '\x02\x05\x00\x03\x00\x10\x00\x03\x01\x00\x00\x2c\x01\x00\x00\x00\x00\x00\x00\x02a.b\x01\x00\x00\x00\x00\x64\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x64\x00\x00\x00\x02\x01\x05\x00\x00\x00\x00\x00\x00\x00\x01bb\x03\x00' \
  > fuzz/corpus/journal_replay/script
```

Hand mutants of `journal.rs` it caught within two minutes from that seed: replay skipping a
senseless record instead of stopping, `Reset` keeping a moved file, a CRC that is not checked,
a torn tail kept in `valid_len`, and `Facts` accepted out of order. It does not catch a reader
that accepts payloads longer than `MAX_PAYLOAD`: the writer never makes one, and the raw modes
have no model to say what such a record should mean.

## newznab_rss

Reads arbitrary bytes as an indexer's RSS answer with `fusenet_newznab::read_feed`. When it reads,
every item has a title, a download URL and a guid, no item has a size of 0, none has more than
`MAX_ITEM_CATEGORIES` categories, and the document's item count is at least the number of items
kept. The feed is then written with `write_feed` and read again: the second read must have no
problems, and writing it must give the same bytes. That checks the reader's repairs (a skipped
item, a cut tail, entities, dropped control characters) against the writer's escaping.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run newznab_rss -- -max_total_time=300 -rss_limit_mb=512 -max_len=65536
```

Seed the corpus from the fixtures (every feed, and the block page):

```sh
mkdir -p fuzz/corpus/newznab_rss
for f in fixtures/newznab/*/feed.xml fixtures/newznab/html-block-page/page.html; do
  cp "$f" "fuzz/corpus/newznab_rss/$(basename "$(dirname "$f")").xml"
done
```

## newznab_caps

Reads arbitrary bytes as a caps document with `read_caps`; what reads is written with `write_caps`
and read again, and writing that must give the same bytes. Text that is valid UTF-8 also goes to
`parse_rfc822` (a date that parses must format and parse back to the same time) and, split at `&`
and `=`, to `Request::from_pairs` (a request that parses must write with `to_pairs` and read back
to the same pairs). Those are tiny parsers with their own tests, so they share this target.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run newznab_caps -- -max_total_time=300 -rss_limit_mb=512 -max_len=16384
```

Seed the corpus from the fixtures (every caps document, and the block page):

```sh
mkdir -p fuzz/corpus/newznab_caps
for f in fixtures/newznab/*/caps.xml fixtures/newznab/html-block-page/page.html; do
  cp "$f" "fuzz/corpus/newznab_caps/$(basename "$(dirname "$f")").xml"
done
```

## sabnzbd_ini

Reads arbitrary bytes as a `sabnzbd.ini` with the reader of `configobj`'s dialect (`fusenet_import::configobj::parse`), and
when that works asserts that no section holds a name twice, as `configobj` itself refuses a file that does. It then maps
the bytes as a whole (`read_sabnzbd_bytes`): every item must be taken or have a reason. Text that is valid UTF-8 also goes
to `decode_password`. The reader matches each line the way `configobj`'s regular expressions do, by backtracking, so this
target is the one that finds a line that makes it slow: the matching has a step budget and a limit on a list's members,
and a line over them is an error, not a hang.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run sabnzbd_ini -- -max_total_time=300 -rss_limit_mb=512 -max_len=65536
```

Seed the corpus from the fixtures (the hand-written cases and the real file):

```sh
mkdir -p fuzz/corpus/sabnzbd_ini
for f in fixtures/import/configobj/cases/*.ini fixtures/import/sabnzbd/sabnzbd.ini; do
  cp "$f" "fuzz/corpus/sabnzbd_ini/$(basename "$(dirname "$f")")--$(basename "$f")"
done
```

## prowlarr_backup

Reads arbitrary bytes as a Prowlarr backup with `read_prowlarr`. The first byte says how: even, the rest is a zip file; odd,
the rest is the `prowlarr.db` of a folder, with the bytes before the first NUL as its `config.xml`. Nothing may panic. The
zip path meets the zip reader and the limits of `backup.rs` (names, entry count, claimed and real sizes), and the folder path
meets SQLite, opened on the importer's private copy in its defensive mode, with only the importer's own five queries.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run prowlarr_backup -- -max_total_time=300 -rss_limit_mb=1024 -max_len=300000
```

Seed the corpus with the real backup, once as a zip and once as a folder:

```sh
mkdir -p fuzz/corpus/prowlarr_backup
zip=$(ls fixtures/import/prowlarr/*.zip); tmp=$(mktemp -d); unzip -q "$zip" -d "$tmp"
(printf '\0'; cat "$zip") > fuzz/corpus/prowlarr_backup/zip-whole
(printf '\1'; cat "$tmp/config.xml"; printf '\0'; cat "$tmp/prowlarr.db") > fuzz/corpus/prowlarr_backup/folder-whole
rm -rf "$tmp"
```

## movie_title

Reads arbitrary text as the name of a movie's release with `fusenet_tv::movie::parse`, and makes its key. When it reads,
the title is a part of the name and not empty, the revision is 1 to 3 and the year 1900 to 2099; the name in upper case
gives the same year, quality, revision, flaws and language; and the name with `.HDCAM.TS` after it always has a flaw, as
no leak may be taken for anything else. Names over 1,024 bytes are `None`.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run movie_title -- -max_total_time=300 -rss_limit_mb=512 -max_len=1100
```

Seed the corpus with the names of the table test, one file each:

```sh
mkdir -p fuzz/corpus/movie_title
while IFS= read -r line; do
  name=${line%% | *}
  printf '%s' "$name" > "fuzz/corpus/movie_title/$(printf '%s' "$name" | sha1sum | cut -c1-12)"
done < crates/fusenet-tv/tests/movie_releases.txt
```

## tmdb_movie

Reads the bytes after the first as TMDB's answer: a search when the first byte is odd (`read_search`), else a movie
(`read_movie`, for the region US). A hit and a movie have an id that is not 0 and a title of one line of at most 500
bytes, a search has at most 200 hits, an IMDb id is `tt` and digits, and a second read gives the same movie.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run tmdb_movie -- -max_total_time=300 -rss_limit_mb=512 -max_len=65536
```

Seed the corpus with the two fixtures:

```sh
mkdir -p fuzz/corpus/tmdb_movie
(printf '\1'; cat fixtures/tmdb/search/search.json) > fuzz/corpus/tmdb_movie/search
(printf '\0'; cat fixtures/tmdb/movie/movie.json) > fuzz/corpus/tmdb_movie/movie
```

## release_title

Reads arbitrary text as a release name of a show of each `Scheme` with `fusenet_tv::release::parse_as`, which for a show
numbered by seasons is `parse`. When it reads, the show is a part of the name, the revision is 1 to 9, `Numbers` says at
most 50 episodes or none, an episode list has 1 to 50 numbers, and a second read gives the same release. The numbering is
then written in its plain form (`Show.S02E05E06.720p`, `Show.S02.720p`, `Show.2024.01.15.720p`, `[G] Show - 05 [720p]`,
`[G] Show S2 - 05 [720p]`) and read again, and must
come back equal; and the name in upper case must give the same numbering, quality and revision. That checks the list,
range and season paths of the reader against each other (the crash it found was a range that listed an episode twice,
which the plain form lists once). Names over 1,024 bytes are `None`, so `-max_len` is a little over that.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run release_title -- -max_total_time=300 -rss_limit_mb=512 -max_len=1100
```

Seed the corpus with names of each shape (a list, a range, a pack, the packs it refuses, a date, a revision, a P2P name,
a file name, an anime name that gives nothing, and a list over the limit):

```sh
mkdir -p fuzz/corpus/release_title
while IFS= read -r title; do
  printf '%s' "$title" > "fuzz/corpus/release_title/$(printf '%s' "$title" | sha1sum | cut -c1-12)"
done <<'TITLES'
Breaking.Bad.S05E14.Ozymandias.720p.HDTV.x264-IMMERSE
Game.of.Thrones.S08E06.The.Iron.Throne.1080p.AMZN.WEB-DL.DDP5.1.H.264-GoT
Show.Name.S01E02E03.720p.HDTV.x264-GRP
Show.Name.S01E02-E04.720p.HDTV.x264-GRP
Show.Name.S01E02-04.720p.HDTV.x264-GRP
Show.Name.S01E01-S01E03.720p.HDTV
Show.Name.S01.E02.E03.720p.HDTV
Show.Name.1x02.HDTV.XviD-LOL
Show Name - 1x02-03 - Titles
Show.Name.S01.COMPLETE.720p.BluRay.x264-GRP
Show Name Season 1 Complete 720p HDTV
Show Name Season 2 Episode 5 1080p
Show.Name.S01-S03.COMPLETE.720p.BluRay
Show.Name.Seasons.1-3.1080p.WEB-DL
Show.Name.2024.01.15.1080p.WEB.h264-GRP
Show Name 2024 01 15 720p HDTV
Show.Name.S01E02.REAL.PROPER.720p.HDTV.x264-GRP
Show.Name.S01E02.2160p.UHD.BluRay.REMUX.HDR.HEVC-GRP
Show.Name.S01E02.1080p.WEB-Rip.x264-GRP
[Group] Show Name - S02E05 [WEB 1080p x265]
Show Name (2020) - S01E02 - Title [1080p WEB-DL]
Marvels.Agents.of.S.H.I.E.L.D.S01E01.720p.HDTV.x264-GRP
show.name.s01e02.720p-grp.mkv
S01E02.mkv
[SubsPlease] Show Name - 05 (1080p) [ABCD1234].mkv
Show.Name.S01E01-E51.720p.HDTV
TITLES
```

## tvmaze_show

Reads arbitrary bytes as one of TVmaze's answers. The first byte chooses: odd, the rest is a search (`read_search`); 6
modulo 8, a show's other titles (`read_titles`), each then judged by `title::worth`; 2 modulo 8, a show's list of episodes with its specials (`read_episodes`); 0 modulo 4, a show with its episodes (`read_show`).
Nothing may panic. A search holds at most `MAX_HITS` hits, a show or a list at most `MAX_EPISODES` episodes, and no two
episodes of a show share an id or a season and number, which is what the server's unique keys need. Every text of a show or
an episode is one line of at most `MAX_TEXT_BYTES`, and an IMDb id is one. A list that reads reads
the same again. A show that reads reads the same again, and the same document written compactly through `serde_json`'s own value
type reads the same (a document that is not a value, such as one with a lone surrogate in a field no one reads, is not
compared). The limits, the visitor that skips the episodes over the limit and the duplicate rule are what this target is for.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run tvmaze_show -- -max_total_time=300 -rss_limit_mb=512 -max_len=200000
```

Seed the corpus from the fixtures (every show, every search and every episode list, each behind its
control byte; Sherlock's episode list is the only fixture with episodes that have no number):

```sh
mkdir -p fuzz/corpus/tvmaze_show
for f in fixtures/tv/show-*/show.json; do
  { printf '\0'; cat "$f"; } > "fuzz/corpus/tvmaze_show/$(basename "$(dirname "$f")")"
done
for f in fixtures/tv/search-*/search.json; do
  { printf '\1'; cat "$f"; } > "fuzz/corpus/tvmaze_show/$(basename "$(dirname "$f")")"
done
for f in fixtures/tv/show-*/episodes.json; do
  { printf '\2'; cat "$f"; } > "fuzz/corpus/tvmaze_show/$(basename "$(dirname "$f")")"
done
for f in fixtures/tv/titles-*/akas.json; do
  { printf '\6'; cat "$f"; } > "fuzz/corpus/tvmaze_show/$(basename "$(dirname "$f")")"
done
```

## calendar_feed

Writes the bytes, cut at each NUL into the summaries of events, as the calendar feed (`fusenet_server::calendar::write`), and
reads the feed back as RFC 5545 has it and no more leniently: every line ends in CRLF, has at most 75 bytes and no control
character, and is folded between two characters; `BEGIN` and `END` nest; and an event has exactly the properties it was given, in
order. The summary unescapes to the text that went in, less its control characters. So no title can end its event, begin
another, or add a property. The days and moments are taken from the bytes, over the years 5 to 9987.

```sh
ASAN_OPTIONS=quarantine_size_mb=8:detect_leaks=0 \
  cargo +nightly fuzz run calendar_feed -- -max_total_time=300 -rss_limit_mb=512 -max_len=4096
```

Seed the corpus with a title of each kind (escapes, a fold inside a character, an event in a title, several events):

```sh
mkdir -p fuzz/corpus/calendar_feed
printf 'Severance S02E01 Hello, Ms. Cobel' > fuzz/corpus/calendar_feed/comma
printf 'a\\b;c,d\ne\r\nf\rg\th\007' > fuzz/corpus/calendar_feed/escapes
printf '%s\303\251' "$(printf 'x%.0s' $(seq 66))" > fuzz/corpus/calendar_feed/fold
printf 'x\r\nEND:VEVENT\r\nBEGIN:VEVENT\0two\0three\0four' > fuzz/corpus/calendar_feed/events
```
