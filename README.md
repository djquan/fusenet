# fusenet

fusenet is a usenet downloader written in Rust. Give it an NZB file and your news server's login, and it downloads the post, checks it against the post's PAR2 data, repairs what is damaged and unpacks the RAR archives. It needs no `par2`, `unrar` or other external tool: PAR2 repair and RAR extraction are built in.

## Status

fusenet is at version 0.1.0.

- **Usable today:** the `fusenet` command line (`download`, `inspect` and `config check`). Each feature below has an end-to-end test that runs the real binary against a real NNTP test server.
- **Being built:** `fusenet serve`, one process that downloads like SABnzbd, searches indexers like Prowlarr, and speaks both APIs, so that Sonarr and Radarr can use it. It runs today, without its web UI. A first run makes the config file and its keys, `/setup` and a login set the password, and `fusenet auth` manages both. It takes jobs by upload, by link and from a watched folder, queues them by priority and category, and runs them through the engine, with a pause, a speed limit and `no_dupes`. It lists your Newznab indexers, serves their feeds and one merged feed, and grabs a release as a job. Sonarr, Radarr, Lidarr, Prowlarr and NZBHydra2 use it as a download client, and dashboards such as Home Assistant and Homepage use the SABnzbd and Prowlarr reads, `set_config` and `/metrics` of the second tier. The web UI is in progress. [`docs/web-server/plan.md`](docs/web-server/plan.md) is its build plan, and [`crates/fusenet-server/README.md`](crates/fusenet-server/README.md) says what exists.
- **Platforms:** CI builds and tests on Linux only. The benchmarks ran on Linux and macOS.
- **Releases:** none yet. Build from source.

## What it does

Each link goes to the feature's page in the verification map, which says exactly what is tested and how.

- Downloads from one or more servers over plain TCP or implicit TLS, with a custom CA file per server if you need one ([TLS](.claude/skills/verify/features/tls.md)).
- Asks a fill server, by `priority`, for the articles the primary server lacks, and gives up a server that refuses the login ([failover](.claude/skills/verify/features/failover.md)).
- Keeps several `BODY` requests in flight per connection when you set `pipeline_depth`, which helps on a distant server ([pipelining](.claude/skills/verify/features/pipeline.md)).
- Verifies every file against the PAR2 set while it downloads, then fetches only as many recovery blocks as the damage needs and repairs it ([repair](.claude/skills/verify/features/repair.md)). A post that cannot be repaired fails early, with a message that says how many blocks are short ([unrepairable](.claude/skills/verify/features/unrepairable.md)).
- Gives obfuscated files their real names from the PAR2 data ([rename](.claude/skills/verify/features/rename.md)).
- Unpacks RAR5 and RAR4 sets: stored and compressed, solid, multi-volume ([extract](.claude/skills/verify/features/extract.md)). Unpacks password-protected RAR5 sets, with the password from `--password`, the NZB's `password` meta, or `{{password}}` in the NZB's file name ([passwords](.claude/skills/verify/features/password.md)).
- Starts unpacking a RAR set while its last volumes are still arriving, and uses the result only if nothing about the volumes is in doubt ([unpack while downloading](.claude/skills/verify/features/direct-unpack.md)).
- Resumes an interrupted or failed job when you run the same command again, without fetching what it already has ([resume](.claude/skills/verify/features/resume.md), [interrupt](.claude/skills/verify/features/interrupt.md)).
- Limits the download speed ([rate limit](.claude/skills/verify/features/rate-limit.md)).
- Refuses a job before it starts when the disk does not have room for it.
- Prints one JSON event per line with `--json`, and exits with a code that says why a job failed ([JSON events and exit codes](.claude/skills/verify/features/json-and-exit-codes.md)). The codes are listed in [`crates/fusenet-cli/README.md`](crates/fusenet-cli/README.md#exit-codes).

## What it does not do

- It does not unpack 7z or zip archives. It puts them in the output as they were posted and prints a warning ([passthrough](.claude/skills/verify/features/passthrough.md)).
- It does not unpack an archive found inside an archive.
- It does not unpack RAR 4 encrypted archives, archives made with the RAR 1.5 and 2.0 methods, or archives that hold symbolic or hard links. Such a job exits 6; run it again with `--no-unpack` to get the archive as it was posted.
- It does not use STARTTLS. TLS is implicit, on port 563 by default.
- It has no command to pause or cancel a running job. The `fusenet` library crate can do both.

## Build and install

You need Rust 1.100 or later. `rust-toolchain.toml` pins 1.100.1. From the root of a clone, `rustup toolchain install` installs it, and this installs `fusenet`:

```sh
cargo install --locked --path crates/fusenet-cli
```

This puts the `fusenet` binary in `~/.cargo/bin`. To build without installing, run `cargo build --release -p fusenet-cli`. The binary is then `target/release/fusenet`.

## Quick start

1. Write the config file at `~/.config/fusenet/config.toml` (or `$XDG_CONFIG_HOME/fusenet/config.toml`):

   ```toml
   # Where jobs in progress live. This is the default.
   work_dir = "~/.local/state/fusenet/work"
   # Optional. --rate on the command line overrides it.
   rate_limit = "50MB/s"

   [[server]]
   host = "news.example.com"
   # port defaults to 563 with TLS and 119 without; tls defaults to true.
   username = "me"
   # Read the password from this environment variable. Or write password = "..." and chmod 600 the file.
   password_env = "FUSENET_PASSWORD"
   connections = 20

   # A fill server: asked only for articles the priority-0 servers lack.
   [[server]]
   host = "fill.example.net"
   priority = 1
   username = "me"
   password_env = "FILL_PASSWORD"
   connections = 4
   ```

   [`crates/fusenet-cli/README.md`](crates/fusenet-cli/README.md#config-file) lists every key.

2. Check that each server answers and accepts the login:

   ```sh
   fusenet config check
   ```

   ```text
   server 1 news.example.com:563: ok (41 ms)
   server 2 fill.example.net:563: ok (63 ms)
   ```

3. See what an NZB holds:

   ```sh
   fusenet inspect post.nzb
   ```

4. Download it into `~/Downloads/<name of the post>/`:

   ```sh
   fusenet download post.nzb -o ~/Downloads
   ```

   ```text
   unpacking archive.part01.rar while it downloads
   downloaded; verifying
   unpacking
   Finished 2 files (385.4 KiB) in 0.0 s (25.5 MiB/s) to /home/me/Downloads/post
   Unpacked 2 files (385.4 KiB), 0.0 s of it after the download
   Left 3 PAR2 recovery volumes (7 blocks) on the server; nothing needed them
   ```

   fusenet never overwrites: if the output directory for the post is not empty, the job exits 2. Press Ctrl-C to stop a job, then run the same command again to resume it.

Useful flags of `fusenet download`:

| Flag | Effect |
| --- | --- |
| `--password PW` | The archive password. The NZB's own passwords are tried after it |
| `--no-unpack` | Verify and repair, but leave the archives packed |
| `--download-only` | Fetch every file, recovery volumes included, and do nothing else |
| `--keep` | Keep the PAR2 files and the archive volumes in the output |
| `--rate 10MiB/s` | Limit the download speed |
| `--json` | Print one JSON event per line on stdout instead of a progress bar |

`fusenet download --help` prints them all.

### Try it without a news server

The repository's test server serves any files as a usenet post and writes the NZB for them. In one terminal, start it:

```sh
mkdir -p /tmp/fusenet-try
cargo run -p fusenet-testserver --example serve -- --synthetic demo.bin:5000000 --nzb /tmp/fusenet-try/demo.nzb
```

It prints `listening 127.0.0.1:<port>`. In another terminal, write `/tmp/fusenet-try/config.toml` with that port:

```toml
work_dir = "/tmp/fusenet-try/work"

[[server]]
host = "127.0.0.1"
port = 35089
tls = false
connections = 4
```

Then download the post:

```sh
fusenet download --config /tmp/fusenet-try/config.toml -o /tmp/fusenet-try/out /tmp/fusenet-try/demo.nzb
```

The file lands in `/tmp/fusenet-try/out/demo/demo.bin`. `cargo run -p fusenet-testserver --example serve` with no arguments lists the server's options, such as `--dir` to serve real files and `--missing` to make an article disappear.

## Performance

On a Framework 13 laptop (AMD Ryzen AI 9 HX 370, NVMe, Ubuntu 26.04), fusenet finished each of four test posts faster than SABnzbd 4.5.4 and NZBGet 26.3, with less CPU time and less peak memory. Each figure is the median of 5 runs, with 20 connections:

| Post | fusenet | SABnzbd | NZBGet |
| --- | --- | --- | --- |
| 10 GB stored RAR | 3.0 s, 18 MB | 6.9 s, 272 MB | 12.7 s, 20 MB |
| The same with 5% of the articles missing | 17.9 s, 28 MB | 41.2 s, 845 MB | 40.8 s, 47 MB |
| 4 GB of text in compressed RAR5 | 6.6 s, 49 MB | 11.9 s, 650 MB | 13.2 s, 53 MB |
| 50 GB, ten files, no archive | 23.5 s, 21 MB | 26.0 s, 258 MB | 41.4 s, 26 MB |

These runs used loopback to `fusenet-testserver` on the same machine. Loopback has no latency, no loss and no provider limits, so the numbers compare the downloaders' own costs (decoding, verifying, repairing, unpacking, memory), not how they do on a real connection. [`docs/benchmarks.md`](docs/benchmarks.md) has the method, the ranges, the CPU times and the command that reproduces them.

## Crates

| Crate | What it is |
| --- | --- |
| [`fusenet`](crates/fusenet/README.md) | The engine: queue, download, verify, repair, unpack, resume. Applications depend on this crate |
| [`fusenet-cli`](crates/fusenet-cli/README.md) | The `fusenet` command |
| [`fusenet-server`](crates/fusenet-server/README.md) | `fusenet serve`: the SABnzbd and Prowlarr APIs, the queue, the indexer client. Not published |
| [`fusenet-config`](crates/fusenet-config/README.md) | The settings file that `download` and `serve` share |
| [`fusenet-newznab`](crates/fusenet-newznab/README.md) | Newznab requests, capabilities and feeds as values, with no IO |
| [`fusenet-nzb`](crates/fusenet-nzb/README.md) | NZB parser |
| [`fusenet-nntp`](crates/fusenet-nntp/README.md) | Async NNTP client |
| [`fusenet-yenc`](crates/fusenet-yenc/README.md) | yEnc decoder with SIMD kernels, and an encoder |
| [`fusenet-par2`](crates/fusenet-par2/README.md) | PAR2 verify, rename by hash and repair |
| [`fusenet-rar`](crates/fusenet-rar/README.md) | RAR4 and RAR5 reader and decompressor |
| [`fusenet-testserver`](crates/fusenet-testserver/README.md) | NNTP server with fault injection, for tests and benchmarks |

## Documentation

- [`CONTRIBUTING.md`](CONTRIBUTING.md): how to contribute.
- [`SECURITY.md`](SECURITY.md): how to report a vulnerability privately.
- [`AGENTS.md`](AGENTS.md): how to work in this repository (layout, rules, tests, commits).
- [`docs/benchmarks.md`](docs/benchmarks.md): benchmark method and results.
- [`docs/web-server/plan.md`](docs/web-server/plan.md): the plan for `fusenet serve`.
- [`fixtures/README.md`](fixtures/README.md): where every test fixture comes from.
- [`fuzz/README.md`](fuzz/README.md): the fuzz targets.

## License

fusenet is licensed under the [MIT license](LICENSE).

`fusenet-rar` also holds code derived from libarchive's RAR readers, which is under the BSD-2-Clause license ([`crates/fusenet-rar/LICENSE-libarchive`](crates/fusenet-rar/LICENSE-libarchive)). That crate's license is `MIT AND BSD-2-Clause`. A binary that includes it, such as `fusenet`, must reproduce that notice when you redistribute it.
