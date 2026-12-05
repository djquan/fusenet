# Serve: outages and a full disk hold jobs

When no news server can deliver articles, or the disk cannot take a job, `fusenet serve` keeps the job in the queue with a label that says why, writes no failed row (Sonarr would blocklist the release), and goes on under the same `nzo_id` when the cause is gone (`HP17` and `HP20` of `docs/web-server/plan.md`). The journey breaks the client's side, never the test server's behaviour, which cannot change after its launch.

## Sub-features

- `sho-refused` the news server's password in `$WEB_DIR/config.toml` is wrong, and the server is restarted on that file. Two jobs are added. The first, which met the outage, is `Queued` with `labels` exactly `["HELD: no news server delivers articles"]`; the second waits behind it, `Queued`. The queue header's `paused` is false, history keeps the rows it had, the server's `bodies` counter does not move, and `fullstatus.warnings` holds `server 1 cannot be used: authentication failed: 481 ...` and a warning that the first job is held. The password put right and the server restarted, both jobs complete under their ids with the post byte for byte, one history row each, no label left.
- `sho-dead-port` the same with the server's port changed to one nothing listens on. The warning says `Connection refused`.
- `sho-no-server` the file has no `[[server]]` at all and the server is restarted on it. Two jobs added: both are `Queued` with `labels` exactly `["HELD: no news server configured"]`. The `[[server]]` put back and the file reloaded (`POST /native/v1/reload` with the full key, no restart: `web.pid` is the same process) builds the engine, and both jobs complete under their ids.
- `sho-disk` the work and complete folders are on a tmpfs under `/dev/shm`, a filler of a quarter of its free space (at most 768 MiB) taken under a lock, and an NZB that lists (free with the filler + half of the filler) bytes in 8,000,000-byte segments, with message ids no server has, is added beside a small normal job. The big job is `Queued` with `labels` `["HELD: not enough free disk space"]` and nothing of it is asked of the server; the small job completes meanwhile. Removing the filler makes the big job lose its label (it is submitted, under the same id) and it then fails, because no server has its articles; a history delete with `del_files=1` takes its files.

## How to get to it (user POV)

- An expired account, a provider outage, or a full disk: the queue stops, each held job shows why, and the downloads go on by themselves when the news server answers or the room returns.

## Driving it with scripts/serve-hold.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-crash-points`, then `scripts/doctor.sh` is all `ok`. The second build is needed for `FUSENET_TEST_TUNING=quick`: a probe of held servers comes after 1 s, not 30 s, so the journey does not wait for the plan's schedule.

- **`serve-hold.sh`.** Runs the four sub-features in order, with `scripts/common.sh`'s `start_web` and `stop_web` for the restarts, and ends with the server running on the original folders. The tmpfs directory `/dev/shm/fusenet-verify-<pid>` and its filler are removed on every exit, a failure or a signal included (a `trap`). The lock is `flock` on `/dev/shm/fusenet-disk-filler.lock`, the file the tests' `DiskFiller` locks, held from before the filler is written until the big job is released, and given up before the server restarts so that the server does not inherit it. Evidence: `$RUN/evidence/serve-hold-<case>/` with the held slots (`first-held.json`, `second-held.json`), the queue and `fullstatus` while held, and the done slots; `$RUN/config-before-serve-hold.toml` is the file as the launch wrote it.

## Gotchas

- In M3 a `[[server]]` edit applies at a restart (`HP15`: the engine fixes its servers at `Engine::new`; `Engine::set_servers` is M4). So `sho-refused` and `sho-dead-port` break and repair the file by restarting the server, and a reload of an edited password changes nothing. The restart path is also the real one: a held row stays held across the restart and the first probe releases it (the log says `a server answers again; the held jobs are queued`).
- Only the job that met the outage carries the `HELD: no news server delivers articles` label. The ones behind it are `Queued` with no label, because the dispatcher submits nothing while any row is held for `servers`. With no engine at all (`sho-no-server`), every waiting job carries `HELD: no news server configured`.
- `/dev/shm` is shared with every process on the machine. The disk sub-feature takes the lock that every filler of the tests takes, so no other filler is on `/dev/shm` meanwhile, and reads the size the big job lists after the filling: the free space with the filler plus half of it. Anything else that takes or gives back less than half the filler (at most 384 MiB) in either direction changes neither verdict; something that moves more than that at the same time still can. It prints `SKIP` and passes when `/dev/shm` is missing or not writable, or `fallocate` or `flock` is not installed.
- The probe of held servers, the outage shapes that need a server that drops every body, and a server that closes every session need faults the test server cannot change after launch: `crates/fusenet-cli/tests/serve_holds.rs` drives them.
