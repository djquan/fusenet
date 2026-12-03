# JSON events and exit codes

With `--json`, `fusenet download` reports everything as JSON lines on stdout and ends with exactly one `completed` or `failed` event whose `exit_code` equals the process's exit status. Without `--json` the same failures print `fusenet: <message>` on stderr with the same exit status.

## Sub-features

- `exit-0` completed, covered by [download-clean](./download-clean.md).
- `exit-4-incomplete` a segment the server answers `430` for, in a post with no PAR2 data to rebuild it from, makes the job fail with exit 4, `error` `incomplete`, a `segment_missing` event with reason `article_not_found`, the states `queued>downloading>verifying>failed`, a message that reads `1 of 6 segments is missing and no PAR2 data covers the loss, so it cannot be repaired; the partial files are in <work dir>`, and a `hint` that a rerun asks the servers for the missing articles again. The partial files stay in the work directory and nothing reaches the output. `--no-unpack` does the same.
- `exit-4-download-only` with `--download-only` the same missing article does not fail the job: it ends with a `completed` event whose `exit_code` is 4 and whose `message` says `--download-only does not repair`, the states are `queued>downloading>completed`, and the three damaged files are published to the output directory. It is the only mode that exits 4 for missing articles whatever the post holds.
- `exit-4-text` without `--json` the same failure prints `fusenet: <message>` and, on the next line, the hint indented by two spaces, on stderr; stdout is empty.
- `exit-3-auth` a wrong password exits 3, `error` `server_failure`, with a `server_unavailable` event whose reason carries the server's `481`.
- `exit-3-unreachable` a port nobody listens on exits 3 with the same `error`.
- `exit-2-usage` an unreadable NZB, a bad `--rate`, or a missing argument exits 2 (`usage`; clap prints its own error without `--json`).
- `exit-7-disk-full` an NZB whose 32 MiB segments add up to a gigabyte more than the disk has free (measured with `df` when the journey runs) is refused when it is submitted: exit 7, `error` `disk_full`, a single `failed` event (no `job` event), a message `not enough free space on the disk that holds <work dir>: the job needs <n> and <m> is free`, and a hint to free space, put `work_dir` on a bigger disk or pass another `--output`. The server counts no connection and no BODY request, and neither `out/` nor a job directory in `work/` is left. Without `--json` the same two lines go to stderr.
- `exit-4-rerun` rerunning after a failure resumes: a `resumed` event for the segments that were written, and the same exit 4 `incomplete` while the article is still missing. `work_dir_mismatch` and `work_dir_in_use` (exit 2) are not driven here; the engine tests cover them.

Exit 4 also means `unrepairable` (see [unrepairable](./unrepairable.md)). Exit 5 is a missing or wrong archive password (see [password](./password.md)); exit 3 is also what [config-check](./config-check.md) returns.

## How to get to it (user POV)

- Run `fusenet download --json ...` in a script and read stdout and `$?`.
- Run `fusenet download ...` in a terminal and read stderr.

## Driving it with scripts/exit-codes.sh

Preconditions:

- `scripts/launch.sh --missing 0.2@fusenet.test` succeeded (the server answers `430` for the second article of the first file of the default payload, which has no PAR2 data) and `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/exit-codes.sh`. For each case it resets the work directory, runs `fusenet` through `capture.sh` and asserts the exit code, the last event's `error` and `exit_code`, and the case-specific evidence. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/exit-<case>/` and `$RUN/evidence/json-and-exit-codes/result.txt`.
- **Missing article by hand.** `scripts/reset.sh`, then `scripts/capture.sh exit-4 -- $FUSENET download --json --config $CONFIG -o $RUN/out $NZB`. Exit 4; `jq -c 'select(.event=="failed")' evidence/exit-4/stdout.txt` shows `"error":"incomplete"` and `"exit_code":4`; `ls $RUN/work/*/files` lists the files that were settled; `$RUN/out/post` does not exist. Adding `--download-only` exits 4 as well, with a `completed` event, and `$RUN/out/post` holds the three files.
- **Wrong password by hand.** `sed 's/verify-pw/nope/' $CONFIG > $RUN/bad.toml; chmod 600 $RUN/bad.toml`, then download with `--config $RUN/bad.toml`. Exit 3.

## Gotchas

- Each failing case leaves `work/<id>/` behind. Without `scripts/reset.sh` between cases a later case would resume the earlier one's progress and report a different count than its own. This is why the script resets first.
- The server must be launched with `--missing 0.2@fusenet.test`; on a normal launch the exit-4 case reports a failure (it exits 0), which is the harness telling you the precondition is unmet. Do not edit the case to expect 0.
- Message-ids are `<file index>.<part>@fusenet.test` with a 0-based file index and a 1-based part; `segment_missing` events number the file and segment 0-based, so part 2 of file 0 is `"file":0,"segment":1`.
- Exit codes 1 and 6 are not driven: `launch.sh` serves no RAR with a feature fusenet cannot unpack (7z and zip no longer exit 6, see [passthrough](./passthrough.md)). Exit 7 is driven only as the up-front `disk_full` refusal, by an NZB that claims more bytes than any disk has; a disk that fills part way is not something to do to a machine. When the work and output directories share a filesystem without hard links (vfat, exFAT, some SMB shares), every result is copied beside the download, so the refusal asks for room for both; no journey launches on such a filesystem, and `crates/fusenet/tests/space.rs` drives it when `FUSENET_TEST_NO_HARD_LINKS` names a directory on a vfat mount. 130 is in [interrupt](./interrupt.md), 5 in [password](./password.md), and exit 4 for a post that cannot be repaired in [unrepairable](./unrepairable.md).
- The old rule that every missing segment exits 4 is gone. Exit 0 now means the job's files verified, whatever it had to repair on the way; a post with PAR2 data that covers the loss exits 0 (see [repair](./repair.md)).
