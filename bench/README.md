# bench

`run.py` is the benchmark suite. It builds fusenet and the test server, runs the criterion benches, times fusenet, and `fusenet serve` through its SABnzbd API, against SABnzbd and NZBGet on four posts served over loopback by `fusenet-testserver`, and measures the web server plan's budgets: the API under Sonarr's polls and searches against fake indexers, the idle server, and the binary's size. It uses the Python standard library only.

```sh
python3 -I bench/run.py suite
```

[`docs/benchmarks.md`](../docs/benchmarks.md) says what the suite needs, what each section runs, how to run part of it or compare two builds, and holds the results. Run it from the repository root. Large files go under `~/fusenet-bench/`, never into the repository.

`pages.py` compares two builds of `fusenet serve` with a large library in the store: 50,000 rows of history, 500 waiting jobs, 300 shows of 50 episodes, 1,000 movies, 200,000 releases and a week of notifications. It measures the start and the migration, every page and poll over HTTP, each page in Chrome as a phone at a quarter of the CPU (`--mbits 10 --ms 100` gives it a connection too), and what the server costs with nobody there and with open pages. It is Linux only, and stops when a page's script fails, since a page that does nothing is the fastest.

The harness chooses loopback ports for each comparison and checks the PID and address in each server’s `fusenet.lock` before using it. Both builds must record their listener there. Each build supplies its own calendar link and Home poll parameters. The comparison skips a poll when only one build advertises it and stops on an authorization error or a History page that ignores the filter. Older results labeled `/history?q=Harbor` measured the unfiltered page. Use `/history?search=Harbor` for Find. Run `python3 -I bench/test_pages.py` after the release builds below to check the calendar requests against two fresh stores.

```sh
cargo build --release -p fusenet-cli
cargo build --release -p fusenet-testserver --example serve --example serve-indexer
python3 -I bench/pages.py --base OLD/fusenet --new target/release/fusenet \
  --examples target/release/examples --scratch ~/fusenet-bench/pages
```

Use a dedicated scratch directory for both tools. `pages.py` replaces the `base` and `new` benchmark stores unless you pass `--reuse`. Put any results you want to keep elsewhere before the next run. Both tools create temporary directories for the test servers, and the cross-disk copy uses a temporary directory inside `--other`. Give each build in `busy.py` a distinct, single directory name like `old` or `new`. The first build seeds the library. Adding a build copies the first store and leaves earlier stores in place.

To measure bulk edits, run `pages.py priority pause` with the same options and
a fresh scratch directory. You can select either part alone. The whole queue
stays paused. After a warm-up, `priority` alternates the 500 jobs between High
and Normal. The `pause` part sets and clears each job’s own pause flag, starting
with a pause for the warm-up. The harness times the authenticated HTTP request
through its response and records the server process’s CPU time. It checks the
notice and reads back the complete queue outside the timer. Every selected
field must change and all IDs must stay in order. Both parts require at least
five rounds and refuse `--reuse`.

`busy.py` measures what the library costs a download and what the work costs a page, on the same stores and with as many builds as you name: the posts of `run.py` through each build with Home open, the pages while a post downloads and repairs, unpacks, a film is copied to another file system, 20 searches run or five phones have Home open, and the server at rest in windows of a minute.

```sh
python3 -I bench/busy.py --build OLD=OLD/fusenet --build NEW=target/release/fusenet \
  --examples target/release/examples --scratch ~/fusenet-bench/busy --other /a/folder/on/another/disk
```

## Peak memory of an offline backup check

Use two release binaries that both support `backup verify`. On Linux with GNU time,
run the following from the repository root.

```sh
python3 -I bench/backup.py --base OLD/fusenet --new NEW/fusenet \
  --scratch ~/fusenet-bench/check --mib 64 --rounds 7
```

The harness makes a private backup through the API with a single padded NZB.
It stops the server, warms both binaries, alternates whole CLI invocations and
reports maximum resident memory in KiB per invocation. It checks that both
versions reject a change to the last byte. Repeat with `--mib 8` to distinguish
a fixed cost from growth with file size. Use `--profile` for a separate
`strace` summary before the measured runs. Input generation, upload, XML parsing
and backup creation happen outside the measurement.

## Sustained uptime and restore drills

Build the release CLI and the test server's `serve` example as above. For a smoke test,
run `python3 -I bench/uptime.py --scratch ~/fusenet-bench/uptime`. For 96 downloads
five minutes apart, including a restore every half hour, run

```sh
python3 -I bench/uptime.py --scratch ~/fusenet-bench/uptime \
  --cycles 96 --interval 300 --restore-every 6 --verify-backup > uptime.jsonl
```

The primary server stays up. Each cycle checks its health and queue, adds a fresh NZB,
downloads from a local news server and compares the resulting file with the generated
source. A drill takes a backup while the queue is paused, copies it to a fresh home
and starts a second server with its own port, work directory and output. The drill
relocates the test job's saved output path in the disposable database. The second
server must accept the original key and finish that exact job with the right bytes.
With `--verify-backup`, the same binary checks the copied settings, database and queued
NZB before the drill changes any paths. Omit the flag on older binaries.
No live configuration, indexer or external news server is needed.

Each JSON line records the primary PID, resident memory (MiB), CPU time (cumulative
milliseconds), threads, file descriptors, sockets, read calls, bytes written and
database and WAL sizes. Compare like phases, allow for SQLite checkpoints, and use
the interval from one completion to the next cycle's start to inspect idle CPU.
An exit code of zero and a final `finish` record mean every check passed. The run
uses a new private temporary directory under the scratch path and removes it on exit.
