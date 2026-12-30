# Working in fusenet

This file is the working agreement for anyone who changes this repository, coding agents and people alike. `CLAUDE.md` imports it, so Claude Code reads the same rules. Each rule names the file or the commit it comes from. When a rule and the code disagree, the code wins: fix this file in the same change.

## Layout

The workspace is every directory under `crates/` (`Cargo.toml`). `fuzz/` is a separate Cargo project that the workspace excludes.

| Crate | Owns | Does not own |
| --- | --- | --- |
| `fusenet` | The engine: config, job queue, scheduler, connections, writer, resume journal, PAR2 and RAR post-processing, optional archive decoding, cleanup and sorting, events, report | Any terminal output, the config file format |
| `fusenet-cli` | The `fusenet` binary: argument parsing, text and `--json` output, exit codes, the words of its config errors | Download logic. It calls the engine only. The config file's format |
| `fusenet-config` | The settings file shared by `fusenet download` and `fusenet serve`: `Settings`, its checks and messages, secrets (inline, `_env`, `_file`, `secrets.toml`), the engine `Config` built from it, and the writer that replaces the file safely | Any terminal output, HTTP, the database |
| `fusenet-server` | `fusenet serve`: the accept loop, router and auth, the store (SQLite and the NZB files), the config writer task, the log and its redaction, `/setup` and `/login`, the indexer client (the per-indexer and aggregate Newznab feeds, the download proxy, limits, backoff and the response cache), the part of Sonarr's and Radarr's API that Seerr uses, `/api/v1/search` and the grab of a release as a job, library scans and app migrations, recurring limits and backups, RSS subscriptions, the watched series (the store, the TVmaze client, the `series` service, the watcher that searches, grabs and files each episode in the library, and the Series pages), the watched movies and discovery feeds (`movies`), what the two share (`collect`), the notifications (`notify`), the startup order and the stop. Not published | Download logic (the engine does it), the config file's format (`fusenet-config`) |
| `fusenet-nzb` | NZB parsing into an owned model. No IO | Deciding what to download |
| `fusenet-newznab` | Newznab on both sides of the wire: the request model, the caps and RSS readers and writers, the standard category tree, error codes, RFC 822 dates. No IO | Fetching, caching, rate limits, the indexer's key at rest |
| `fusenet-tv` | Watched series and movies, with no IO: reading a release name (`release::parse_as`) and which episodes it is of (`Numbers`), the key two show titles are compared by (`title::key`), what another title of a show is good for (`title::worth`), TVmaze's JSON (`tvmaze::read_search`, `read_show`, `read_titles`), the choice of the releases to grab (`choose::choose`), and what replaces a file (`upgrade::Wish`) | Fetching from TVmaze or an indexer, the store, the watcher, the library on disk (`fusenet-server`) |
| `fusenet-yenc` | yEnc decode, fused with NNTP dot-unstuffing and the terminator, and the encoder. No IO | Sockets |
| `fusenet-nntp` | The async NNTP client: connect, TLS, login, `BODY` streamed into a sink, pipelining | Retries, failover, server choice. The engine does those |
| `fusenet-par2` | PAR2 scan, verify, rename by hash, repair. Sync and CPU-bound | Fetching recovery volumes |
| `fusenet-rar` | RAR4 and RAR5 container reading, decompression, RAR5 decryption | 7z, zip, RAR 4 encryption |
| `fusenet-import` | What `fusenet import` does, for the CLI and for the Import page of `fusenet serve`: reading a SABnzbd `sabnzbd.ini` and a Prowlarr backup (zip and SQLite), comparing with the config file, writing through `fusenet-config` | Terminal output and exit codes (`fusenet-cli`), the config file's format (`fusenet-config`) |
| `fusenet-testserver` | A real NNTP server, a fake Newznab indexer, a fake TVmaze, a fake TMDB and a fake Pushover (each a real HTTP server), all with fault injection, for tests, benchmarks and journeys. `publish = false` | Anything a user runs |

`fusenet-cli` depends on `fusenet`, `fusenet-config`, `fusenet-import` and `fusenet-server`. `fusenet-import` depends on `fusenet-config` (and on `fusenet-server` in its tests, for the web UI's real password rules). `fusenet-server` depends on `fusenet`, `fusenet-config`, `fusenet-import`, `fusenet-newznab` and `fusenet-tv`. `fusenet-config` depends on `fusenet` for the engine's `Config`, and `fusenet` depends on the five protocol and format crates. `fusenet-newznab` and `fusenet-tv` depend on no other crate of the workspace. `fusenet-testserver` depends on `fusenet-yenc` and `fusenet-newznab` and is a dev-dependency of the crates that talk to a server. Each crate's `README.md` gives its entry points and how it is tested.

Other top-level directories:

| Path | What it holds |
| --- | --- |
| `fixtures/` | Checked-in test inputs, one directory per case, with provenance in `fixtures/README.md`. `fixtures/import/` holds real files of SABnzbd and Prowlarr, made by `scripts/import-fixtures/` |
| `fuzz/` | cargo-fuzz targets. `fuzz/README.md` has each target's command, seeds and last long run |
| `bench/run.py` | The benchmark suite against SABnzbd and NZBGet. `docs/benchmarks.md` has its results |
| `bench/pages.py` | What the pages, polls and idle loops of `fusenet serve` cost with a large library, one build against another (`bench/README.md`) |
| `scripts/ci-local/run.sh` | Runs the CI jobs the way the GitHub runner does |
| `docs/` | `benchmarks.md`, `seerr.md`, `series/` and `features/`, the plans of what fusenet watches, and `web-server/`, the plan for `fusenet serve`, which is built milestone by milestone |
| `scripts/share-fs/` | A FUSE filesystem like Unraid's user shares, and `run.sh`, which runs a command on it: `scripts/share-fs/run.sh -- COMMAND`. `crates/fusenet-server/examples/share-probe.rs` tells what a real one does |
| `scripts/demo/` | The demo on fw13: `up.sh`, `down.sh`, `status.sh`, `check.sh`, and `seed.py`, its content |
| `.claude/skills/` | Project skills: `verify`, `demo`, `par2-gf`, `yenc-roundtrip` |

## Toolchain

- `rust-toolchain.toml` pins Rust 1.100.1 with `rustfmt` and `clippy`. `Cargo.toml` sets edition 2024 and `rust-version = "1.100"`.
- A tool manager can shadow the pin. mise, for example, sets `RUSTUP_TOOLCHAIN`, which wins over `rust-toolchain.toml`. Run `rustup show active-toolchain` and check that it prints `1.100.1` before you trust a build.
- Nightly Rust is for the fuzz targets only (`cargo +nightly fuzz`). The formal checks need Kani (`cargo kani`); the `par2-gf` and `yenc-roundtrip` skills say how to run them.
- The dev profile builds dependencies, `fusenet-rar`, `fusenet-yenc` and `fusenet-config` at `opt-level = 2`, because the RAR, crypto and decoder tests take minutes unoptimised, and one password hash over a second (`Cargo.toml`). A generic of a dependency is compiled in the crate that calls it, so a hot loop is only fast in a crate that is optimised itself: `password_digest` is in `fusenet-config` for that. Overflow checks and debug assertions stay on.
- The dev profile keeps line tables only (`debug = "line-tables-only"`), and dependencies no debug info: a backtrace still names each frame's file and line. Full debug info made the test build 45 GB, more than a GitHub runner's disk holds.

## Code rules

- `[workspace.lints]` denies `unsafe_code`, `clippy::unwrap_used`, `clippy::expect_used` and `clippy::panic`. Every crate sets `[lints] workspace = true`. Return an error instead.
- `clippy.toml` allows `unwrap`, `expect` and `panic` inside `#[test]` code. Integration tests, benches and examples outside that scope put `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` at the top of the file. Library code never does, apart from the hidden `fuzzing` modules.
- `fusenet` has `#![deny(missing_docs)]`: every public item has a doc comment.
- The `fuzzing` features of `fusenet`, `fusenet-par2` and `fusenet-rar` expose internals to `fuzz/` and to tests (`src/fuzzing.rs`, `#[doc(hidden)]`). They are not a supported API.
- The `crash-points` feature of `fusenet` is for tests and off in releases (`src/crash.rs`). `crash_point!("name")` aborts the process when `FUSENET_CRASH_AT` is `name`, and `FUSENET_TEST_TUNING=quick` makes the engine take `Tuning::quick()`. Without the feature the first expands to nothing and the second is ignored. The points are `mid_post` (after repair, before unpack) and `mid_publish` (after the first file is placed in the output).
- Libraries return `thiserror` errors. Only `fusenet-cli` uses `anyhow`.
- Input from an NZB, an indexer's caps or RSS, a release name, a TVmaze answer, a server, a PAR2 file or a RAR archive is hostile. Check a length against the real input before you allocate for it. Turn an outside name into a path only through `crates/fusenet/src/names.rs` (engine) or `EntryPath` (`crates/fusenet-rar/src/path.rs`).
- The Rust examples in the `README.md` of `fusenet`, `fusenet-config`, `fusenet-nzb`, `fusenet-newznab`, `fusenet-tv`, `fusenet-yenc`, `fusenet-nntp` and `fusenet-testserver` are doctests: each `lib.rs` includes its README under `#[cfg(doctest)]`. An API change must keep them compiling.
- Every failure message the CLI prints is pinned in `crates/fusenet-cli/tests/messages.txt`. After a deliberate change, run the test with `FUSENET_BLESS=1` and review the diff of that file (`crates/fusenet-cli/src/messages.rs`).
- Every sentence the UI shows a reader is pinned in `crates/fusenet-cli/tests/ui_prose.txt` (`crates/fusenet-cli/tests/serve_ui_prose.rs`). The UI says nothing the page already makes obvious: no sentence under a heading that says what a page is for, a hint beside a field only for a format, a unit, a time zone or a consequence the user cannot see, and an empty state that only says what is empty. After a deliberate change, bless with `FUSENET_BLESS=1` and review the diff. Blessing never adds a sentence: the test's `CEILING` caps the count, lower it when a sentence goes, and raise it only when the operator asks for that sentence by name. An empty list shows its count and nothing else, and no page lists next steps.

### The one exception: SIMD kernels

`unsafe` is allowed in three modules, and nowhere else:

| Module | Allowed by | Oracle | Held to it by |
| --- | --- | --- | --- |
| `crates/fusenet-par2/src/gf/kernel.rs` (NEON, SSSE3, AVX2, GFNI) | `#![allow(unsafe_code)]` in the file | scalar `gf::mul_acc` | the tests at the end of `kernel.rs`, the `gf_kernels` fuzz target, the `par2-gf` skill |
| `crates/fusenet-par2/src/md5_lanes/kernel.rs` (8 lanes on the SSE2 or NEON baseline, 16 on AVX2, 32 on AVX-512) | `#![allow(unsafe_code)]` in the file | the `md-5` crate | the tests in `md5_lanes.rs` and `kernel.rs`, the `par2_scan` fuzz target (the scan hashes recovery packets in lanes) |
| `crates/fusenet-yenc/src/decode/simd.rs` with `simd/x86.rs` and `simd/neon.rs` | `#[allow(unsafe_code)] mod simd;` in `decode.rs` | `Kernel::Scalar` | `crates/fusenet-yenc/tests/kernels.rs`, the `yenc_decode` fuzz target |

A new kernel follows the same pattern: the allow on the kernel module only, runtime feature detection before any call into code compiled for a feature, and a differential test plus a fuzz target against the scalar oracle.

## Tests

- Write unit tests or real end-to-end tests. Do not mock. A test that needs a server starts `fusenet-testserver`, a real NNTP server on a real socket, with its `Faults` for failure cases. Tests read real files from `fixtures/`, made by the real tools.
- A behaviour change lands as two commits: first `Tests: ...`, which fails without the change, then the change. For example, `e96378d` then `959b20c`, and `5a7b6ae` then `a5c3fb1`.
- A test must not depend on the machine's CPU count or speed. The fixes merged in `2fe58a0` made two tests pass on the 4-CPU CI runner.
- Assert what you can hold or count, not how long something took. Hold the state you check: `Faults::hold` keeps an article or an answer from the test server until `set_faults` lifts it, with a tuning whose read timeout, article deadline and stall limit outlast the hold (`Tuning::default()`, or `patient()` in `fusenet-server/tests/dispatch_kit`), and `fusenet::fuzzing::Hold` holds a job as a post-processing stage starts. Wait for an event or a count (`Stats::bodies_read`, `bodies_finished`, a journal record, a store row) with `PATIENCE` or `WAIT` as the only deadline; never `sleep` and then assert. Logic that reads a clock takes the time as a value or a manual clock (`indexers::Clock`, `Tracker::poll`'s `now`, `Watcher::stepped`). A comparison with a measured time stays only under a `// timing:` comment that says why a slow machine cannot fail it: a floor the product's own timer sets, measured from before the cause, or a ceiling far beyond the work. `scripts/check-test-timing.sh`, in the clippy job, fails on any other. A speed the plan promises is an `#[ignore]`d `perf:` test that names its run command, beside a test of the same behaviour that holds or counts.
- A child process that another test spawns shares every open file of the test process until it execs. So a script a test runs is written through a child (`write_executable` in the server's `common` and the CLI's `support`), or running it fails with `ETXTBSY`, and a data directory a test opens again is locked through `common::lock`, which waits while a forked child still holds the flock. The engine's unit tests open journals again without such a wait, so none of them starts a process: a test that does goes in a file of `crates/fusenet/tests/`, as `copy.rs`.
- A test must not depend on the free space of a filesystem that other tests share. One that needs a disk that cannot hold a job takes a `fusenet_testserver::DiskFiller` (one filler on the machine at a time, and a job size read after the filling), and a verify journey that reads a server counter or the indexer's request file waits for it with `stats_idle`, `stats_quiet` or `indexer_synced` from `scripts/common.sh`, never with `sleep`.
- The integration tests of `fusenet-server` and `fusenet-cli` are one test binary per crate, `server` and `cli`, because each test binary links the whole crate: `autotests = false`, one `[[test]]`, and `tests/main.rs` declares every other `tests/*.rs` file as a module. A test's name starts with its file, so `cargo test -p fusenet-server --test server dispatch_suspend::` runs one file. To add a file, write `tests/<name>.rs` and add `mod <name>;` to `tests/main.rs`; the test `every_file_beside_main_is_a_module` fails until you do. The shared helpers (`support`, `common` and the kits) are declared once in `tests/main.rs`, and a file uses them with `use crate::support;`. A test that reads or sets something of the whole process (the peak resident set, a global `tracing` subscriber) shares that process with every other test of the binary, so it runs in a child process of its own, as `memory.rs` and `outbound_logs.rs` do with `common::rerun_as_child`, which takes the child's full name (`memory::child_measures_the_body_rule`). The other crates keep one binary per file.
- Kernel tests run every kernel that `is_supported()` on the machine and skip the rest without failing. A pass on a CPU without AVX-512 or GFNI says nothing about those kernels. The GitHub runner has neither.

| To run | Command |
| --- | --- |
| Everything CI runs | `cargo test --workspace` |
| The UI in headless Chrome | `cargo test -p fusenet-cli --test cli serve_ui_browser::` |
| HP18's frame test and CPU tests (a release build's budgets, one at a time) | `cargo test --release -p fusenet-cli --test cli -- --ignored --nocapture --test-threads=1 serve_ui_load::` |
| One crate | `cargo test -p fusenet-nzb` |
| README examples | `cargo test --doc` |
| One file of `fusenet-server` or `fusenet-cli` | `cargo test -p fusenet-server --test server dispatch_suspend::` |
| The crash points, as CI runs them | `cargo test -p fusenet --features crash-points --test crash`, `cargo test -p fusenet-server --features crash-points --test server -- crash_points:: dispatch_crash::` and `cargo test -p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore serve_ui_series::a_crash_during_manual_import` |
| CI as the runner sees it | `scripts/ci-local/run.sh [fmt\|clippy\|bench\|test\|fuzz]` |
| The tests on a fusenet that is slow on purpose, which says the ones that assume a fast machine (another `--seed`, other delays) | `scripts/ci-local/sluggish.py [--seed N] [FILTER...]` |
| The check for timed assertions in tests | `scripts/check-test-timing.sh` |
| Rewrite `THIRD-PARTY-NOTICES` after `Cargo.lock` changes (the clippy job fails when it is stale) | `python3 -I scripts/third-party-notices.py` |

The browser tests of the UI drive Chrome from Node 22 (`crates/fusenet-cli/tests/browser/drive.mjs`, no npm packages). On a machine with neither they say SKIP and pass; `FUSENET_REQUIRE_BROWSER=1` makes that a failure, and CI and `scripts/ci-local/run.sh` set it. `FUSENET_CHROME` and `FUSENET_NODE` name the programs.

A phone's page must hold in any font: `system-ui` is DejaVu Sans on GitHub's runner and Noto Sans on an Ubuntu desktop, a tenth narrower. A test of a phone's layout looks at it in each of `support::browser::FACES` (`Browser::face`: the machine's font, a wide one, and text a fifth larger) and gives its limits in rem. A line of facts in a row never wraps: its end gives way, so put the fact that matters least last. `FONTCONFIG_FILE=$PWD/scripts/ci-local/fonts.conf` gives any test run the runner's font.

`scripts/ci-local/run.sh test` runs the tests on 4 CPUs, as GitHub's runner has, two tests for each CPU (`CI_LOCAL_CPUS=0-1` runs them on 2, the floor they must pass on), with a target directory and `TMPDIR` of its own on disk, under `~/fusenet-ci-local/<hash of the checkout path>`, so two worktrees never share a build. Where the CPU supports CPUID faulting, it also hides AVX-512, GFNI and VBMI2 from the tests. The tests' Chrome gets the runner's fonts there (`scripts/ci-local/fonts.conf`, where DejaVu Sans is installed), its clock (UTC) and its language (`C.UTF-8`); its Chrome version is the machine's own, which the job prints. It builds every test first and fails when the build is over 10 GiB (`TEST_BUILD_BUDGET_GIB`), a size a runner's free disk holds with room to spare; a target directory over it from older builds is emptied and built again once before the verdict. Each CI job prints its CPUs, memory and free disk as its first step.

Nine tests are `#[ignore]`d because they take minutes or need extra tools. Each `ignore` reason says how to run it: `crates/fusenet-cli/tests/soak.rs`, `crates/fusenet-cli/tests/memory.rs`, `crates/fusenet-par2/src/gf.rs`, `crates/fusenet-rar/src/unpack3/tests.rs` and `crates/fusenet-rar/tests/compressed/mod.rs`, and the four of `crates/fusenet-cli/tests/serve_ui_load.rs`. The two `child_` tests of `crates/fusenet/tests/crash.rs` and the one of `crates/fusenet/tests/copy.rs` are `#[ignore]`d too: they are the processes the other tests of their file start, and a plain run leaves them alone. Seven more are `perf:` tests, speeds the plan promises that a loaded runner cannot keep, each beside a test of the same behaviour that runs in CI: the two of `crates/fusenet/tests/rate.rs`, HP8's poll behind idle sockets in `crates/fusenet-server/tests/accept.rs` and `crates/fusenet-cli/tests/serve_limits.rs`, a limit taking hold in `crates/fusenet-cli/tests/serve_speedlimit.rs`, the 200,000-segment NZB in `crates/fusenet-cli/tests/scale.rs` and the rate flag in `crates/fusenet-cli/tests/download.rs`. Run them on an idle machine.

## Project skills

| Skill | Use it when |
| --- | --- |
| `.claude/skills/verify` | A change touches `fusenet-cli`, `fusenet-server`, `fusenet-import`, the engine's download or post-processing path, config, exit codes, `--json` events, TLS or interrupts, or you claim something about what `fusenet` or `fusenet serve` does. It drives the real binary against a standalone test server and records proof under `target/verify-evidence/`. `features/README.md` lists what it covers and what it does not. |
| `.claude/skills/demo` | A work stream is finished (merged into its feature branch, or a PR opened): run `scripts/demo/up.sh` from that branch and give the operator the URL and the password `test`. A PR that changes the UI carries screenshots from `scripts/demo/screenshots.sh --publish` |
| `.claude/skills/par2-gf` | A change touches `crates/fusenet-par2/src/gf.rs`, `gf/kernel.rs` or the Kani harnesses in `gf/proofs.rs` |
| `.claude/skills/yenc-roundtrip` | A change touches `crates/fusenet-yenc/src/encode.rs`, `decode.rs`, `header.rs`, `crc.rs` or the Kani harnesses in `decode/proofs.rs` |

## Fuzzing

`fuzz/` has eighteen targets: `nzb_parse`, `yenc_decode`, `nntp_response`, `par2_scan`, `gf_kernels`, `rar_open`, `rar4_unpack`, `rar5_unpack`, `journal_replay`, `newznab_rss`, `newznab_caps`, `sabnzbd_ini`, `prowlarr_backup`, `release_title`, `movie_title`, `tvmaze_show`, `tmdb_movie` and `calendar_feed`. `fuzz/README.md` gives each one's command, corpus seeding and `-max_len`. A crash found by fuzzing gets a regression test in the crate, as the `rar4_unpack` PPMd crash got `a_ppmd_model_cut_off_mid_symbol_is_not_continued`. Record a long run in the README's "Last long run" table.

## Fixtures

`fixtures/README.md` is the rule: every case directory has a row with what it exercises, the exact command that made it, and the tool and version. Do not check in a fixture without that row. Cases live in `fixtures/<crate suffix>/<case-name>/`; `fixtures/e2e/` serves the engine's post-processing tests and the `verify` skill.

## Benchmarks

- Criterion benches live in each crate's `benches/`: `download` (`fusenet`), `body` (`fusenet-nntp`), `decode` (`fusenet-yenc`), `gf`, `verify` and `repair` (`fusenet-par2`), and `unpack5` (`fusenet-rar`). CI compiles them with `cargo bench --workspace --no-run`.
- The whole-job suite is `python3 -I bench/run.py suite`. `docs/benchmarks.md` says what it needs, what it runs, and holds the results. Large files go under `~/fusenet-bench/`, never into the repository.
- Report a number only with the discipline `docs/benchmarks.md` follows:
  - Run the old and the new build interleaved in the same session (`--base-rev REV`).
  - Use at least 5 runs and give the median with the range.
  - Call a difference real only when the ranges do not overlap (`bench/run.py diff` says "ranges apart").
  - Record the load and the clock state.
  - Name what limits the number, and label each claim measured or inferred.
- A commit that records measurements starts with `Benchmarks:`.

## CI

`.github/workflows/ci.yml` runs on every push and pull request, on `ubuntu-latest` only (`67e7f9a`):

| Job | Runs |
| --- | --- |
| `fmt` | `cargo fmt --all --check`, and the same for `fuzz/Cargo.toml` |
| `clippy` | `cargo clippy --workspace --all-targets -- -D warnings`, and again for `fusenet` with `--features fuzzing` and with `--features crash-points`, and for `fusenet-server` and `fusenet-cli` with `--features crash-points` |
| `test` | `cargo test --workspace`, `cargo test -p fusenet --features crash-points --test crash`, `cargo test -p fusenet-server --features crash-points --test server -- crash_points:: dispatch_crash::`, and `cargo test -p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore serve_ui_series::a_crash_during_manual_import` |
| `bench` | `cargo bench --workspace --no-run` |
| `fuzz` | `cargo +nightly fuzz build` |

## Commits

Read `git log` before you write one. A subject is a plain sentence that says what the code does now, in the present tense:

- `The async runtime runs at most four threads`
- `Tests: an article that lands crowded while the job stops is fetched again by the rerun`
- `Benchmarks: small repairs are a third faster than at 2db14ef, ...`
- `Docs: web server plan v3, the hand-off version: ...`
- `Merge perf-small-repair: small repairs solve in wide stripes, ...`

The prefixes in use are `Tests:`, `Benchmarks:`, `Docs:` and `Journeys:` (the `verify` skill). Do not use conventional-commit prefixes such as `feat:` or `fix:`. The body explains why and gives the evidence, measurements included.

## Pull requests

`main` changes only through a pull request from a feature branch. A pull request that changes what the UI shows has screenshots of the parts it changed, taken from the demo with its fake data: run `scripts/demo/up.sh` from the branch, then `scripts/demo/screenshots.sh --publish PATH...` with the page of each part. The script photographs each path at 1280x900, dark, and commits the PNGs to the `pr-screenshots` branch, never `main`; paste the Markdown it prints into the pull request's body.

## Dependencies

- A new crate needs the operator's sign-off before it lands. The web server plan applies the same gate ([Dependency sign-off](docs/web-server/plan.md#dependency-sign-off)).
- Declare every dependency once in `[workspace.dependencies]` with `default-features = false` and only the features in use. Crates refer to it with `name.workspace = true`.

## Docs map

| Document | What it is |
| --- | --- |
| [`README.md`](README.md) | What fusenet is, how to build it, the quick start |
| `crates/*/README.md` | Each crate: scope, entry points, tests, safety |
| [`crates/fusenet-server/docs/sabnzbd-tier2.md`](crates/fusenet-server/docs/sabnzbd-tier2.md) | The SABnzbd Tier 2 modes of `fusenet serve` (M9): what each answers, what the plan left open, and the tests that hold it |
| [`docs/seerr.md`](docs/seerr.md) | Connecting Seerr to `fusenet serve`: what goes in each field, what a request does, and why one fails |
| [`docs/benchmarks.md`](docs/benchmarks.md) | How to run the benchmark suite, the current baseline, the history |
| [`docs/provider-insights.md`](docs/provider-insights.md) | Article completion, backup contributions, indexer reports and optional release ranking from local history |
| [`docs/library-and-automation.md`](docs/library-and-automation.md) | Library migration, monitoring, discovery, profiles, RSS subscriptions, scheduled limits and backups |
| [`docs/backup-restore.md`](docs/backup-restore.md) | Browser restore, checks and rollback |
| [`docs/library-health.md`](docs/library-health.md) | Library checks, repair previews, disk estimates and cleanup |
| [`docs/subtitles.md`](docs/subtitles.md) | Subtitle matching, import and retention |
| [`docs/undo-upgrades.md`](docs/undo-upgrades.md) | Restoring retained videos and eligibility checks |
| [`docs/features/plan.md`](docs/features/plan.md) | The plan of movies, notifications, upgrades, the home page, the calendar feed, daily shows and anime. `lanes.md` says who builds what |
| [`docs/web-server/plan.md`](docs/web-server/plan.md) | The build plan for `fusenet serve`, a SABnzbd- and Prowlarr-compatible server. Built milestone by milestone; `crates/fusenet-server/README.md` says what exists. `spikes.md`, `research/` and `reviews/` are its evidence |
| [`fixtures/README.md`](fixtures/README.md) | Every fixture's provenance and how to regenerate it |
| [`fuzz/README.md`](fuzz/README.md) | Fuzz targets, seeds and the last long run |
| [`.claude/skills/verify/features/README.md`](.claude/skills/verify/features/README.md) | What the CLI does today, feature by feature, with the journey that proves it |
