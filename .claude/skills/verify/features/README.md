# fusenet verification map

The maintained source for verifying what a user can do with `fusenet` today. Read this index, launch with the matching `scripts/launch.sh` flags, then follow the feature file.

## Baseline preconditions

- Run from the repo or worktree root. `cargo`, `jq`, `shasum`, `lsof` are on `PATH`.
- Launch with `.claude/skills/verify/scripts/launch.sh`; each feature file says which flags and `PAYLOAD` it needs.
- Run `scripts/doctor.sh` and require every line `ok` before driving.
- Never drive a server this run did not start. `cleanup.sh` kills only the pid it recorded.
- A failed or interrupted job leaves `work/<job id>/`; the next download of the same NZB exits 2 until `scripts/reset.sh` clears it.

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

- [Download a clean post](./download-clean.md) covers `fusenet download` of a post with no missing articles, byte-identical output, text and `--json` modes (PLAN definition of done 1).
- [Inspect an NZB](./inspect.md) covers `fusenet inspect`.
- [JSON events and exit codes](./json-and-exit-codes.md) covers the event stream and exit codes 0, 2, 3 and 4.
- [Interrupt](./interrupt.md) covers Ctrl-C, exit 130 and what stays on disk.
- [TLS](./tls.md) covers `tls = true` with `ca_file`.
- [Resume](./resume.md) covers the same command after Ctrl-C or a failure, the journal and the refetch count (definition of done 7).
- [Failover to a backup server](./failover.md) covers `priority`, articles the primary lacks, a primary that refuses the login (definition of done 8).
- [Rate limit](./rate-limit.md) covers `--rate` and `rate_limit`.

## Not mapped yet

These do not exist in the product today or are only stubbed, so there is nothing to verify and no recipe. They land in M9 (PAR2 verify and repair, rename by hash, RAR extraction, `--password`, intermediate cleanup). `fusenet config check` from the plan's CLI sketch does not exist yet either. `/maintain-verification-skill` adds a feature file for each when it ships. Until then the CLI warns `post_processing_unavailable`. The engine's retries, backoff, penalty box, connection limits, pause and cancel have no CLI surface (pause and cancel are library calls) and are proved by the engine tests, not here.
