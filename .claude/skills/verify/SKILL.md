---
name: verify
description: Drive the real `fusenet` CLI (Rust usenet downloader) against a standalone `fusenet-testserver` and capture proof. Use after any change to crates/fusenet-cli, the engine's download path, config, exit codes, --json events, TLS or interrupt handling, or whenever a claim about `fusenet download` or `fusenet inspect` needs evidence from the real binary.
---

# Verify fusenet

The surface is a CLI: `fusenet download <nzb>` (config file, `--json` line events, exit codes) and `fusenet inspect <nzb>`. There is no server of ours to keep alive except the NNTP test server, which `scripts/launch.sh` starts. Each journey runs the real `target/debug/fusenet` as a child process, so sockets, config parsing, signals and exit codes are all production paths. Nothing here mocks the client or the server's protocol.

Features that exist today are in [features/](features/README.md). PAR2 repair, rename-by-hash and RAR extraction land in M9 and are not mapped yet; `/maintain-verification-skill` adds them. Do not call anything verified through this skill that the map does not list.

Requires `cargo`, `jq`, `shasum`, `lsof`, `openssl` (TLS doctor check only), run from inside the repo or a worktree of it.

## Launch

```sh
.claude/skills/verify/scripts/launch.sh [--backup] [--tls] [--slow BYTES_PER_SEC] [--missing ID] [--auth-fail] [--part-size BYTES]
```

`--backup` also starts a second server with the same files and no faults and lists it in the config as `priority = 1`; the fault flags then apply to the first server only. `$RUN/backup-stats` and `$BACKUP_PORT` belong to it.

It builds `fusenet` and the server, makes `target/verify-evidence/run-<time>-<pid>/`, writes random payload files into it, starts `serve` in the background on a free port, writes the matching `post.nzb`, a `config.toml` (mode 600, pointing at the server, with `ca_file` when `--tls`) and `env.sh`, and prints `RUN=<dir>`. Ready means the server printed `listening 127.0.0.1:<port>`, which it does only after the socket is bound and, for `--tls`, the fixture certificate is loaded. Then run Doctor.

`PAYLOAD="name:bytes ..."` sets the served files (default `a.bin:300000 b.bin:150000 c.bin:12345`, three files, six segments at the default 100000 bytes per article). Credentials are fixed test values (`verify` / `verify-pw`).

The server is `crates/fusenet-testserver/examples/serve.rs`, a thin `main` over the real `TestServer`. It is an example, not a `[[bin]]`: it never ships or installs, and the library stays unchanged. The tests' in-process rig (`crates/fusenet-cli/tests/support`) cannot run standalone. `launch.sh` forwards its flags to it, and a bad flag prints its usage.

Isolation: every launch gets its own port, work directory and run directory, so several runs can coexist. `launch.sh` moves the `target/verify-evidence/latest` symlink; with more than one run alive pass the run directory explicitly (`scripts/doctor.sh $RUN`) or `export RUN=...`. The server's counters (`$RUN/stats`) are cumulative from its start and refresh every 100 ms; journeys sleep before reading them. The file has `connections_opened`, `peak_connections`, `auth_successes`, `quits`, `bodies` (the total) and one `body <message-id>=<count>` line for each article that was asked for.

## Doctor

```sh
.claude/skills/verify/scripts/doctor.sh [run-dir]
```

Read-only. Checks the server pid is alive and is our `serve` binary, that it owns the port, that `fusenet` and `serve` are newer than their sources (a stale binary proves nothing), that the NZB parses, the config is mode 600, and that the port speaks NNTP (a `200` greeting; over TLS, a handshake validated against `fixtures/nntp/tls/ca.pem`). Exit 1 means do not drive; run Cleanup and Launch again. The greeting probe opens one connection, so `connections_opened` in the stats is not a count of downloads; assert on `bodies` and `auth_successes`.

## Drive

Journey scripts, one per mapped feature, each ending in `RESULT: pass` or `RESULT: FAIL` and exit status 0 or 1:

| Script | Needs launch | Feature |
| --- | --- | --- |
| `scripts/clean-download.sh [run]` | `launch.sh` | [download-clean](features/download-clean.md), also [inspect](features/inspect.md) |
| `scripts/exit-codes.sh [run]` | `launch.sh --missing 0.2@fusenet.test` | [json-and-exit-codes](features/json-and-exit-codes.md) |
| `scripts/interrupt.sh [run]` | `PAYLOAD="big.bin:6000000" launch.sh --slow 800000 --part-size 100000` | [interrupt](features/interrupt.md) |
| `scripts/tls.sh [run]` | `launch.sh --tls` | [tls](features/tls.md) |
| `scripts/resume.sh [run]` | `PAYLOAD="big.bin:6000000" launch.sh --slow 800000 --part-size 100000` | [resume](features/resume.md) |
| `scripts/failover.sh [run]` | `PAYLOAD="a.bin:300000 b.bin:150000" launch.sh --backup --missing 0.2@fusenet.test --missing 1.1@fusenet.test` | [failover](features/failover.md) |
| `scripts/failover-auth.sh [run]` | `launch.sh --backup --auth-fail` | [failover](features/failover.md) |
| `scripts/rate-limit.sh [run]` | `PAYLOAD="big.bin:4194304" launch.sh --part-size 524288` | [rate-limit](features/rate-limit.md) |

Helpers: `scripts/capture.sh <label> -- <command...>` runs one command and records `command.txt`, `stdout.txt`, `stderr.txt`, `exit-code.txt` under `$RUN/evidence/<label>/` (it always exits 0; read the exit code file). `scripts/reset.sh [run]` empties `work/` and `out/`: a failed or interrupted job leaves its work directory, and the next download of the same NZB resumes from it. Every journey script resets first so that it starts cold.

For anything the scripts do not cover, `. $RUN/env.sh` gives `$FUSENET`, `$CONFIG`, `$NZB`, `$PORT`, then use `capture.sh`. Source `env.sh` rather than copying paths.

## Evidence

Everything lands under `target/verify-evidence/run-*/` (gitignored, outside any `cleanup`). Per run: `expected.sha256` (hashes of what was served), `post.nzb`, `config.toml`, `server.out`, `server.err`, `stats`, and `evidence/<label>/` with the command, stdout, stderr, exit code and `result.txt` (one PASS or FAIL line per assertion). `cargo clean` deletes `target/`, so copy a run elsewhere if the proof must outlive a clean.

Proof standards:

- Drive the real binary with a config file, as a user does. Do not call engine APIs or edit the output directory by hand.
- Capture the command, the full stdout and stderr, and the exit code, not just the last line.
- Check the side effects: bytes on disk compared by SHA-256 with what the server was given, the work directory left behind or removed, and the server's own counters (`bodies`, `auth_successes`) against what the client reports.
- The server is a real NNTP server, not a mock. Faults (`--missing`, `--slow`, `--auth-fail`) are the server's own scripted behaviour. Break the client's config (wrong password, dead port, no CA) rather than faking a failure.
- Expectations that say "lands in M9" describe today's behaviour and must flip when that milestone ships. Update them with `/maintain-verification-skill`; never loosen a check so a regression passes.

## Cleanup

```sh
.claude/skills/verify/scripts/cleanup.sh [run-dir]
```

Stops the server this run started, and the backup if there is one (only if the pid still belongs to our `serve` binary; never by name) and deletes the scratch state (`payload/`, `work/`, `out/`). Evidence stays. Safe to run twice. Run it after every attempt, including failed ones, so no server or port is stranded. Afterwards `ls $RUN/evidence` should still list the proof.
