# Serve: pause, resume, priority and delete

An app changes the queue of `fusenet serve` with SABnzbd's `queue` actions and the queue-wide `pause` and `resume`, all with the full key. M3 runs one job at a time: pausing the active job keeps the slot (nothing else starts), and a higher priority does not preempt (`HP1` of `docs/web-server/plan.md`, M3 column).

## Sub-features

- `sqc-list` `mode=queue` lists the active job `Downloading` and the others `Queued`, with `priority` as a name (`Normal`, `High`).
- `sqc-pause-one` `queue&name=pause&value=<id>` answers `{"status":true,"nzo_ids":["<id>"]}` and the job is `Paused`, the queue header's `paused` stays false; `queue&name=resume&value=<id>` puts it back to `Queued`.
- `sqc-pause-active` pausing the active job in place stops its articles (the server's `bodies` counter does not move for 2 s) and keeps the slot: the two jobs behind it are not started, and none of their articles is asked for. Resuming it goes on at once.
- `sqc-pause-all` `mode=pause` answers `{"status":true}`, the header says `paused: true` and `status: Paused`, the articles stop for 2 s and the jobs behind stay untouched; `mode=resume` answers `{"status":true}` and the articles flow again.
- `sqc-priority` `queue&name=priority&value=<id>&value2=1` answers `{"position":N}` with N the place the job now has in the queue, lists it before the others of Normal priority, shows `High`, and runs it before them, after the active job, which it does not preempt. An unknown id answers `{"position":-1}`.
- `sqc-delete` `queue&name=delete&value=<id>&del_files=1` answers `{"status":true,"nzo_ids":["<id>"]}` and the job is in neither list; a job that never ran has none of its articles asked for. Deleting the active job cancels it, its work directory is gone, nothing is published, and the next job runs and completes.
- `sqc-keys` with the NZB key (`apikey=`), every one of these modes is `403 API Key Incorrect`, with no key `403 API Key Required`, and nothing changes.

## How to get to it (user POV)

- The queue page of an app, or `curl "$WEB_URL/api?mode=queue&name=pause&value=<id>&apikey=KEY"`.

## Driving it with scripts/serve-queue-control.sh

Preconditions: `PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" .claude/skills/verify/scripts/launch.sh --part-size 100000 --serve --serve-news --slow 300000`, then `scripts/doctor.sh` is all `ok`. With 100,000-byte articles and four connections of 300 kB/s each, the big job takes five seconds of downloading and the two others about a second each. The journey cuts three NZBs from `post.nzb`, one for each file (`$RUN/a.nzb`, `b.nzb`, `c.nzb`).

- **`serve-queue-control.sh`.** Round one adds A, B and C and drives `sqc-list`, `sqc-pause-one`, `sqc-pause-active`, `sqc-pause-all` and `sqc-priority`, then waits for the three to complete and reads the order they completed in (A, C, B). Round two adds three jobs again and drives `sqc-keys` and `sqc-delete`. Evidence: `$RUN/evidence/serve-queue-control/` (the queue at each step, the answers, `counters.txt` with the server's counters across each 2 s window, `order.txt`) and `$RUN/evidence/serve-queue-control-*/` for each curl of `sqc-keys`.

## Not driven yet

- Suspending a job, preemption by a higher priority, and a `Force` job under a paused queue: M4 (`Engine::suspend`). In M3 a higher priority waits for the active job.
- `pause_int` (a timed pause) and a pause that ends by itself: M5. `crates/fusenet-server/tests/dispatch.rs` drives a timed pause.
- A history delete of a row that is still in post-processing: the window is milliseconds. `crates/fusenet-server/tests/dispatch_rule.rs` holds the rule for it, and `dispatch.rs` the deletes that can be driven.

## Gotchas

- The checks that articles stop wait 1.2 s first, so the ones in flight land, and then read the server's counter twice, 2 s apart. The counter refreshes every 100 ms.
- The order the three complete in is read from polls 100 ms apart. C and B each last about a second, which keeps the order clear of the polling.
- After a global pause the active job's own status is not asserted; the journey records the queue in `queue-all-paused.json`.
