# Interrupt

Pressing Ctrl-C (SIGINT) during `fusenet download` shuts the job down gracefully: it exits 130, reports `failed` with `error` `interrupted` when `--json` is on, keeps the partially downloaded files in the work directory and moves nothing into the output directory. A second Ctrl-C leaves at once with 130.

## Sub-features

- `int-exit` exit status 130 and a final `failed`/`interrupted` event with `exit_code` 130.
- `int-partial` the partial file stays in `work/<id>/files/`; `out/<name>/` does not exist.
- `int-early` the server received fewer `BODY` requests than the NZB has segments, and the process is gone.
- `int-rerun` rerunning the same command is refused with `work_dir_exists`; resume does not exist yet.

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
- Resume after an interrupt is an M5 feature. Today the rerun refusal is the correct behaviour and `interrupt.sh` asserts it; flip that assertion, and add a refetch count check, when M5 lands.
- Timing depends on `--slow`; do not raise the rate or shrink the file to speed the run up.
