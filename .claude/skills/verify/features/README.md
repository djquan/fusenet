# fusenet verification map

The maintained source for verifying what a user can do with `fusenet` today. Read this index, launch with the matching `scripts/launch.sh` flags, then follow the feature file.

## Baseline preconditions

- Run from the repo or worktree root. `cargo`, `jq`, `shasum`, `lsof` are on `PATH`.
- Launch with `.claude/skills/verify/scripts/launch.sh`; each feature file says which flags, `PAYLOAD` and `FIXTURE` it needs. `FIXTURE=<case>` serves `fixtures/e2e/<case>/` (PAR2 sets, RAR volumes, obfuscated names) instead of random files, and `.claude/skills/verify/scripts/all.sh` runs every journey with the launch its row names.
- Run `scripts/doctor.sh` and require every line `ok` before driving.
- Never drive a server this run did not start. `cleanup.sh` kills only the pid it recorded.
- A failed or interrupted job leaves `work/<job id>/`; the next download of the same NZB resumes it. A finished job leaves `out/<name>/`, and the next download of the same NZB exits 2 until `scripts/reset.sh` clears it.

## Driving conventions

- The harness is plain shell around the real `target/debug/fusenet`, started with `--config $CONFIG`, with `-o $RUN/out`, `$NZB`, and usually `--json`.
- Take JSON from stdout only. Anything meant for a person is on stderr.
- Use `scripts/capture.sh` for every command whose output is proof.
- Compare files by SHA-256 against `$RUN/expected.sha256`, never by size alone.
- Cleanup removes servers and scratch state, never `target/verify-evidence/`.

## Proof and skip reporting

- CLI proof is the command, stdout, stderr and exit code, plus the on-disk result and the server's counters.
- Record the feature ID with every artifact (the `evidence/<label>/` names do).
- If a precondition cannot be met, report the attempted command and the unmet precondition. Do not substitute another path and call it verified.

## Features

- [Download a clean post](./download-clean.md) covers `fusenet download` of a post with no missing articles, byte-identical output, text and `--json` modes (definition of done 1).
- [Inspect an NZB](./inspect.md) covers `fusenet inspect`.
- [JSON events and exit codes](./json-and-exit-codes.md) covers the event stream and exit codes 0, 2, 3, 4 and 7.
- [Interrupt](./interrupt.md) covers Ctrl-C, exit 130 and what stays on disk.
- [TLS](./tls.md) covers `tls = true` with `ca_file`.
- [Resume](./resume.md) covers the same command after Ctrl-C or a failure, the journal and the refetch count (definition of done 7).
- [Failover to a backup server](./failover.md) covers `priority`, articles the primary lacks, a primary that refuses the login (definition of done 8).
- [Rate limit](./rate-limit.md) covers `--rate` and `rate_limit`.
- [Repair from PAR2](./repair.md) covers missing articles rebuilt from PAR2, the `repair_planned` event, and fetching only the recovery volume the repair needs (definition of done 2).
- [Rename by hash](./rename.md) covers obfuscated file names restored from the PAR2 metadata (definition of done 3).
- [Extract RAR archives](./extract.md) covers native unpacking of RAR5 and RAR4 sets without external tools, `--keep`, `--no-unpack` and `--download-only` (definition of done 4 and 9).
- [Unpack while downloading](./direct-unpack.md) covers RAR sets, one or several and named in the NZB or only by PAR2 data, unpacked while their last volumes still arrive, the events that say so, `--no-direct-unpack`, and what a damaged volume does to the set it is in and to the others.
- [Pass 7z and zip through](./passthrough.md) covers a 7z or zip in a post: left packed in the output with a warning, exit 0, also password-protected ones.
- [Archive passwords](./password.md) covers `--password`, the NZB's `password` meta and `{{password}}` in the NZB file name, exit 5 and what is kept (definition of done 5).
- [Unrepairable posts fail fast](./unrepairable.md) covers the early stop, the exact message and exit 4 (definition of done 6).
- [Config check](./config-check.md) covers `fusenet config check`, in text and `--json`.
- [Pipelining](./pipeline.md) covers `pipeline_depth` in the config: several requests outstanding per connection, faster over a slow link, nothing else changed.

### Serve

`fusenet serve` is the web server of `docs/web-server/plan.md`. It is built milestone by milestone, so this section lists only what exists: the skeleton of M2. Launch with `scripts/launch.sh --serve`.

- [Serve: first run, keys and login](./serve-auth.md) covers the config file a first run makes, the setup token on stdout, `/setup` with the test server as the news server and the engine running with no restart, the key levels and their refusals on the SABnzbd (a request with no `mode` included), `/api/v1` and Newznab surfaces, `version`, `get_cats`, `fullstatus` and `get_config` read through `curl` before and after `/setup`, the Host check, the login and its cookie, `fusenet auth set-password` and `rotate-key` against the running server, SIGHUP and SIGTERM.

## Not mapped yet

These have no journey here: either the CLI has no surface for them or the fixtures cannot reach them.

- Pause and cancel are library calls with no CLI surface. The engine's retries, backoff, penalty box and connection limits likewise have none. The engine tests prove them, not this skill.
- Nested archives are not unpacked: an archive inside an archive stays a file in the output (`fixtures/e2e/nested-archive`). There is nothing to verify beyond that, and no journey.
- Exit codes 1, 6 (a RAR feature fusenet cannot unpack) and 7 (IO, disk full) have no journey. `crates/fusenet-cli/tests/exit_codes.rs` drives 6 (a RAR with a symbolic link in it) and 7 (a read-only output directory, a file where it should be) through the binary. Nothing a user does reaches 1: it means a bug. The text of every failure, with its exit code and hint, is pinned in `crates/fusenet-cli/tests/messages.txt`. Damage that needs more than one recovery volume, corrupt or bad-CRC articles, `connection_limit` and TLS certificate failures in `config check` are covered by `crates/fusenet-cli/tests/` only.
- `progress` events carry `stage_fraction` while a stage runs. The stages of these fixtures end within one 250 ms progress tick, so no run here has one to assert on.

- `fusenet serve` has no journey for the UI past the setup page and the login (there is a placeholder home page until M8), for a job (none exists until M3), for `local_bypass`, `external` and trusted proxies (they need a source address other than 127.0.0.1, which `crates/fusenet-cli/tests/serve_auth.rs` binds), the login limits (5 failures from an address, 30 in all, then 429), the connection and body limits (`serve_limits.rs`: 2,000 idle sockets, 50 MiB with no key, 32 connections from one address), and the value-level secret test (`serve_secrets.rs`, which searches every response, the log, the process output and the database for every secret). The crash points (`FUSENET_CRASH_AT`) need `--features crash-points`: `crates/fusenet-server/tests/crash_points.rs`.

`/maintain-verification-skill` adds a feature file when one of these gets a CLI surface.
