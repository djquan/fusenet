# JSON events and exit codes

With `--json`, `fusenet download` reports everything as JSON lines on stdout and ends with exactly one `completed` or `failed` event whose `exit_code` equals the process's exit status. Without `--json` the same failures print `fusenet: <message>` on stderr with the same exit status.

## Sub-features

- `exit-0` completed, covered by [download-clean](./download-clean.md).
- `exit-4-incomplete` a segment the server answers `430` for makes the job fail with exit 4, `error` `incomplete`, a `segment_missing` event with reason `article_not_found`, and a message naming the count and the directory holding the partial files.
- `exit-3-auth` a wrong password exits 3, `error` `server_failure`, with a `server_unavailable` event whose reason carries the server's `481`.
- `exit-3-unreachable` a port nobody listens on exits 3 with the same `error`.
- `exit-2-usage` an unreadable NZB, a bad `--rate`, or a missing argument exits 2 (`usage`; clap prints its own error without `--json`).
- `exit-4-rerun` rerunning after a failure resumes: a `resumed` event for the segments that were written, and the same exit 4 `incomplete` while the article is still missing. `work_dir_mismatch` and `work_dir_in_use` (exit 2) are not driven here; the engine tests cover them.

## How to get to it (user POV)

- Run `fusenet download --json ...` in a script and read stdout and `$?`.
- Run `fusenet download ...` in a terminal and read stderr.

## Driving it with scripts/exit-codes.sh

Preconditions:

- `scripts/launch.sh --missing 0.2@fusenet.test` succeeded (the server answers `430` for the second article of the first file) and `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/exit-codes.sh`. For each case it resets the work directory, runs `fusenet` through `capture.sh` and asserts the exit code, the last event's `error` and `exit_code`, and the case-specific evidence. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/exit-<case>/` and `$RUN/evidence/json-and-exit-codes/result.txt`.
- **Missing article by hand.** `scripts/reset.sh`, then `scripts/capture.sh exit-4 -- $FUSENET download --json --config $CONFIG -o $RUN/out $NZB`. Exit 4; `jq -c 'select(.event=="failed")' evidence/exit-4/stdout.txt` shows `"error":"incomplete"` and `"exit_code":4`; `ls $RUN/work/*/files` lists the files that were settled; `$RUN/out/post` does not exist.
- **Wrong password by hand.** `sed 's/verify-pw/nope/' $CONFIG > $RUN/bad.toml; chmod 600 $RUN/bad.toml`, then download with `--config $RUN/bad.toml`. Exit 3.

## Gotchas

- Each failing case leaves `work/<id>/` behind. Without `scripts/reset.sh` between cases a later case would resume the earlier one's progress and report a different count than its own. This is why the script resets first.
- The server must be launched with `--missing 0.2@fusenet.test`; on a normal launch the exit-4 case reports a failure (it exits 0), which is the harness telling you the precondition is unmet. Do not edit the case to expect 0.
- Message-ids are `<file index>.<part>@fusenet.test` with a 0-based file index and a 1-based part; `segment_missing` events number the file and segment 0-based, so part 2 of file 0 is `"file":0,"segment":1`.
- Exit codes 1, 5, 6, 7 and 130 are not driven here, except 130 in [interrupt](./interrupt.md); 5 and 6 need password and archive support (M9).
