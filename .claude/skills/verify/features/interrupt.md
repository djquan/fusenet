# Interrupt

Pressing Ctrl-C (SIGINT) during `fusenet download` shuts the job down gracefully: it exits 130, reports `failed` with `error` `interrupted` when `--json` is on, keeps the partially downloaded files and the resume journal in the work directory and moves nothing into the output directory. A second Ctrl-C leaves at once with 130. Running the same command again resumes the job, see [resume](./resume.md).

## Sub-features

- `int-exit` exit status 130 and a final `failed`/`interrupted` event with `exit_code` 130.
- `int-partial` the partial file stays in `work/<id>/partial/file-<n>` beside `work/<id>/journal`, as it is, not finished under its name; `out/<name>/` does not exist.
- `int-early` the server received fewer `BODY` requests than the NZB has segments, and the process is gone.
- `int-message` the `failed` event's message says that running the job again resumes it.
- `int-rerun` rerunning the same command resumes: a `resumed` event with segments already written, and exit 0.

## How to get to it (user POV)

- Start a download in a terminal and press Ctrl-C.
- Send `kill -INT <pid>` from a script, which is what the journey does.

## Driving it with scripts/interrupt.sh

Preconditions:

- `PAYLOAD="big.bin:6000000" .claude/skills/verify/scripts/launch.sh --slow 800000 --part-size 100000` succeeded: one 6 MB file in 60 articles, served at about 800 KB/s, so the download lasts several seconds. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/interrupt.sh`. It starts `fusenet download --json` in the background, polls its stdout until a `progress` event shows more than 200000 bytes done, sends `kill -INT`, waits, and asserts every sub-feature above. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/interrupt/` (command, stdout, stderr, exit-code, server-stats) and `$RUN/evidence/interrupt-rerun/`.
- **By hand.** Run the `fusenet download` command from `$RUN/evidence/interrupt/command.txt` in a terminal, press Ctrl-C after the bar moves, and read `echo $?` (130).

## Gotchas

- Use the default launch payload and the download finishes before the signal lands, so the journey reports a failure on `bytes were flowing before the interrupt`. That is a precondition failure; relaunch with the slow payload.
- Send the signal to the `fusenet` pid, not to a shell wrapper. The script backgrounds the binary directly for that reason.
- The refetch count after a resume is checked by [resume](./resume.md), not here.
- Timing depends on `--slow`; do not raise the rate or shrink the file to speed the run up.
