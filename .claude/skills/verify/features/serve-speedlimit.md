# Serve: the speed limit and a timed pause

An app sets the download speed of `fusenet serve` with SABnzbd's `config&name=speedlimit` and pauses the queue for some minutes with `config&name=set_pause`, both with the full key. A limit is a percent of `bandwidth_max` (`[downloads]` in the config file) when `value` is 1 to 100 or ends in `%`, and bytes a second otherwise, with K, M and G in 1024s (`2M` is 2097152). `0` or an empty value lifts it. The limit is written to `rate_limit` in the config file in the largest unit that holds it exactly (`2MiB/s`, `400KB/s`; the Queue's speed menu writes it the same way), and the running job follows it within two seconds (`HP15` and `set_rate_limit` of the engine's phase 1 API in `docs/web-server/plan.md`). A timed pause is `pause_int`, the time left as `M:SS`.

## Sub-features

- `ssl-percent` `config&name=speedlimit&value=50`, with `bandwidth_max = "1MB/s"` in the file, answers `{"status":true}` and the file has `rate_limit` `500KB/s`. With a job running, over a window of 4 s that starts 2 s after the call, the news server is asked for 500000 B/s, within a fifth. The same for `value=25%` (sent as `25%25`): `rate_limit` `250KB/s` and 250000 B/s, set while the job runs.
- `ssl-absolute` `value=2M` answers `{"status":true}`, the file has `rate_limit` `2MiB/s`, and the rate over the same window is 2097152 B/s, within a fifth, set while the job runs. It is more than `bandwidth_max`, so the percent that goes with it is 100.
- `ssl-off` `value=0` answers `{"status":true}`, the file has no `rate_limit` any more, and the rest of the job, which would take over a minute at 250 kB/s, completes within 30 s (about a second in practice; the check is on wall time, not on a rate).
- `ssl-header` after each of those calls, `mode=queue` and `mode=fullstatus` say `speedlimit` (the percent of `bandwidth_max`, at most 100) and `speedlimit_abs` (bytes a second) as strings: `50` and `500000`, then `100` and `2097152`, then `25` and `250000`, then `100` and `0`. Before any limit they say `100` and `0`.
- `ssl-pause-int` `config&name=set_pause&value=1` answers `{"status":true}`, the queue header's `pause_int` is `1:00` or `0:5x`, `paused` is true and `status` is `Paused`. A job added meanwhile stays `Queued` and the news server is asked for no article for 2 s. `pause_int` counts down (`0:57` three seconds on). `set_pause&value=0` resumes: `pause_int` is `0`, `paused` is false, articles are asked for again, and the job completes with its folder byte for byte.

## How to get to it (user POV)

- An app's speed control, or `curl "$WEB_URL/api?mode=config&name=speedlimit&value=50&apikey=KEY"`. SABnzbd's own pause menu is `mode=config&name=set_pause&value=<minutes>`.

## Driving it with scripts/serve-speedlimit.sh

Preconditions: `PAYLOAD="big.bin:40000000" .claude/skills/verify/scripts/launch.sh --part-size 50000 --serve --serve-news`, then `scripts/doctor.sh` is all `ok`. There is no `--slow`: the test server answers as fast as the engine asks, so what is measured is the limit. At 250 kB/s the 40 MB cannot finish in the length of the journey, and with no limit the part left after the three windows (about 23 MB) goes in about a second.

- **`serve-speedlimit.sh`.** Puts `bandwidth_max = "1MB/s"` into the `[downloads]` table of `$WEB_DIR/config.toml` itself and reloads (`POST /native/v1/reload`, 200), sets `value=50` before any job exists, adds the post, and sets `2M`, `25%` and `0` while it runs. After every call it reads the queue header and `fullstatus`, and the config file for `rate_limit`; after the first three it measures the rate: the growth of the `bodies` counter in `$RUN/stats` over 4 s, starting 2 s after the call, times the article size (50000 bytes). Then `set_pause&value=1`, a second job added under the pause, 2 s of the counter standing still, `set_pause&value=0`, and the end of the job. At the end it deletes both history rows with their folders, so the run is clean. Evidence: `$RUN/evidence/serve-speedlimit/` (`rates.txt` has each window, `counters.txt` the pause's, `lifted.txt` what was left when the limit was lifted, the answer of each call, the queue under the limit and under the pause).

## Not driven yet

- A percent when no `bandwidth_max` is set: nothing changes and a warning is written, while the answer is still `{"status":true}`. A limit and a timed pause that survive a restart. `crates/fusenet-cli/tests/serve_speedlimit.rs` drives these.
- A timed pause that runs out by itself: the shortest is a minute, and the journey ends it with `set_pause&value=0`. See [serve-queue-control](./serve-queue-control.md) for what drives it.

## Gotchas

- The rate is the news server's count of `BODY` requests, not the client's own report. The engine limits decoded bytes and every article but a file's last is 50000 of them, so articles times 50000 is the rate the limit holds. The counter refreshes every 100 ms and a few articles are in flight at each end of the window, which is a few percent of a window of 4 s at 250 kB/s; the engine's own test holds a fifth either way and so does the journey. In the three runs made so far each window was 95 to 98 percent of its limit.
- The windows start 2 s after the call because the running job follows a new limit within two seconds, not at once.
- `speedlimit` is 100 for `2M` because it is more than `bandwidth_max`: the percent never goes over 100.
- A minute is the least a timed pause lasts, and the journey ends it with `set_pause&value=0` after a few seconds. `pause_int` is `1:00` right after the call, or `0:5x` when the machine is slow.
