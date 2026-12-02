# Benchmarks

What fusenet costs and how fast it is, measured on one machine, with the commands to measure it again. Every number below says how many runs it rests on, how far the runs spread, and what limited it. Where fusenet loses, the table says so.

**Read this first.** Every whole-job number here was taken over loopback against `fusenet-testserver` on the same machine. Loopback has no latency, no loss, no rate limit and no provider quirks, and the server competes with the downloader for the same cores. These numbers rank the downloaders' own costs (decode, verify, repair, unpack, memory); they say nothing about how any of them behaves on a real, lossy, rate-limited link. The pipelining section simulates a round trip but not loss.

## Machine and versions

| | |
|---|---|
| Machine | Apple M4 Max, 12 performance and 4 efficiency cores, 64 GiB, internal SSD (APFS) |
| OS | macOS 27.2.1 (26B131) |
| Rust | 1.98.0, release profile of the workspace |
| fusenet | the pipelining branch (`28ca140`); for the end-to-end comparison, that branch with commit `3db4234` (the GF SIMD kernels and the DoD 7 fix) applied, so repair runs on the SIMD kernels. Both are merged in the commit that adds this document. |
| SABnzbd | 5.1.3 (macOS app), its own par2cmdline-turbo 1.4.0 and its own unrar |
| NZBGet | 26.3 (Homebrew), `UnrarCmd` set to unrar 7.23 |
| par2cmdline-turbo | 1.5.0 (for the PAR2 repair row, from M10b) |
| unrar | 7.23 |

The machine was shared: other agents' builds and fuzzers ran at the same time. Each table gives the load average around its runs. The runs of one table were interleaved, so load hits every column alike, but a single run can be slow for reasons that have nothing to do with the code.

## Performance targets

| Target | Measured | Verdict |
|---|---|---|
| Saturate 1 Gbps (about 115 MB/s) with less than one core for network and decode | 0.11 cores at 111 MB/s decoded (115 MB/s on the wire), 1 to 50 connections; 0.99 to 1.08 CPU s per GB, 9 runs | Met, by a factor of nine. See [CPU at line rate](#cpu-at-line-rate). |
| yEnc SIMD decode within 25% of rapidyenc | Decode only: 0.715 of rapidyenc measured, about 0.80 inferred; decode with CRC: 1.6x rapidyenc (M10a, 2026-12-02, 61 interleaved rounds, one performance core) | Not met as measured (0.715 against 0.75); likely met on decode alone. See [Component numbers](#component-numbers). |
| PAR2 verify disk-bound on SSD | About 800 MiB/s for one file, 98% of the single-thread MD5 ceiling; about 6 GiB/s for 8 files (M6, 2026-12-01, one criterion run) | Met for many files; one large file is bound by MD5 on one core, not by the disk. |
| PAR2 repair within 2x of par2cmdline-turbo, 10 GB set, 5% damage | 10 GiB in 10 files, 5 MiB slices, 102 of 2040 slices zeroed, 128 recovery blocks; verify + repair + verify from the page cache, 16 threads each. Median wall time fusenet against par2cmdline-turbo 1.5.0 in three campaigns: 16.7 s vs 30.7 s (3 runs each, load 8 to 56), 23.1 s vs 55.6 s (5 runs each, load 5 to 56), 41.1 s vs 69.0 s (3 runs each, load 8 to 22). Turbo used less CPU (103 to 178 s against 148 to 194 s). NEON `mul_acc` kernel 20.6 to 21.2 GiB/s on one thread, compute bound (M10b, 2026-12-02) | Met: 0.41x to 0.60x of turbo's wall time. The machine was never below load 4 during a full run, so no unloaded number exists. |
| Resident memory flat, under 200 MB at 50 connections, whatever the NZB size | 50 GB post, 50 connections: peak 134 MB in each of 3 runs (133.6 to 134.2), level at about 132 MB from the fourth second on; 5 GB post: 54 to 87 MB (3 runs), which ends before the plateau | Met. See [Memory](#memory). |
| RAR decompression within 1.5x of unrar | 1.08x to 1.37x unrar's wall time on M8b's corpora (2026-12-01, best of 7, noise 10 to 25%). On the 4 GB compressed post below: fusenet's extract stage 8.7 s against `unrar x` 5.4 s median (5.3 to 6.4, 3 runs), 1.6x | Met on M8b's corpora; missed on the large compressed post, where unrar uses two cores and fusenet one. See [the comparison](#end-to-end-comparison). |
| Startup to first byte under 2 s for a 100k-segment NZB | 200k-segment NZB (14 MB): `job` event 0.048 to 0.049 s after the process starts, first progress line with bytes 0.299 to 0.300 s (3 runs; progress is published every 250 ms, so the first byte came sooner) | Met, with twice the segments. |

## Pipelining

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

## Profile of a download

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

## CPU at line rate

**Method.** `python3 -I bench/run.py cpu --connections 1 20 50 --rounds 3`: a 6 GB synthetic post, `--rate 115MB/s`, CPU from `getrusage(RUSAGE_CHILDREN)` around each run. Nine runs, interleaved; load average 2.9 at the start, 1.9 at the end.

| Connections | Decoded MB/s | CPU s per GB, median (range) | Cores, median (range) |
|---|---|---|---|
| 1 | 111.5 | 1.08 (1.01 to 1.10) | 0.120 (0.112 to 0.122) |
| 20 | 111.4 | 0.99 (0.93 to 1.02) | 0.110 (0.104 to 0.114) |
| 50 | 111.5 | 1.01 (1.00 to 1.05) | 0.113 (0.111 to 0.116) |

- The limit counts bytes on the wire, so 115 MB/s of yEnc is 111.5 MB/s of file.
- A download held to 115 MB/s costs about 2.5 times the CPU per GB of an unthrottled one (0.39 s per GB). macOS runs such light work on the efficiency cores: the same unthrottled download forced onto them with `taskpolicy -c background` costs 1.35 s per GB. So "0.11 cores" is 0.11 of a slow core; on a performance core the same work is about 0.05.
- Where it goes is the same as unthrottled (one profiled 2 GB run at 20 connections): NEON decode 31%, socket reads 18%, `pwrite` 17%, `close` 6%, CRC32 4%.

## End-to-end comparison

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

#### 1. clean (10 GB stored RAR)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | **4.7** (4.6 to 5.1) | 19 (19 to 20) | 76 (75 to 76) | download 1.5, verify 1.4, extract 1.7 |
| SABnzbd | 5.2 (5.2 to 5.4) | 9 (9 to 10) | 2588 (2129 to 2771) | download 2, post-processing 0 |
| NZBGet | 21.1 (20.8 to 21.3) | 178 (175 to 178) | **24** (24 to 24) | download 18, unpack 2 |

Load 2.3 to 8.6. fusenet is 10% faster than SABnzbd and uses 3% of its memory, but twice its CPU: fusenet's verify reads all 10 GB again for MD5 (about 12 CPU seconds at 800 MiB/s), while SABnzbd reports a "Quick Check" and uses 9 CPU seconds for the whole job, which leaves no room for a second MD5 pass. The extract stage copies 10 GB out of the stored volumes. NZBGet spends 178 CPU seconds downloading at about 0.55 GB/s; why is inside a black box.

#### 2. missing (5% of the RAR articles gone)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | 49.2 (48.9 to 51.5) | 509 (503 to 541) | 338 (338 to 338) | download 1.6, verify 2.1, repair 43.7, extract 1.7 |
| SABnzbd | **48.6** (48.4 to 50.5) | 344 (333 to 354) | 1170 (1168 to 1171) | download 2, post-processing 45 |
| NZBGet | 60.5 (56.1 to 61.5) | 438 (434 to 447) | **63** (59 to 63) | download 17, par 38 (repair 35), unpack 3 |

Load 7.2 to 14.0, the highest of the four. fusenet is 1% slower than SABnzbd by the medians and the ranges overlap: call it a tie, not a win. Repair is 89% of fusenet's time and uses 509 CPU seconds against SABnzbd's 344 (par2cmdline-turbo 1.4.0): the post lost 724 articles (SABnzbd's count), and each rebuilt slice is computed from all 13,963 input slices. fusenet's peak memory is the repair's working set (its `memory_limit` is 256 MiB) plus the download pool.

#### 3. compressed (4 GB of text, RAR5 `-m3`)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | 9.1 (9.1 to 9.1) | **11** (11 to 11) | 93 (93 to 93) | download 0.1, verify 0.3, extract 8.7 |
| SABnzbd | **6.9** (6.7 to 7.0) | 13 (13 to 13) | 1533 (1533 to 1534) | download 0, post-processing 4 |
| NZBGet | 9.1 (9.1 to 9.2) | 29 (29 to 29) | **53** (53 to 53) | download 1, unpack 5 |

Load 5.8 to 8.2. **fusenet loses by 32%.** Two reasons, both measured: fusenet unpacks after the download where SABnzbd unpacks while it downloads (direct unpack), and fusenet's RAR5 decoder runs on one core where unrar uses two (`unrar x` on these volumes: 5.3 to 6.4 s wall, 10.6 to 11.0 s user, 3 runs). Per CPU second fusenet's decoder is the cheaper of the two; per wall second it is 1.6x slower on this input (1.4x against unrar's slowest run).

#### 4. large (50 GB, ten 5 GB files, no archive)

| | total s | CPU s | peak RSS MB | stages (s) |
|---|---|---|---|---|
| fusenet | 14.4 (13.9 to 14.4) | **20** (20 to 20) | 65 (48 to 65) | download 14.3 |
| SABnzbd | **13.8** (13.6 to 13.8) | 25 (25 to 25) | 572 (545 to 626) | download 12 |
| NZBGet | 71.7 (71.6 to 72.5) | 557 (553 to 561) | **23** (23 to 23) | download 70 |

Load 5.4 to 11.1. fusenet is 4% slower than SABnzbd by the medians. Both run at about 3.5 GB/s, which is the test server's rate here: it generates and encodes every article on request (about 2 CPU seconds per GB on its 8 threads; see [Profile of a download](#profile-of-a-download)). fusenet alone on the same server, alternating `pipeline_depth` 1 and 2, took 13.7, 13.8, 13.9 and 14.5 s, so the gap is inside the run-to-run spread, and pipelining does not change it. Peak RSS is lower here than in [Memory](#memory) because this run has 20 connections, not 50.

#### Against the goal

The project's goal is at least as fast as SABnzbd in total wall time on every scenario, with lower peak memory.

| Scenario | Wall time | Peak memory |
|---|---|---|
| clean | Met: 4.7 s against 5.2 s | Met: 76 MB against 2588 MB |
| missing | Tie within the spread (49.2 s against 48.6 s): not shown to be met | Met: 338 MB against 1170 MB |
| compressed | **Missed**: 9.1 s against 6.9 s | Met: 93 MB against 1533 MB |
| large | Tie within the spread (14.4 s against 13.8 s), both bound by the test server | Met: 65 MB against 572 MB |

NZBGet uses the least memory everywhere and is the slowest everywhere but the compressed post, where it ties fusenet.

What would close the gaps, in order of payoff: unpack while downloading (the compressed post, and 1.7 s of the clean one), hash files while they are written so verify needs no second read (1.4 s of the clean post), and decode RAR5 on more than one core. None of these was attempted in this milestone.

## Memory

`python3 -I bench/run.py cpu --gigabytes 50 --rate "" --connections 50 --rounds 3`, then the same with `--gigabytes 5`: peak RSS of the process tree, sampled every 0.2 s. Load average 4.4 to 7.5.

| Post | Peak RSS MB, 3 runs |
|---|---|
| 5 GB | 55.5, 54.1, 87.2 |
| 50 GB | 133.6, 134.2, 134.1 |

A traced 50 GB run rises to 132 MB in four seconds and then stays between 131.8 and 132.9 MB for the remaining 16 seconds (a drift of 0.05 MB/s). The plateau is mostly the article pool: each of the 50 connections owns its depth plus two buffers (`WRITE_QUEUE_PER_CONNECTION = 2`), 150 buffers of about 0.72 MB, 107 MB. The 5 GB post ends in about two seconds, before the pool is fully touched, which is why its peak is lower. With `pipeline_depth = d` the pool is 50 x (d + 2) buffers, so depth 4 at 50 connections would be about 215 MB and over the target: the depth's doc comment says so.

## Component numbers

These come from earlier milestones, measured on the same machine on the dates given, while it was shared. They are recorded here so every target above has its source; they were not rerun for this document.

| What | Number | When, how |
|---|---|---|
| yEnc decode, NEON, with CRC | 9.6 GB/s, one performance core; scalar 1.24 GB/s | M10a, 2026-12-02, median of 61 interleaved rounds, 716 KB article |
| rapidyenc on the same input | 13.4 GB/s decode only, 6.0 GB/s with its CRC | Same harness, linked through FFI as a black box |
| PAR2 verify | About 800 MiB/s for one file, about 6 GiB/s for 8 files | M6, 2026-12-01, one criterion run |
| PAR2 repair, scalar GF | 85% of time in `gf::mul_acc` at 2.25 GiB/s per core | M7, 2026-12-01; superseded by M10b's kernels |
| RAR5 decompression | 1.08x to 1.37x unrar's wall time on two corpora, 1.1x on the checked-in 64 MiB archive | M8b, 2026-12-01, best of 7 against `unrar t`, noise 10 to 25% |
| RAR4 decompression | LZ about 330 MB/s, PPMd about 14 MB/s; not compared with unrar | M8c, 2026-12-01, loaded machine |
| BLAKE2sp | About 824 MB/s, scalar | M8a, 2026-12-01, one run |
| 50 GB synthetic download, 50 connections | 40.4 GB in 10.3 s, RSS flat at 95 MiB (worst run 127 MiB); with failover, 139 MiB | M4 and M5, 2026-12-01 and 02, in-process test server |
| 200k-segment NZB | First `job` event after 0.12 s | M4, 2026-12-01 |

## Rerunning

Everything runs from the repository root. The harness builds the release binaries it times, needs `python3` (standard library only), and for the comparison SABnzbd in `/Applications`, NZBGet on `PATH`, and rar and unrar 7.23 in `~/.local/opt/rar-7.23/`. Large data goes where `--data` and `--scratch` point; nothing is written into the repository.

```sh
python3 -I bench/run.py pipeline --scratch /tmp/fn --rounds 5 --depth 1 2 4 8 16 --articles 150
python3 -I bench/run.py cpu --scratch /tmp/fn --connections 1 20 50 --rounds 3
python3 -I bench/run.py build --data /tmp/fn-data
python3 -I bench/run.py compare --data /tmp/fn-data --scratch /tmp/fn --rounds 3 --warmup --results compare.json
```

`compare` and `pipeline` print a Markdown table and, with `--results`, write every run to JSON, including the RSS samples.
