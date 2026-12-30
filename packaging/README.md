# Packaging `fusenet serve`

Three ways to run the server, and the tests that run each. The text for a user is in the root [README](../README.md#running-fusenet-serve); this file says what is in the files and what was shown to work.

| Path | What it is |
| --- | --- |
| [`Dockerfile`](../Dockerfile), [`.dockerignore`](../.dockerignore) | A multi-stage build: the pinned toolchain compiles a release `fusenet`, and the image is distroless `cc-debian12` plus that binary and the [archive tools](#archive-tools) |
| [`systemd/fusenet.service`](systemd/fusenet.service), [`systemd/sysusers.conf`](systemd/sysusers.conf) | A hardened unit and the user it runs as |
| [`systemd/test-unit.sh`](systemd/test-unit.sh) | Runs the unit's settings on a real post, as root |
| [`compose.yaml`](compose.yaml) | A sample Docker Compose file for the same image |
| [`test-image.sh`](test-image.sh) | Builds the image and runs it four ways |
| [`test-compose.sh`](test-compose.sh) | Brings `compose.yaml` up and checks it |

## The image

```text
rust:1.100.1-bookworm  ──cargo build --release -p fusenet-cli──►  /usr/local/bin/fusenet (stripped)
gcr.io/distroless/cc-debian12:nonroot  +  archive tools  +  that binary  +  /config owned by 65532
```

- **Size.** The image test checks that the built image is under 100 MB.
- **What is in it.** glibc, libgcc, the CA bundle (`/etc/ssl/certs/ca-certificates.crt`, which `rustls-platform-verifier` reads, for HTTPS indexers and for TLS news servers that have no `ca_file`), the user `nonroot` (65532), `fusenet`, the [archive tools](#archive-tools), and `LICENSE` and `THIRD-PARTY-NOTICES` in `/usr/share/doc/fusenet`. No shell, no `curl`, no package manager.
- **Time zones.** The base image supplies `/usr/share/zoneinfo` for [local schedules](../docs/library-and-automation.md#schedule-downloads-and-backups). Refresh the base image when time zone rules change.
- **How it starts.** `ENTRYPOINT ["fusenet"]`, `CMD ["serve"]`, `FUSENET_CONFIG=/config/config.toml`, `VOLUME /config`, `EXPOSE 7272`, `USER 65532:65532`. With no config file, the first run makes `/config/config.toml`, its keys and the default categories, and listens on `0.0.0.0:7272`. Arguments after the image name go to `fusenet`, so `docker run fusenet serve --listen 127.0.0.1:9000` and `docker run fusenet auth rotate-key` work. The image has no shell to set a umask, so Docker's 022 applies unless the command passes one: `serve --umask 002` makes finished downloads group-writable, as Unraid's `nobody:users` shares need.
- **Health check.** `HEALTHCHECK CMD ["fusenet", "health"]` every 30 s. With no shell there is nothing to run `curl` in, so `fusenet health` reads the config file, asks the server for `/ping`, and for a server with its own certificate trusts that certificate. It exits 0 only on a 200.
- **Build arguments.** `RUST_VERSION` (default 1.100.1, which `test-image.sh` checks against `rust-toolchain.toml`) and `CARGO_BUILD_JOBS`. The build does not use BuildKit, so it works with the classic builder and with `buildx`. It takes 2 min 26 s from nothing on four pinned cores of the Framework 13 (`docker build --no-cache --cpuset-cpus 0-3 --build-arg CARGO_BUILD_JOBS=4 .`, with other builds running on the machine), plus the first pull of the 2.2 GB Rust image.
- **Files and users.** `/config` is owned by 65532 and mode 0755, because `COPY` makes its destination directory with that mode whatever the source's. Everything the server writes inside it is 0600, and its directories 0700 (`logs/`, `nzb/`). A bind mount takes the host folder's owner and mode instead, so run the container as that owner (`--user "$(id -u):$(id -g)"`) or `chown` the folder to 65532.
- **Open files.** Docker 29 starts a container with a soft limit of 1,024 files. `--ulimit nofile=65536:65536` removes the server's warning about it (`compose.yaml` sets it).
- **Stopping.** `docker stop` sends SIGTERM. The server stops listening (requests in flight get up to 3 s), stops dispatching, gives the engine 8 s and the followers 5 s, writes the clean-exit flag and exits 0. That is about 16 s in the worst case and under a second when idle, so `--stop-timeout 30` (Compose `stop_grace_period: 30s`) keeps Docker's 10 s from killing a stop that has not finished. A kill is a crash by the plan's rules and loses nothing.
- **Restarting.** The SABnzbd API's `restart` and `restart_repair` end the process with exit code 75, and `shutdown` with 0; the server never starts itself. `--restart on-failure` (Compose `restart: on-failure`) starts the container again after 75 and leaves it down after 0. `unless-stopped` and `always` restart on every exit, so `shutdown` is a restart too. The README and `compose.yaml` use `on-failure`. The Docker side was not run here (there is no Docker on this machine); the exit codes and the systemd side are what `serve_process.rs` and `systemd/test-unit.sh` show.

### Archive tools

The image ships Debian Bookworm’s standalone `7zz` as `/usr/bin/7z`, plus `/usr/bin/prlimit`, libsmartcols and libstdc++. With `unpack_archives = true` in `[downloads]`, the image can unpack ZIP and 7z files, including nested and encrypted files. Debian leaves the RAR codec out of this build. For encrypted RAR 4 or a RAR inside another archive, run fusenet with a [RAR-capable decoder](../crates/fusenet-cli/README.md#extended-unpacking). The native reader still handles ordinary top-level RAR sets, including encrypted RAR 5.

The build installs packages from Debian’s signed repositories. The image keeps their copyright notices in `/usr/share/doc/fusenet/archive/<package>/copyright`, the licence texts in `/usr/share/common-licenses` and source package names and versions in `/usr/share/doc/archive-sources`. Matching sources are available from [Debian’s snapshot archive](https://snapshot.debian.org/). Rebuild the archive stage without the Docker cache to pick up security updates.

The image test runs the decoder as the image user with a read-only filesystem and no network. It feeds the password on standard input and checks the output against the encrypted fixture’s SHA-256.

### Media inspection

The `media-probe` build stage compiles ffprobe from Debian’s signed FFmpeg source package with automatic dependencies, networking, and every protocol except `pipe` disabled. The binary runs as the same non-root user as the server. The image test checks the protocol list and reads the PQ transfer function and track languages from a real Matroska fixture over standard input.

The image carries the FFmpeg copyright notice, LGPL 2.1 licence and Debian source package version in `/usr/share/doc/ffmpeg/`. Find the matching source at [Debian’s FFmpeg snapshot archive](https://snapshot.debian.org/package/ffmpeg/). The [Dockerfile](../Dockerfile) records the build options. Rebuild without the Docker cache to pick up Debian security updates.

### What `test-image.sh` shows

`packaging/test-image.sh [--no-build] [--offline]` needs Docker, `cargo` (it builds `fusenet-testserver`'s `serve` and `serve-indexer` examples on the host), `curl`, `jq` and `tar`. On the Framework 13 it takes 3 to 5 minutes with a build (130 s on a quiet machine, 263 s while other builds ran, then about 100 s of checks) and about 100 s with `--no-build`. It prints one `PASS` or `FAIL` line for each check and ends with `RESULT: pass`.

| Run | Set up | What it shows |
| --- | --- | --- |
| A, first run | A named volume, no config file, a published port | The container turns healthy by the image's own `HEALTHCHECK`; it runs as 65532; it made `/config/config.toml` (mode 0600, owned by 65532) with the three keys, and printed a setup token and a first-run line; `/ping` answers and `/` goes to `/setup`; `docker exec` runs `fusenet health` by hand; the image holds over 100 public roots, and `LICENSE` and `THIRD-PARTY-NOTICES` in `/usr/share/doc/fusenet`; `docker stop` ends it with exit 0 and a `stopped` line; after `docker start` the volume still holds the config, and it was made once |
| B, TLS NNTP and an HTTPS indexer | The host network, the caller's user, a config that names a news server (`fusenet-testserver serve --tls`, with its CA as `ca_file`) and an indexer (`serve-indexer --tls`, whose CA reaches the container through `SSL_CERT_FILE`) | A search through the HTTPS indexer returns its 3 releases; the grab of one fetches its NZB over HTTPS and the articles over TLS NNTP with a login; the job completes and the file has the SHA-256 the news server was made from; the indexer's and the news server's own logs show the requests |
| C, public HTTPS | The same image, no `SSL_CERT_FILE`, two indexers | `https://example.com` is answered and its certificate verified by the image's own CA bundle (the server says `No such item`, the 404, not `The indexer is not answering`, which is what a certificate it cannot verify earns). The control: the fake indexer, signed by a CA the image does not hold, is `not answering`. Skipped by `--offline` |
| D, built-in HTTPS | `tls_cert_file` and `tls_key_file` from `fixtures/web/tls` | The container turns healthy, so `fusenet health` reached the server through its certificate; `curl` trusting only the fixture CA gets `/ping` over HTTPS; a cleartext request gets no HTTP answer; the log says it serves HTTPS |

### Why there is no CI job

`.github/workflows/ci.yml` runs on every push and every pull request, and each of its jobs takes a few minutes. This one would not: the image build is 2.5 min on four fast cores here and would be longer on a runner's four slower ones (**inferred**, not measured there), with the pull of the Rust image, the build of the test servers and the four runs after it. The tests it adds beyond `cargo test` (the image's `HEALTHCHECK`, the CA bundle, a non-root volume, the stop) change only when the Dockerfile does. Run it by hand when the Dockerfile or `fusenet health` changes. A job that runs only for a change to `Dockerfile`, `packaging/**` or `crates/fusenet-cli/src/health.rs` is the way to add it if the operator wants one.

## Compose

[`compose.yaml`](compose.yaml) is a sample Compose file for the image, the one ready-made way to run the container. `build: ..` builds the image from the repository's Dockerfile, `image: ${FUSENET_IMAGE:-fusenet}` names it, and `FUSENET_DOWNLOADS` (default `/srv/downloads`) is the host folder bound to `/downloads`. It sets `restart: on-failure`, `stop_grace_period: 30s`, the `nofile` limit of 65,536, port 7272 and a named volume for `/config`. The malloc variables come from the image ([Memory](#memory)).

- **A category folder outside `/downloads`.** A category set to a full path such as `/media/books` is written by the container, so mount that folder at the same path with one more line under `volumes:`, and give it to the container's user as above. fusenet refuses a path that is not in the container or that it cannot write to. The systemd unit needs the same folder in `ReadWritePaths=`.
- **Users.** The image runs as 65532. A bind-mounted downloads folder needs `chown -R 65532:65532`, or `user: "UID:GID"` on the service with the folder's owner, so that other programs on the host can import what fusenet finishes.
- **No console.** The image has no shell. `docker compose exec fusenet fusenet auth set-password` runs a command with no shell, with the password on standard input.

`test-compose.sh [--no-build]` runs the file as it is written: `docker compose build` from it (or `--no-build` to use `$FUSENET_IMAGE`, default `fusenet-compose-test`), `up -d --wait` against a temporary downloads folder under a project name of its own, then checks that the service reports healthy, the log has the setup token and the first-run line, `/ping` answers on the published port 7272, the compose file's `ulimit`, restart policy and stop timeout reach the container (`docker inspect`), and the open-file warning is absent. It ends with `docker compose down -v` and removes the folder and, with a build, the image. It needs port 7272 free on the host.

## systemd

[`systemd/fusenet.service`](systemd/fusenet.service) runs `fusenet serve --config /var/lib/fusenet/config.toml` as the user `fusenet` (made by `sysusers.conf`). `StateDirectory=fusenet` creates `/var/lib/fusenet` (mode 0700, owned by that user), which is also the data directory, so the config writer can replace `config.toml` under `ProtectSystem=strict`.

| Setting | Why |
| --- | --- |
| `LimitNOFILE=65536` | The server keeps up to 256 connections and a job's articles open, and warns below 4,096 |
| `Restart=on-failure`, `RestartSec=5` | The SABnzbd API's `restart` and `restart_repair` exit 75, which `on-failure` starts again; `shutdown` exits 0 and stays down. `SuccessExitStatus` and `RestartPreventExitStatus` must not name 75 |
| `TimeoutStopSec=30` | A stop is graceful and takes at most about 16 s: 3 s for requests in flight, 8 s for the engine, 5 s for the followers |
| `ExecReload=/bin/kill -HUP $MAINPID` | `systemctl reload` reads the config file again, as SIGHUP does |
| `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp`, `PrivateDevices` | The server writes only to its state directory and its downloads folders |
| `ReadWritePaths=-/srv/downloads` | Where a download may be written. The `-` lets the unit start when the folder does not exist. Edit it, or set it in a drop-in |
| `NoNewPrivileges`, `CapabilityBoundingSet=`, `RestrictSUIDSGID`, `LockPersonality`, `RestrictRealtime`, `RestrictNamespaces`, `RemoveIPC`, `SystemCallArchitectures=native` | Nothing the server does needs them |
| `ProtectKernel*`, `ProtectControlGroups`, `ProtectClock`, `ProtectHostname` | The server reads `/proc/sys/kernel/hostname` and `boot_id`, which `ProtectKernelTunables` leaves readable |
| `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX` | `AF_UNIX` is for the system resolver |
| `SystemCallFilter=@system-service`, `SystemCallErrorNumber=EPERM` | The standard set for a service |

Left out on purpose: `MemoryDenyWriteExecute` and a narrower `SystemCallFilter`, because the post-processing scripts of a later milestone run as children of the server and inherit both. `ProcSubset=pid` is out too, because it hides `/proc/sys`, which the Host check reads. `systemd-analyze security` rates the unit 1.7 OK (offline; the remaining exposure is the network, which a downloader needs).

`systemd/test-unit.sh` (as root, with the binaries built) runs the unit's 29 settings from the file as a transient service with a dynamic user, and shows: the first run on an empty state directory (config mode 0600, directory 0700, no open-file warning, the unit's two `MALLOC_*` variables in the process's environment), a SIGTERM that logs `stopped`, a start on a config that names a news server, a 3 MB post that downloads and completes with the news server's SHA-256, a SIGHUP that reloads, and a stop. It changes nothing that it does not remove: a directory under `/opt` and the state directory. It ran green on this machine (systemd 259; last on 2026-12-06 with the malloc variables). It does not test the `User=fusenet` line (a dynamic user stands in), the `ExecStart` path, or `sysusers.conf`; `systemd-analyze verify` accepts the file.

To listen on a port under 1024, such as 443 for the built-in HTTPS, a drop-in adds `AmbientCapabilities=CAP_NET_BIND_SERVICE` and `CapabilityBoundingSet=CAP_NET_BIND_SERVICE`.

## Memory

Both packages run `fusenet serve` with two settings of glibc's malloc. The Dockerfile sets them with `ENV` and the systemd unit with `Environment=`. A server started by hand (`fusenet serve` in a terminal) runs without them unless you export them.

| Variable | Value | What it does |
| --- | --- | --- |
| `MALLOC_ARENA_MAX` | `1` | One malloc arena for every thread. Without it, glibc gives the busy threads up to eight per core, and each one keeps the memory it was given after the program frees it |
| `MALLOC_TRIM_THRESHOLD_` | `131072` | Free memory at the top of an arena above 128 KiB goes back to the system. Setting it also stops glibc from raising its mmap threshold as the program runs, so a block of 128 KiB or more (an indexer's page, a queue read) gets its own mapping and is unmapped when freed |

**Why.** The plan's budgets ([web server plan](../docs/web-server/plan.md#performance-and-footprint-budgets)) allow 1,000 waiting jobs at most 5 MB over an idle server, and a season-search burst at most 20 MB. With glibc's defaults they measured +8.3 MB and +27.4 MB. heaptrack put the live heap at about 4 MB at the 1,000-job point: the rest was memory the program had freed and glibc kept in its arenas. The program cannot set these itself without `unsafe` (`mallopt`), which the workspace denies, so the operator chose environment variables in the packages on 2026-12-06.

**How the values were chosen.** `bench/run.py`'s `serve-idle` and `api --api-parts burst` sections on the Framework 13, 3 rounds each, the arena count varied with the trim threshold at 128 KiB (glibc's default mmap threshold, which it then keeps):

| `MALLOC_ARENA_MAX` | 1,000 waiting jobs over idle (budget 5 MB) | season burst over idle (budget 20 MB) |
| --- | --- | --- |
| glibc's defaults (no variables), 5 rounds | +8.3 MB (7.8 to 10.0) | +27.4 MB (25.2 to 29.4) |
| 1 | +4.0 MB (3.9 to 4.2) | +14.8 MB (14.8 to 15.5) |
| 2 | +4.2 MB (4.1 to 4.5) | +17.0 MB (16.5 to 17.4) |
| 4 | +4.5 MB (4.5 to 4.8) | +20.8 MB (19.0 to 21.1) |

Two arenas passed in these 3 rounds, but in the 5 rounds of the budget run one of them measured +5.05 MB, over the budget, whose verdict takes the worst run. One arena keeps the most room on both; the engine's threads then share its lock, and what that costs a download is the CPU row of the budget table, measured with this setting. The idle server is 15.4 MB in each. The bench runs every `fusenet serve` with these variables, read from the three files, and stops when the files disagree, so its numbers are the packages' ([benchmarks](../docs/benchmarks.md)). What they cost a download is in the benchmarks' budget table.

## Decisions the plan left open

- **Where the Dockerfile lives.** At the repository root, with a `.dockerignore` that admits only `Cargo.toml`, `Cargo.lock` and `crates/`, so an edit to a document or a fixture does not rebuild the image. `docker build .` is then the whole instruction.
- **The base image.** `gcr.io/distroless/cc-debian12:nonroot`, not `static`: the binary links glibc and `libgcc`. The plan defers musl builds "if the glibc image meets the budgets".
- **The health check** is a subcommand of the binary, `fusenet health`, because a distroless image has nothing else to run. It is not hidden: it is in `fusenet --help`.
- **The registry.** None is chosen. The template and the README name `ghcr.io/djquan/fusenet` as the place; nothing is pushed.
- **No CI job** for the image test, for the reason above.
