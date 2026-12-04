# Benchmarks

What fusenet costs and how fast it is, measured with one command on one machine. Every number below gives the runs it rests on, how far they spread, the load around them, and what limited it. Where fusenet loses, the tables say so.

**Read this first.** Every whole-job number here was taken over loopback against `fusenet-testserver` on the same machine. Loopback has no latency, no loss, no rate limit and no provider quirks, and the server competes with the downloader for the same cores. These numbers rank the downloaders' own costs (decode, verify, repair, unpack, memory). They say nothing about how any of them behaves on a real, lossy, rate-limited link. The pipelining section simulates a round trip but not loss.

## Running the suite

One command runs the whole recipe and writes every run to one JSON file as it finishes:

```sh
python3 -I bench/run.py suite
```

On Linux, hold the performance power profile for the length of the run, and only for it:

```sh
powerprofilesctl launch -p performance -r fusenet-bench -- python3 -I bench/run.py suite
```

Run it from the repository root on an otherwise idle machine, on a power supply that covers the CPU's sustained draw. On a laptop that means a charger at least as strong as the CPU's sustained package power: the first baseline run here was on a 27 W charger, drained the battery, and lost half its comparison when the desktop switched to power-saver; the comparison was run again on a 60 W charger. The suite records the clock state at every section and stops a section whose boost, platform profile or highest frequency changes, so a run at mixed clock speeds fails instead of being reported.

On the baseline machine the sections took: criterion 7 minutes, pipeline 4, cpu 15, memory 6, posts 4 when they are built (3 seconds when they are up to date), and the comparison 38 minutes with fusenet, SABnzbd and NZBGet 26.3 on all four posts, plus waits of up to a minute or two for the load to settle. In all, about 75 minutes.

Large files go under `~/fusenet-bench/` (`data/` for the posts, `scratch/` for the runs, `results/` for the JSON), never into the repository. Put them on a disk, not on a RAM-backed `/tmp`: the comparison writes 50 GB per run.

### What it needs

| | Linux (Ubuntu 26.04 on the baseline machine) | macOS |
|---|---|---|
| Always | Rust 1.98, `python3` (standard library only), `openssl`, `findmnt`, GNU `time` at `/usr/bin/time` | Rust 1.98, `python3`, `openssl` |
| The posts | `rar` and `par2` on `PATH` (rar 7.20 and par2cmdline-turbo 1.5.0 here) | `rar` on `PATH` or in `~/.local/opt/rar-7.23/`; `par2` on `PATH` or SABnzbd's own |
| SABnzbd | `sabnzbdplus` on `PATH` (the Ubuntu package). Its systemd service can stay off: the harness runs it as a plain process. It finds `par2` and `unrar` on `PATH`; the harness puts the resolved ones first | `/Applications/SABnzbd.app`, which brings its own par2 |
| NZBGet | A current release from nzbget.com (26.3 here, its self-contained Linux build under `~/fusenet-bench/tools/`), given with `FUSENET_BENCH_NZBGET` and `FUSENET_BENCH_NZBGET_TEMPLATE` (`<dir>/webui/nzbget.conf.template`). Ubuntu 26.04's package (21.0) aborts after every job, see the baseline. Without the variables the harness takes `nzbget` on `PATH` and `<prefix>/share/nzbget/nzbget.conf` | `nzbget` from Homebrew |
| unrar | `unrar` on `PATH`, for SABnzbd and NZBGet | `unrar` on `PATH` or in `~/.local/opt/rar-7.23/` |

Each tool is found in one place (`tool()` in `bench/run.py`): the environment variable `FUSENET_BENCH_<NAME>` first (`FUSENET_BENCH_SABNZBD`, `FUSENET_BENCH_NZBGET`, `FUSENET_BENCH_RAR`, `FUSENET_BENCH_UNRAR`, `FUSENET_BENCH_PAR2`, `FUSENET_BENCH_OPENSSL`, and `FUSENET_BENCH_NZBGET_TEMPLATE`), then the tool's names on `PATH`, then the platform's usual place. A downloader whose tools are missing is skipped with a line that says which, and the results file records it.

### What it runs

The sections run in this order. Before each one the suite waits until the one-minute load average is under 1.0 (`--max-load`), for at most 15 minutes (`--settle-timeout`), and records the load, the CPU governor, EPP, boost, power profile, platform profile, highest frequency, AC, charger watts and battery state it started with. Every measured run checks that boost, platform profile and highest frequency are still what the section started with, and the section stops if not.

1. **Preflight.** Builds the release `fusenet` and the test server, compiles the criterion benches, and records the machine (CPU, cores, memory, disk, kernel), the commit and whether the tree is dirty, rustc, and every tool's path and version.
2. **criterion.** `cargo bench` of the workspace's `[[bench]]` targets (yEnc decode, NNTP body, PAR2 GF, verify and repair, RAR 5.0 unpack, the engine's download). Each benchmark's median and 95% confidence interval come from criterion's own `estimates.json`.
3. **pipeline.** One connection, 150 articles, round trips of 0, 20 and 100 ms, `pipeline_depth` 1 to 16, 5 rounds.
4. **cpu.** A 6 GB synthetic post at `--rate 115MB/s`, 1, 20 and 50 connections, 5 rounds interleaved: CPU seconds per GB at about 1 Gbps.
5. **memory.** 5 GB and 50 GB synthetic posts at 50 connections, unthrottled, 5 rounds: peak RSS, and the level over the second half of the run.
6. **posts.** Builds the RAR and PAR2 posts of the comparison into `--data`, only when they are absent or their recipe or the rar and par2 versions changed (`data/manifest.json` records what each was built from).
7. **compare.** Every scenario against every installed downloader, 20 connections, one discarded warmup round in which each downloader runs once (the first also fills the server's cache), then 5 rounds that rotate which downloader goes first. Every output file is checked by SHA-256, and the articles the server was asked for are counted. A downloader whose warmup run fails is left out of that scenario, with the reason in the results.

The scenarios, built with the resolved rar and par2:

1. **clean**: 10 GB of incompressible data (9.6 GB and 0.4 GB files) in a stored RAR5 set of 500 MB volumes (`rar a -ma5 -m0 -v500m`), PAR2 with 8% recovery and 716,800-byte slices (one per article).
2. **missing**: the same post with 5% of the RAR articles missing (chosen by a hash of the message-id), so every downloader must repair.
3. **compressed**: 4 GB of generated log text, RAR5 `-m3`, 200 MB volumes (1.1 GB on the wire), 8% PAR2.
4. **large**: 50 GB as ten 5 GB files with no archive and no PAR2; the server generates and encodes each article on request.

How each downloader is set up, so each runs the way its users run it:

- **fusenet**: `fusenet download --json`, a config with the one server and `connections = 20`; everything else default (pipelining off, verify, repair, unpack while downloading, the archives removed).
- **SABnzbd**: a fresh `sabnzbd.ini` per run, server and folders set through its API, everything else its defaults except Direct Unpack. SABnzbd 4.5 ships with `direct_unpack = 0` and turns it on itself during its first job once a disk speed test passes 100 MB/s, so a user on an SSD runs with it on. A fresh ini per run would pay that disk test inside every timed job, so the harness sets `direct_unpack = 1` and `direct_unpack_tested = 1`. The results record `cache_limit`, `receive_threads` and the rest.
- **NZBGet**: its shipped `nzbget.conf` template with the server, folders, control port and `UnrarCmd` changed. The results record `ArticleCache`, `DirectWrite`, `DirectUnpack` and the par settings.

Wall time runs from handing the NZB over to the downloader reporting the job finished. CPU is the process's own and its reaped children's, from `wait4` when it exits, less what SABnzbd or NZBGet used idle before the job. Peak RSS of fusenet is `wait4`'s high-water mark, read on Linux by GNU `time` rather than by the harness: a child of the harness starts as a copy of it, and Linux keeps the larger of that copy's high-water mark and the program's across `exec`, so the harness's own `wait4` reported at least the harness's peak (the baseline's 114 MB on the large post was the harness; fusenet peaked at 38 to 58 MB there). SABnzbd's and NZBGet's is the process tree (with par2 and unrar) sampled every 0.2 s, so a short peak between samples can be missed on their side only.

### Partial runs, a second build, and reading the results

```sh
python3 -I bench/run.py suite --only compare --scenario compressed --results R.json
python3 -I bench/run.py suite --skip criterion memory
python3 -I bench/run.py suite --base-rev main~3          # adds fusenet-base to cpu and compare
python3 -I bench/run.py suite --only compare --scenario compressed --slow 11500000
python3 -I bench/run.py report R.json                    # the tables of this document
python3 -I bench/run.py diff OLD.json NEW.json           # medians, ranges, and whether they overlap
```

- `--only` and `--skip` choose sections. Running a section into an existing results file replaces that section and keeps the others, so a crash costs only the section it hit.
- `--base-rev REV` builds fusenet at `REV` in a temporary git worktree and adds it as `fusenet-base` to the cpu and compare sections, interleaved with the current build. The binary is kept in `scratch/` by commit, so a second run builds nothing. `--base-binary PATH` uses a binary you built.
- `--slow N` paces each server session to `N` bytes per second, so 20 connections carry 20 times that: the way the unpacking-while-downloading numbers in the history were taken.
- A run found wrong after the fact (the clocks dropped, the machine was busy) can be given an `invalid` field saying why; `report` and `diff` leave it out and `report` says how many it left out.
- `diff` says "ranges apart" only when every run of one side is outside every run of the other, and "too few runs to tell" when a side has fewer than 3. For criterion rows the range is the 95% confidence interval.

## Baseline: fw13, main at 10c58bd (2026-12-03)

`suite` on main as merged at `10c58bd`. Full results: `~/fusenet-bench/results/baseline-10c58bd.json` on fw13, with the logs beside it. They are not in the repository. `python3 -I bench/run.py report` on that file prints every table below.

**Two runs make it up.** The criterion, pipeline, cpu and memory sections come from the first run (recorded as `760d5c1`, which adds the harness on top of `10c58bd`). That run was on a 27 W USB-C charger (9 V at 3 A), less than this CPU draws under sustained all-core load: the battery fell from 42% to 20%, GNOME's power saver then capped every core at 2.0 GHz, and the comparison runs from that point were discarded. The sections above ran before the switch, at full clocks by their recorded state, with tight run-to-run ranges, but on a discharging battery, so short clock dips between samples cannot be ruled out. The comparison was run again in full on a 60 W charger (20 V at 3 A), recorded as `306b5a2`, which differs from `10c58bd` only in `bench/run.py`. Its clock state held from start to end.

### Machine and versions

| | |
|---|---|
| Machine | Framework 13, AMD Ryzen AI 9 HX 370: 12 cores (4 Zen 5 and 8 Zen 5c, in two CCXs with their own L3), 24 threads, 91.3 GiB, WD_BLACK SN850X 4 TB NVMe (ext4) |
| OS | Ubuntu 26.04.1 LTS, Linux 7.0.0-44 |
| Clocks | amd-pstate-epp, every section under `powerprofilesctl launch -p performance` (governor performance, EPP performance, platform profile performance, boost on, 5.16 GHz highest). Components, pipelining, CPU and memory on a 27 W charger with the battery discharging; the comparison on a 60 W charger |
| Rust | 1.98.0, release profile of the workspace |
| fusenet | `10c58bd` (main), recorded as `760d5c1` and `306b5a2` (harness changes only) |
| SABnzbd | 4.5.4 (Ubuntu package `sabnzbdplus`), SABCTools 8.2.6 using AVX512VL+VBMI2, par2cmdline-turbo 1.5.0 and unrar 7.20 from `PATH` |
| NZBGet | 26.3, the self-contained Linux build from nzbget.com, its own shipped config template, unrar 7.20 |
| rar, unrar | 7.20 |
| par2cmdline-turbo | 1.5.0, for building the posts and for SABnzbd |

The machine was otherwise idle: no other builds or benchmarks. Each table gives the one-minute load around its runs; in the comparison most of it is the downloaders and the test server themselves.

**NZBGet 21.0, the Ubuntu 26.04 package, cannot finish a job.** After a job downloads, it aborts with glibc's `*** buffer overflow detected ***` (signal 6, from `__vsnprintf_chk` inside NZBGet, by gdb), during unpack or, on a post with no archive, after cleanup, and no file leaves its intermediate folder. The comparison uses 26.3, the version of the M4 Max runs in the history.

### Performance targets

Re-judged against this baseline. Where the suite does not measure a target, the row says so; the M4 Max judgement stays in the history.

| Target | Measured on fw13 | Verdict |
|---|---|---|
| Saturate 1 Gbps (about 115 MB/s) with less than one core for network and decode | 0.098 to 0.101 cores (medians at 1, 20 and 50 connections) at 111.5 MB/s decoded; 0.878 to 0.910 CPU s per GB; 5 runs each, range 0.871 to 0.931 | Met, by a factor of ten. See [CPU at line rate](#cpu-at-line-rate). |
| yEnc SIMD decode within 25% of rapidyenc | AVX2 decode with CRC: 6.49 GB/s on one 700 KB article (criterion). rapidyenc is not in the suite | Not re-judged. fusenet has no AVX-512 decoder; SABnzbd's SABCTools uses AVX512VL+VBMI2 on this CPU. |
| PAR2 verify disk-bound on SSD | One 64 MiB file: 0.672 GB/s, 94% of one core's MD5 (0.716 GB/s). 8 files in parallel from memory: 3.79 GB/s. The SN850X reads about 7 GB/s | Not met as stated: one file is bound by MD5 on one core, 8 files by the cores, neither by the disk. Since M14b a clean download hashes while it writes, so verify reads nothing (0.002 s in the clean post). |
| PAR2 repair within 2x of par2cmdline-turbo, 10 GB set, 5% damage | Missing post, 724 of 13,962 slices lost: fusenet's whole job 66.2 s (66.0 to 67.8), its repair stage 60.0 s, against SABnzbd with turbo at 41.5 s (41.3 to 41.8) for the whole job; 5 runs each | Met at 1.6x by whole job, but **fusenet now loses to turbo**, where on the M4 Max it took 0.41x to 0.60x of turbo's time. The limiter is the GF kernel: see [the missing post](#2-missing-5-of-the-rar-articles-gone). |
| Resident memory flat, under 200 MB at 50 connections, whatever the NZB size | 50 GB post: peak 63.4 MB (62.1 to 86.9), 62.7 MB over the second half of the run; 5 GB post: 52.9 MB (51.2 to 54.2); 5 runs each | Met. See [Memory](#memory). |
| Unpack while the post downloads (M12) | Over loopback the download ends in 0.25 s (compressed) or 2.5 s (clean), so there is little to hide the unpack in: 6.6 s and 0.8 s after the last article. The paced-link runs are not in the suite's default recipe | Not re-judged on a paced link (`--slow` runs it). |
| RAR decompression within 1.5x of unrar | criterion only (below); unrar is not in the suite | Not re-judged. |
| Startup to first byte under 2 s for a 100k-segment NZB | Not in the suite | Not re-judged. |

### End-to-end comparison

The recipe is in [What it runs](#what-it-runs). 20 connections, the server's cache filled by the warmup, every output checked by SHA-256 (all 60 runs right), runs interleaved with the first downloader rotating each round. Times are seconds, median and range of 5 runs. The stage columns are each downloader's own account from its median run and are not comparable across tools. Section run 2026-12-03 17:18 to 17:56 local time.

#### 1. clean (10 GB stored RAR)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **3.3** (3.2 to 3.4) | 0.8 (0.7 to 1.0) | 30 (30 to 31) | 63 (63 to 64) | 13,963 | download 2.44, verify 0.00, extract 0.42, unpacked while downloading |
| SABnzbd | 6.9 (6.6 to 8.4) | | **16** (16 to 16) | 387 (321 to 443) | 13,974 | download 3, post-processing 2 (Quick Check, Direct Unpack) |
| NZBGet | 12.7 (12.7 to 12.9) | | 115 (114 to 118) | **21** (20 to 21) | 13,963 | download 7, unpack 4 |

Load 2.0 to 7.1. fusenet takes half SABnzbd's time and a sixth of its memory, for twice its CPU; NZBGet takes the least memory and four times fusenet's time. The download is 10 GB in 2.44 s, about 4.1 GB/s. One unreported profile of a run (`perf record -a`, first run) puts about 45% of all samples in MD5 on the pool threads, which hash every slice as it is written so that verify reads nothing, 7% in yEnc decode (AVX2), and most of the rest in kernel copies. So the limiter of the download is the MD5 of 10 GB on the cores the decoders and the test server also use (about 14 CPU s at 0.716 GB/s per core). SABnzbd's Quick Check does not hash the data, which is the difference in CPU.

#### 2. missing (5% of the RAR articles gone)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | 66.2 (66.0 to 67.8) | 64.1 (63.8 to 65.7) | 1112 (1106 to 1146) | 337 (336 to 338) | 14,703 | download 2.24, verify 1.76, repair 59.99, extract 1.81 |
| SABnzbd | 41.5 (41.3 to 41.8) | | 474 (472 to 478) | 904 (866 to 1142) | 15,110 | download 3, post-processing 37 |
| NZBGet | **41.1** (40.0 to 41.8) | | **401** (392 to 402) | **48** (48 to 48) | 14,706 | download 6, par 28, repair 26, unpack 4 |

Load 8.2 to 14.6, from the repairs themselves. **fusenet loses by 60%** to both, at 2.3 to 2.8 times their CPU. The gap, about 25 s, is far outside every side's range. SABnzbd and NZBGet tie (their ranges overlap).

The limiter is the GF(2^16) multiply-accumulate. Repair is 91% of fusenet's job, and an unreported `perf record -a` of fusenet's `repair` example on these damaged volumes (first run) puts 86% of all samples in `fusenet_par2::gf::kernel::x86::mul_acc_avx2` and 5% in MD5. fusenet's best x86 kernel is AVX2 (`pshufb` tables; 28.6 GB/s on one thread in criterion). par2cmdline-turbo picks a GFNI kernel on 512-bit registers on this CPU: its hot loop, disassembled from the profile's addresses, is `vgf2p8affineqb` on `zmm` registers combined with `vpternlogd`. NZBGet was not profiled. On the M4 Max, NEON against NEON, fusenet was the faster of the two. A GFNI or AVX-512 kernel in `crates/fusenet-par2/src/gf/kernel.rs` is what would close this; it is not attempted here. fusenet's peak memory is the repair's working set (`memory_limit` 256 MiB) plus the download pool.

#### 3. compressed (4 GB of text, RAR5 `-m3`)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **6.8** (6.5 to 7.0) | 6.6 (6.3 to 6.7) | **16** (15 to 16) | 95 (94 to 96) | 1,529 | download 0.25, extract 6.52, unpacked while downloading |
| SABnzbd | 11.9 (11.9 to 11.9) | | 25 (25 to 26) | 650 (644 to 654) | 1,536 | download 0, post-processing 0 (Direct Unpack) |
| NZBGet | 13.2 (13.2 to 13.4) | | 36 (36 to 37) | **54** (53 to 54) | 1,529 | download 1, unpack 11 |

Load 2.2 to 7.4. fusenet takes 57% of SABnzbd's time and a seventh of its memory, and the least CPU of the three. Over loopback the download ends in 0.25 s, so the job is the RAR5 decode of 4 GB: 615 MB/s of output. Not profiled at full clocks here; the M4 Max analysis in the history puts the limit on the calling thread, which copies matches and writes while two helpers decode symbols (inferred to hold here). The 3.90 s the M4 Max's extract stage took suggests the match copies run slower on this machine, as the criterion `pages-64MiB` row does (12.7 ms against 4.50 ms); not measured.

#### 4. large (50 GB, ten 5 GB files, no archive)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **23.5** (23.4 to 23.6) | 0.0 (0.0 to 0.0) | **32** (32 to 33) | 114 (114 to 115) | 69,760 | download 23.41 |
| SABnzbd | 26.0 (25.9 to 26.0) | | 35 (34 to 36) | 262 (243 to 402) | 69,760 | download 23, post-processing 0 |
| NZBGet | 41.8 (41.7 to 42.2) | | 250 (241 to 252) | **26** (26 to 26) | 69,760 | download 40 |

Load 6.6 to 10.4. fusenet is 10% faster than SABnzbd (the ranges are apart) at less than half its memory. Both run at about 2.1 GB/s, close to the rate the test server reaches when it generates and encodes every article on request ([Memory](#memory): 2.3 to 2.5 GB/s at 50 connections with nothing else to do), so the test server is the shared limiter (inferred) and the gap is small. NZBGet spends 250 CPU s downloading at about 1.25 GB/s; why is inside a black box. fusenet's peak here, at 20 connections and with the published files hashed and moved, is 114 MB, against 63 MB at 50 connections in `--download-only` in [Memory](#memory); not investigated.

#### Against the goal

The project's goal is at least as fast as SABnzbd in total wall time on every scenario, with lower peak memory.

| Scenario | Wall time | Peak memory |
|---|---|---|
| clean | Met: 3.3 s against 6.9 s | Met: 63 MB against 387 MB |
| missing | **Not met**: 66.2 s against 41.5 s, bound by the AVX2 GF kernel against turbo's GFNI one | Met: 337 MB against 904 MB |
| compressed | Met: 6.8 s against 11.9 s | Met: 95 MB against 650 MB |
| large | Met: 23.5 s against 26.0 s, both near the test server's rate | Met: 114 MB against 262 MB |

NZBGet uses the least memory on every post, ties SABnzbd on the missing post, and is the slowest on the other three.

### Pipelining

`pipeline_depth` keeps up to that many `BODY` requests outstanding on one connection (RFC 3977 section 3.5). The default stays 1. One connection, 150 articles of 716,800 bytes (107.5 MB) from `serve --latency-ms RTT`, depths interleaved within each of 5 rounds; load 0.94 at the start, 0.19 at the end. MB/s, median of 5 runs and the range:

| RTT | depth 1 | depth 2 | depth 4 | depth 8 | depth 16 |
|---|---|---|---|---|---|
| 0 ms | 324 (295 to 357) | 383 (381 to 388) | 376 (369 to 384) | 368 (336 to 381) | 384 (377 to 385) |
| 20 ms | 29.6 (29.4 to 29.7) | 55.5 (54.9 to 55.9) | 104 (101 to 107) | 154 (152 to 165) | 212 (206 to 217) |
| 100 ms | 6.87 (6.86 to 6.87) | 13.5 (13.5 to 13.5) | 26.4 (26.0 to 26.6) | 48.9 (48.8 to 49.4) | 82.6 (81.6 to 94.3) |

- Over a round trip the limiter is the round trip: one request in flight moves 716,800 bytes per 100 ms, 7.2 MB/s at most, and the table shows 6.87. Each doubling of the depth nearly doubles the rate until the fixed cost of the job (login and setup, two round trips at every depth) shows. At depth 16 over 100 ms the 150 articles take only 9.4 round trips of their own, so it reaches 72% of its ideal 115 MB/s.
- At 0 ms the client is not the limiter. The test server encodes each article on request in one session on one core, which the M4 Max profile measured; not profiled again here (inferred). Depth 1 at 0 ms spreads widely (295 to 357), the deeper rows do not.

### CPU at line rate

A 6 GB synthetic post at `--rate 115MB/s`, `--download-only`, 1, 20 and 50 connections, interleaved, 5 runs each; load 0.19 at the start, 0.69 at the end. CPU is fusenet's own from `wait4`.

| Connections | Decoded MB/s | CPU s per GB, median (range) | Cores, median (range) | Peak RSS MB |
|---|---|---|---|---|
| 1 | 111.5 | 0.910 (0.874 to 0.931) | 0.101 (0.097 to 0.104) | 36.5 (27.2 to 36.5) |
| 20 | 111.5 | 0.878 (0.871 to 0.922) | 0.098 (0.097 to 0.103) | 36.5 (34.9 to 36.5) |
| 50 | 111.5 | 0.893 (0.877 to 0.908) | 0.100 (0.098 to 0.101) | 36.5 (36.2 to 36.5) |

- The limiter is the rate limit, by design: the limit counts bytes on the wire, so 115 MB/s of yEnc is 111.5 MB/s of file. The CPU it costs does not change with the connection count; the ranges of the three rows overlap.
- An unthrottled download of the same kind costs 0.58 to 0.62 CPU s per GB ([Memory](#memory)), so holding the rate costs about 1.5 times the CPU per GB, presumably wake-ups and smaller reads; not profiled.
- The level over the second half of a run is about 10 MB: at 111 MB/s few article buffers are ever in use at once.

### Memory

5 GB and 50 GB synthetic posts, 50 connections, unthrottled, `--download-only`, 5 runs each; load 0.69 at the start, 4.09 at the end. Peak RSS is fusenet's high-water mark from `wait4`; the second-half level is the median of the 0.2 s samples over the second half of each run.

| Post | Peak RSS MB | Second-half level MB | Decoded MB/s | CPU s per GB | Cores |
|---|---|---|---|---|---|
| 5 GB | 52.9 (51.2 to 54.2) | 52.7 (51.0 to 54.2) | 2,499 (2,453 to 2,509) | 0.578 | 1.42 |
| 50 GB | 63.4 (62.1 to 86.9) | 62.7 (61.0 to 85.5) | 2,272 (2,271 to 2,335) | 0.624 | 1.42 |

The target holds with room to spare: the level is flat from the 5 GB post to the 50 GB one, and the worst run of 5 peaked at 87 MB. The rate, 2.3 to 2.5 GB/s, is set by the test server, which generates and encodes every article on request on 8 threads, while fusenet used 1.42 cores (inferred from the CPU split, not profiled). The M4 Max reached 134 MB on the same post because the article pool filled up (150 buffers of 0.72 MB at 50 connections): there the writer fell behind. Here the level suggests fewer buffers were ever in use at once. The harness now records the engine's `buffers_allocated` so the next run can show it; this one did not.

### Component numbers

`cargo bench` of the workspace's `[[bench]]` targets, one run of each (criterion's own sampling); load 0.83 at the start, 2.24 at the end. Median and criterion's 95% confidence interval of the median; throughput at the median.

| Benchmark | Median | 95% CI | Throughput |
|---|---|---|---|
| yEnc decode with CRC, 700 KB article, AVX2 | 114 µs | 113.8 to 114.4 µs | 6.49 GB/s |
| same, SSSE3 | 122 µs | 121.9 to 122.0 µs | 6.06 GB/s |
| same, SSE2 | 494 µs | 493.7 to 494.3 µs | 1.50 GB/s |
| same, scalar | 790 µs | 787.7 to 791.9 µs | 0.936 GB/s |
| NNTP BODY + yEnc, 32 articles, 1 connection | 7.27 ms | 7.21 to 7.39 ms | 3.25 GB/s |
| same, 8 connections | 15.4 ms | 15.26 to 15.51 ms | 12.3 GB/s |
| NNTP BODY into `DiscardBody`, 1 connection | 17.1 ms | 17.0 to 17.6 ms | 1.38 GB/s |
| GF `mul_acc`, 256 KiB, AVX2 | 9.15 µs | 9.14 to 9.16 µs | 28.6 GB/s |
| same, SSSE3 | 18.6 µs | 18.55 to 18.58 µs | 14.1 GB/s |
| same, scalar | 84.7 µs | 84.71 to 84.82 µs | 3.09 GB/s |
| GF `mul_acc`, 64 MiB, AVX2 | 3.34 ms | 3.33 to 3.35 ms | 20.1 GB/s |
| PAR2 verify, one 64 MiB file, 1 MiB slices, from disk | 99.9 ms | 99.85 to 99.93 ms | 0.672 GB/s |
| same, from memory | 98.8 ms | 98.77 to 98.85 ms | 0.679 GB/s |
| PAR2 verify, 8 files of 64 MiB, in parallel, from memory | 17.7 ms | 17.54 to 17.80 ms | 3.79 GB/s |
| MD5, 64 MiB, one thread (the ceiling) | 93.7 ms | 93.70 to 93.75 ms | 0.716 GB/s |
| CRC32, 64 MiB, one thread | 1.28 ms | 1.27 to 1.29 ms | 52.4 GB/s |
| PAR2 scan, 64 recovery packets of 1 MiB | 97.9 ms | 97.86 to 97.99 ms | 0.685 GB/s |
| PAR2 plan + repair, 256 MiB, 13 of 256 slices | 56.9 ms | 56.26 to 57.32 ms | 4.72 GB/s |
| same, verify + plan + repair + verify | 197 ms | 195.0 to 201.6 ms | 1.36 GB/s |
| RAR 5.0 unpack, pages-64MiB | 12.7 ms | 12.57 to 12.76 ms | 5.29 GB/s |
| RAR 5.0 unpack, text | 507 µs | 504.7 to 509.4 µs | 0.592 GB/s |
| RAR 5.0 unpack, text-m1 | 591 µs | 584.9 to 593.5 µs | 0.508 GB/s |
| RAR 5.0 unpack, x86-e8e9 | 763 µs | 758.2 to 781.5 µs | 0.262 GB/s |
| RAR 5.0 unpack, audio-delta | 971 µs | 960.6 to 982.1 µs | 0.340 GB/s |
| RAR 5.0 unpack, solid-mixed | 4.27 ms | 4.25 to 4.34 ms | 0.941 GB/s |
| Engine download, 128 MiB over loopback, 1 connection | 46.6 ms | 46.04 to 46.74 ms | 2.88 GB/s |
| same, 4 connections | 24.9 ms | 24.70 to 25.13 ms | 5.40 GB/s |
| same, 16 connections | 30.8 ms | 30.38 to 31.07 ms | 4.35 GB/s |
| same, 50 connections | 38.2 ms | 37.15 to 38.73 ms | 3.52 GB/s |

`report` lists all 39, including the 16 KiB-chunk decode rows (within 3% of one chunk) and the 16 KiB `mul_acc` rows.

- fusenet's fastest x86 kernels are AVX2 for both yEnc and GF, on a CPU with AVX-512 and GFNI. SABnzbd's yEnc (SABCTools) and its par2 (turbo) both use AVX-512 here. The repair gap above is what that costs at the whole-job level; the decode gap was not measured.
- One file's verify runs at 94% of one core's MD5, so MD5 is its limiter.
- `DiscardBody` is slower than decoding (1.38 against 3.25 GB/s). It finds the end of the article one byte at a time in scalar code, where the yEnc sink finds it with SIMD, so this row measures that test helper, not the cost of the NNTP framing as the bench's doc comment says. Only tests and this bench use `DiscardBody`.
- The engine download peaks at 4 connections (5.40 GB/s) and falls by a third at 50 (3.52 GB/s). Not profiled; the server, the engine and the writes share 12 cores in one process.
- RAR 5.0 on `pages-64MiB` takes 12.7 ms here against 4.50 ms on the M4 Max. It is a fixture that decodes to long matches, so memory copies dominate; not profiled on this machine.

## History: Apple M4 Max, 2026-12-01 to 2026-12-02

The sections below are the measurements this document held before the fw13 baseline, kept as they were measured. They were taken on a shared Apple M4 Max with the harness as it was before `760d5c1`, which had separate `pipeline`, `cpu`, `build` and `compare` commands (the commands quoted below are those; `git show 10c58bd:bench/run.py` has that harness). Their links point within this history. Their numbers do not compare directly with the fw13 baseline: different CPU, OS, SABnzbd (5.1.3 there, 4.5.4 here) and NZBGet (26.3 there, 21.0 here).

### M4 Max: Machine and versions

| | |
|---|---|
| Machine | Apple M4 Max, 12 performance and 4 efficiency cores, 64 GiB, internal SSD (APFS) |
| OS | macOS 27.2.1 (26B131) |
| Rust | 1.98.0, release profile of the workspace |
| fusenet | the pipelining branch (`28ca140`); for the end-to-end comparison, that branch with commit `3db4234` (the GF SIMD kernels and the DoD 7 fix) applied, so repair runs on the SIMD kernels. Both are merged in the commit that adds this document. The [unpacking while downloading](#m4-max-unpacking-while-downloading) numbers (M12, 2026-12-02) are from `26d603f` ("base") against the same tree plus the commits of that milestone (`b20191a`). The [RAR 5.0 on more than one core](#m4-max-rar-50-on-more-than-one-core) numbers (M14a, 2026-12-02) are from `c3bee21` ("base") against `63b8008`. The [hashing while writing](#m4-max-hashing-while-writing) numbers (M14b, 2026-12-02) are from `c3bee21` against `5650ae3`, and after the M14c merge from `8453a6d` against `38b5da5`. The [reading a volume while it is written](#m4-max-reading-a-volume-while-it-is-written-m14f) numbers (M14f, 2026-12-02) are from `23f8027` against `d535677`. |
| SABnzbd | 5.1.3 (macOS app), its own par2cmdline-turbo 1.4.0 and its own unrar |
| NZBGet | 26.3 (Homebrew), `UnrarCmd` set to unrar 7.23 |
| par2cmdline-turbo | 1.5.0 (for the PAR2 repair row, from M10b) |
| unrar | 7.23 |

The machine was shared: other agents' builds and fuzzers ran at the same time. Each table gives the load average around its runs. The runs of one table were interleaved, so load hits every column alike, but a single run can be slow for reasons that have nothing to do with the code.

### M4 Max: Performance targets

| Target | Measured | Verdict |
|---|---|---|
| Saturate 1 Gbps (about 115 MB/s) with less than one core for network and decode | 0.11 cores at 111 MB/s decoded (115 MB/s on the wire), 1 to 50 connections; 0.99 to 1.08 CPU s per GB, 9 runs | Met, by a factor of nine. See [CPU at line rate](#m4-max-cpu-at-line-rate). |
| yEnc SIMD decode within 25% of rapidyenc | Decode only: 0.715 of rapidyenc measured, about 0.80 inferred; decode with CRC: 1.6x rapidyenc (M10a, 2026-12-02, 61 interleaved rounds, one performance core) | Not met as measured (0.715 against 0.75); likely met on decode alone. See [Component numbers](#m4-max-component-numbers). |
| PAR2 verify disk-bound on SSD | About 800 MiB/s for one file, 98% of the single-thread MD5 ceiling; about 6 GiB/s for 8 files (M6, 2026-12-01, one criterion run) | Met for many files; one large file is bound by MD5 on one core, not by the disk. |
| PAR2 repair within 2x of par2cmdline-turbo, 10 GB set, 5% damage | 10 GiB in 10 files, 5 MiB slices, 102 of 2040 slices zeroed, 128 recovery blocks; verify + repair + verify from the page cache, 16 threads each. Median wall time fusenet against par2cmdline-turbo 1.5.0 in three campaigns: 16.7 s vs 30.7 s (3 runs each, load 8 to 56), 23.1 s vs 55.6 s (5 runs each, load 5 to 56), 41.1 s vs 69.0 s (3 runs each, load 8 to 22). Turbo used less CPU (103 to 178 s against 148 to 194 s). NEON `mul_acc` kernel 20.6 to 21.2 GiB/s on one thread, compute bound (M10b, 2026-12-02) | Met: 0.41x to 0.60x of turbo's wall time. The machine was never below load 4 during a full run, so no unloaded number exists. |
| Resident memory flat, under 200 MB at 50 connections, whatever the NZB size | 50 GB post, 50 connections: peak 134 MB in each of 3 runs (133.6 to 134.2), level at about 132 MB from the fourth second on; 5 GB post: 54 to 87 MB (3 runs), which ends before the plateau | Met. See [Memory](#m4-max-memory). |
| Unpack while the post downloads (M12) | Compressed post, 1.11 GB on the wire, link paced to 1.01 Gbps: the time after the last article falls from 8.1 s to 1.5 s (median of 5 runs each), and the whole job from 16.9 s to 10.3 s. At 0.30 Gbps it falls from 7.9 s to 0.55 s. Over loopback the job takes 8.25 s before and 7.95 s after: the download ends in 0.17 s there, so there is nothing to hide the unpack in. See [Unpacking while downloading](#m4-max-unpacking-while-downloading) | Met on a paced link. Over loopback it lost to SABnzbd (6.25 s) until M14a decoded RAR5 on three threads: 4.2 s against SABnzbd's 6.7 s. Since M14f reads a volume while it is written, the time after the last article at 1.05 Gbps is 0.21 s (0.20 to 0.21), against 0.85 s for main before it, 3 runs each; see [Reading a volume while it is written](#m4-max-reading-a-volume-while-it-is-written-m14f). |
| RAR decompression within 1.5x of unrar | 1.08x to 1.37x unrar's wall time on M8b's corpora (2026-12-01, best of 7, noise 10 to 25%). On the 4 GB compressed post: fusenet's extract stage 3.90 s median (3.71 to 4.27) against `unrar x` 5.35 s (5.25 to 5.40), 3 interleaved runs each, 0.73x; before M14a it was 8.3 to 8.5 s, 1.6x | Met. The decoder now uses up to three threads, about as much CPU as unrar (10.2 to 10.7 user s against 10.5 to 10.8). See [RAR 5.0 on more than one core](#m4-max-rar-50-on-more-than-one-core). |
| Startup to first byte under 2 s for a 100k-segment NZB | 200k-segment NZB (14 MB): `job` event 0.048 to 0.049 s after the process starts, first progress line with bytes 0.299 to 0.300 s (3 runs; progress is published every 250 ms, so the first byte came sooner) | Met, with twice the segments. |

### M4 Max: Pipelining

`pipeline_depth` keeps up to that many `BODY` requests outstanding on one connection (RFC 3977 section 3.5). The default stays 1.

**Method.** `python3 -I bench/run.py pipeline --rounds 5 --depth 1 2 4 8 16 --articles 150`. One connection downloads 150 articles of 716,800 bytes (107.5 MB) from `serve --latency-ms RTT`, which answers each command no sooner than one round trip after it arrived. The rate is the post's size over the job's own download time, which includes connecting and logging in. Five rounds, depths interleaved within each round; load average 7.3 at the start, 1.4 at the end.

| RTT | depth 1 | depth 2 | depth 4 | depth 8 | depth 16 |
|---|---|---|---|---|---|
| 0 ms | 502 (498 to 507) | 535 (532 to 540) | 535 (530 to 540) | 538 (530 to 540) | 535 (530 to 540) |
| 20 ms | 27.8 (27.6 to 27.9) | 51.8 (51.4 to 52.4) | 97.4 (96.8 to 98.1) | 169 (167 to 171) | 250 (250 to 252) |
| 100 ms | 6.8 (6.7 to 6.8) | 13.2 (13.2 to 13.2) | 25.1 (25.0 to 25.2) | 48.5 (48.3 to 48.7) | 84.8 (84.6 to 87.3) |

MB/s, median of 5 runs and the range.

**Reading it.**

- One connection with one request moves one article per round trip: 716,800 bytes per 100 ms is 7.2 MB/s, and the table shows 6.8. Each doubling of the depth nearly doubles the rate until the fixed cost of the job shows: two round trips of login and the start of the job are paid at every depth, and at depth 16 over 100 ms the 150 articles take only 9.4 round trips of their own. That is why depth 16 reaches 74% of its ideal 115 MB/s.
- At 0 ms the limiter is the test server, not the client: one session encodes its articles on one core, about 0.5 GB/s (the server used 5.5 s of CPU for a 3 GB download that took 5.8 s). Depth 2 gains 6% there, presumably because the server no longer waits for the next command.
- The first run of this benchmark found a bug: depth 2 was no faster than depth 1 (6.8 MB/s at 100 ms), and every depth behaved as one less. The connection refilled its pipeline only after reading the next answer, so the request that replaced an answered one went out one answer late. It now waits for the oldest answer without reading it (`Connection::wait_for_answer`, which can be dropped safely) and sends whatever the scheduler hands over meanwhile. `each_doubling_of_the_depth_nearly_halves_the_time_over_a_slow_link` in `crates/fusenet/tests/pipeline.rs` fails on the old behaviour.

**Why the default stays 1.** At the connection counts people configure, depth 1 already fills a 1 Gbps line: 20 connections at 20 ms are 20 x 27.8 = 556 MB/s, and at 100 ms 20 x 6.8 = 136 MB/s. Pipelining pays when connections are few (a provider that allows 2 or 4) or the round trip is long, and then `pipeline_depth = 4` in the server's config gives about 3.6x. No provider was tried; a server that mishandles pipelined commands would turn a default into a failure for everyone. SABnzbd's default is 2.

### M4 Max: Profile of a download

**Method.** `samply` 0.13.1 on a release build with line tables, `fusenet download --download-only` of a synthetic post from `serve --threads 8` (or 16), 716,800-byte articles, on-CPU samples only (samples whose leaf is a wait such as `kevent` or `__psynch_cvwait` are dropped). Single runs, load average 3.5 to 5.5. The analysis script and profiles stayed in a scratch directory.

| Setup | Connections | Rate | fusenet CPU | Limiter |
|---|---|---|---|---|
| Server encodes each article on request, 3 GB, 1 file | 1 | 515 MB/s | 0.7 s on-CPU in 5.8 s | The server: one session encodes on one core (5.5 s of server CPU) |
| Same, 12 GB | 16 | 2.67 GB/s | 4.3 s in 4.5 s, about 1 core | The server: 24.6 s of CPU in 4.5 s on 8 threads |
| Same, 12 GB | 50 | 2.51 GB/s | 4.8 s in 4.8 s | The server, as above |
| Same, server with 16 threads | 16 | 3.14 GB/s | | Still the server (7.2 cores) |
| Server serves cached articles, 6 GB, 1 file | 1 / 16 / 50 | 4.9 / 4.6 / 4.5 GB/s | 1.7 s at 1 connection | One file is written by one writer thread |
| Same, 8 files | 1 / 4 / 16 / 50 | 5.0 / 6.6 / 6.6 / 6.5 GB/s | 2.5 s at 16 connections, about 2.7 cores | Kernel work to write: `pwrite` and the page pushes at `close` |

Where fusenet's own CPU goes at 16 connections, 8 files, cached server: `close` when a finished file is finalized 38% (macOS pushes the file's dirty pages then; it is work the disk needs anyway), NEON yEnc decode 21%, socket reads 15%, `pwrite` 13%, CRC32 3%, everything else under 2% each. At 1 connection against the encoding server, fusenet is idle 88% of the time.

**The limiter above 16 connections**, which M4 left unprofiled: it is not in fusenet. Against a server that encodes on request, the server's CPU on the same machine sets the rate, and more server threads raise it. Against a cached server, one connection already reaches 4.9 GB/s; a single large file stops at about 4.6 GB/s because the engine gives each file to one writer thread (files are sharded across writers by index), and many files stop at about 6.6 GB/s in kernel write work. Both are more than 40 times a 1 Gbps line, so nothing was changed.

### M4 Max: CPU at line rate

**Method.** `python3 -I bench/run.py cpu --connections 1 20 50 --rounds 3`: a 6 GB synthetic post, `--rate 115MB/s`, CPU from `getrusage(RUSAGE_CHILDREN)` around each run. Nine runs, interleaved; load average 2.9 at the start, 1.9 at the end.

| Connections | Decoded MB/s | CPU s per GB, median (range) | Cores, median (range) |
|---|---|---|---|
| 1 | 111.5 | 1.08 (1.01 to 1.10) | 0.120 (0.112 to 0.122) |
| 20 | 111.4 | 0.99 (0.93 to 1.02) | 0.110 (0.104 to 0.114) |
| 50 | 111.5 | 1.01 (1.00 to 1.05) | 0.113 (0.111 to 0.116) |

- The limit counts bytes on the wire, so 115 MB/s of yEnc is 111.5 MB/s of file.
- A download held to 115 MB/s costs about 2.5 times the CPU per GB of an unthrottled one (0.39 s per GB). macOS runs such light work on the efficiency cores: the same unthrottled download forced onto them with `taskpolicy -c background` costs 1.35 s per GB. So "0.11 cores" is 0.11 of a slow core; on a performance core the same work is about 0.05.
- Where it goes is the same as unthrottled (one profiled 2 GB run at 20 connections): NEON decode 31%, socket reads 18%, `pwrite` 17%, `close` 6%, CRC32 4%.

### M4 Max: End-to-end comparison

**Method.** `python3 -I bench/run.py build --data DATA` makes the posts; `python3 -I bench/run.py compare --data DATA --scratch SCRATCH --rounds 3 --warmup` runs them. Every downloader gets the same `serve` on localhost with 20 connections, no TLS, no login, and its own recommended configuration with only folders, the server and ports changed:

- **fusenet**: `fusenet download --json`, a config with the one server and `connections = 20`; everything else default (pipelining off, verify, repair, unpack, the archives removed).
- **SABnzbd**: a fresh `sabnzbd.ini` per run, server and folders set through its API, everything else its defaults (`pipelining_requests = 2`, `cache_limit = 1G`; its stage log shows direct unpack ran).
- **NZBGet**: its shipped `nzbget.conf` template with the server, folders, control port and `UnrarCmd` changed (`ArticleCache=0`, `DirectWrite=yes`, `ParThreads=0`).

Wall time runs from handing the NZB over to the downloader reporting the job finished, CPU is the process tree's (`getrusage(RUSAGE_CHILDREN)` after the process exits, minus what it used idle before the job), peak RSS is the process tree sampled every 0.2 s with `ps`. Each output file is checked by SHA-256. The rounds rotate which downloader goes first; one discarded fusenet run per scenario fills the server's cache first (the large scenario has no cache).

The posts, built with rar 7.23 and SABnzbd's par2:

1. **clean**: 10 GB of incompressible data (9.6 GB and 0.4 GB files) in a stored RAR5 set of 500 MB volumes (`rar a -ma5 -m0 -v500m`), PAR2 with 8% recovery and 716,800-byte slices (one per article).
2. **missing**: the same post with 5% of the RAR articles missing (chosen by a hash of the message-id), so every downloader must repair.
3. **compressed**: 4 GB of generated log text, RAR5 `-m3`, 200 MB volumes (1.1 GB on the wire), 8% PAR2.
4. **large**: 50 GB as ten 5 GB files with no archive and no PAR2, for memory; the server generates and encodes each article on request.

Load average was 1.4 when the comparison started and 1.6 when it ended; before single runs it ranged from 2.3 to 14.0, and each table gives its own range. Times are seconds, median of 3 runs and the range. The stage columns are each downloader's own account, from the median run: fusenet's `--json` `completed` event, SABnzbd's history API (whole seconds), NZBGet's history (whole seconds). They are not comparable across tools: SABnzbd and NZBGet overlap stages that fusenet runs one after another.

##### 1. clean (10 GB stored RAR)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | **4.7** (4.6 to 5.1) | 19 (19 to 20) | 76 (75 to 76) | download 1.5, verify 1.4, extract 1.7 |
| SABnzbd | 5.2 (5.2 to 5.4) | 9 (9 to 10) | 2588 (2129 to 2771) | download 2, post-processing 0 |
| NZBGet | 21.1 (20.8 to 21.3) | 178 (175 to 178) | **24** (24 to 24) | download 18, unpack 2 |

Load 2.3 to 8.6. fusenet is 10% faster than SABnzbd and uses 3% of its memory, but twice its CPU: fusenet's verify reads all 10 GB again for MD5 (about 12 CPU seconds at 800 MiB/s), while SABnzbd reports a "Quick Check" and uses 9 CPU seconds for the whole job, which leaves no room for a second MD5 pass. The extract stage copies 10 GB out of the stored volumes. NZBGet spends 178 CPU seconds downloading at about 0.55 GB/s; why is inside a black box.

##### 2. missing (5% of the RAR articles gone)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | 49.2 (48.9 to 51.5) | 509 (503 to 541) | 338 (338 to 338) | download 1.6, verify 2.1, repair 43.7, extract 1.7 |
| SABnzbd | **48.6** (48.4 to 50.5) | 344 (333 to 354) | 1170 (1168 to 1171) | download 2, post-processing 45 |
| NZBGet | 60.5 (56.1 to 61.5) | 438 (434 to 447) | **63** (59 to 63) | download 17, par 38 (repair 35), unpack 3 |

Load 7.2 to 14.0, the highest of the four. fusenet is 1% slower than SABnzbd by the medians and the ranges overlap: call it a tie, not a win. Repair is 89% of fusenet's time and uses 509 CPU seconds against SABnzbd's 344 (par2cmdline-turbo 1.4.0): the post lost 724 articles (SABnzbd's count), and each rebuilt slice is computed from all 13,963 input slices. fusenet's peak memory is the repair's working set (its `memory_limit` is 256 MiB) plus the download pool.

##### 3. compressed (4 GB of text, RAR5 `-m3`)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | 9.1 (9.1 to 9.1) | **11** (11 to 11) | 93 (93 to 93) | download 0.1, verify 0.3, extract 8.7 |
| SABnzbd | **6.9** (6.7 to 7.0) | 13 (13 to 13) | 1533 (1533 to 1534) | download 0, post-processing 4 |
| NZBGet | 9.1 (9.1 to 9.2) | 29 (29 to 29) | **53** (53 to 53) | download 1, unpack 5 |

Load 5.8 to 8.2. **fusenet loses by 32%.** Two reasons, both measured: fusenet unpacks after the download where SABnzbd unpacks while it downloads (direct unpack), and fusenet's RAR5 decoder runs on one core where unrar uses two (`unrar x` on these volumes: 5.3 to 6.4 s wall, 10.6 to 11.0 s user, 3 runs). Per CPU second fusenet's decoder is the cheaper of the two; per wall second it is 1.6x slower on this input (1.4x against unrar's slowest run). M14a decodes on three threads and turns this around: 4.2 s against SABnzbd's 6.7 s, see [RAR 5.0 on more than one core](#m4-max-rar-50-on-more-than-one-core).

##### 4. large (50 GB, ten 5 GB files, no archive)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | 14.4 (13.9 to 14.4) | **20** (20 to 20) | 65 (48 to 65) | download 14.3 |
| SABnzbd | **13.8** (13.6 to 13.8) | 25 (25 to 25) | 572 (545 to 626) | download 12 |
| NZBGet | 71.7 (71.6 to 72.5) | 557 (553 to 561) | **23** (23 to 23) | download 70 |

Load 5.4 to 11.1. fusenet is 4% slower than SABnzbd by the medians. Both run at about 3.5 GB/s, which is the test server's rate here: it generates and encodes every article on request (about 2 CPU seconds per GB on its 8 threads; see [Profile of a download](#m4-max-profile-of-a-download)). fusenet alone on the same server, alternating `pipeline_depth` 1 and 2, took 13.7, 13.8, 13.9 and 14.5 s, so the gap is inside the run-to-run spread, and pipelining does not change it. Peak RSS is lower here than in [Memory](#m4-max-memory) because this run has 20 connections, not 50.

##### Against the goal

The project's goal is at least as fast as SABnzbd in total wall time on every scenario, with lower peak memory.

| Scenario | Wall time | Peak memory |
|---|---|---|
| clean | Met: 4.7 s against 5.2 s | Met: 76 MB against 2588 MB |
| missing | Tie within the spread (49.2 s against 48.6 s): not shown to be met | Met: 338 MB against 1170 MB |
| compressed | Met since M14a: 4.2 s (3.8 to 10.3) against 6.7 s (6.5 to 7.3), 5 runs each; 9.1 s against 6.9 s in the run above | Met: 96 MB against 1533 MB |
| large | Tie within the spread (14.4 s against 13.8 s), both bound by the test server | Met: 65 MB against 572 MB |

NZBGet uses the least memory everywhere and is the slowest everywhere but the compressed post, where it tied fusenet before M14a.

What would close the gaps, in order of payoff: unpack while downloading (the compressed post, and 1.7 s of the clean one), hash files while they are written so verify needs no second read (1.4 s of the clean post), and decode RAR5 on more than one core. The first was done in M12, the second in M14b ([hashing while writing](#m4-max-hashing-while-writing)) and the last in M14a, all measured below.

### M4 Max: Unpacking while downloading

fusenet unpacks a RAR set while the rest of the post is still arriving, as SABnzbd does: the first volume is opened when it is whole, each later one when the unpacker reaches it, and the result is used only if the download and PAR2 find nothing wrong with the volumes (otherwise the set is unpacked after the download, as before). What it can and cannot hide is a matter of the link, so these runs pace the test server.

**Method.** `python3 -I bench/run.py compare --data DATA --scratch SCRATCH --scenario compressed --downloader fusenet-base fusenet --base-binary BASE --rounds 5 --warmup --slow N`. `--slow N` makes the test server pace every session to `N` bytes per second, and the job uses 20 connections, so the link carries 20 times that. Pacing in the server costs a little more than its arithmetic (a pause after each status line and each slice), so the rate is read, not computed: the wire bytes the NZB lists for the files the job fetches (1,110,986,355) over the time the job left the `downloading` state, which the harness takes from the `--json` event stream on its own clock. `--slow 11500000` gave 1.014 to 1.017 Gbps and `--slow 2400000` gave 0.299 to 0.300 Gbps. `fusenet-base` is the release build of `26d603f`, the commit before this milestone; `fusenet` is the release build of `b20191a`. The runs of the two rotate which goes first, a discarded run fills the server's cache first, and every output file is checked by SHA-256 (all were right). "After the download" is the job's wall time minus the moment it left `downloading`. The 10 GB, 5% missing and 50 GB posts of [the comparison](#m4-max-end-to-end-comparison) were run the same way over loopback.

The machine is the one in [Machine and versions](#m4-max-machine-and-versions), shared with other agents' builds. The load average before the paced runs was 1.2 to 4.9 and the runs of a pair interleave, so both see it; the spread inside a row shows how much it mattered. Medians, with the range, of 5 runs (3 for the 0.30 Gbps rows and the 5% missing post, 7 for the 50 GB one).

| Link | | total s | download ends s | after the download s | CPU s | peak RSS MB |
|---|---|---|---|---|---|---|
| 1.01 Gbps | base | 16.9 (16.8 to 16.9) | 8.74 (8.74 to 8.75) | **8.11** (8.07 to 8.14) | 12.2 | 78.5 |
| 1.01 Gbps | direct | **10.3** (10.3 to 10.5) | 8.76 (8.75 to 8.92) | **1.51** (1.51 to 1.53) | 10.8 | 79.1 |
| 0.30 Gbps | base | 37.5 (37.4 to 37.5) | 29.62 (29.61 to 29.66) | **7.86** (7.80 to 7.90) | 14.7 | 78.3 |
| 0.30 Gbps | direct | **30.2** (30.2 to 30.4) | 29.69 (29.66 to 29.82) | **0.55** (0.55 to 0.56) | 13.7 | 78.8 |
| loopback | base | 8.25 (8.13 to 8.35) | 0.17 (0.17 to 0.18) | 8.07 (7.96 to 8.18) | 10.1 | 93.5 |
| loopback | direct | 7.95 (7.91 to 7.99) | 0.17 (0.17 to 0.36) | 7.78 (7.57 to 7.82) | 10.2 | 93.7 |
| loopback | SABnzbd | **6.25** (6.23 to 6.27) | | | 12.1 | 1533 |

The compressed post of the comparison: 4 GB of text, 6 volumes of 200 MiB, 1.11 GB on the wire.

**Verdict: faster where there is a link to hide the unpack in.** The time after the download drops by 5.4 times at 1 Gbps and by 14 times at 0.3 Gbps, and the whole job by 39% and 19%. The download itself is not slowed (8.76 s against 8.74 s, 1.014 against 1.017 Gbps), the output is the same bytes, and peak resident memory is the same (79 MB). Over loopback it is 0.3 s faster out of 8.25 (4%), and still 1.7 s behind SABnzbd.

**Why the time after the download is 1.5 s and not 0.** The limiter is the decoder, which runs on one core at 145 MB of packed data per second (the base's extract stage: 7.68 s for 1,110,986,355 bytes, 4 GB out), and the unpacker starts on a volume only when the volume is whole, because that is when the file is final. At 1.01 Gbps (126.8 MB/s) volume 5 is whole at 5 x 213.05 MB / 126.8 = 8.40 s. The decoder, idle since it finished volume 4 at about 8.2 s, takes 209.7 MB / 145 = 1.45 s for it and then 43.6 MB / 145 = 0.30 s for volume 6, which is whole at 8.76 s: 8.40 + 1.45 + 0.30 = 10.15 s, and the job ended at 10.28 s (publishing the results takes the rest). At 0.30 Gbps (37.5 MB/s) volume 5 is whole at 28.4 s and volume 6 at 29.62 s, so volume 6 waits for the decoder to finish volume 5 at 29.85 s and ends at 30.15 s: the job ended at 30.24 s. Both predictions come from the base's decode speed and the volume sizes, and neither is a fit. So two things bound the number: the decode speed against the link (at 1 Gbps the decoder is only 14% faster than the line, so the work of the last volumes is never done early), and the volume as the unit (a volume's articles arrive over 1.6 s at 1 Gbps and none of its data is read until the last is in). A decoder on two cores or a reader that follows a volume as its articles land would shrink it. M14a did the first (below); its effect on a paced link was not measured.

**What else was ruled out.** The saving, 6.6 s at 1 Gbps, is below the 7.7 s the extract stage took (no more time was saved than the unpack took). All 5 runs of the 1 Gbps and 3 of the 0.30 Gbps pairs say `direct_unpack` in the `completed` event, and the output hashes pass, so the work happened and was used. The base and a build with `--no-direct-unpack` (a 5-run campaign on the commit before the last fix, `fad4aa5`) took the same time after the download (7.98 s and 7.95 s, wall 16.73 s and 16.71 s), so lazy volumes cost nothing when no one overlaps them.

**The other posts, over loopback.** The unpack of the 10 GB stored post is a copy, and it now runs during the download: 4.67 s (4.65 to 4.77) becomes 3.87 s (3.80 to 4.03), with the download taking 2.37 s against 1.56 s because the copy shares the disk with it, and the time after it 1.50 s (verify's 1.43 s, which reads all 10 GB again) against 3.11 s. (M14 removed that second read: [hashing while writing](#m4-max-hashing-while-writing).) The post with 5% of the articles missing is not unpacked early (a volume lost articles, so the unpacker never starts) and takes 48.6 s (48.0 to 49.6) against 48.4 s (48.3 to 53.1), the load average being 8 to 12 during all of it. The 50 GB post has no archive: 14.00 s (13.86 to 14.33) against 14.07 s (13.69 to 14.57), 7 runs each. Peak memory and CPU did not change in any of them (77 against 76 MB and 19.6 against 19.3 CPU s for the 10 GB post).

**CPU at line rate.** `python3 -I bench/run.py cpu --connections 20 --rounds 1 --rate 115MB/s`, three runs of the base and three of this build, alternating: the base used 1.202 CPU s per GB (1.200 to 1.206), 0.134 cores, at 111.45 MB/s decoded; this build 1.203 (1.200 to 1.212), 0.134 cores, 111.45 MB/s. A download-only job never starts the unpacker, and the downloader's work is the same, so the 1 Gbps target (under one core) holds by the margin it held. Both figures are above the 0.99 CPU s per GB of [CPU at line rate](#m4-max-cpu-at-line-rate), which was measured on another day; the machine's load was 1.4 to 4.2 during these runs, and why the two days differ is not explained here. A job that unpacks used less CPU in all, not more (10.8 s against 12.2 s at 1 Gbps, in the table above). Why was not measured; a guess is that the unpacker reads each volume soon after it was written, while it is still in the page cache, where the base reads it after the verify has run over everything.

**What it needs on a real machine.** The unpacker is a thread beside the 20 connections and the writers: one more core while it decodes. A post with several sets is unpacked one set at a time (a thread per set, one running), so that costs the same one core. The 16 cores of this machine hide that.

**With the cores taken (measured on 2026-12-02, a smaller post).** macOS cannot limit a process to N cores: there is no affinity mask (`THREAD_AFFINITY_POLICY` is an advisory tag that Apple silicon ignores), no cpuset, and `taskpolicy -c background` only clamps the quality of service, which keeps the process off the performance cores and starves it under load (8 busy loops took 32 s under it and 1.7 s without, with the load average at 25). So the cores were taken by competing work instead: 32 `yes` processes at normal priority beside the run, which put the load average at 22 to 37 on 16 cores. `compare` on a 2 GB compressed post (587 MB on the wire, 3 volumes), paced to 1.01 Gbps, 20 connections, this build with and without `--no-direct-unpack`, 3 interleaved runs after a discarded one, output SHA-256 checked:

| Competing load | | download ends s | after the download s | total s |
|---|---|---|---|---|
| the other agents' work only (load 13 to 19) | no early unpack | 4.4 (4.4 to 4.4) | 4.7 (4.5 to 4.8) | 9.1 (9.0 to 9.2) |
| | early unpack | 4.4 (4.4 to 4.5) | 1.8 (1.6 to 1.9) | 6.2 (6.1 to 6.3) |
| plus 32 busy processes (load 22 to 37) | no early unpack | 4.4 (4.4 to 4.4) | 8.4 (7.1 to 8.5) | 12.8 (11.6 to 12.9) |
| | early unpack | 4.4 (4.4 to 4.4) | 5.3 (5.2 to 5.6) | 9.7 (9.6 to 10.0) |

The download took as long with the unpacker beside it as without (4.4 s, 1.07 Gbps of wire bytes) when the machine was oversubscribed, and the early unpack still saved 3.1 s. This is oversubscription, not a core limit: the scheduler shared the cores fairly among about 50 runnable threads, so fusenet's threads each had a fraction of a core, which is what a machine with few cores gives. It is not a run on a 2 or 4 core machine, and a Linux box with `taskset` could still show a different tail. The harness's other agents' load was present in every run. The free-space check at submit counts the same bytes (the unpacked files and the volumes are on disk together at the end either way) so it is unchanged, but the unpacker's output now arrives while the download still needs room, so it stops and is discarded when the disk has less free than the rest of the download needs and 64 MiB over.

#### M4 Max: Reading a volume while it is written (M14f)

M14f, 2026-12-02. Base `23f8027` (main, with M14a's decoder on three threads and M14b's hashing), new `d535677`. The unpacker no longer waits for a volume to be whole: a volume that this run creates and the NZB's names place is read as far as the writer has written it from its start, each byte once, and the set is discarded if any byte it read could still change. Volumes of an obfuscated post, and volumes an earlier run began, are still read once they are whole.

**Decision, written before the runs.** The base's time after the download was 0.90 s (0.75 to 0.92, 3 runs and a warmup), so the spread is about 0.17 s. Predicted from M14a's decode speed (about 280 MB of packed data per second, above the link's 132 MB/s) and the volume sizes: the base waits for volume 5 to be whole at about 8.1 s and then decodes it (about 0.75 s) and volume 6 (about 0.16 s); reading as the volume is written leaves the decode of the last few MB and publishing, about 0.15 to 0.2 s. A median under 0.5 s outside the base's range counts as a win.

**Method.** `python3 -I bench/run.py compare --scenario compressed --downloader fusenet fusenet-base --base-binary BASE --rounds 3 --warmup --slow 11500000`, as above: 20 connections, the compressed post, every output checked by SHA-256 (all right), runs interleaved after a discarded one. Load average 5.7 to 7.9.

| | total s | download ends s | after the download s | extract stage s | unpacker began s | CPU s | peak RSS MB |
|---|---|---|---|---|---|---|---|
| base | 9.30 (9.19 to 9.32) | 8.45 (8.43 to 8.46) | **0.85** (0.73 to 0.88) | 0.83 (0.71 to 0.86) | 1.68 (1.67 to 1.70) | 15.4 | 83.8 |
| new | **8.65** (8.63 to 8.65) | 8.45 (8.43 to 8.45) | **0.21** (0.20 to 0.21) | 0.14 (0.13 to 0.14) | 0.13 (0.13 to 0.13) | 14.9 | 82.7 |

Medians and ranges of 3 runs each. The download ran at 1.11 GB / 8.45 s = 131 MB/s (1.05 Gbps) on both.

**Verdict: the tail is a quarter of what it was.** The time after the last article falls from 0.85 s to 0.21 s, and the whole job by 0.65 s (7%). The ranges do not overlap, and the saving, 0.64 s, is close to the base's extract stage (0.83 s) less the new one (0.14 s), as it must be if the work was moved and not skipped. The download is not slowed (8.45 s on both), and CPU and memory are the same or lower. Every run says `direct_unpack` in `completed`, so the early output was used. The unpacker now begins 0.13 s into the job, on the first bytes of volume 0, where the base began at 1.68 s, when volume 0 was whole.

**Why 0.21 s and not 0.** Not profiled. Inferred from the stage times: 0.14 s is the extract stage, which is what the unpacker had left when the download ended (the last bytes of the last volume, the end of the last entry and moving the files into place), and the other 0.07 s is the rest of post-processing and publishing the report. The base spent 0.02 s outside its extract stage (0.85 against 0.83 s); where the other 0.05 s goes was not measured. The decoder is faster than the link, so it waits on the writer at the end of what is written and is never a volume behind (inferred from the unpacker's start at 0.13 s and the 0.14 s left at the end).

**CPU at line rate.** `python3 -I bench/run.py cpu --connections 20 --rounds 1 --rate 115MB/s`, three runs of the base and three of this build, alternating, load 2.7 to 4.2: the base used 1.313 CPU s per GB (1.293 to 1.382), 0.146 cores; this build 1.354 (1.291 to 1.364), 0.150 cores, both at 111.45 MB/s decoded. The ranges overlap, so no difference is shown; the 1 Gbps target (under one core) holds by the margin it held. That job is `--download-only`, so no volume is followed there; what it does show is the writer now keeping the written ranges of every file it creates, where it kept them only while hashing.

### M4 Max: RAR 5.0 on more than one core

M14a, 2026-12-02. The RAR5 decoder ran on one core and `unrar` on about two, which made fusenet's extract stage 1.6x unrar's on the compressed post and lost the loopback comparison to SABnzbd. Base `c3bee21`, new `63b8008`.

**Where the time went.** `samply` at 2000 Hz on the base, extracting the compressed post to a sink (`crates/fusenet-rar/examples/extract.rs` with `-`), one run, load about 17: decoding symbols (Huffman codes, bit reads, lengths and distances) about 60%, copying matches 36% (`copy_match` 28.7%, `memmove` 7.2%), CRC32 0.6%, building tables 0.4%, no filters. Writing the file adds about 0.3 s (7.75 s to a sink, 8.07 to 8.10 s to a file). The post is 25,892 blocks of about 42 KB packed, each with its own tables, and decodes to about 270 million matches (15 bytes on average) and 60 million literals.

**The shape.** Three were weighed:

- Pipeline the one decoder against checksum and write: at most the 0.3 s of writing and the 0.6% of CRC32.
- Hash BLAKE2sp lanes in parallel: this post uses CRC32, so nothing.
- Decode the symbols of later blocks on helper threads while the calling thread applies earlier blocks to the window in order, then runs filters, the checksum and the write. Chosen. Symbol decoding needs only the block's bits and tables, never the window, so it splits by block; matches, the repeat cache and filter positions stay on the calling thread in stream order, so the bytes cannot differ. Solid entries, filters, lazy volumes and the dictionary cap go through the calling thread exactly as before.

```mermaid
flowchart LR
  R[calling thread: read block N+3 and its tables] -- job --> H1[helper 1: bits to literals and matches]
  R -- job --> H2[helper 2]
  H1 -- batches, in block order --> A[calling thread: apply block N to the window]
  H2 -- batches --> A
  A --> F[filters, checksum, write]
```

The calling thread reads up to 4 blocks (and at most 4 MiB) ahead. Each block's symbols arrive in batches of at most 8192 commands or 32 KiB of literals, so memory is bounded however long a block is. The helpers are two threads started with an entry's first helper block and kept for the decoder's life; starting them per entry made small entries 44% slower in criterion. The first block of an entry is decoded on the calling thread, so a one-block entry never waits on a helper.

**How many helpers.** The extract stage with 1, 2 and 3 helpers, interleaved runs, load 7 to 10: 7.25 to 8.02 s with one (the helper is the limiter), 3.76 to 3.86 s with two, 3.75 s with three. With two, the limiter is the calling thread (match copies and the write), so a third waits on it. `HELPERS = 2`: at most three threads.

**The CPU it costs.** Split apart, both halves are paid in full: in the single loop the match copies ran in the shadow of the decode's serial dependency on the bit position. The extract stage's user time rises from 7.9 to 8.1 s to 10.2 to 10.7 s, about unrar's 10.5 to 10.8 s, spread over about 2.7 cores. A download beside the unpack keeps what it had: at 1 Gbps the download takes 0.13 cores (see [Unpacking while downloading](#m4-max-unpacking-while-downloading)) and the decoder never takes more than three threads. Machines with fewer than four cores were not measured.

**Extract stage.** `extract` example to a file on the same SSD, base, new and `unrar x` interleaved, 4 rounds with the first discarded, load 5.7 to 8.8. Every output matched the post's SHA-256.

| | wall s (3 runs) | user s |
|---|---|---|
| base | 8.30 to 8.47 | 7.9 to 8.1 |
| new | **3.90** (3.71 to 4.27) | 10.2 to 10.7 |
| `unrar x` 7.23 | 5.35 (5.25 to 5.40) | 10.5 to 10.8 |

**Criterion.** `cargo bench -p fusenet-rar`, one run each; the base was benched first by checking out `c3bee21`'s `crates/fusenet-rar/src` (load 8.7 rising to 21.9), the new code after (load 12 to 15). Medians:

| bench | base | new |
|---|---|---|
| pages-64MiB | 7.76 ms | 4.50 ms (-42%) |
| text | 711 µs | 472 µs (-34%) |
| text-m1 | 790 µs | 451 µs (-42%) |
| x86-e8e9 | 1.154 ms | 0.523 ms (-54%) |
| audio-delta | 2.22 ms | 0.745 ms (-60%, the base's spread was wide) |
| solid-mixed | 4.74 ms | 2.28 ms (-52%) |

Part of the gain on `pages-64MiB` is inferred to be a separate fix: matches that wrap around the window were copied a byte at a time and are now copied in pieces.

**Whole job.** `python3 -I bench/run.py compare --scenario compressed --downloader fusenet fusenet-base sabnzbd --base-binary BASE --rounds 5 --warmup` over loopback, 20 connections, every output checked by SHA-256 (all right). Load 8.2 to 16.4. Median and range of 5 runs.

| | total s | after the download s | CPU s | peak RSS MB |
|---|---|---|---|---|
| fusenet | **4.2** (3.8 to 10.3) | 3.9 (3.6 to 9.9) | 13 | 96 (96 to 97) |
| fusenet base | 8.6 (8.6 to 8.8) | 8.4 (8.4 to 8.6) | 11 | 94 (93 to 94) |
| SABnzbd | 6.7 (6.5 to 7.3) | | 13 | 1533 (1394 to 1635) |

**Verdict: met.** fusenet now takes 51% less time than its base on this post and 37% less than SABnzbd, for 2 CPU seconds and 2 MB more. The 10.3 s run (round 3, load 9.7, 18 CPU s) is an outlier no other round repeats; nothing in its output was wrong, and the cause was not found. The limiter is the calling thread, which copies matches and writes the file while two helpers keep up with it.

**Paced link.** The paced-link runs of [Unpacking while downloading](#m4-max-unpacking-while-downloading) were repeated after M14f, on main with this decoder as the base: see [Reading a volume while it is written](#m4-max-reading-a-volume-while-it-is-written-m14f). **Not measured.** The read-ahead can open the next volume up to 4 blocks early, so in direct unpack the error of a damaged block can wait until the next volume arrives (inferred from the code, not observed).

### M4 Max: Hashing while writing

Verification needs one MD5 and one CRC32 per PAR2 slice, not a hash of each whole file. Once the download has read the PAR2 index, the writer keeps the byte ranges it has written to each file, and each slice that a write makes whole is read back (from the page cache, since it was just written) and hashed on the engine's pool. Verify then reads no file whose hashes still stand. The rules for when they stand are in the module doc of `crates/fusenet/src/hashing.rs`: this run created the file, wrote every byte of its final length exactly once, knew the slice size before or while it wrote, the size its first article declared claimed a file of that length in the set that no other file of the job had claimed, it ended at that size, every slice hashed without an error, and the file still has the length and modification time it had when it was moved into place. Anything else (a resumed file, a hole, overlapping articles, a file changed or repaired since) is read, as before.

**Method.** `python3 -I bench/run.py compare --data DATA --scratch SCRATCH --scenario clean --downloader fusenet-base fusenet --base-binary BASE --rounds 5 --warmup`, then the same with `--rounds 3 --slow 11500000`. `fusenet-base` is the release build of `c3bee21`, the commit this milestone starts from; `fusenet` is the release build of `5650ae3`. The two alternate, a discarded run fills the server's cache, and every output file is checked by SHA-256 (all were right). The post is the 10 GB stored one of [the comparison](#m4-max-end-to-end-comparison), 13,963 articles. The verify stage is the `verify` timing of the `completed` event. The load average was 11 to 39 during the loopback runs and 7 to 24 during the paced ones: other agents were building, so treat the loopback totals as noise and read the stages.

| Link | | total s | download ends s | verify s | after the download s | CPU s | peak RSS MB |
|---|---|---|---|---|---|---|---|
| 1.0 Gbps | base | 81.0 (80.9 to 82.1) | 79.4 (78.9 to 79.4) | 1.57 (1.46 to 3.16) | **1.64** (1.54 to 3.26) | 26.4 | 62 (60 to 76) |
| 1.0 Gbps | hashed | **79.3** (79.1 to 79.5) | 79.2 (79.0 to 79.3) | **0.002** (all three) | **0.10** (0.10 to 0.12) | 26.3 | 51 (50 to 52) |
| loopback | base | 6.0 (4.3 to 7.3) | 2.1 (2.1 to 2.7) | 2.33 (1.56 to 3.25) | 4.0 (1.6 to 5.2) | 19.9 | 76 (75 to 76) |
| loopback | hashed | 6.1 (3.8 to 6.4) | 2.7 (2.6 to 3.0) | **0.003** (0.002 to 0.023) | 3.3 (1.1 to 3.5) | 20.2 | 69 (68 to 69) |

Medians and ranges; 3 runs each on the paced link, 5 over loopback. 10.0 GB of articles in 79 s is 1.01 Gbps decoded.

**After the M14c merge (2026-12-02).** The same paced run, 2 rounds each after a discarded one, at load 2.3 to 15.5, with `fusenet-base` the release build of main at `8453a6d` and `fusenet` this branch merged onto it (`38b5da5`), every output checked by SHA-256: verify 1.38 s (1.38 to 1.38) against 0.004 s, the time after the download 1.45 s (1.44 to 1.45) against 0.11 s (0.11 to 0.11), the whole job 80.6 s against 79.5 s, the download unchanged (79.2 s against 79.3 s), peak RSS 62 MB against 52 MB. The speedup holds. CPU does not match the table above: 35 s for main against 46 s for the hashing build. One more pair of runs put the branch before the merge (`0385ee5`) at 46 s as well, so the 11 s came with the hashing, not with the merge or the claim budget; it is close to what the 10 GB of MD5 and CRC32 cost on their own, as if the hashing cost twice what the verify it replaces did. Why this differs from the 26.3 against 26.4 s measured earlier was not found; treat the CPU column of the table above as unconfirmed.

**Verdict: verify takes no time on a clean post.** On a 1 Gbps link the time after the last article falls from 1.64 s to 0.10 s and the whole job by 1.7 s, the download is not slowed (79.2 s against 79.4 s), and the CPU is not settled: these runs gave 26.3 s against 26.4 s, the runs after the M14c merge 46 s against 35 s (above). What is left after the download is publishing the results and the end of the unpack, 0.02 to 0.03 s of `extract`.

**Over loopback nothing is won**, and the limiter moves. The download there runs at about 4 GB/s, and the 10 GB of MD5 (about 12 CPU seconds at 800 MiB/s per core) now runs during it, on the same cores as the decoders and the test server: the download takes 2.7 s against 2.1 s. After it, the unpack's copy of 10 GB out of the stored volumes is the limiter (`extract` 3.2 s against 1.6 s, because the base's verify hid the end of that copy). That is a disk-bound copy, not the verify. The loopback runs were taken at load 11 to 39, so their totals spread by 2.6 s and neither column is shown to be faster.

**Cost at line rate.** Inferred, not measured on its own: the hashing is the MD5 and CRC32 the base's verify ran, about 1.2 CPU s per GB, so 0.13 cores at 111 MB/s, plus a read from the page cache of every byte written. The whole paced job, with the download, the hashing and the unpack's copy, used 26.3 CPU s in 79.3 s, 0.33 cores (measured). Memory: one 256 KiB read buffer per job running on the pool, and the slice checksums, which the index already holds as many of; peak RSS fell from 62 to 51 MB, which was not explained. `python3 -I bench/run.py cpu --connections 20 --rounds 1 --rate 115MB/s`, three alternating runs each at load 3 to 18: base 0.861 CPU s per GB (0.860 to 0.914), this build 0.864 (0.853 to 0.885), 0.096 cores. That job is `--download-only` with no PAR2, so the hashing never runs there; it only shows the download itself is unchanged.

**What still reads.** A file resumed from an earlier run, damaged, missing an article or repaired is read, and so is a file finished before the index was read. Posts with obfuscated names are hashed too since the M14c merge: the engine reads one PAR2 index while it downloads, for hashing, the fail-fast count and early unpacking alike, and finds it by the file's first bytes when the NZB's names do not say which file is PAR2 data. A file whose length more files of the post share than the set describes is read once those are claimed, so a hostile index with tiny slices costs no more hashing than its own slices.

### M4 Max: Memory

`python3 -I bench/run.py cpu --gigabytes 50 --rate "" --connections 50 --rounds 3`, then the same with `--gigabytes 5`: peak RSS of the process tree, sampled every 0.2 s. Load average 4.4 to 7.5.

| Post | Peak RSS MB, 3 runs |
|---|---|
| 5 GB | 55.5, 54.1, 87.2 |
| 50 GB | 133.6, 134.2, 134.1 |

A traced 50 GB run rises to 132 MB in four seconds and then stays between 131.8 and 132.9 MB for the remaining 16 seconds (a drift of 0.05 MB/s). The plateau is mostly the article pool: each of the 50 connections owns its depth plus two buffers (`WRITE_QUEUE_PER_CONNECTION = 2`), 150 buffers of about 0.72 MB, 107 MB. The 5 GB post ends in about two seconds, before the pool is fully touched, which is why its peak is lower. With `pipeline_depth = d` the pool is 50 x (d + 2) buffers, so depth 4 at 50 connections would be about 215 MB and over the target: the depth's doc comment says so.

### M4 Max: Component numbers

These come from earlier milestones, measured on the same machine on the dates given, while it was shared. They are recorded here so every target above has its source; they were not rerun for this document.

| What | Number | When, how |
|---|---|---|
| yEnc decode, NEON, with CRC | 9.6 GB/s, one performance core; scalar 1.24 GB/s | M10a, 2026-12-02, median of 61 interleaved rounds, 716 KB article |
| rapidyenc on the same input | 13.4 GB/s decode only, 6.0 GB/s with its CRC | Same harness, linked through FFI as a black box |
| PAR2 verify | About 800 MiB/s for one file, about 6 GiB/s for 8 files | M6, 2026-12-01, one criterion run |
| PAR2 repair, scalar GF | 85% of time in `gf::mul_acc` at 2.25 GiB/s per core | M7, 2026-12-01; superseded by M10b's kernels |
| RAR5 decompression | 1.08x to 1.37x unrar's wall time on two corpora, 1.1x on the checked-in 64 MiB archive; M14a cut the criterion times by 34% to 60% | M8b, 2026-12-01, best of 7 against `unrar t`, noise 10 to 25%; M14a, 2026-12-02, see [RAR 5.0 on more than one core](#m4-max-rar-50-on-more-than-one-core) |
| RAR4 decompression | LZ about 330 MB/s, PPMd about 14 MB/s; not compared with unrar | M8c, 2026-12-01, loaded machine |
| BLAKE2sp | About 824 MB/s, scalar | M8a, 2026-12-01, one run |
| 50 GB synthetic download, 50 connections | 40.4 GB in 10.3 s, RSS flat at 95 MiB (worst run 127 MiB); with failover, 139 MiB | M4 and M5, 2026-12-01 and 02, in-process test server |
| 200k-segment NZB | First `job` event after 0.12 s | M4, 2026-12-01 |

### M4 Max: Rerunning

Everything runs from the repository root. The harness builds the release binaries it times, needs `python3` (standard library only), and for the comparison SABnzbd in `/Applications`, NZBGet on `PATH`, and rar and unrar 7.23 in `~/.local/opt/rar-7.23/`. Large data goes where `--data` and `--scratch` point; nothing is written into the repository.

```sh
python3 -I bench/run.py pipeline --scratch /tmp/fn --rounds 5 --depth 1 2 4 8 16 --articles 150
python3 -I bench/run.py cpu --scratch /tmp/fn --connections 1 20 50 --rounds 3
python3 -I bench/run.py build --data /tmp/fn-data
python3 -I bench/run.py compare --data /tmp/fn-data --scratch /tmp/fn --rounds 3 --warmup --results compare.json
python3 -I bench/run.py compare --data /tmp/fn-data --scratch /tmp/fn --scenario compressed --downloader fusenet-base fusenet --base-binary /tmp/fusenet-26d603f --rounds 5 --warmup --slow 11500000 --results paced.json
```

`compare` and `pipeline` print a Markdown table and, with `--results`, write every run to JSON, including the RSS samples.
