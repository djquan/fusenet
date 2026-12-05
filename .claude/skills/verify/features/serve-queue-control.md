# Serve: pause, resume, priority and delete

An app changes the queue of `fusenet serve` with SABnzbd's `queue` actions and the queue-wide `pause` and `resume`, all with the full key. The queue runs one job at a time (`HP1` of `docs/web-server/plan.md`, "From M4" column): pausing the active job in its first download pass suspends it, which frees the slot for the next job; the queue's pause keeps the slot with the job paused in place, unless a `Force` job waits; and a job of a strictly higher priority takes the slot once the job has run 30 s with over 60 s left.

## Sub-features

- `sqc-list` `mode=queue` lists the active job `Downloading` and the others `Queued`, with `priority` as a name (`Normal`, `High`).
- `sqc-pause-one` `queue&name=pause&value=<id>` answers `{"status":true,"nzo_ids":["<id>"]}` and the job is `Paused`, the queue header's `paused` stays false; `queue&name=resume&value=<id>` puts it back to `Queued`.
- `sqc-suspend` `queue&name=pause&value=<id>` of the active job answers `{"status":true,"nzo_ids":["<id>"]}`, the job is `Paused`, its work directory stays, and the slot is free: the next job's articles are asked for and the two jobs behind it complete while none of the paused job's articles is. Resumed, it completes having fetched again at most the four articles that were in flight.
- `sqc-pause-all` `mode=pause` answers `{"status":true}`, the header says `paused: true` and `status: Paused`, the articles stop for 2 s and the jobs behind stay untouched; `mode=resume` answers `{"status":true}` and the articles flow again.
- `sqc-priority` `queue&name=priority&value=<id>&value2=1` answers `{"position":N}` with N the place the job now has in the queue, lists it before the others of Normal priority, shows `High`, and runs it before them, after the active job, which has not run the 30 s a higher priority waits for. An unknown id answers `{"position":-1}`.
- `sqc-preempt` a job added `priority=1` a few seconds after the active one starts waits (the active job keeps the slot and none of the new job's articles is asked for), and 30 s after the active job started, with nothing else to wake the server, it takes the slot: the active job is `Queued`, not `Paused`, its work directory stays, the new job completes, and the first goes on fetching again at most four articles.
- `sqc-force` with the queue paused (`mode=pause`), a job added `priority=2` completes while the queue's `paused` is still true, and the job it took the slot from is `Queued`, with none of its articles asked for until `mode=resume`.
- `sqc-delete` `queue&name=delete&value=<id>&del_files=1` answers `{"status":true,"nzo_ids":["<id>"]}` and the job is in neither list; a job that never ran has none of its articles asked for. Deleting the active job cancels it, its work directory is gone, nothing is published, and the next job runs and completes.
- `sqc-keys` with the NZB key (`apikey=`), every one of these modes is `403 API Key Incorrect`, with no key `403 API Key Required`, and nothing changes.

## How to get to it (user POV)

- The queue page of an app, or `curl "$WEB_URL/api?mode=queue&name=pause&value=<id>&apikey=KEY"`.

## Driving it with scripts/serve-queue-control.sh

Preconditions: `PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" .claude/skills/verify/scripts/launch.sh --part-size 100000 --serve --serve-news --slow 300000`, then `scripts/doctor.sh` is all `ok`. With 100,000-byte articles and four connections of 300 kB/s each, the big job takes five seconds of downloading and the two others about a second each. The journey cuts three NZBs from `post.nzb`, one for each file (`$RUN/a.nzb`, `b.nzb`, `c.nzb`).

- **`serve-queue-control.sh`.** Round one adds A, B and C and drives `sqc-list`, `sqc-pause-one`, `sqc-pause-all` and `sqc-priority`, then waits for the three to complete and reads the order they completed in (A, C, B). Round two adds three jobs and drives `sqc-suspend`. Round three adds three jobs again and drives `sqc-keys` and `sqc-delete`. Evidence: `$RUN/evidence/serve-queue-control/` (the queue at each step, the answers, `counters.txt` with the server's counters across each 2 s window, `order.txt`, `suspend-refetched.txt`) and `$RUN/evidence/serve-queue-control-*/` for each curl of `sqc-keys`.

Preconditions for the other script: `PAYLOAD="a-big.bin:60000000 b-mid.bin:1000000 c-mid.bin:1000000" .claude/skills/verify/scripts/launch.sh --part-size 100000 --serve --serve-news --slow 100000`, then `scripts/doctor.sh` is all `ok`. With four connections of 100 kB/s each, A is 150 s of downloading and B and C 2.5 s each. The plan's own clocks run, so the journey takes about a minute.

- **`serve-queue-suspend.sh`.** Adds A, then B at `priority=1` four seconds in, and drives `sqc-preempt` (A keeps the slot for 4 s, loses it 30 s after it started, resumes after B), then `mode=pause` and a `priority=2` job for `sqc-force`, then deletes A. Evidence: `$RUN/evidence/serve-queue-suspend/` (the queue before the preemption, after it and after the Force job, `preempt-time.txt` with the seconds A held the slot, `counters.txt`).

## Not driven yet

- A pause, a higher priority or a `Force` job meeting a job past its first download pass (a recovery fetch, verifying, repairing, unpacking): the dispatcher never suspends it. The windows last under two seconds for these fixtures, so `crates/fusenet-server/tests/dispatch_suspend.rs` and `crates/fusenet-cli/tests/serve_suspend.rs` drive them against a slow server.
- `pause_int`, the countdown of a timed pause, is driven by [serve-speedlimit](./serve-speedlimit.md) (`ssl-pause-int`). A timed pause that runs out by itself is not: the shortest is a minute, and `a_timed_pause_ends_by_itself_and_the_queue_runs` in `crates/fusenet-server/tests/dispatch.rs` drives it.
- A history delete of a row that is still in post-processing: the window is milliseconds. `crates/fusenet-server/tests/dispatch_rule.rs` holds the rule for it, and `dispatch.rs` the deletes that can be driven.

## Gotchas

- The checks that articles stop wait 1.2 s first, so the ones in flight land, and then read the server's counter twice, 2 s apart. The counter refreshes every 100 ms.
- The order the three complete in is read from polls 100 ms apart. C and B each last about a second, which keeps the order clear of the polling.
- After a global pause the active job's own status is not asserted; the journey records the queue in `queue-all-paused.json`.
