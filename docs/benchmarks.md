# Benchmarks

What fusenet costs and how fast it is, measured with one command on one machine. Every number below gives the runs it rests on, how far they spread, the load around them, and what limited it. Where fusenet loses, the tables say so.

**Read this first.** Every whole-job number here was taken over loopback against `fusenet-testserver` on the same machine. Loopback has no latency, no loss, no rate limit and no provider quirks, and the server competes with the downloader for the same cores. These numbers rank the downloaders' own costs (decode, verify, repair, unpack, memory). They say nothing about how any of them behaves on a real, lossy, rate-limited link. The pipelining section simulates a round trip but not loss.

The tables in this document are the record. The raw result files and logs it cites under `~/fusenet-bench/`, and the performance pass's `decisions.tsv`, stay on the benchmark machine. They are not in the repository.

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

On the benchmark machine the run after the performance pass, with `--base-rev`, took 104 minutes: criterion 10, pipeline 4, cpu 29, memory 5, posts 4 (they were rebuilt; 3 seconds when they are up to date), and the comparison 45 with fusenet, fusenet-base, SABnzbd and NZBGet 26.3 on all four posts, plus waits of up to three minutes for the load to settle. Without `--base-rev` the cpu section takes about 15 minutes and the comparison 38, about 75 minutes in all.

Large files go under `~/fusenet-bench/` (`data/` for the posts, `scratch/` for the runs, `results/` for the JSON), never into the repository. Put them on a disk, not on a RAM-backed `/tmp`: the comparison writes 50 GB per run.

### What it needs

| | Linux (Ubuntu 26.04 on the baseline machine) | macOS |
|---|---|---|
| Always | Rust 1.100, `python3` (standard library only), `openssl`, `findmnt`, GNU `time` at `/usr/bin/time` | Rust 1.100, `python3`, `openssl` |
| The posts | `rar` and `par2` on `PATH` (rar 7.20 and par2cmdline-turbo 1.5.0 here) | `rar` on `PATH` or in `~/.local/opt/rar-7.23/`; `par2` on `PATH` or SABnzbd's own |
| SABnzbd | `sabnzbdplus` on `PATH` (the Ubuntu package). Its systemd service can stay off: the harness runs it as a plain process. It finds `par2` and `unrar` on `PATH`; the harness puts the resolved ones first | `/Applications/SABnzbd.app`, which brings its own par2 |
| NZBGet | A current release from nzbget.com (26.3 here, its self-contained Linux build under `~/fusenet-bench/tools/`), given with `FUSENET_BENCH_NZBGET` and `FUSENET_BENCH_NZBGET_TEMPLATE` (`<dir>/webui/nzbget.conf.template`). Ubuntu 26.04's package (21.0) aborts after every job, see the baseline. Without the variables the harness takes `nzbget` on `PATH` and `<prefix>/share/nzbget/nzbget.conf` | `nzbget` from Homebrew |
| unrar | `unrar` on `PATH`, for SABnzbd and NZBGet | `unrar` on `PATH` or in `~/.local/opt/rar-7.23/` |

Each tool is found in one place (`tool()` in `bench/run.py`): the environment variable `FUSENET_BENCH_<NAME>` first (`FUSENET_BENCH_SABNZBD`, `FUSENET_BENCH_NZBGET`, `FUSENET_BENCH_RAR`, `FUSENET_BENCH_UNRAR`, `FUSENET_BENCH_PAR2`, `FUSENET_BENCH_OPENSSL`, and `FUSENET_BENCH_NZBGET_TEMPLATE`), then the tool's names on `PATH`, then the platform's usual place. A downloader whose tools are missing is skipped with a line that says which, and the results file records it.

### What it runs

The sections run in this order. Before each one the suite waits until the one-minute load average is under 1.0 (`--max-load`), for at most 15 minutes (`--settle-timeout`), and records the load, the CPU governor, EPP, boost, power profile, platform profile, highest frequency, AC, charger watts and battery state it started with. Every measured run checks that boost, platform profile and highest frequency are still what the section started with, and the section stops if not.

1. **Preflight.** Builds the release `fusenet`, the test server and the fake indexer (`serve-indexer`), compiles the criterion benches, and records the machine (CPU, cores, memory, disk, kernel), the commit and whether the tree is dirty, rustc, and every tool's path and version.
2. **binary.** The stripped size of the `fusenet` built here and of `--binary-base` (default `ef15455`, main when the web server plan landed), built in a temporary worktree as `--base-rev` is.
3. **criterion.** `cargo bench` of the workspace's `[[bench]]` targets (yEnc decode, NNTP body, PAR2 GF, verify and repair, RAR 5.0 unpack, the engine's download). Each benchmark's median and 95% confidence interval come from criterion's own `estimates.json`.
4. **pipeline.** One connection, 150 articles, round trips of 0, 20 and 100 ms, `pipeline_depth` 1 to 16, 5 rounds.
5. **cpu.** A 6 GB synthetic post at `--rate 115MB/s`, 1, 20 and 50 connections, 5 rounds interleaved: CPU seconds per GB at about 1 Gbps.
6. **memory.** 5 GB and 50 GB synthetic posts at 50 connections, unthrottled, 5 rounds: peak RSS, and the level over the second half of the run.
7. **posts.** Builds the RAR and PAR2 posts of the comparison into `--data`, only when they are absent or their recipe or the rar and par2 versions changed (`data/manifest.json` records what each was built from).
8. **compare.** Every scenario against every installed downloader, 20 connections, one discarded warmup round in which each downloader runs once (the first also fills the server's cache), then 5 rounds that rotate which downloader goes first. Each run starts after an untimed `sync`, so the output the run before left in the page cache is not written back on this run's time. Every output file is checked by SHA-256, and the articles the server was asked for are counted. A downloader whose warmup run fails is left out of that scenario, with the reason in the results.
9. **overlap.** The missing post queued twice at once (`--overlap-jobs`, default 2) through `fusenet serve`'s SABnzbd API: `addlocalfile` of NZBs that differ only in a comment, so each job downloads the whole post, then repairs and unpacks it. The server paces each session to `--overlap-slow` bytes a second (default 25 MB/s, so 20 sessions carry 500 MB/s and a download takes about as long as a repair). `fusenet-serve` and, with `--base-rev`, `fusenet-serve-base`, one discarded warmup round each, then 5 rounds that rotate which goes first. The wall time runs from the first add to the last job Completed, and every job's end is kept too; every job's output is checked by SHA-256. Since M13 the second job downloads while the first repairs; before, it waited for the first to end.
10. **api.** `fusenet serve`'s SABnzbd and Newznab APIs under an app's load, in three parts:
   - **poll**: fusenet serve, SABnzbd and NZBGet each hold 1,000 jobs waiting in a paused queue and 10,000 history rows, then take Sonarr's poll (`mode=queue&start=0&limit=0` and `mode=history&start=0&limit=60&cat=tv`; NZBGet's `listgroups` and `history`) every 50 ms, 1,000 polls or 120 s a round, on one kept-alive connection, 5 rounds rotating which goes first. The history is one real job of a 2 MB post copied in each program's own store while it is stopped (fusenet's `job` table, SABnzbd's `history1.db`); NZBGet has no store the harness can copy into, so its 9,999 are NZBs of one article added paused and deleted through its API, with `FlushQueue=no` and `DupeCheck=no` while it loads. Latency runs from sending a request to having read its whole answer; CPU is the program's process tree's over the polls less its idle rate over the 10 s before.
   - **search**: one aggregate search at a time (`/api?t=tvsearch&cat=5000&q=...`) over five fake indexers of 100 releases each that answer 20, 40, 60, 80 and 100 ms late, 20 searches a round, each with a text no search before used (so neither cache answers it), timed beside the same search sent straight to the slowest indexer just before. Transient RSS is VmHWM after the search less VmRSS before it, with the peak reset (`clear_refs` 5) in between.
   - **burst**: a season search: 20 searches at once over eight fake indexers whose pages are 316 KB (100 releases with 2 KB descriptions), answering 50 ms late, on a fresh server each round that has read the indexers' caps and nothing else. RSS is the peak during the burst less the RSS before it; the caches are read from `fusenet_indexer_cache_bytes` in `/metrics` after it.
11. **serve-idle.** A fresh `fusenet serve` each round with five fake indexers, a news server and one client on the Queue page's live stream (`/native/v1/events`, by key): its CPU and RSS over 60 s alone, then over 60 s more with 1,000 jobs added (`addlocalfile`, 100 articles each) to a paused queue. 5 rounds.

The scenarios, built with the resolved rar and par2:

1. **clean**: 10 GB of incompressible data (9.6 GB and 0.4 GB files) in a stored RAR5 set of 500 MB volumes (`rar a -ma5 -m0 -v500m`), PAR2 with 8% recovery and 716,800-byte slices (one per article).
2. **missing**: the same post with 5% of the RAR articles missing (chosen by a hash of the message-id), so every downloader must repair.
3. **compressed**: 4 GB of generated log text, RAR5 `-m3`, 200 MB volumes (1.1 GB on the wire), 8% PAR2.
4. **large**: 50 GB as ten 5 GB files with no archive and no PAR2; the server generates and encodes each article on request.

How each downloader is set up, so each runs the way its users run it:

- **fusenet**: `fusenet download --json`, a config with the one server and `connections = 20`; everything else default (pipelining off, verify, repair, unpack while downloading, the archives removed).
- **fusenet-serve**: `fusenet serve` with a fresh config per run (the same server, `connections = 20`, the full key, `local_roots` holding the post's folder), driven exactly as SABnzbd is: `mode=addlocalfile`, then `mode=history&nzo_ids=` every 0.25 s until the job is Completed or Failed, then SIGTERM. Its wall time therefore holds the `Moving` step (the renames; since 2026-12-06 no sync, as the CLI does none) and up to 0.25 s of polling, as SABnzbd's and NZBGet's do. Every `fusenet serve` the bench starts, here and in api and serve-idle, runs with the glibc malloc variables the packages set (`MALLOC_ARENA_MAX` and `MALLOC_TRIM_THRESHOLD_`), read from the systemd unit, the Dockerfile, which must agree or the bench stops ([packaging](../packaging/README.md#memory)). CPU is the server's, less what it used before the add; peak RSS is GNU time's, as for the CLI. `fusenet-serve-base` is the same with the `--base-rev` build.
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

## Queue frames at different host loads (2026-12-29)

Both builds met the 16.7 ms frame budget on a quiet machine. Both missed
it on a busy one. In each comparison we alternated five release runs per
build of the same
`serve_ui_load::the_queue_page_of_300_rows` test. Chrome 159.0.8154.112
used 4× CPU throttling at 1280 × 900. One job downloaded from a local
server while another 299 waited. The test counted main-thread tasks over
budget in a 30 s window and excluded tasks spent mostly in garbage collection.

| Median (range) | f5195044 | 1db43e5f |
| --- | ---: | ---: |
| One-minute load before trace | 41.90 (40.73–43.35) | 41.96 (37.54–46.75) |
| Median core clock, MHz | 2,287 (2,266–2,299) | 2,272 (2,265–2,282) |
| Tasks over budget | 18 (13–18) | 19 (15–24) |
| Median time per update, ms | 24.55 (20.79–27.81) | 24.43 (20.93–32.47) |
| Tasks over budget during a one-row move | 2 (2–5) | 4 (2–6) |

We repeated the five pairs when the one-minute load fell below 9 and the
five-minute load below 12. The machine grew busy again during the run.
One baseline trace stayed within budget during the 30 s of progress
updates. Every trace missed the budget during the separate one-row move.

| Median (range), second run | f5195044 | 1db43e5f |
| --- | ---: | ---: |
| One-minute load before trace | 18.98 (8.44–27.33) | 21.35 (9.23–30.11) |
| Median core clock, MHz | 2,337 (2,292–2,735) | 2,407 (2,273–2,562) |
| Tasks over budget | 6 (0–16) | 7 (3–12) |
| Median time per update, ms | 18.46 (11.98–25.65) | 17.97 (14.05–21.41) |
| Tasks over budget during a one-row move | 2 (1–4) | 1 (1–5) |

For the last comparison we waited until the one-minute load was below
4 and the five-minute load below 6. The same test passed on all ten runs,
including the row moves. The task counts use the same garbage collection
exclusion as above.

| Median (range), quiet host | f5195044 | 94745c23 |
| --- | ---: | ---: |
| One-minute load before trace | 2.01 (1.89–2.21) | 1.97 (1.90–2.14) |
| Median core clock, MHz | 2,339 (1,402–2,355) | 2,347 (1,416–2,364) |
| Tasks over budget | 0 (0–0) | 0 (0–0) |
| Median time per update, ms | 7.43 (7.33–7.54) | 7.27 (7.07–7.66) |
| Tasks over budget during a one-row move | 0 (0–0) | 0 (0–0) |

The machine was a Ryzen AI 9 HX 370 with 24 logical CPUs on Linux,
amd-pstate-epp, powersave and Rust 1.100.1. The ranges overlap. This
measurement cannot establish a difference between builds or separate
time spent waiting for a CPU from time spent rendering.

## Pausing and resuming 500 jobs (2026-12-29)

Measured on Linux on a Ryzen AI 9 HX 370 with 24 logical CPUs. Both builds
used Rust 1.100.1 in release mode. The governor was powersave on amd-pstate-epp.
CPU 0 reported 3.06 GHz after setup began and 3.22 GHz after the comparison.
The one-minute load during the pause and resume requests was 25.79–38.48.

We kept the queue paused on two copies of the same 100 MB test store.
Each build paused all 500 jobs as a warm-up. We then alternated builds for
ten pairs of authenticated HTTP requests, five resumes and five pauses per
build. After every response, outside the timer, the harness checked the
notice count and read back all job IDs, positions and statuses over the API.

| Median (range), ms | 39f23e27 | cd2d79f4 |
| --- | ---: | ---: |
| HTTP request, both actions | 4,498.3 (3,630.8–4,825.5) | 60.4 (41.8–92.6) |
| HTTP request, pause | 4,775.0 (3,630.8–4,825.5) | 58.5 (41.8–83.1) |
| HTTP request, resume | 3,890.4 (3,686.9–4,588.9) | 62.4 (54.8–92.6) |
| Server CPU, both actions | 3,583.2 (3,052.0–3,854.1) | 51.4 (37.9–75.3) |

Previously the dispatcher saved each job separately and reconsidered the
queue after each write. It now saves the selection in one transaction and
checks the queue once. The CPU measurements point to repeated server work
as the main cost. They cannot separate SQLite time from scheduling work
or predict how long an active download takes to suspend.

The same run also checked priority edits, which already used a single
transaction. At a load of 15.76 the request times overlapped across ten
pairs, 42.3 ms (35.6–56.0) and 45.0 ms (36.5–51.6) respectively.

We repeated the comparison on fresh stores after the selection writer
began returning the final job position for the SABnzbd API. The test
still used the Queue page endpoints. CPU 0 reported 3.11 GHz before the
run and 3.24 GHz after it. Load was 15.0–26.5 during pause and resume,
and 18.1 during priority edits. Each row covers ten pairs on the same
machine with the same release settings. The priority ranges still overlap.

| Median (range), ms | 39f23e27 | cc0783ec |
| --- | ---: | ---: |
| Pause and resume, HTTP request | 3,575.3 (1,819.6–4,677.6) | 70.9 (36.0–83.9) |
| Pause and resume, server CPU | 3,127.9 (1,601.1–3,829.1) | 61.3 (30.1–70.8) |
| Priority, HTTP request | 61.4 (37.3–78.5) | 58.5 (46.4–72.8) |

```sh
python3 -I bench/pages.py priority pause --base /path/to/old/fusenet --new /path/to/new/fusenet \
  --examples target/release/examples --scratch ~/fusenet-bench/selection --rounds 10 --settle 150
```

## Changing the priority of 500 paused jobs (2026-12-28)

Measured on Linux, Ryzen AI 9 HX 370, 24 logical CPUs, Rust 1.100.1 release
builds, amd-pstate-epp with the powersave governor. CPU 0 reported 3.04 GHz
before the run and 3.06 GHz after it. The one-minute load during the timed
edits was 16.79–16.94.

Both servers started with copies of the same store and a paused queue.
After one warm-up, the client alternated builds for nine pairs of requests,
switching all 500 jobs between Normal and High. The time covers the HTTP
request through the response. Outside the timer the client checked the notice
count and read back every job's ID, order and priority after every change.

| Median (range), ms | c070c4df | 4c5493fa |
| --- | ---: | ---: |
| HTTP request | 529.1 (491.0–574.0) | 134.3 (116.5–147.7) |
| Server CPU | 333.9 (299.8–364.9) | 138.9 (120.5–152.2) |

Both ranges are apart. The batch reads the position bounds once and writes
the changes in one transaction. It skips a queue rank lookup per job that
the caller used to discard. These changes explain the likely savings in
database work. The measurement does not separate their contributions or
cover a queue with active downloads.

```sh
python3 -I bench/pages.py priority --base /path/to/old/fusenet --new /path/to/new/fusenet \
  --examples target/release/examples --scratch ~/fusenet-bench/priority --rounds 9 --settle 150
```

### Reusing the prepared statements in the same edit

A second nine-pair comparison on the same machine and settings measured
the cost of preparing the job read and update once per transaction. The
one-minute load was 19.97 throughout the timed requests. CPU 0 reported
3.04 GHz before and 3.05 GHz after the run.

| Median (range), ms | 4c5493fa | 077e62ea |
| --- | ---: | ---: |
| HTTP request | 134.8 (84.1–146.6) | 51.0 (37.0–56.5) |
| Server CPU | 131.1 (87.3–149.8) | 48.0 (33.2–55.1) |

The ranges are apart. The same checks on all 500 jobs passed. The likely
saving is in compiling the two SQL statements once instead of 500 times
each. Both builds still read the current row and check its state on every
move.

## Peak memory of offline backup verification (2026-12-28)

Measured on Linux, Ryzen AI 9 HX 370, 24 logical CPUs, Rust 1.100.1 release
builds, amd-pstate-epp with the powersave governor. CPU 0 reported 3.57 GHz
before the run. The one-minute load was 17.73 for 64 MiB and 17.83 for
8 MiB, unchanged at the start and end of each run. This measures memory only.

Each cell gives median peak resident memory in KiB and the range over seven
alternating runs per build after a warm-up. GNU time measures the whole
`fusenet backup verify --json` process. The server created one snapshot per
size, with one queued NZB padded by an XML comment, then stopped. Each run
reported one checked NZB. Changing its last byte made both builds reject it.

| Queued NZB | 495b0ad9, whole file | e49e696b, streaming |
| --- | ---: | ---: |
| 8 MiB | 19,660 (19,384–19,964) | 11,864 (10,780–12,264) |
| 64 MiB | 77,060 (76,636–77,208) | 11,872 (10,896–12,080) |

The ranges are apart at each size. The old check held the entire NZB while
hashing it. The new check reuses a 32 KiB buffer. In separate diagnostic runs
at 64 MiB, `strace -c` counted 17 and 2,063 reads respectively. The 2,048
chunks in the new check explain the increase in reads. The nearly constant
peak is consistent with removing the file-sized allocation. It says nothing
about how quickly the disk can serve the reads.

To repeat, point `--base` and `--new` at the two release binaries and repeat
with `--mib 8`. Omit `--profile` to skip the separate strace runs.

```sh
python3 -I bench/backup.py --base /path/to/old/fusenet --new /path/to/new/fusenet \
  --scratch ~/fusenet-bench/backup --mib 64 --rounds 7 --profile
```

### With the schema and checksum checks enabled

On 2026-12-28 the same machine, profile and governor ran nine pairs at
64 MiB. CPU 0 reported 3.05 GHz before and after. One-minute load went
from 22.61 to 22.88. The benchmark creates its snapshot with the first
binary, so this time `--base` was the later version, 9411c429, and `--new`
was 495b0ad9. This gave both builds the same backup with `SHA256SUMS`.

| Build | Measured median peak RSS in KiB (range) |
| --- | ---: |
| 495b0ad9, whole file | 76,428 (76,340–76,480) |
| 9411c429, streaming with schema and checksum checks | 12,340 (11,332–12,564) |

The ranges are apart. Both builds detected the damaged final byte. Only
the later build verifies the checksum list. It also streams the database
to calculate its digest. Separate diagnostic runs recorded 17 reads for
495b0ad9 and 2,082 for 9411c429.

## Two and three queued posts after the M13 review's fixes (2026-12-06)

`suite --only overlap --base-rev 8c7781a`, then `suite --only overlap --overlap-jobs 3 --base-rev 49cae86`, on `web-m13` at `57c28dc` (the harness's `--overlap-jobs` uncommitted then, which is in no binary). `8c7781a` is main before M13, which runs the jobs one after another; `49cae86` is `web-m13` before the review's fixes. Raw results, kept outside the repository: `m13-review-overlap2.json` and `m13-review-overlap3.json`, with their `.log` files and `m13-review-conditions.log` (battery and load every 30 s). Every number is measured unless it says inferred.

The scenario is the one below: the missing post queued two or three times at once through `addlocalfile`, each of 20 sessions paced to 25 MB/s, one warmup round a side, then 5 interleaved rounds that rotate which build goes first. Every job's output checked by SHA-256 in all 24 runs.

**Conditions.** `powerprofilesctl launch -p performance` (governor and EPP performance); on AC, the battery at 55 to 56 %. The load was 2.2 to 6.3 before the measured runs, from other sessions' work on the machine; the builds were interleaved, so both met the same load.

| | jobs | all done s | first done s | CPU s | peak RSS MB | runs | output |
|---|---|---|---|---|---|---|---|
| fusenet-serve (`57c28dc`) | 2 | **110.3** (109.1 to 112.1) | 66.7 (65.1 to 67.6) | 312 (308 to 318) | 37 (37 to 39) | 5 | ok |
| fusenet-serve-base (main, `8c7781a`) | 2 | 130.0 (128.8 to 130.7) | 64.7 (64.4 to 65.6) | 317 (317 to 319) | 35 (35 to 36) | 5 | ok |
| fusenet-serve (`57c28dc`) | 3 | **156.3** (156.0 to 156.8) | 67.2 (66.2 to 68.4) | 483 (481 to 490) | 39 (38 to 39) | 5 | ok |
| fusenet-serve-base (before the fixes, `49cae86`) | 3 | 156.8 (156.8 to 156.9) | 66.9 (66.1 to 67.9) | 478 (462 to 484) | 38 (38 to 39) | 5 | ok |

**Verdict: two queued posts still finish 19.7 s (15 %) sooner than serially, ranges apart, as before the fixes (110.6 s). With three, the third job downloads while the second post-processes: all three are done in 156.3 s, the same as before the fixes (0.5 s apart, ranges touching: no measurable difference).** Each job downloads for 45 s and post-processes for 16 to 21 s, so the overlapped schedule is 3 x 45 + 18 s and the steps between, 156 s; one after another it would be 3 x 65 s, about 195 s (inferred from the two-post serial run).

- **What limits it:** the paced downloads, back to back. A post (16 to 21 s) is shorter than a download, so no job ever waits for the post gate here, and the bound of one waiting job never binds; the fixes are not meant to change this schedule, and they do not.
- The same 29,406 (two posts) and 44,109 (three posts) articles were asked for in every run of both builds: nothing is fetched twice.

## Two queued posts: post-processing overlaps the next download (M13, 2026-12-06)

`suite --only posts overlap --base-rev 8c7781a` on `web-m13` at `330fae6` (the bench harness's overlap section uncommitted then, which is in no binary), against `fusenet-serve-base` built from main at `8c7781a`. Raw results, kept outside the repository: `m13-overlap.json`, with `m13-overlap.log` and `m13-overlap-conditions.log` (battery and load every 30 s). Every number is measured unless it says inferred.

The scenario: the missing post (10 GB stored RAR5, 5 % of the RAR articles gone) queued twice at once through `addlocalfile`, each of 20 sessions paced to 25 MB/s, one warmup round a side, then 5 interleaved rounds that rotate which build goes first. Both jobs' output checked by SHA-256 in all 12 runs.

**Conditions.** `powerprofilesctl launch -p performance` (governor and EPP performance, boost on, 5.16 GHz highest); the clocks held. On AC through the 60 W port, the battery between 55 and 60 %. The load did not settle under 1.0 in 900 s, because other sessions' test runs shared the machine: it was 3.3 to 5.8 before the measured runs. The builds were interleaved, so both met the same load.

| | both done s | first done s | CPU s | peak RSS MB | runs | output |
|---|---|---|---|---|---|---|
| fusenet-serve (M13) | **110.6** (108.8 to 111.9) | 67.1 (65.3 to 68.4) | 320 (307 to 329) | 37 (37 to 38) | 5 | ok |
| fusenet-serve-base (main) | 129.8 (127.9 to 130.0) | 64.9 (63.1 to 65.2) | 318 (315 to 327) | 35 (35 to 36) | 5 | ok |

**Verdict: the two posts finish 19.2 s (15 %) sooner, ranges apart.** Each job downloads for 45 s and post-processes for 16 to 21 s (the history's `download_time` and `postproc_time`). Main runs the two one after the other: 2 x (45 + 18) s and the steps between, 130 s. With M13 the second job downloads while the first repairs and unpacks, so the first job's post-processing leaves the critical path: 45 + 45 + 18 s, 111 s. The saving is the first job's post-processing time, the most the overlap can save when a download lasts longer than a post (inferred from the stage times; with a post longer than the download it would be the download instead).

- **What limits it:** the second download, 45 s at the paced rate. Unpaced, the download of this post takes about 3 s and the overlap could save at most that (inferred).
- **The first job ends 2.2 s later** (ranges apart): its repair and unpack share the CPU and the disk with the second job's download. CPU in all is the same (ranges overlap), and peak RSS is 2 MB higher with two jobs in the engine at once.
- The same 29,406 articles were asked for in every run of both builds: the overlap fetches nothing twice.

## Downloads, pages and repairs after the fourth pass (2026-12-22)

`new` is `6a15c9ac`, beside `581edc7c` (before movies, notifications, upgrades and Home), `5f9d3fe5` (before the tests were made faster) and `81b2d035` (with those features, before this pass). `python3 -I bench/busy.py` and `python3 -I bench/pages.py` ([bench/README.md](../bench/README.md)), release builds in turn on one NVMe disk, 5 rounds unless it says more. Every number is measured, median and range. "Same" means that the ranges overlap.

**Conditions.** Until 13:39 the performance profile held, the battery was pending charge at 60 to 55 %, at least 55 GB of memory was available, and nothing else ran but a browser for some minutes, which may show in the one round named below, and 9 seconds of a busy loop on one core, which shows in none. The idle part and the repairs ran after that beside other builds, at a load of 6 to 16.

### Whole jobs through `fusenet serve`

The posts of the comparison, 20 connections, the job forced past a paused queue of 500 with 50,000 rows of history, 301 shows, 1,000 movies and five indexers, the watchers running and Home open. Every file checked by SHA-256.

| Post | Build | Wall s | CPU s | Peak RSS MB |
| --- | --- | --- | --- | --- |
| clean, 10 GB | `581edc7c` | 4.18 (3.58 to 4.39) | 12.2 (12.0 to 12.4) | 32.3 (31.8 to 32.5) |
| | `5f9d3fe5` | 3.98 (3.37 to 4.39) | 12.2 (12.0 to 12.3) | 31.8 (31.4 to 32.2) |
| | `81b2d035` | 3.88 (3.39 to 4.39) | 12.2 (12.0 to 13.9) | 35.4 (34.7 to 35.6) |
| | `new` | 4.09 (3.37 to 4.39) | 12.3 (12.1 to 12.7) | 33.8 (33.1 to 34.7) |
| missing, 5 % gone | `581edc7c` | 18.03 (17.83 to 18.23) | 162.6 (161.1 to 164.9) | 35.6 (34.8 to 36.2) |
| | `5f9d3fe5` | 18.03 (17.83 to 18.04) | 162.9 (161.2 to 163.5) | 35.3 (34.6 to 35.8) |
| | `81b2d035` | 17.86 (17.74 to 18.06) | 160.8 (159.5 to 162.3) | 39.2 (39.1 to 39.5) |
| | `new` | 18.06 (17.84 to 19.13) | 162.7 (161.4 to 174.5) | 36.2 (36.2 to 37.0) |
| compressed, 4 GB | `581edc7c` | 6.83 (6.72 to 7.02) | 13.3 (13.3 to 13.5) | 63.5 (62.6 to 64.4) |
| | `5f9d3fe5` | 6.92 (6.81 to 6.93) | 13.5 (13.3 to 13.5) | 62.9 (62.5 to 63.7) |
| | `81b2d035` | 6.83 (6.73 to 6.94) | 13.5 (13.3 to 13.5) | 66.1 (65.6 to 66.9) |
| | `new` | 6.93 (6.73 to 7.04) | 13.4 (13.3 to 13.6) | 64.8 (64.5 to 65.0) |

**Verdict: no build is faster or slower than another in wall or CPU time.** The features had added 2.6 to 3.6 MB to the peak, and 0.6 to 1.5 MB of that is left. The load before a run was 1.5 to 7.6, most of it the run before.

- **What limits them** (inferred): the clean post the disk and the page cache, which is why its runs spread by a second; the missing post the repair on every core; the compressed post one thread that unpacks. Wall times are read every 0.1 s.
- The slowest round of `new`, 19.13 s and 174.5 s of CPU, is the one a browser may have run beside. It is kept.

### A repair on a hard disk

`81b2d035` against `new`: `fusenet download` of a post that was damaged before it was posted, from a cold cache and in 300 MB of memory, on a simulated disk with one head (150 MB/s, up to 17 ms a seek, over NBD): 535 MB, 75 of 750 slices lost. The disk sets the time, so other work on the CPU does not (inferred; the rounds agree). The repaired files have one checksum in all runs.

| | Wall s | Repair s | Seeks, verify | Seeks, repair and check |
| --- | --- | --- | --- | --- |
| `81b2d035` | 187.6 (184.0 to 198.6) | 115.4 (104.6 to 127.2) | 12,337 (12,165 to 13,260) | 21,516 (19,906 to 23,690) |
| `new` | **32.0** (31.2 to 33.1) | 23.7 (22.9 to 24.9) | 334 (331 to 372) | 4,235 (3,951 to 4,287) |

On the NVMe disk with the files in the page cache, 2.1 GB and 300 of 3,000 slices, the two are the same: 2.55 (2.47 to 2.84) s and 2.70 (2.34 to 2.96) s, beside other builds.

### The pages while the server works

A page of each kind and Sonarr's two polls, one after the other every 50 ms, and Home open. The slowest answer of a run, in ms, `581edc7c` and `new`:

| While | Home | History | Series | Movies | Sonarr's queue | Sonarr's history |
| --- | --- | --- | --- | --- | --- | --- |
| at rest | 4.7, 7.8 | 21, 18 | 6.5, 7.5 | -, 8.0 | 4.8, 4.9 | 5.5, 5.1 |
| five phones have Home open | 6.1, 8.2 | 20, 19 | 6.3, 8.0 | -, 9.1 | 4.6, 4.8 | 5.2, 5.7 |
| 20 searches run at a time | 2.9, 6.9 | 21, 17 | 6.2, 8.0 | -, 9.2 | 5.0, 6.5 | 5.4, 7.2 |
| a post downloads and repairs | 7.5, 14.0 | 71, 61 | 22, 27 | -, 26 | 13, 14 | 18, 18 |
| a post unpacks | 5.3, 8.3 | 28, 25 | 8.9, 9.1 | -, 13 | 5.7, 6.4 | 6.9, 6.2 |
| 8 GB are copied to another file system | -, 8.5 | -, 21 | -, 8.3 | -, 13 | -, 8.1 | -, 6.2 |

- **Nothing waits for anything else:** the slowest answer of `new` in 30 runs was 62 ms. History is first because it counts 50,000 rows.
- **What limits them:** the CPU while a repair has every core, else the rows read.
- **The live stream** sends every second while a post downloads or repairs, its longest silence 0.44 (0.40 to 0.50) s. It is silent for up to 7.5 s in both builds while what is left of a compressed post unpacks after its download: that unpacking says nothing of how far it is.
- **Searches:** 20 at a time over five fake indexers that answer at once, 1,310 (1,275 to 1,417) a second, `581edc7c` 1,497 (1,450 to 1,593), ranges apart: 2 ms more for each. An indexer takes a hundred times that.

### The pages over HTTP

`581edc7c` and `new`, 7 rounds, load 2. Home 1.1 and 2.8 (2.0 to 3.7) ms, Series 3.3 and 4.1, Wanted of Series 1.4 and 10.7 (9.9 to 11.8), a show of 800 episodes 2.1 and 2.5, History 17.0 and 16.0, Movies 3.9, the calendar feed 3.6. Wanted and the poller of Movies take 2.5 and 2.2 ms, `/metrics` 8.7 (as before), and every other page 1.1 ms or less. Sonarr's polls are the same. Wanted reads each of its 20 shows whole. The start on a store of 98 MB takes 14 ms, 0.19 s the first time, with the migration.

### On a phone at 10 Mbit/s and 100 ms

Chrome at 390x844 and a quarter of the CPU, the next visit, `81b2d035` and `new`, load 0.8 to 1.4:

| Page | First paint ms | Loaded ms | Main thread ms | Bytes |
| --- | --- | --- | --- | --- |
| Home | 136, 136 | 141, 140 | 30, 30 | 9 kB |
| History | 136, 136 | 234, 236 | 111, 107 | 117 kB |
| Series, 301 shows | 164, 160 | 322, 327 | 240, 237 | 128 kB |
| Upcoming | 176, 160 | 330, 327 | 242, 239 | 145 kB |
| A show of 50 episodes | 164, 168 | 238, 244 | 124, 130 | 68 kB |
| A show of 800 episodes | 168, 172 | 1,408 (1,397 to 1,429), **440** (438 to 442) | 1,423, **265** | 992, 275 kB |
| Movies, 1,000 | 156, 152 | 684 (674 to 692), 682 (679 to 687) | 362 (333 to 368), 334 (309 to 353) | 551 kB |
| Queue, 500 jobs | 140, 136 | 816, 818 | 328, 336 | 783 kB |

- **What limits them:** the bytes. Movies and Queue take 0.44 and 0.63 s to arrive at this speed (inferred), and are painted from the first of them.
- **A first visit** adds 60 kB of script and style and 75 to 146 ms.

### At rest

The library with nobody there and with one page open, 5 windows of a minute, beside other builds at a load of 9 to 12, `581edc7c`, `81b2d035` and `new`. The CPU is fusenet's own.

| | CPU, % of a core | Reads a minute | RSS MB | Anonymous MB |
| --- | --- | --- | --- | --- |
| nobody | 0.026, 0.051, 0.043 (0.035 to 0.046) | 886, 3,916, 3,924 | 23.8, 25.4, 24.2 | 6.6, 7.3, 7.7 |
| Home open | 0.079, 0.159, 0.156 (0.143 to 0.174) | 886, 8,389, 8,363 | 24.5, 26.8, 25.8 | 7.0, 8.0, 8.2 |

- **What it does:** the step of each minute reads the episodes for the searches that are due, and Home asks every 20 seconds. Nothing is written.
- Five phones on Home took 0.37 (0.26 to 0.79) % of a core in a run whose library was empty, the highest in the minute the hourly prune ran.

## What the pages and the idle server read of the store (2026-12-22)

Steps of SQLite's machine, summed over the statements of a request or of an idle minute, by the store of `bench/pages.py` with 300,000 events of the indexers: `89fe22ee` against the branch `pass4-opt-store`. Every number is counted with a trace of each statement (`sqlite3_trace_v2`), so the load does not matter. They are no times: a step is some 10 ns when its pages are cached (inferred).

| | Before | After | Again, with nothing new |
| --- | --- | --- | --- |
| An idle minute, every file is here | 5,226,269 | 23,641 | |
| An idle minute, some are missing | 178,121 | 48,875 | |
| An idle minute, the disks of the libraries are away | 1,299,542 | 17,398 | |
| `/api/v1/indexerstats` | 24,135,110 | 2,701,350 | 8 |
| `/api/v1/history`, 50 rows | 1,805,525 | 1,537 | |
| `/history` | 985,237 | 976,267 | 8,604 |
| `mode=history`, 60 rows of a category | 297,083 | 297,093 | 57,931 |
| `/metrics` | 795,881 | 545,875 | 195,855 |
| Series, Wanted | 320,796 | 76,581 | |
| A show of 50 episodes | 24,365 | 8,331 | |
| Home's poller | 39,047 | 25,319 | |
| The poller of Movies, while one moves | 106,286 | 1,268 | |
| A page that lists nothing | 10,257 | 1,229 | |

- **The idle minute was worst when nothing was missing.** A feed that no show wants is not read and counted as not read, so each step looked at every show whole again: 3,902 statements a minute, 266 now.
- **`/api/v1/indexerstats` and history are counted once.** The counts stay in memory until an event is added, which is counted alone, or something is deleted, which the hourly prune does.
- **Migration 021** has five indexes. On a store of 120 MB they take 0.05 to 0.07 s and the copy before them 0.15 to 0.24 s, and 3.9 MB, all but 25 kB of it `indexer_event_at` at 300,000 events. An event's insert goes from 1.1 to 1.4 µs, or 2.1 to 2.5 beside builds (two runs).
- **Left:** the list of 301 shows reads each episode four times (417,689 steps; one walk of them was 3.4 ms for 5.2, so it stays); the first page of History after a change counts every job (976,267); every scrape of `/metrics` reads the grabs of 90 days.

## The pages and the idle server with a large library (2026-12-21)

`python3 -I bench/pages.py` ([bench/README.md](../bench/README.md)): main at `581edc7c` against the branch of the movies, notifications, upgrades and Home at `2fb02906`, release builds, in turn, 7 rounds, load 0.3 to 1.4. Every number is measured, median and range. The phone is Chrome at 390x844 and a quarter of the CPU, over loopback, so no transfer time is in it.

| Page, on a phone, a next visit | Main thread, main | This branch | Bytes |
| --- | --- | --- | --- |
| Home (the queue on main) | 214 (202 to 248) ms | 25 (19 to 27) ms | 8 kB |
| Queue, 500 jobs | 173 (168 to 184) ms | 175 (170 to 182) ms | 783 kB |
| History | 69 (65 to 115) ms | 68 (64 to 98) ms | 109 kB |
| Series, 300 shows | 283 (275 to 308) ms | 183 (177 to 218) ms | 127 kB |
| Upcoming, 400 episodes | 391 (368 to 409) ms | 178 (166 to 239) ms | 145 kB |
| A show | 113 (107 to 128) ms | 111 (102 to 190) ms | 68 kB |
| Movies, 1,000 | | 227 (223 to 252) ms | 558 kB |
| System, Log | 269 (263 to 327) ms | 142 (128 to 212) ms | 170 kB |

- **What limits them:** elements. Queue and Movies have 11,000 to 16,000, of which only those on the screen are laid out. A date took a formatter of its own before this branch, which was half of Upcoming's and the log's time.
- **The server's part is small:** 0.2 to 16 ms a page. History's 16 ms (18 on main) counts its 50,000 rows. Wanted of Series is slower than main, 8.9 (8.5 to 9.5) ms against 1.1 (1.1 to 1.2), since it reads each of its 50 shows whole.
- **The start** on main's store of 98 MB, migration included: 0.16 s, one run. After it: 19 (19 to 21) ms, main 25 (23 to 26).
- **Idle, no jobs, 5 indexers, 1 open page** (fresh servers, 5 runs of 60 s, 130 s after the start): RSS 19.63 (19.60 to 19.80) MB, main 17.98 (17.87 to 17.99), the budget 20. The CPU given here until 2026-12-22 left out the threads that ended meanwhile, so it is gone; [the run after](#at-rest) counts them. The rest over main is the code of the features.
- **With the library and nobody there** a step of each minute makes 3,744 reads, main's 850. Nothing is written.

A page's memory of its file counts in RSS, and depends on how the file came into the page cache: a binary copied later measured 1 MB more for the same code. Copy the builds together before you compare them.

## fusenet serve against the plan's budgets, after the operator's two calls (M12, 2026-12-06)

`suite --only binary posts compare api serve-idle --base-rev 49421bb` on `web-m12-bench` at `aa8ce1d`, with NZBGet 26.3 (`FUSENET_BENCH_NZBGET` and `FUSENET_BENCH_NZBGET_TEMPLATE` as in [What it needs](#what-it-needs)). Raw results, kept outside the repository: `m12-final3.json`, with `m12-final3.log`, `m12-final3.report.md` and `m12-final3-conditions.log` (drive temperature, battery and load every 30 s). Every number is measured unless it says inferred.

What changed since the run of 2026-12-05 below, each on this branch:

| Change | Why |
| --- | --- |
| The `Moving` step no longer syncs the published files and folders before `Completed` (`48578ae`) | The operator chose speed over a final sync on 2026-12-06. It cost 4.3 to 7.0 s a job on clean and missing in the run below |
| The engine's write-back thread for fusenet serve is gone (`4722a3f`) | It existed for that sync. Without the sync it made the unpack wait on the disk: missing through the API 23.2 s (21.9 to 24.5) with it, 18.4 s (16.9 to 18.9) without, ranges apart; clean 9.1 against 8.3 s, ranges overlap; compressed no difference (5 interleaved runs a side, `m12b-writeback.json`) |
| Every package, and every `fusenet serve` the bench starts, runs with `MALLOC_ARENA_MAX=1` and `MALLOC_TRIM_THRESHOLD_=131072` (`aa8ce1d`) | The operator's call for the two memory budgets; [packaging](../packaging/README.md#memory) has the screening of 1, 2 and 4 arenas |

**Conditions.** Every section under `powerprofilesctl launch -p performance` (governor and EPP performance, boost on, 5.16 GHz highest); the clocks held in every section. On AC through the 60 W port; the battery moved between 47 and 60 %, charging, holding and discharging under load. Each section started at a one-minute load under 1.0; within compare the runs themselves raised it (2.8 to 5.7 before each clean run, 6.5 to 10.0 before missing, 1.6 to 5.7 compressed, 5.9 to 10.5 large). The SSD ran at 49 to 90 °C, and every downloader was slower on the disk-bound posts than an hour before: the CLI's clean post took 9.4 s here against 8.5 s in a run of the same build at 05:57 (`m12-final2.json`, with `MALLOC_ARENA_MAX=2`), and its large post 37.2 against 31.0 s. The drive's temperature is the suspect (inferred; not measured against the drive's throttle state).

### The budgets

| Budget | Limit | Measured, median (range) | Verdict |
|---|---|---|---|
| Idle: no jobs, 5 indexers, 1 live-stream client | RSS at most 20 MB | 15.2 (15.0 to 15.4) MB | pass |
| | CPU at most 0.2 % of one core over 60 s | 0.117 (0.117 to 0.117) % | pass |
| 1,000 waiting jobs | RSS at most idle + 5 MB | +4.11 (3.88 to 4.22) MB | pass (was +8.3) |
| A comparison post through the SABnzbd API | wall within 3 % of `fusenet download` | clean +17 %, missing +6.1 %, compressed +4.0 %, large +3.5 % | **fail** on all four |
| | CPU within 3 % | clean +1.6 %, missing +8.1 % (ranges overlap the CLI's), compressed +0.8 %, large +1.2 % | **fail** on missing |
| | peak RSS at most the CLI's + 10 MB | clean +5.2, missing +4.6, compressed +5.8, large +6.7 MB | pass |
| | better than SABnzbd and NZBGet on wall, CPU and peak memory, every run | 7 of 12 cells met | **fail**: wall on clean and large, memory on clean, compressed and large |
| Sonarr poll, 1,000 waiting jobs, 10,000 history rows | p99 under 25 ms | queue 12.5 (12.1 to 13.1) ms, history 7.1 (6.6 to 7.4) ms | pass |
| | CPU per 1,000 polls, beside SABnzbd's and NZBGet's | fusenet 14.1 (13.0 to 15.3) s, SABnzbd 12.7 (12.5 to 12.8) s, NZBGet 140 (139 to 140) s | reported |
| Aggregate search, 5 indexers, 100 results each | server time beyond the slowest indexer under 10 ms | 4.7 (1.9 to 10.7) ms | pass (median; the slowest of 100 at 10.7) |
| | transient RSS under 5 MB | 0.12 (-0.21 to 0.87) MB | pass |
| Season-search burst, 20 searches, 8 indexers, 316 KB pages | RSS at most idle + 20 MB | +15.0 (14.5 to 15.6) MB | pass (was +27.4) |
| | shared cache at or under 8 MiB | 7.84 (7.84 to 7.84) MiB | pass |
| Binary | stripped growth at most 6 MB over `ef15455` | 8.18 MB (16.97 against 8.79 MB stripped) | **fail** |

9 of the 13 judged rows pass, against 6 the day before. `report` prints this table row by row from the results file (`budgets()` in `bench/run.py`); the memory rows take the worst of the 5 runs, the API rows the medians.

### End-to-end comparison through the API

Times are seconds, median and range of 5 runs; all 120 measured runs and 24 warmups right by SHA-256.

| clean | total s | CPU s | peak RSS MB |
|---|---|---|---|
| fusenet | 9.4 (9.0 to 10.6) | 12 (12 to 12) | 20 (20 to 21) |
| fusenet-base | 10.0 (9.6 to 10.4) | 12 (12 to 12) | 22 (21 to 22) |
| fusenet-serve | **11.1** (8.8 to 12.6) | 12 (12 to 12) | 25 (25 to 26) |
| fusenet-serve-base | 16.7 (15.7 to 16.9) | 12 (12 to 12) | 29 (28 to 29) |
| SABnzbd | 12.5 (10.8 to 12.6) | 18 (17 to 18) | 597 (489 to 631) |
| NZBGet | 17.0 (15.9 to 17.6) | 111 (110 to 111) | 20 (20 to 20) |

| missing | total s | CPU s | peak RSS MB |
|---|---|---|---|
| fusenet | 19.3 (17.7 to 21.0) | 157 (156 to 173) | 30 (30 to 30) |
| fusenet-base | 19.9 (17.2 to 20.3) | 160 (145 to 176) | 31 (30 to 32) |
| fusenet-serve | **20.4** (19.7 to 22.2) | 170 (157 to 171) | 35 (34 to 35) |
| fusenet-serve-base | 26.5 (25.5 to 27.3) | 172 (159 to 172) | 37 (37 to 38) |
| SABnzbd | 44.1 (41.4 to 44.6) | 475 (442 to 484) | 892 (831 to 1026) |
| NZBGet | 44.0 (42.5 to 45.0) | 386 (381 to 388) | 47 (46 to 48) |

| compressed | total s | CPU s | peak RSS MB |
|---|---|---|---|
| fusenet | 7.0 (7.0 to 7.1) | 14 (14 to 14) | 50 (50 to 50) |
| fusenet-base | 6.6 (6.6 to 12.9) | 14 (14 to 20) | 52 (51 to 52) |
| fusenet-serve | **7.3** (7.1 to 7.3) | 14 (14 to 14) | 56 (55 to 56) |
| fusenet-serve-base | 9.6 (9.3 to 9.8) | 14 (14 to 14) | 59 (58 to 59) |
| SABnzbd | 11.9 (11.9 to 12.7) | 25 (25 to 26) | 651 (646 to 654) |
| NZBGet | 13.2 (13.2 to 13.2) | 36 (35 to 36) | 53 (52 to 54) |

| large | total s | CPU s | peak RSS MB |
|---|---|---|---|
| fusenet | 37.2 (34.9 to 37.7) | 28 (28 to 28) | 23 (22 to 23) |
| fusenet-base | 35.9 (33.1 to 37.5) | 28 (28 to 28) | 24 (24 to 24) |
| fusenet-serve | **38.5** (33.6 to 43.3) | 28 (28 to 28) | 29 (29 to 29) |
| fusenet-serve-base | 49.4 (48.6 to 53.9) | 29 (29 to 33) | 32 (32 to 33) |
| SABnzbd | 38.2 (34.3 to 41.9) | 35 (35 to 36) | 440 (369 to 443) |
| NZBGet | 48.5 (48.1 to 50.1) | 142 (140 to 146) | 26 (26 to 26) |

`fusenet-serve-base` is main at `49421bb`, with the final sync and without write-back, run with the same malloc variables: fusenet serve is now 2.3 to 10.9 s faster a job on every post, ranges apart on all four.

### What limits each miss

- **Wall time: the disk, which was slower and noisier in this run than in any before it.** Without the final sync, fusenet serve writes what the CLI writes, and its jobs take what the CLI's do plus the server's own steps (the `Moving` step's renames, under 0.3 s, and up to 0.25 s of the history poll, as for SABnzbd and NZBGet). Its spread is the disk's: clean 8.8 to 12.6 s, large 33.6 to 43.3 s, with the SSD at up to 90 °C. The run of the same build an hour earlier, on a cooler drive and with `MALLOC_ARENA_MAX=2`, measured wall +3.6 % on clean, +2.9 % missing, +2.6 % compressed and +4.6 % large (`m12-final2.json`), and an A/B of one arena against two on the same build, A B A B with 3 runs each, found no difference in wall or CPU on clean or missing (`m12b-ab-*.json`). So the misses in this table are mostly the drive (inferred from those two runs; the drive's throttle state was not read).
- **CPU on missing, +8.1 %.** The CLI's median fell to 157 s while its range reached 173 s; fusenet serve's 157 to 171 s sits inside it. In the earlier run it was +1.6 %, and in the A/B fusenet serve used 154 to 158 s against the CLI's 144 to 166 s. The server's own work during a job (progress commits, four history polls a second) is about 1 % (inferred; not profiled).
- **G7, wall on clean and large.** SABnzbd's best clean run (10.8 s) and best large run (34.3 s) beat fusenet serve's worst (12.6 and 43.3 s); on the medians fusenet serve wins clean (11.1 against 12.5 s) and is level on large (38.5 against 38.2 s). Same limiter as above.
- **G7, peak memory on clean, compressed and large.** Unchanged: NZBGet's whole process is 20 to 53 MB on these posts, and fusenet serve carries a web server, a store and an indexer client on top of the CLI's engine.
- **Binary, 8.18 MB.** Unchanged: the server's own code, SQLite and the HTTP and TLS stack, as below.

## fusenet serve against the plan's budgets (M12, 2026-12-05)

The run before the operator's two calls, kept for its history; the one above replaces its numbers.


`suite --only binary posts compare api serve-idle --base-rev 49421bb` on `web-m12-bench` at `2e4f3b7`, the budgets of [the web server plan](web-server/plan.md#performance-and-footprint-budgets). `fusenet-base` and `fusenet-serve-base` are `49421bb`, main before this work, interleaved with the current build. Raw results, kept outside the repository: `m12-final.json`, with `m12-final.log`, `m12-final.report.md` (what `report` prints) and `m12-final-conditions.log` (drive temperature, battery and load every 30 s) beside it. Every number below is measured unless it says inferred.

**Conditions.** Every section under `powerprofilesctl launch -p performance` (governor performance, EPP performance, platform profile performance, boost on, 5.16 GHz highest); the clocks held in every section. On AC: the USB-C port reports 20 V at 3 A, but the battery moved between 49 and 60 % while discharging, charging and holding, so under load the charger did not cover the draw. Each section started at a one-minute load under 1.0. Rust 1.100.1, SABnzbd 4.5.4, NZBGet 26.3, rar and unrar 7.20, par2cmdline-turbo 1.5.0, as in the baseline. Two things differ from the baseline run and show in every downloader's numbers: the SSD ran at 52 to 88 °C (88 during the 50 GB post), and the CLI's clean post took 7.8 s, not 3.0 s, most of it unpacking after the download (3.4 s, against 0.5 s). The cause of the slower disk is not measured; the drive's temperature is the suspect (inferred). Every comparison below is between runs interleaved in this session, so all sides saw the same disk.

### The budgets

| Budget | Limit | Measured, median (range) | Verdict |
|---|---|---|---|
| Idle: no jobs, 5 indexers, 1 live-stream client | RSS at most 20 MB | 15.7 (15.4 to 15.8) MB | pass |
| | CPU at most 0.2 % of one core over 60 s | 0.117 (0.100 to 0.117) % | pass |
| 1,000 waiting jobs | RSS at most idle + 5 MB | +8.3 (7.8 to 10.0) MB | **fail** |
| A comparison post through the SABnzbd API | wall within 3 % of `fusenet download` | clean +23 %, missing +35 %, compressed +3.2 %, large +15 % | **fail** on all four |
| | CPU within 3 % | clean +4.2 %, missing -3.0 %, compressed +3.7 %, large +3.7 % (ranges overlap the CLI's on clean and large) | **fail** on three of four |
| | peak RSS at most the CLI's + 10 MB | clean +7.5, missing +7.2, compressed +6.1, large +14.2 MB | **fail** on large |
| | better than SABnzbd and NZBGet on wall, CPU and peak memory, every run | 6 of 12 cells met | **fail**: 6 of 12 cells, see [against G7](#against-g7) |
| Sonarr poll, 1,000 waiting jobs, 10,000 history rows | p99 under 25 ms | queue 11.6 (11.3 to 11.8) ms, history 8.0 (7.5 to 8.2) ms | pass |
| | CPU per 1,000 polls, beside SABnzbd's and NZBGet's | fusenet 13.2 (13.0 to 14.3) s, SABnzbd 12.6 (12.5 to 12.8) s, NZBGet 139 (138 to 139) s | reported |
| Aggregate search, 5 indexers, 100 results each | server time beyond the slowest indexer under 10 ms | 4.9 (1.1 to 7.5) ms | pass |
| | transient RSS under 5 MB | 0.16 (-0.30 to 1.23) MB | pass |
| Season-search burst, 20 searches, 8 indexers, 316 KB pages | RSS at most idle + 20 MB | +27.4 (25.2 to 29.4) MB | **fail** |
| | shared cache at or under 8 MiB | 7.84 (7.84 to 7.84) MiB | pass |
| Binary | stripped growth at most 6 MB over `ef15455` | 8.24 MB (17.03 against 8.79 MB stripped; one build, sizes are deterministic) | **fail** |

`report` prints this table from the results file, row by row (`budgets()` in `bench/run.py`). Spreads are over 5 runs, 5 rounds of 1,000 polls, 100 searches and 5 bursts.

### End-to-end comparison through the API

Recipe as in [What it runs](#what-it-runs); each run now starts after an untimed `sync`, so no run pays for the write-back of the one before. All 120 measured runs and 24 warmups right by SHA-256. Times are seconds, median and range of 5 runs.

| clean | total s | CPU s | peak RSS MB | stages |
|---|---|---|---|---|
| fusenet | 7.8 (7.3 to 8.1) | 12 (11 to 12) | 20 (20 to 21) | download 4.05, extract 3.07, unpacked while downloading |
| fusenet-base | 7.4 (6.6 to 7.8) | 11 (11 to 12) | 20 (20 to 21) | download 4.38, extract 2.56 |
| fusenet-serve | **9.6** (9.3 to 10.6) | 12 (12 to 12) | 28 (27 to 28) | Unpack 4.9 to 6.3, Moving 0.0 |
| fusenet-serve-base | 11.9 (11.4 to 14.4) | 12 (12 to 12) | 29 (29 to 31) | Unpack 2.4 to 3.0, Moving 4.3 to 6.1 |
| SABnzbd | 10.4 (7.9 to 10.6) | 17 (16 to 18) | 505 (471 to 524) | download 4, post-processing 2 |
| NZBGet | 15.4 (14.2 to 15.7) | 115 (114 to 117) | 20 (19 to 21) | download 7, unpack 5 |

| missing | total s | CPU s | peak RSS MB | stages |
|---|---|---|---|---|
| fusenet | 18.9 (18.4 to 19.7) | 167 (158 to 169) | 30 (30 to 31) | repair 13.87, extract 2.34 |
| fusenet-base | 19.7 (18.5 to 20.9) | 167 (162 to 170) | 30 (30 to 31) | repair 14.07, extract 3.02 |
| fusenet-serve | **25.5** (24.7 to 26.0) | 162 (160 to 172) | 38 (37 to 38) | Unpack 8.4 to 9.1, Moving 0.0 |
| fusenet-serve-base | 25.0 (24.2 to 26.0) | 166 (162 to 167) | 39 (39 to 40) | Unpack 2.0 to 2.8, Moving 5.5 to 7.0 |
| SABnzbd | 42.9 (42.6 to 43.8) | 474 (471 to 475) | 904 (889 to 1045) | post-processing 38 |
| NZBGet | 43.0 (41.2 to 44.4) | 390 (387 to 391) | 47 (47 to 47) | par 28, repair 26, unpack 4 |

| compressed | total s | CPU s | peak RSS MB | stages |
|---|---|---|---|---|
| fusenet | 6.8 (6.7 to 7.1) | 13 (13 to 14) | 51 (50 to 51) | extract 6.53, unpacked while downloading |
| fusenet-base | 6.6 (6.5 to 6.8) | 13 (13 to 14) | 51 (50 to 51) | extract 6.26 |
| fusenet-serve | **7.1** (7.1 to 7.6) | 14 (14 to 14) | 57 (56 to 57) | post-processing 6 |
| fusenet-serve-base | 8.6 (8.3 to 9.1) | 14 (14 to 14) | 59 (59 to 60) | post-processing 8 |
| SABnzbd | 11.9 (11.9 to 11.9) | 25 (25 to 26) | 650 (645 to 656) | Direct Unpack |
| NZBGet | 13.4 (13.4 to 13.4) | 36 (35 to 37) | 53 (52 to 54) | unpack 11 |

| large | total s | CPU s | peak RSS MB | stages |
|---|---|---|---|---|
| fusenet | 28.7 (28.6 to 28.8) | 28 (28 to 28) | 23 (22 to 23) | download 28.66 |
| fusenet-base | 28.8 (28.7 to 29.3) | 28 (28 to 29) | 23 (22 to 23) | download 28.71 |
| fusenet-serve | **33.0** (32.2 to 35.8) | 29 (28 to 34) | 37 (36 to 37) | download 28, post-processing 3 |
| fusenet-serve-base | 33.5 (32.8 to 35.5) | 29 (29 to 29) | 40 (38 to 44) | download 28, post-processing 4 |
| SABnzbd | 30.1 (30.0 to 30.3) | 38 (33 to 38) | 251 (241 to 262) | download 28 |
| NZBGet | 41.4 (40.4 to 42.8) | 159 (150 to 162) | 26 (26 to 26) | download 40 |

The CLI against its base (`49421bb`, before whole-program LTO): no measurable difference in time, CPU or memory on any post; every pair of ranges overlaps.

#### Against G7

G7: `fusenet serve` driven through its SABnzbd API beats SABnzbd and NZBGet on wall time, CPU and peak memory on every post. Each cell is fusenet serve's worst run against the better rival's best.

| Post | Wall time | CPU | Peak memory |
|---|---|---|---|
| clean | **not met**: 10.6 s against SABnzbd's 7.9 s (medians 9.6 against 10.4) | met: 12.2 s against 16.2 s | **not met**: 28.1 MB against NZBGet's 19.2 MB |
| missing | met: 26.0 s against 41.2 s | met: 172 s against 387 s | met: 38.0 MB against 46.7 MB |
| compressed | met: 7.6 s against 11.9 s | met: 14.1 s against 25.2 s | **not met**: 56.9 MB against NZBGet's 52.4 MB |
| large | **not met**: 35.8 s against SABnzbd's 30.0 s | **not met**: 34.1 s against SABnzbd's 32.7 s (medians 28.8 against 38) | **not met**: 37.0 MB against NZBGet's 25.6 MB |

### What limits each miss

- **Wall time: the disk, through the `Moving` fsync.** fusenet serve says Completed only once every published file is on the disk (HP2); the CLI, SABnzbd and NZBGet return with the output still in the page cache. The plan assumed that fsync finds "pages that are mostly written back already". On the benchmark machine (91 GiB of RAM, so the kernel starts writing back only at 9 GiB dirty) it found nearly all of 9.3 GiB dirty: Moving took 4.3 to 6.1 s on the clean post before this work. Engine write-back (below) moved that work under the unpack, and the clean post's job dropped from 11.9 to 9.6 s (ranges apart), but the disk still has to write the 9.3 GiB: the unpack now takes 4.9 to 6.3 s where the CLI's takes 2.6 to 3.1 s. On the missing post the repair rewrites the volumes first, and the unpack writes the output at about 1.1 GB/s (9.3 GiB in 8.4 to 9.1 s), so the job is no faster: write-back moved the time from Moving into Unpack. A diagnostic serve run wrote 15.5 GB to the disk for the clean post (`/proc/diskstats`): the output plus RAR volumes the kernel wrote back because they passed its threshold, although they are deleted after the unpack. The large post (no archive) gets no write-back, since the writer cannot tell final files from volumes when names are obfuscated; Moving takes about 3 s there. Up to 0.25 s of each serve run is the history poll, as for SABnzbd and NZBGet.
- **CPU, 3 to 4 % on three posts.** The server's own work during a job: the follower's progress commits, the store's fsyncs and four history polls a second. Not profiled (inferred); on clean and large the ranges overlap the CLI's.
- **Peak RSS: the server's fixed cost.** An idle server holds 15.7 MB, most of it the binary's code pages, file-backed (`smaps` before LTO: 10.4 MB of 15.4 MB of `.text` resident at 16.8 MB in all; LTO took 2.5 MB of that off), and the rest SQLite, the HTTP stack and the runtime; heaptrack on a 10 GB download put the server's peak heap only 1.1 MB above the CLI's. NZBGet's whole process is 19 to 26 MB on these posts, so the server cannot beat it on clean, compressed or large while it carries a web server, a store and an indexer client. On large, +14.2 MB over the CLI misses the +10 MB budget; it is not attributed further.
- **1,000 waiting jobs, +8.3 MB.** All anonymous memory; heaptrack puts the live heap at about 4 MB at that point, and the rest is glibc keeping freed memory resident across its arenas. Two copies of the 1,000 rows are live (the dispatcher's and the live-stream hub's). With `arena_max=1` the same build measured +4.3 MB (pass), and with fixed `mmap_threshold` and `trim_threshold` +6.2 MB. Neither can be set from the program without `unsafe` (`mallopt`), and a packaging environment variable or another allocator is the operator's call.
- **Season-search burst, +27.4 MB.** The plan's own bounds leave 4 MB: the response cache and the merged-search cache may each hold 8 MiB (here 7.84 and 5.82 MiB after a burst). The rest is pages in flight (one per indexer at a time now, 316 KB each) and glibc's retention as above; with fixed `mmap_threshold` and `trim_threshold` it measured +19.9 MB (pass).
- **Binary, 8.24 MB.** At equal profile (fat LTO on both), the growth is 7.5 MB of code: fusenet-server's own 2.6 MB, SQLite 1.7 MB (C), generic instantiations and tokio's multi-thread and network features about 1.4 MB, and the HTTP, TLS-server and config-editing stack about 1.0 MB. The plan's spike measured the stack alone at +3.59 MB; the server written on it is the rest. `opt-level = "s"` for the server crate would save 0.4 MB more; `panic = "abort"` would save more but turns a panic in one request into the end of the server, which the dispatcher is built to survive.

### What changed to meet them

Each change is on `web-m12-bench`; the numbers in each row are the change's own interleaved before and after.

| Change | Before | After |
|---|---|---|
| Release builds use fat LTO and one codegen unit (`cce576c`) | stripped 21.58 MB; idle server RSS 16.8 MB (2 runs) | 17.01 MB; 14.3 MB. The CLI shows no difference on any post (table above) |
| The engine writes unpacked files back while it unpacks them, for fusenet serve only (`JobOptions::write_back`, `8aab524`) | clean post through the API 11.9 s (11.4 to 14.4), Moving 4.3 to 6.1 s | 9.6 s (9.3 to 10.6), Moving 0.0 s; compressed 8.6 to 7.1 s; missing and large no difference |
| A search fan-out asks each indexer for one page at a time (HP16), merged searches share releases with the response cache, and a cached release counts what it holds | burst +115 MB (112 to 120), 3 runs | +25.0 MB (24.6 to 25.9), 3 runs; the burst takes 1.16 s instead of 0.38 s, since each indexer's 20 pages are served in turn |
| Adds wake the dispatcher at most every 250 ms, not once each; a live-stream event is sized once | 1,000 waiting jobs +14.1 MB (11.7 to 14.9), adding them 18.0 s | +7.6 MB (7.6 to 10.3), 1.95 s |
| `/metrics` gains `fusenet_indexer_cache_bytes` (`70818ce`), which the burst reads | | |

The memory rows were measured on that work's branch on the LTO profile, 3 runs a side, at a load of up to 5 from other builds (memory does not depend on it). The suite run above confirms them: +8.3 and +27.4 MB.

### The API beside SABnzbd and NZBGet

Sonarr's poll with the same 1,000 waiting jobs and 10,000 history rows in each, 1,000 polls a round (NZBGet 860 to 868, cut at 120 s), 5 rounds, no errors:

| | queue p50 ms | queue p99 ms | history p50 ms | history p99 ms | CPU s per 1,000 polls | peak RSS MB | answer KB (queue, history) |
|---|---|---|---|---|---|---|---|
| fusenet serve | 8.79 (8.50 to 9.53) | 11.57 (11.28 to 11.82) | 4.98 (4.80 to 5.83) | 8.00 (7.49 to 8.17) | 13.2 (13.0 to 14.3) | 30.6 (27.5 to 31.1) | 384, 63 |
| SABnzbd | 8.44 (8.39 to 8.47) | 17.05 (16.77 to 17.15) | 4.71 (4.60 to 4.79) | 6.90 (6.69 to 7.55) | 12.6 (12.5 to 12.8) | 150.9 (137.6 to 150.9) | 388, 59 |
| NZBGet | 20.36 (18.75 to 20.62) | 21.89 (21.85 to 21.93) | 119.66 (119.04 to 120.45) | 137.92 (137.52 to 140.62) | 139 (138 to 139) | 88.3 (88.1 to 88.5) | 1,612, 12,731 |

fusenet serve meets its p99 budget, but at the median it is no faster than SABnzbd on either request and its CPU per poll is a little higher (ranges apart): about 13 ms of CPU a poll, most of it the 384 KB queue answer (inferred; not profiled). NZBGet's `history` returns all 10,000 rows, 12.7 MB, on every poll.

## Baseline: after the performance pass (a8c3214, 2026-12-04)

`suite --base-rev 51d36e7` on `perf-pass` at `a8c3214`, the head the [performance pass](#the-performance-pass-2026-12-03-to-12-04) measured. `fusenet-base` is `51d36e7`, main before the pass, whose crates are those of the [10c58bd baseline](#history-main-at-10c58bd-2026-12-03); it runs interleaved with `fusenet` in the cpu and compare sections. Raw results, kept outside the repository: `perf-pass-final.json`, with `perf-pass-final.log` beside it. They are not in the repository, so the tables below are the record. `python3 -I bench/run.py report` on that file prints every table below.

One run makes it up, every section on a 60 W charger. The battery fell from 60% before the criterion section to 56% before the comparison, so under load the charger did not quite cover the draw; the recorded clock state held in every section. fusenet's peak RSS is read through GNU time (exact), on both builds.

### Machine and versions

| | |
|---|---|
| Machine | Framework 13, AMD Ryzen AI 9 HX 370: 12 cores (4 Zen 5 and 8 Zen 5c, in two CCXs with their own L3), 24 threads, 91.3 GiB, WD_BLACK SN850X 4 TB NVMe (ext4) |
| OS | Ubuntu 26.04.1 LTS, Linux 7.0.0-44 |
| Clocks | amd-pstate-epp, every section under `powerprofilesctl launch -p performance` (governor performance, EPP performance, platform profile performance, boost on, 5.16 GHz highest), 60 W charger |
| Rust | 1.98.0, release profile of the workspace |
| fusenet | `a8c3214` (`perf-pass`); `fusenet-base` `51d36e7` |
| SABnzbd | 4.5.4 (Ubuntu package `sabnzbdplus`), SABCTools 8.2.6 using AVX512VL+VBMI2, par2cmdline-turbo 1.5.0 and unrar 7.20 from `PATH` |
| NZBGet | 26.3, the self-contained Linux build from nzbget.com, its own shipped config template, unrar 7.20 |
| rar, unrar | 7.20 |
| par2cmdline-turbo | 1.5.0, for building the posts and for SABnzbd |

Every section started at a one-minute load under 1.0, after the suite waited for it, and no other builds or benchmarks ran. Each table gives the one-minute load around its runs; in the comparison most of it is the downloaders and the test server themselves.

**NZBGet 21.0, the Ubuntu 26.04 package, cannot finish a job.** After a job downloads, it aborts with glibc's `*** buffer overflow detected ***` (signal 6, from `__vsnprintf_chk` inside NZBGet, by gdb), during unpack or, on a post with no archive, after cleanup, and no file leaves its intermediate folder. The comparison uses 26.3, the version of the M4 Max runs in the history.

### Performance targets

Re-judged against this run. Where the suite does not measure a target, the row says so; the M4 Max judgement stays in the history.

| Target | Measured here | Verdict |
|---|---|---|
| Saturate 1 Gbps (about 115 MB/s) with less than one core for network and decode | 0.078 to 0.081 cores (medians at 1, 20 and 50 connections) at 111.5 MB/s decoded; 0.697 to 0.730 CPU s per GB; 5 runs each, range 0.691 to 0.752. `fusenet-base`, interleaved: 0.109 to 0.116 cores | Met, by a factor of twelve. See [CPU at line rate](#cpu-at-line-rate). |
| yEnc SIMD decode within 25% of rapidyenc | AVX-512 decode with CRC: 14.8 GB/s on one 700 KB article (criterion), twice the AVX2 kernel's 7.45 GB/s. rapidyenc is not in the suite | Not re-judged. fusenet now decodes with AVX-512 on this CPU, as SABnzbd's SABCTools does. |
| PAR2 verify disk-bound on SSD | One 64 MiB file through the page cache: 5.4 GB/s on one thread. 8 files in parallel from memory: 13 GB/s. The SN850X reads about 7 GB/s | Met for many files; one file reaches 77% of the disk's rate on one thread. No row reads from the disk itself. A download now hashes what it writes even when articles are missing, so verify read nothing of the clean or the missing post (0.00 s and 0.10 s, the second being the scan of the PAR2 volumes). |
| PAR2 repair within 2x of par2cmdline-turbo, 10 GB set, 5% damage | Missing post, 724 of 13,962 slices lost: fusenet's whole job 17.9 s (17.7 to 18.8), its repair stage 13.8 s, against SABnzbd with turbo at 41.2 s (41.0 to 43.2) for the whole job; 5 runs each | Met: the whole job takes 0.43x of SABnzbd's, which repairs with turbo. At 10c58bd fusenet took 1.6x. See [the missing post](#2-missing-5-of-the-rar-articles-gone). |
| Resident memory flat, under 200 MB at 50 connections, whatever the NZB size | 50 GB post: peak 32.2 MB (31.7 to 32.5); 5 GB post: 24.5 MB (24.3 to 24.7); 5 runs each | Met. See [Memory](#memory). |
| Unpack while the post downloads (M12) | Over loopback the download ends in 0.26 s (compressed) or 2.46 s (clean): 6.3 s and 0.5 s after the last article. The paced-link runs are not in the suite's default recipe | Not re-judged on a paced link (`--slow` runs it). |
| RAR decompression within 1.5x of unrar | criterion only (below); unrar is not in the suite | Not re-judged. |
| Startup to first byte under 2 s for a 100k-segment NZB | Not in the suite | Not re-judged. |

### End-to-end comparison

The recipe is in [What it runs](#what-it-runs). 20 connections, the server's cache filled by the warmup, every output checked by SHA-256 (all 80 runs right), runs interleaved with the first downloader rotating each round. Times are seconds, median and range of 5 runs. The stage columns are each downloader's own account from its median run and are not comparable across tools. Section run 2026-12-04 12:19 to 13:04 local time.

#### 1. clean (10 GB stored RAR)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **3.0** (2.8 to 3.1) | 0.5 (0.4 to 0.6) | **12** (12 to 13) | **18** (18 to 19) | 13,963 | download 2.46, verify 0.00, extract 0.14, unpacked while downloading |
| fusenet-base | 3.2 (2.9 to 3.4) | 0.8 (0.5 to 1.1) | 31 (30 to 31) | 64 (64 to 65) | 13,963 | download 2.45, verify 0.00, extract 0.36, unpacked while downloading |
| SABnzbd | 6.9 (6.6 to 6.9) | | 16 (15 to 16) | 272 (215 to 340) | 13,974 | download 3, post-processing 2 (Quick Check, Direct Unpack) |
| NZBGet | 12.7 (12.4 to 12.7) | | 112 (112 to 115) | 20 (20 to 20) | 13,963 | download 7, unpack 4 |

Load 3.5 to 6.5. fusenet takes 44% of SABnzbd's time, 77% of its CPU and 7% of its memory. Against its base it uses 39% of the CPU and 29% of the memory; the wall times overlap. The download is 10 GB in 2.46 s, about 4.1 GB/s, on both builds: its limiter is the writer thread, 95% busy on one core in the profiles the streaming change took (`2753d44`). fusenet hashes every slice as it writes it, so verify reads nothing; SABnzbd's Quick Check does not hash the data. The 12 CPU s are not profiled at `a8c3214`. By arithmetic, the lane MD5 (7.12 GB/s a core) and the AVX-512 decode (14.8 GB/s) cost about 1.4 s and 0.7 s for 10 GB, so most of the rest is inferred to be kernel work that moves the 10 GB several times: socket reads, writes, the read-back of each slice from the page cache for its hash, and the extract's copy out of the stored volumes.

#### 2. missing (5% of the RAR articles gone)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **17.9** (17.7 to 18.8) | 15.9 (15.7 to 16.8) | **164** (161 to 175) | **28** (28 to 28) | 14,703 | download 2.10, verify 0.10, repair 13.80, extract 1.50 |
| fusenet-base | 66.3 (65.9 to 66.4) | 64.2 (63.8 to 64.3) | 1115 (1105 to 1116) | 338 (337 to 338) | 14,703 | download 2.15, verify 1.74, repair 60.13, extract 1.91 |
| SABnzbd | 41.2 (41.0 to 43.2) | | 473 (469 to 478) | 845 (755 to 956) | 15,110 | download 3, post-processing 37 |
| NZBGet | 40.8 (40.5 to 41.1) | | 399 (390 to 399) | 47 (47 to 48) | 14,706 | download 5, par 28, repair 25, unpack 4 |

Load 9.1 to 14.4, from the repairs themselves. fusenet takes 44% of NZBGet's time, 41% of its CPU and 60% of its memory. Against its base the job is 3.7 times faster at a seventh of the CPU and a twelfth of the memory. SABnzbd and NZBGet tie on time (their ranges overlap), as at 10c58bd.

Repair is 77% of the job. Its arithmetic: 724 rebuilt slices, each a sum over 13,962 source slices of 716,800 bytes, is about 7.2 TB of multiply-add. In 13.8 s on 12 threads that is about 44 GB/s a thread, 38% of the GFNI kernel's 115 GB/s in criterion (32 sources of 16 KiB, in cache). The repair was not profiled after the change, so what takes the rest (reading the 10 GB of sources, the passes a 6 MiB working set implies) is not measured. fusenet's peak memory is now the download's: the repair's working set is about 6 MiB.

#### 3. compressed (4 GB of text, RAR5 `-m3`)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **6.6** (6.5 to 6.9) | 6.3 (6.3 to 6.7) | **14** (13 to 14) | **49** (49 to 49) | 1,529 | download 0.26, verify 0.01, extract 6.27, unpacked while downloading |
| fusenet-base | 6.8 (6.6 to 6.8) | 6.5 (6.4 to 6.5) | 16 (15 to 16) | 95 (94 to 95) | 1,529 | download 0.25, extract 6.45, unpacked while downloading |
| SABnzbd | 11.9 (11.9 to 11.9) | | 25 (25 to 25) | 650 (645 to 652) | 1,536 | download 0, post-processing 0 (Direct Unpack) |
| NZBGet | 13.2 (13.2 to 13.4) | | 36 (35 to 36) | 53 (53 to 54) | 1,529 | download 1, unpack 11 |

Load 1.5 to 5.4. fusenet takes 56% of SABnzbd's time, 54% of its CPU and 91% of NZBGet's memory. Against its base, CPU and memory are lower (ranges apart) and the wall times overlap. Over loopback the download ends in 0.26 s, so the job is the RAR5 decode of 4 GB: about 640 MB/s of output. Not profiled at full clocks here; the M4 Max analysis in the history puts the limit on the calling thread, which copies matches and writes while two helpers decode symbols (inferred to hold here).

#### 4. large (50 GB, ten 5 GB files, no archive)

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **23.5** (23.4 to 23.5) | 0.0 (0.0 to 0.0) | **29** (29 to 29) | **21** (20 to 21) | 69,760 | download 23.43 |
| fusenet-base | 23.6 (23.5 to 23.7) | 0.0 (0.0 to 0.0) | 32 (32 to 32) | 42 (39 to 50) | 69,760 | download 23.57 |
| SABnzbd | 26.0 (25.9 to 26.2) | | 34 (34 to 36) | 258 (244 to 278) | 69,760 | download 24, post-processing 0 |
| NZBGet | 41.4 (41.2 to 42.0) | | 251 (245 to 253) | 26 (26 to 26) | 69,760 | download 40 |

Load 8.2 to 12.1. fusenet is 10% faster than SABnzbd (the ranges are apart), at 84% of its CPU and 80% of NZBGet's memory. Both fusenet builds run at about 2.1 GB/s and their wall times overlap, close to the rate the test server reaches when it generates and encodes every article on request ([Memory](#memory): 2.3 to 2.6 GB/s at 50 connections with nothing else to do), so the test server is the shared limiter (inferred). NZBGet spends 251 CPU s downloading at about 1.25 GB/s; why is inside a black box. The base's 42 MB is its real peak: the 114 MB of the 10c58bd baseline was the harness's own memory (see [What it runs](#what-it-runs)).

#### Against the goal

The pass's goal: fusenet better than both SABnzbd and NZBGet in wall time, CPU and peak memory on every post, every run of fusenet better than every run of both. Each cell gives fusenet's median against the better of the two. The project's older goal, at least as fast as SABnzbd with lower peak memory, is inside it.

| Scenario | Wall time | CPU | Peak memory |
|---|---|---|---|
| clean | Met: 3.0 s against SABnzbd's 6.9 s | Met: 12.1 s against SABnzbd's 15.6 s | Met: 18.4 MB against NZBGet's 19.8 MB |
| missing | Met: 17.9 s against NZBGet's 40.8 s | Met: 164 s against NZBGet's 399 s | Met: 28.3 MB against NZBGet's 47.1 MB |
| compressed | Met: 6.6 s against SABnzbd's 11.9 s | Met: 13.5 s against SABnzbd's 25.3 s | Met: 48.7 MB against NZBGet's 53.4 MB |
| large | Met: 23.5 s against SABnzbd's 26.0 s | Met: 28.8 s against SABnzbd's 34.5 s | Met: 20.9 MB against NZBGet's 26.1 MB |

At 10c58bd seven of these twelve cells failed. Three margins are thin:

- **Clean peak memory, 7%.** fusenet 18.4 MB (17.8 to 19.1) against NZBGet's 19.8 MB (19.7 to 20.4): 0.6 MB between fusenet's worst run and NZBGet's best. NZBGet's peak is sampled every 0.2 s and can miss a short peak, fusenet's is exact, so the error favours NZBGet. The limiter is fixed cost. A split at 18.8 MB (heaptrack, `smaps` at the peak, before the runtime's thread cap): 7.8 MB of file-backed pages (3.9 MB of fusenet's code, 1.9 MB libc, 0.7 MB libm), 5.2 MB for the 20 connections' 256 KiB chunks, 1.3 MB of NNTP read buffers, 0.7 MB for the NZB, and the rest arenas and thread stacks. The two cuts that would widen it each cost CPU on the large post: 128 KiB chunks saved 1.9 MB here and cost 2.2 CPU s there, and 32 KiB read buffers saved 0.5 MB and cost 0.8 CPU s, both with ranges apart.
- **Clean CPU, 23%.** fusenet 12.1 s (11.8 to 12.6) against SABnzbd's 15.6 s (15.4 to 15.9): 2.9 s apart worst to best. fusenet computes the MD5 and CRC32 of all 10 GB and SABnzbd computes neither. The limiter, inferred from the arithmetic above and not profiled at this commit, is kernel work moving the 10 GB, not the hashing.
- **Compressed peak memory, 9%.** fusenet 48.7 MB (48.7 to 49.1) against NZBGet's 53.4 MB (53.2 to 54.1): 4.1 MB apart. The limiter is the RAR5 dictionary window, 32 MiB of the 51 MB a split found before the thread cap and the shorter RAR5 batches; the rest is the fixed cost above and the RAR5 symbol batches (1.6 MB then, about half now). Anonymous memory reaches 45 MB by the end of the download (250 ms) and stays flat, so freeing the connections' memory after the download would not lower the peak.

The other nine cells are apart by at least 10%: the next thinnest is large wall time, 23.5 s against SABnzbd's 26.0 s, where both are near the test server's rate.

### Pipelining

`pipeline_depth` keeps up to that many `BODY` requests outstanding on one connection (RFC 3977 section 3.5). The default stays 1. One connection, 150 articles of 716,800 bytes (107.5 MB) from `serve --latency-ms RTT`, depths interleaved within each of 5 rounds; load 0.99 at the start, 0.09 at the end. MB/s, median of 5 runs and the range:

| RTT | depth 1 | depth 2 | depth 4 | depth 8 | depth 16 |
|---|---|---|---|---|---|
| 0 ms | 372 (337 to 387) | 415 (409 to 437) | 430 (403 to 439) | 422 (392 to 430) | 439 (409 to 441) |
| 20 ms | 29.0 (28.9 to 29.2) | 55.6 (55.0 to 56.1) | 102 (99 to 105) | 163 (160 to 172) | 232 (230 to 239) |
| 100 ms | 6.84 (6.80 to 6.85) | 13.6 (13.5 to 13.6) | 26.2 (26.1 to 26.5) | 49.9 (48.9 to 51.6) | 84.3 (83.3 to 99.9) |

- Over a round trip the limiter is the round trip: one request in flight moves 716,800 bytes per 100 ms, 7.2 MB/s at most, and the table shows 6.84. Each doubling of the depth nearly doubles the rate until the fixed cost of the job (login and setup, two round trips at every depth) shows. At depth 16 over 100 ms the 150 articles take only 9.4 round trips of their own, so it reaches 73% of its ideal 115 MB/s.
- At 0 ms the client is not the limiter. The test server encodes each article on request in one session on one core, which the M4 Max profile measured; not profiled again here (inferred).

### CPU at line rate

A 6 GB synthetic post at `--rate 115MB/s`, `--download-only`, 1, 20 and 50 connections, both builds interleaved, 5 runs each; load 0.09 at the start, 0.60 at the end. CPU is the process's own from `wait4`.

| Connections | Build | Decoded MB/s | CPU s per GB, median (range) | Cores, median (range) | Peak RSS MB |
|---|---|---|---|---|---|
| 1 | fusenet | 111.5 | 0.697 (0.693 to 0.727) | 0.078 (0.077 to 0.081) | 9.4 (9.4 to 9.6) |
| 1 | fusenet-base | 111.5 | 1.038 (0.976 to 1.074) | 0.116 (0.109 to 0.120) | 10.0 (9.6 to 10.3) |
| 20 | fusenet | 111.5 | 0.730 (0.691 to 0.740) | 0.081 (0.077 to 0.082) | 9.8 (9.7 to 10.1) |
| 20 | fusenet-base | 111.5 | 1.005 (0.981 to 1.029) | 0.112 (0.109 to 0.115) | 10.2 (10.0 to 10.3) |
| 50 | fusenet | 111.5 | 0.719 (0.695 to 0.752) | 0.080 (0.077 to 0.084) | 9.7 (9.7 to 10.0) |
| 50 | fusenet-base | 111.5 | 0.982 (0.878 to 1.011) | 0.109 (0.098 to 0.113) | 10.1 (9.6 to 10.7) |

- The limiter is the rate limit, by design: the limit counts bytes on the wire, so 115 MB/s of yEnc is 111.5 MB/s of file. The CPU it costs does not change with the connection count; the ranges of each build's three rows overlap.
- fusenet uses 27% to 33% less CPU per GB than its base, with the ranges apart at every connection count. Not profiled. A download-only job hashes nothing, so the changes on this path are the AVX-512 yEnc decoder, the 256 KiB chunks and the runtime's four threads.
- The base read 0.98 to 1.04 CPU s per GB here and 0.88 to 0.91 in the 10c58bd baseline with the same crates; why the two days differ was not found. Within this run the two builds are interleaved, so the gap between them holds.
- Peak RSS is about 10 MB on both builds, against 36.5 MB in the 10c58bd baseline: that was the harness's own peak, which its `wait4` reported. The level over the second half of a run is about 11 MB. It is the process tree sampled every 0.2 s, which now includes GNU time, which is why it reads above the exact peak (inferred).

### Memory

5 GB and 50 GB synthetic posts, 50 connections, unthrottled, `--download-only`, 5 runs each; load 0.60 at the start, 3.72 at the end. Peak RSS is fusenet's high-water mark through GNU time; the second-half level is the median of the 0.2 s samples over the second half of each run.

| Post | Peak RSS MB | Second-half level MB | Decoded MB/s | CPU s per GB | Cores |
|---|---|---|---|---|---|
| 5 GB | 24.5 (24.3 to 24.7) | 26.1 (25.8 to 26.3) | 2,611 (2,521 to 2,645) | 0.510 | 1.33 |
| 50 GB | 32.2 (31.7 to 32.5) | 32.6 (32.0 to 33.0) | 2,309 (2,297 to 2,382) | 0.551 | 1.27 |

The target holds with room to spare: the level is close to flat from the 5 GB post to the 50 GB one, and the worst run of 10 peaked at 32.5 MB. An article no longer has a buffer of its own: each connection decodes into one 256 KiB chunk, so memory does not grow with article size or pipeline depth. The 10c58bd baseline read 52.9 and 63.4 MB here through the harness's `wait4`, whose floor was the harness's peak; this section has no `fusenet-base`, so how much of the drop is the code is shown only by the comparison, where the base was interleaved. The rate, 2.3 to 2.6 GB/s, is set by the test server, which generates and encodes every article on request on 8 threads, while fusenet used 1.3 cores (inferred from the CPU split, not profiled).

### Component numbers

`cargo bench` of the workspace's `[[bench]]` targets, one run of each (criterion's own sampling); load 0.93 at the start, 1.42 at the end. Median and criterion's 95% confidence interval of the median; throughput at the median. The last column is the same benchmark in the [10c58bd baseline](#10c58bd-component-numbers), where it existed.

| Benchmark | Median | 95% CI | Throughput | At 10c58bd |
|---|---|---|---|---|
| yEnc decode with CRC, 700 KB article, AVX-512 | 50.0 µs | 49.99 to 50.02 µs | 14.8 GB/s | |
| same, AVX2 | 99.3 µs | 99.3 to 99.4 µs | 7.45 GB/s | 114 µs |
| same, SSSE3 | 107 µs | 106.5 to 106.6 µs | 6.94 GB/s | 122 µs |
| same, SSE2 | 416 µs | 415.9 to 416.3 µs | 1.78 GB/s | 494 µs |
| same, scalar | 643 µs | 642.9 to 646.0 µs | 1.15 GB/s | 790 µs |
| NNTP BODY + yEnc, 32 articles, 1 connection | 4.88 ms | 4.795 to 4.927 ms | 4.85 GB/s | 7.27 ms |
| same, 8 connections | 14.6 ms | 14.53 to 14.76 ms | 13.0 GB/s | 15.4 ms |
| NNTP BODY into `DiscardBody`, 1 connection | 16.1 ms | 15.74 to 16.33 ms | 1.47 GB/s | 17.1 ms |
| GF `mul_acc`, 256 KiB, GFNI | 4.03 µs | 4.030 to 4.034 µs | 65.0 GB/s | |
| same, AVX2 | 7.97 µs | 7.973 to 7.977 µs | 32.9 GB/s | 9.15 µs |
| same, SSSE3 | 16.2 µs | 16.17 to 16.18 µs | 16.2 GB/s | 18.6 µs |
| same, scalar | 75.5 µs | 75.51 to 75.56 µs | 3.47 GB/s | 84.7 µs |
| GF `mul_acc_many`, 32 sources of 16 KiB, GFNI | 4.57 µs | 4.567 to 4.573 µs | 115 GB/s | |
| same, AVX2 | 17.0 µs | 16.97 to 16.99 µs | 30.9 GB/s | |
| GF `mul_acc`, 64 MiB, GFNI | 3.62 ms | 3.613 to 3.626 ms | 18.5 GB/s | |
| same, AVX2 | 3.87 ms | 3.864 to 3.871 ms | 17.4 GB/s | 3.34 ms |
| PAR2 verify, one 64 MiB file, 1 MiB slices, through the page cache | 12.4 ms | 12.41 to 12.49 ms | 5.40 GB/s | 99.9 ms |
| same, from memory | 10.1 ms | 10.04 to 10.08 ms | 6.67 GB/s | 98.8 ms |
| PAR2 verify, 8 files of 64 MiB, in parallel, from memory | 5.15 ms | 5.066 to 5.197 ms | 13.0 GB/s | 17.7 ms |
| Slice checksums, 64 slices of 1 MiB, one thread, in lanes | 9.42 ms | 9.408 to 9.442 ms | 7.12 GB/s | |
| same, one slice at a time | 85.8 ms | 85.75 to 86.15 ms | 0.782 GB/s | |
| MD5, 64 MiB, one thread, the `md-5` crate | 81.6 ms | 81.58 to 81.62 ms | 0.822 GB/s | 93.7 ms |
| CRC32, 64 MiB, one thread | 1.21 ms | 1.199 to 1.221 ms | 55.3 GB/s | 1.28 ms |
| PAR2 scan, 64 recovery packets of 1 MiB | 8.33 ms | 8.318 to 8.343 ms | 8.06 GB/s | 97.9 ms |
| PAR2 plan + repair, 256 MiB, 13 of 256 slices | 83.4 ms | 82.68 to 84.71 ms | 3.22 GB/s | 56.9 ms |
| same, verify + plan + repair + verify | 107 ms | 103.5 to 108.5 ms | 2.52 GB/s | 197 ms |
| RAR 5.0 unpack, pages-64MiB | 12.2 ms | 12.17 to 12.34 ms | 5.49 GB/s | 12.7 ms |
| RAR 5.0 unpack, text | 468 µs | 465.7 to 468.7 µs | 0.641 GB/s | 507 µs |
| RAR 5.0 unpack, text-m1 | 528 µs | 526.1 to 530.5 µs | 0.568 GB/s | 591 µs |
| RAR 5.0 unpack, x86-e8e9 | 681 µs | 680.1 to 684.3 µs | 0.294 GB/s | 763 µs |
| RAR 5.0 unpack, audio-delta | 874 µs | 869.1 to 879.8 µs | 0.378 GB/s | 971 µs |
| RAR 5.0 unpack, solid-mixed | 3.77 ms | 3.759 to 3.783 ms | 1.07 GB/s | 4.27 ms |
| Engine download, 128 MiB over loopback, 1 connection | 39.2 ms | 37.58 to 40.30 ms | 3.42 GB/s | 46.6 ms |
| same, 4 connections | 21.6 ms | 21.35 to 21.72 ms | 6.22 GB/s | 24.9 ms |
| same, 16 connections | 25.1 ms | 24.65 to 25.81 ms | 5.36 GB/s | 30.8 ms |
| same, 50 connections | 29.3 ms | 28.85 to 29.47 ms | 4.59 GB/s | 38.2 ms |

`report` lists all 58, including the 16 KiB-chunk decode rows (within 6% of one chunk), the 16 KiB `mul_acc` rows and the other `mul_acc_many` shapes.

- **Read the last column with care.** The MD5 and CRC32 rows run the same crates as at 10c58bd (`Cargo.lock` is unchanged) and are 13% and 5% faster here. That run was on a 27 W charger with the battery discharging, so its clocks were likely lower (inferred). A change of less than about 15% in that column is not shown to come from the code.
- The GFNI kernel is twice the AVX2 one on one source (65.0 against 32.9 GB/s), and 3.7 times when it adds 32 sources into a tile held in registers (115 against 30.9 GB/s). From 64 MiB both are bound by memory and within 7% of each other.
- One file's verify runs at 94% of the lane MD5's rate on one thread (6.67 against 7.12 GB/s, from memory), so the hashing in lanes is its limiter.
- **PAR2 plan + repair of 13 slices is 47% slower than at 10c58bd** (83.4 against 56.9 ms). That bench called repair from outside the rayon pool, beside 24 pool threads, which the engine never does, and the code of `a8c3214` paid for it most. Run inside a pool, as the engine runs it, `a8c3214`'s code is not slower than 10c58bd's; see [Small repairs](#small-repairs-after-the-pass), which also makes small repairs a third faster. The whole repair of the missing post is 4.4 times faster.
- `DiscardBody` is slower than decoding (1.47 against 4.85 GB/s). It finds the end of the article one byte at a time in scalar code, where the yEnc sink finds it with SIMD, so this row measures that test helper, not the cost of the NNTP framing as the bench's doc comment says. Only tests and this bench use `DiscardBody`.
- The engine download peaks at 4 connections (6.22 GB/s) and falls by a quarter at 50 (4.59 GB/s). Not profiled; the server, the engine and the writes share 12 cores in one process.

## The performance pass (2026-12-03 to 12-04)

The goal was fusenet better than SABnzbd 4.5.4 and NZBGet 26.3 in every speed and resource metric of the comparison on the benchmark machine: wall time, CPU and peak memory on all four posts, with ranges apart. At the [10c58bd baseline](#history-main-at-10c58bd-2026-12-03) seven of the twelve cells failed: clean CPU and memory; missing wall time, CPU and memory; compressed memory; and large memory. The [final run](#against-the-goal) meets all twelve.

Workers took one area each (repair, hashing, verify, copies, memory, then margins), each on its own branch, merged into `perf-pass`. `git log --first-parent 51d36e7..a8c3214` lists the merges, and each perf commit's body gives its measurement. Every attempt, kept or reverted, is a row of the pass's `decisions.tsv`, with the A/B result files beside it. Both are kept outside the repository. Those A/B runs interleaved the branch with `51d36e7` or with the branch's base, usually 5 rounds, on a machine the workers shared at loads of 2 to 38. CPU and peak memory hold up under that load; wall times spread, so the per-change wall times below are weaker evidence than the final run.

### Repair: GFNI, many sources at once, a 6 MiB working set

At 10c58bd, 86% of the repair's samples were in the AVX2 GF kernel, while par2cmdline-turbo ran `vgf2p8affineqb` on 512-bit registers. Four commits changed that:

- `071aa48` multiplies with `gf2p8affineqb` on 512-bit vectors where the CPU has GFNI and AVX-512BW. Buffers are kept in a split layout (each 128-byte block as its 64 low bytes, then its 64 high bytes), so no shuffle runs per multiply. `mul_acc_many` adds up to 32 sources into a 512-byte tile of the destination held in registers, so a row is loaded and stored once per batch of 64 source slices, not once per slice. The solve runs in place, and a pass aims for 6 MiB of rows and batches so the rows stay in L3. The kernel adds 32 sources of 16 KiB at 80.7 GiB/s against AVX2's 13.2 (criterion, load 3). The repair example on a copy of the damaged 10 GB set went from 99.9 s and 1,134 CPU s to 22.0 s and 263 CPU s, and its peak RSS from 276 MB to 28 MB. Working-set sizes in 3 interleaved rounds: 6 MiB 212.5 CPU s, 16 MiB 263.4, 48 MiB 305.4.
- `6ef1413` hands sources to the GFNI kernel in place: 6% fewer instructions.
- `c95e16c` checks repaired files again in parallel.
- `f863491` gives the post-processing pool one thread per physical core, from Linux's CPU topology. On the missing post, 5 rounds: CPU 233 s (231 to 244) against 375 s (367 to 388), wall 24.3 s against 24.5 s (ranges overlap), peak RSS 77 MB against 88 MB.

The whole missing post at the repair merge, 5 rounds at load 13 to 25: 25.1 s (23.5 to 28.2) against 76.5 s (76.4 to 78.0) for `51d36e7`, 222 CPU s against 1,209, 80 MB against 338 MB. In the final run the repair stage fell from 60.1 s to 13.8 s.

### Hashing while writing: MD5 in SIMD lanes

At 10c58bd, MD5 was about half the clean post's CPU samples. One MD5 is a serial chain, so the change hashes many slices side by side, one per vector lane:

- `f8d0be6` sends slices to the pool eight at a time and runs their MD5s in SSE2 lanes. `b0fb377` adds 16 lanes with AVX2 and 32 with AVX-512, chosen at run time. Checksums of 64 slices of 1 MiB on one core: 0.70 GiB/s one at a time, 1.99 GiB/s in 8 lanes, 2.17 against 0.55 GiB/s in 32 lanes under load. The final criterion run gives 7.12 against 0.782 GB/s.
- `efdc77e` stops the writer from waiting on a file's last batch: under load that wait drained every connection's buffers. The clean post, 5 rounds at load 14 to 25: 15.2 CPU s (14.8 to 27.0) against 36.8 s (34.8 to 43.4) for `51d36e7`.
- `4e09684` builds the lanes' message words with an AVX-512 transpose of 16 blocks, which had taken as many samples as the compression: the batched checksums went from 16.57 ms to 12.64 ms, 24% less.
- `57d7e73` reads 8 KiB of each lane's slice at a time into one of two kept 256 KiB buffers. It had been 2.8 million `pread` calls of 3.75 KiB on the clean post, about a tenth of its CPU in system calls alone. Clean CPU 14.0 s (12.8 to 14.3) against 14.7 s (13.8 to 15.2), 5 interleaved single runs. One kept buffer per concurrent batch cost 1.5 MB of peak, hence the cap at two.

### Verify: holed files keep their hashes

- `5e70f68` keeps a file's slice hashes when articles are missing: the few slices with holes are hashed from the finished file, where a hole reads as zeros, as it will to verification. Before, one hole made verification read the whole file. On the missing post, verify fell from 1.88 s (1.86 to 1.89) to 0.85 s (0.68 to 1.46).
- `b3fb4af` makes verification read slices in lane batches at their offsets, through buffers under 128 KiB, and `50bd32e` scans the PAR2 files side by side: verify 0.49 s against 0.68 s, and the repair stage, which verifies the files it repaired, 59.9 s against 70.0 s at that base.
- `97d0d7f` hashes a PAR2 volume's recovery packets up to 32 at a time while it is scanned. The largest volume, 370 MB, had bound the stage at half a second. Verify 0.11 s (0.11 to 0.12) against 0.50 s (0.48 to 0.52).

The final run's verify stage on the missing post is 0.10 s, against 1.74 s for `51d36e7`. Every buffer on the pool stays under 128 KiB, or is kept rather than freed, because freeing one of 128 KiB or more raises glibc's mmap threshold, after which each thread's arena keeps the large buffers it frees.

### yEnc: AVX-512 decode

`879cac8` decodes with AVX-512 where the CPU has BW and VBMI2: the compares land in mask registers and `vpcompressb` packs a 64-byte block. It takes and refuses exactly the blocks the AVX2 kernel does, and the differential tests hold it to the scalar decoder. Criterion under load: 7.3 GiB/s against AVX2's 3.5 GiB/s; the final run gives 14.8 against 7.45 GB/s. On the 50 GB post, 4 interleaved pairs: user CPU 33.4 s to 19.8 s, and decode fell from about 40% of the samples to 21%; system CPU swung from 22 to 68 s with page-cache reclaim under other jobs, so the whole-job total was not resolved there. With the stored-entry change below, 5 rounds at load 6 to 12: clean CPU 36 s (35 to 37) to 33 s (33 to 34), large 38 s to 30 s (30 to 34).

### Stored entries: 256 KiB reads

`00a2259` copies a stored entry 256 KiB at a time straight from the volume into the output, with one seek per part. Each 64 KiB had cost a seek, a read and two copies. The rar crate alone extracting the 10 GB stored post, 5 interleaved runs at load 20 to 30: user CPU 0.49 s to 0.15 s, user plus system 3.34 s to 1.71 s, lower in every pair. In the clean job, `strace` counts 30,000 reads and no `lseek` calls, where there were 145,000 of each. The whole-job A/B at that load could not resolve it.

### Memory: articles stream to disk through a 256 KiB chunk

`2753d44`, on the windowed yEnc decoder of `ce95e00`, decodes each article off the socket into one 256 KiB chunk per connection. Each full chunk goes to the file's writer, which writes it and sends it back. The pool of 3 article buffers per connection (61 buffers of up to 1 MiB at 20 connections, 43 MB of the clean post's 65 MB peak in heaptrack) is gone. Against `73cbb72`, 5 rounds each: peak RSS 54 MB to 19 MB (clean), 86 MB to 50 MB (compressed), 39 MB to 21 MB (large). It cost CPU, a hand-off per 256 KiB instead of per article: clean 13 s to 15 s, large 29 s to 34 s. Wall times showed no measurable difference except large, 26.8 s to 27.1 s. Chunk shapes tried: 64 KiB times 2 and times 8, 128 KiB times 1 and times 2, 256 KiB times 1 and times 2, and 512 KiB. On an 8 GB post bound by the test server, one 256 KiB chunk cost the least CPU of the shapes with one 128 KiB, one 256 KiB, two 256 KiB or one 512 KiB chunk (5.34 CPU s against 5.38 to 5.86), and 64 KiB writes cost the writer about 20% more. Pieces end on 256 KiB boundaries of the file, so the page cache takes whole, aligned writes.

### Threads and RAR5 batches

- `5a0086a` runs the async runtime on at most four threads, not one per hardware thread (24 on the benchmark machine). Each idle thread had a stack and, once it allocated, a glibc arena. Clean peak RSS 18.1 MB (17.9 to 18.6) against 18.9 MB (18.0 to 19.1), compressed 49.7 MB against 50.1 MB, CPU and wall within noise; 5 interleaved single runs.
- `b3a236a` halves the RAR5 symbol batches. A batch held up to 8,192 commands and 32 KiB of literals, about 226 KiB, and a decoder keeps about seven. Compressed peak RSS 49.3 MB (49.1 to 49.9) against 50.0 MB (49.7 to 50.3).

These two, with the MD5 transpose and the 8 KiB lane reads, made the margins merge. Against `00826b8`, 5 rounds at load about 2: clean CPU 12.95 s (12.77 to 13.24) against 14.41 s (14.03 to 14.53), clean peak RSS 17.9 MB against 18.6 MB, compressed 48.7 MB against 50.1 MB.

### Small repairs (after the pass)

Branch `perf-small-repair` on `2db14ef`, after the criterion table above showed a 13-slice repair 47% slower than at 10c58bd. The repair bench now times three shapes on the same 256 MiB, and calls repair on a thread of its own pool, as the engine does (`9197efa`).

**The regression was mostly the bench.** It called repair from the main thread beside the global pool's 24 threads: 25 threads on 24 CPUs, so each serial step of a repair (opening, reading, writing) ran while idle workers spun on its CPU. The pass's repair runs about 1,200 rounds of the pool for this repair (24 passes, 44 solve stripes each), where 10c58bd's ran about 20, so it lost most. 13 of 256 slices, 3 interleaved runs: `2db14ef` 86.2 ms called from outside a pool and 53.0 ms inside a pool of 12 threads (the engine's on the benchmark machine); 10c58bd 55.9 ms outside and 58.5 ms inside a pool of 24 (its engine's then).

Phase timers then found three limits in small repairs, each fixed in its own commit:

- `1f4be02`: the solve ran stripes of 1 KiB of every row, a round of the pool each, sized for the 724 rows of the missing post: 1,056 rounds and 24 of 86 ms for 13 rows. A stripe now holds up to 512 KiB of all rows, at least 1 KiB of each, so 512 rows or more solve as before.
- `3d27f01`: one thread read every surviving slice, 256 MiB at 8 to 11 GB/s, 23 to 32 ms of a 13-slice repair. Readers now read at an offset through a shared handle (`ReadAt`), and the pool reads a batch's 64 slices side by side. Repair holds the readers of one batch's files, at most 64, where it held one; the engine's reader names itself when a read fails.
- `0fedef7`: with 13 rows on 12 threads, each batch's sum took two rounds of a whole row. Below twice as many rows as threads, rows are cut into 8 KiB pieces; with more, nothing changes.

criterion, inside a pool of the engine's size for each build (24 threads at 10c58bd, 12 after), median of 3 interleaved runs, the range in parentheses:

| Benchmark | 10c58bd | 2db14ef | `0fedef7` |
|---|---|---|---|
| plan + repair, 13 of 256 slices of 1 MiB | 58.5 ms (52.6 to 58.6) | 53.8 ms (50.8 to 54.7) | **38.3 ms** (36.7 to 39.6) |
| same, verify + plan + repair + verify | 195.8 ms (194.7 to 196.7) | 81.2 ms (80.9 to 82.9) | **64.9 ms** (64.7 to 65.9) |
| plan + repair, 13 of 4096 slices of 64 KiB | 42.1 ms (40.6 to 42.4) | 36.8 ms (35.3 to 37.6) | **24.3 ms** (23.8 to 24.5) |
| plan + repair, 64 of 1024 slices of 256 KiB | 126.8 ms (106.4 to 127.0) | 87.3 ms (81.0 to 91.5) | 89.1 ms (86.6 to 100.6) |

The large repair is unchanged: the missing post against `2db14ef`, 5 interleaved rounds at load 7.5 to 10.2, took 19.2 s (17.8 to 23.3) against 19.1 s (18.0 to 23.3), 179 CPU s against 178, and 28 MB peak against 28 MB, all outputs right. What limits a small repair now is the sum of each batch into the rows (each row's task pulls the batch from L3, about 270 GB/s across 12 threads against 74 GB/s on one) and the serial writes of each pass, 5 to 15 ms on ext4.

### Tried and reverted

- **An AVX-512 transpose before the lane MD5, first version.** No gain: the stalls were cache misses on the first load of each lane, not instructions. The later version, which loads each slice's block as one vector, was kept (`4e09684`).
- **Repair tiling and batch sizes.** Tiles of 8 rows by 32 sources: 202.9 and 203.8 CPU s against 201.9 untiled. Batches of 128 slices: 185.3 CPU s against 171.8 with 64; batches of 32: 194.2 against 181.0. Groups of 16 sources: 180.0 against 181.0, no gain. Working sets of 3 and 4 MiB: 201.9 and 207.9 CPU s against 171.8 at 6 MiB; 9 MiB: 176.4 against 179.0, no gain.
- **Mixing `vpshufb` tables with `gf2p8affineqb` in one tile**, in the hope that they issue on other pipes: 97.7 GiB/s with all four blocks affine, 70.9 with three, 64.2 with two.
- **A cheaper multiplication table for the non-GFNI fallback**, built by XOR of compile-time tables: the AVX2 repair took 102.7 s against 50.9 s.
- **Connections writing their own chunks**, with no hand-off to the writer: on a 4 GB writer-bound post, 8.79 CPU s against 2.90, the kernel spinning on the ext4 inode lock (`rwsem_spin_on_owner`, `osq_lock`). Writing inline under the writer's lock: 13.2 CPU s against 14.3 on the clean post, but 3.82 s against 3.19 s of wall time, because the lock hand-offs left the disk idle. A `try_lock` hybrid: no better.
- **Holding back new articles while the writers are behind**: no gain.
- **128 KiB chunks.** Peak RSS fell by 1.9 to 2.7 MB on every post (clean 15.8 MB against 17.7 MB), but the large post's CPU rose to 34.75 s (34.64 to 35.18) from 32.51 s (32.35 to 32.66). That post is bound by the test server, so each chunk costs a writer wake and a task wake.
- **NNTP read buffers of 32 KiB instead of 64 KiB**: 0.4 to 0.5 MB less peak RSS, and the large post's CPU rose to 39.1 s (38.8 to 39.1) from 38.3 s (37.9 to 38.6), with twice the `recv` calls.
- **Fat LTO with one codegen unit**: 0.75 MB less RSS on the clean post, and the compressed post 7.33 s against 6.96 s because RAR5 decode ran slower. One codegen unit alone: 16.1 CPU s against 14.1. Thin LTO: no gain.
- **Small repairs.** Splitting the input slices into the kernel's layout on the pool instead of the reading thread: the read took as long and the repair 7 ms longer. A batch's sum in tiles of every row over a range of columns, when there are fewer rows than threads: 166 against 164 us a batch of 13 rows. Tiles of 3 rows by 8 KiB: 80 to 91 against 97 to 152 us, too noisy to keep. Working sets of 12, 24 and 48 MiB for the 13-slice repair: 41.5, 50.8 and 60.8 ms against 40.0 ms at 6 MiB (2 runs each).
- **glibc settings** (`MALLOC_ARENA_MAX`, a fixed mmap threshold, no trimming) were tried from the environment only, to find where memory went. They led to the rule on pool buffers above and to the runtime's thread cap, and were not adopted.

### Verify and repair from a hard disk

PAR2 work normally reads what the download has just written, from the page cache. A resumed job, or a post larger than the memory, reads the disk. The 2.1 GB post here has 3,000 slices of 716,800 bytes, 300 of them lost, and the process had 1 GB of memory. The disk was a network block device that models one head (150 MB/s, 1 to 13 ms to seek, half a turn at 7,200 rpm, 32 requests to choose from). The counts do not depend on the machine's load:

| | verify: seeks | GB read | repair and check: seeks | GB read |
|---|---|---|---|---|
| `81b2d035` | 48,084 | 2.39 | 132,913 | 5.98 |
| with `readahead.rs` | 1,168 | 2.14 | 20,647 | 3.85 |

A check hashes up to 32 slices side by side, 8 KiB of each at a time, and a repair pass reads about 14 KiB of each slice, 49 times over. Each of those reads was a seek. Now a check asks for 1 MiB ahead of each place it reads, and a repair asks for as much of every slice as half of the memory the system can cache holds, and lets go of it before it asks for the next stretch. A post that fits in that memory is asked for once: 2,377 seeks for the same repair with 4 GB. The process's own memory did not change (20 and 23 MB at peak).

What that means for a post of 100 GB in 32,768 slices of 3.05 MB, at 8 ms a seek and 150 MB/s, by arithmetic and not measured: with 1,000 slices lost a pass handles 5.5 KB of each slice, so the repair took 555 passes of 32,768 seeks, 40 hours. With 16 GB to cache, it takes 13 stretches of 237 KB of each slice, 13 x 33,768 seeks and one read of the post: about 1 hour 10 minutes.

### Correctness fixes found on the way

Independent reviews of the streaming change, and the kill tests under load, found these. Each fix landed with a test that fails before it, and the A/B runs after each fix showed no CPU or memory change.

- **A rerun after a kill fetched a finished file again** (`cc2945d`, test `ad227df`). The writer moved a finished file out of `partial/` and only then reported it to the journal, so a kill in between, which under load included the first milliseconds of verify, left a file the journal did not know. Main already had it: 1 failure in 32 runs of the kill test, 3 in 64 on `perf-pass` under parallel load. The move is now in the journal before the partial name goes.
- **A wrong article could replace or zero bytes another article had committed** (`ef520db`, `603dd09`, `22d49e5`, `a12daee`, `d1a818b`). A server whose index points at another article's body sends a wrong article. Cut off halfway, its abort zeroed the right article's bytes, which came with streaming. Whole, it was written over them and rejected only when the file was finalized, which main already did. Without PAR2 both ended in a corrupt file and a successful job. Now the first article to commit bytes keeps them, and pieces that land on another article's bytes are held until their own commit. An abort zeroes only bytes that no article holds. The article the file's vote rejects is disowned, and the articles crowded over it are fetched again. A crowded article is not journaled, including while the job stops, and an article whose write failed is aborted like one that failed on the wire. A randomized checker drives the real writer through 2,000 seeded cases in the test suite; before the last fix, 866 articles in 20,000 cases landed whole over bytes that were not theirs, and none in 100,000 after.
- **A timer spin during a disk stall** (`dc62b5b`). The fix that stops time spent waiting for the writer from counting against an article's deadline (`17a9c33`) re-armed the deadline timer just ahead of the current time, so it fired over and over until the wait ended: 69 wake-ups for a one-second wait that began 20 ms before the deadline, now 6.
- Smaller ones: a tiny article whose last read also held the next answer failed as too long (`b805229`), and two test rigs raced the pool's hashing (`222d0d5`, `1c8d067`).

## History: main at 10c58bd, 2026-12-03

The baseline before the performance pass, kept as its tables. Raw results (`baseline-10c58bd.json`) are kept outside the repository. The criterion, pipeline, cpu and memory sections ran on a 27 W charger with the battery discharging (recorded as `760d5c1`); the comparison ran again on a 60 W charger (recorded as `306b5a2`). Both differ from `10c58bd` only in `bench/run.py`. fusenet's peak RSS here was read through the harness's own `wait4`, which reports at least the harness's peak, so it is an upper bound: most runs of the cpu section read 36.5 MB, and the large post's 114 MB was the harness, where fusenet itself peaked at 38 to 58 MB.

### 10c58bd: Performance targets

| Target | Measured here | Verdict |
|---|---|---|
| Saturate 1 Gbps (about 115 MB/s) with less than one core for network and decode | 0.098 to 0.101 cores (medians at 1, 20 and 50 connections) at 111.5 MB/s decoded; 0.878 to 0.910 CPU s per GB; 5 runs each, range 0.871 to 0.931 | Met, by a factor of ten. |
| yEnc SIMD decode within 25% of rapidyenc | AVX2 decode with CRC: 6.49 GB/s on one 700 KB article (criterion). rapidyenc is not in the suite | Not re-judged. fusenet had no AVX-512 decoder; SABnzbd's SABCTools uses AVX512VL+VBMI2 on this CPU. |
| PAR2 verify disk-bound on SSD | One 64 MiB file: 0.672 GB/s, 94% of one core's MD5 (0.716 GB/s). 8 files in parallel from memory: 3.79 GB/s. The SN850X reads about 7 GB/s | Not met as stated: one file is bound by MD5 on one core, 8 files by the cores. |
| PAR2 repair within 2x of par2cmdline-turbo, 10 GB set, 5% damage | Missing post, 724 of 13,962 slices lost: fusenet's whole job 66.2 s (66.0 to 67.8), its repair stage 60.0 s, against SABnzbd with turbo at 41.5 s (41.3 to 41.8) for the whole job; 5 runs each | Met at 1.6x by whole job, but fusenet lost to turbo, bound by its AVX2 GF kernel against turbo's GFNI one. |
| Resident memory flat, under 200 MB at 50 connections, whatever the NZB size | 50 GB post: peak 63.4 MB (62.1 to 86.9), 62.7 MB over the second half of the run; 5 GB post: 52.9 MB (51.2 to 54.2); 5 runs each | Met. |
| Unpack while the post downloads (M12) | Over loopback the download ends in 0.25 s (compressed) or 2.5 s (clean): 6.6 s and 0.8 s after the last article | Not re-judged on a paced link. |
| RAR decompression within 1.5x of unrar | criterion only; unrar is not in the suite | Not re-judged. |
| Startup to first byte under 2 s for a 100k-segment NZB | Not in the suite | Not re-judged. |

### 10c58bd: End-to-end comparison

20 connections, 5 interleaved runs after a warmup, all 60 outputs right by SHA-256. Run 2026-12-03 17:18 to 17:56 local time.

#### 10c58bd: 1. clean (10 GB stored RAR)

Load 2.0 to 7.1.

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **3.3** (3.2 to 3.4) | 0.8 (0.7 to 1.0) | 30 (30 to 31) | 63 (63 to 64) | 13,963 | download 2.44, verify 0.00, extract 0.42, unpacked while downloading |
| SABnzbd | 6.9 (6.6 to 8.4) | | **16** (16 to 16) | 387 (321 to 443) | 13,974 | download 3, post-processing 2 (Quick Check, Direct Unpack) |
| NZBGet | 12.7 (12.7 to 12.9) | | 115 (114 to 118) | **21** (20 to 21) | 13,963 | download 7, unpack 4 |

#### 10c58bd: 2. missing (5% of the RAR articles gone)

Load 8.2 to 14.6.

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | 66.2 (66.0 to 67.8) | 64.1 (63.8 to 65.7) | 1112 (1106 to 1146) | 337 (336 to 338) | 14,703 | download 2.24, verify 1.76, repair 59.99, extract 1.81 |
| SABnzbd | 41.5 (41.3 to 41.8) | | 474 (472 to 478) | 904 (866 to 1142) | 15,110 | download 3, post-processing 37 |
| NZBGet | **41.1** (40.0 to 41.8) | | **401** (392 to 402) | **48** (48 to 48) | 14,706 | download 6, par 28, repair 26, unpack 4 |

#### 10c58bd: 3. compressed (4 GB of text, RAR5 `-m3`)

Load 2.2 to 7.4.

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **6.8** (6.5 to 7.0) | 6.6 (6.3 to 6.7) | **16** (15 to 16) | 95 (94 to 96) | 1,529 | download 0.25, extract 6.52, unpacked while downloading |
| SABnzbd | 11.9 (11.9 to 11.9) | | 25 (25 to 26) | 650 (644 to 654) | 1,536 | download 0, post-processing 0 (Direct Unpack) |
| NZBGet | 13.2 (13.2 to 13.4) | | 36 (36 to 37) | **54** (53 to 54) | 1,529 | download 1, unpack 11 |

#### 10c58bd: 4. large (50 GB, ten 5 GB files, no archive)

Load 6.6 to 10.4.

| | total s | after the download s | CPU s | peak RSS MB | articles asked | stages (s) |
|---|---|---|---|---|---|---|
| fusenet | **23.5** (23.4 to 23.6) | 0.0 (0.0 to 0.0) | **32** (32 to 33) | 114 (114 to 115) | 69,760 | download 23.41 |
| SABnzbd | 26.0 (25.9 to 26.0) | | 35 (34 to 36) | 262 (243 to 402) | 69,760 | download 23, post-processing 0 |
| NZBGet | 41.8 (41.7 to 42.2) | | 250 (241 to 252) | **26** (26 to 26) | 69,760 | download 40 |

#### 10c58bd: Against the goal

The goal then: at least as fast as SABnzbd in total wall time on every scenario, with lower peak memory.

| Scenario | Wall time | Peak memory |
|---|---|---|
| clean | Met: 3.3 s against 6.9 s | Met: 63 MB against 387 MB |
| missing | Not met: 66.2 s against 41.5 s, bound by the AVX2 GF kernel against turbo's GFNI one | Met: 337 MB against 904 MB |
| compressed | Met: 6.8 s against 11.9 s | Met: 95 MB against 650 MB |
| large | Met: 23.5 s against 26.0 s, both near the test server's rate | Met: 114 MB against 262 MB |

### 10c58bd: Pipelining

One connection, 150 articles of 716,800 bytes, depths interleaved within each of 5 rounds; load 0.94 at the start, 0.19 at the end. MB/s, median of 5 runs and the range:

| RTT | depth 1 | depth 2 | depth 4 | depth 8 | depth 16 |
|---|---|---|---|---|---|
| 0 ms | 324 (295 to 357) | 383 (381 to 388) | 376 (369 to 384) | 368 (336 to 381) | 384 (377 to 385) |
| 20 ms | 29.6 (29.4 to 29.7) | 55.5 (54.9 to 55.9) | 104 (101 to 107) | 154 (152 to 165) | 212 (206 to 217) |
| 100 ms | 6.87 (6.86 to 6.87) | 13.5 (13.5 to 13.5) | 26.4 (26.0 to 26.6) | 48.9 (48.8 to 49.4) | 82.6 (81.6 to 94.3) |

### 10c58bd: CPU at line rate

A 6 GB synthetic post at `--rate 115MB/s`, `--download-only`, 5 interleaved runs each; load 0.19 at the start, 0.69 at the end.

| Connections | Decoded MB/s | CPU s per GB, median (range) | Cores, median (range) | Peak RSS MB |
|---|---|---|---|---|
| 1 | 111.5 | 0.910 (0.874 to 0.931) | 0.101 (0.097 to 0.104) | 36.5 (27.2 to 36.5) |
| 20 | 111.5 | 0.878 (0.871 to 0.922) | 0.098 (0.097 to 0.103) | 36.5 (34.9 to 36.5) |
| 50 | 111.5 | 0.893 (0.877 to 0.908) | 0.100 (0.098 to 0.101) | 36.5 (36.2 to 36.5) |

### 10c58bd: Memory

50 connections, unthrottled, `--download-only`, 5 runs each; load 0.69 at the start, 4.09 at the end.

| Post | Peak RSS MB | Second-half level MB | Decoded MB/s | CPU s per GB | Cores |
|---|---|---|---|---|---|
| 5 GB | 52.9 (51.2 to 54.2) | 52.7 (51.0 to 54.2) | 2,499 (2,453 to 2,509) | 0.578 | 1.42 |
| 50 GB | 63.4 (62.1 to 86.9) | 62.7 (61.0 to 85.5) | 2,272 (2,271 to 2,335) | 0.624 | 1.42 |

### 10c58bd: Component numbers

One criterion run of each; load 0.83 at the start, 2.24 at the end.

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

## History: Apple M4 Max, 2026-12-01 to 2026-12-02

The sections below are the measurements this document held before the 10c58bd baseline, kept as they were measured. They were taken on a shared Apple M4 Max with the harness as it was before `760d5c1`, which had separate `pipeline`, `cpu`, `build` and `compare` commands (the commands quoted below are those; `git show 10c58bd:bench/run.py` has that harness). Their links point within this history. Their numbers do not compare directly with the runs on the benchmark machine: different CPU, OS and SABnzbd (5.1.3 there, 4.5.4 on the benchmark machine).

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
