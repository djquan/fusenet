# Serve: a crash at any point, then a restart

`fusenet serve` writes durable state before it reports success, and every start step is safe to rerun (`HP2` of `docs/web-server/plan.md`). The journey kills the real server at each named point with `FUSENET_CRASH_AT=<point>` (the process aborts: SIGABRT, exit 134), starts it again, and the job ends `Completed` under the same id. The points are in a second build, `cargo build -p fusenet-cli --features crash-points`.

## Sub-features

- `srs-crash` for each of `after_first_submit_commit`, `mid_post`, `mid_publish`, `after_wait_ok`, `after_post_step_commit`, `after_acknowledge` and `before_outcome_commit`, the server started with that point dies of SIGABRT (exit 134) with a job added and not `Completed`. A crash that never fires is a failure.
- `srs-left` what the crash leaves on disk is what HP2's table says: `after_first_submit_commit` no work directory and no folder, `mid_post` a work directory and no folder, `mid_publish` a half-filled folder (at least one file, not all) and a work directory, `after_wait_ok` and every point after it a full folder equal to the post.
- `srs-resume` the server started again with no crash point and the same boot id (`FUSENET_BOOT_ID=boot-1`, so there is no power-loss rule) finishes the job: the same `nzo_id` ends `Completed`, `storage` is `$WEB_COMPLETE/tv/<name>`, the folder is the post byte for byte, history has one row for it (none archived), the queue is empty and no work directory is left.
- `srs-rename` `mid_rename` is in the loop over the renames of a job's server step. No job plans a rename before M5 (`post::plan` returns none), so the point cannot fire from here: the journey prints a SKIP line and asserts the job completes with the point set. When M5's deobfuscation lands, the point will fire, and the same journey will check the restart.

## How to get to it (user POV)

- A crash is `kill -9` or a power cut; the user sees the server start again and the job go on. `FUSENET_CRASH_AT` is a build with `--features crash-points` only, and does nothing in the release binary.

## Driving it with scripts/serve-restart.sh

Preconditions: `PAYLOAD="a.bin:900000 b.bin:300000 c.bin:12345" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-crash-points --slow 300000`, then `scripts/doctor.sh` is all `ok`. The launch builds the second binary (`target/crash-points/`, a few minutes the first time) and runs it as the server with `FUSENET_TEST_TUNING=quick` and `FUSENET_BOOT_ID=boot-1`; `$FUSENET` in `env.sh` is that binary. The payload is 1.2 MB, which at 300 kB/s for each of four connections is a second of downloading, with three files so that `mid_publish` finds a folder half full.

- **`serve-restart.sh`.** Stops the server the launch started (SIGTERM), then for each point starts its own (`start_web FUSENET_CRASH_AT=<point>`), adds a job named `Crash.<point>`, watches until the process ends, reads the exit status and the disk, starts the server again without the point and checks the job. One server is left running at the end, and `web.pid` is its pid, so cleanup stops it. Evidence: `$RUN/evidence/serve-restart-<point>/` (`add.json`, `states.txt`, `left-by-the-crash.txt`, `slot.json`), `$RUN/web.exit.<pid>` for each server's exit status, and `$RUN/web.out`, `web.err` and `web/logs/fusenet.log` for all the starts.

## Gotchas

- The log of each restart after a crash says `the last run did not stop cleanly`; the same boot id keeps the power-loss rule from running. `crates/fusenet-server/tests/dispatch_crash.rs` covers the power-loss rule (`mid_power_loss`, a different boot id) and `mid_delete`, which this journey does not.
- The journey cannot see the row's phase at the crash. What it sees is the process (exit 134), the disk, and the end state; `crates/fusenet-server/tests/dispatch_crash.rs` reads the store.
- Each start of the server is a real process on the same port. A start that finds the port busy for a moment shows as the `server starts` assertion failing.
