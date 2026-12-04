# Review: engine, queue, state and failure

Lens: where the plan (`web-plan:docs/web-server/plan.md`) meets fusenet's engine at `b4dd295`. Code cited as `crates/fusenet/src/<file>:<line>` at that commit (extracted read-only from the `web-plan` branch). Plan cited by section and line of `plan.md`. Labels: **read** (seen in code or doc), **inferred** (reasoned from code), **guess**.

## Summary

| # | Sev | Finding | Plan section |
| --- | --- | --- | --- |
| F1 | BLOCKER | A news-server outage or a bad login fails the whole queue, job after job, and the arrs blocklist every release | HP1, HP17, Job lifecycle, FailureKind |
| F2 | MAJOR | The resolved `output_dir` is not stored, so resubmits after a category, `dir` or `complete_dir` change aim at a different target than the journal and the publish marker | Data model, HP2, HP4 |
| F3 | MAJOR | The server's folder name and the engine's directory name are computed by two different rules; the engine truncates and can fall back to the NZB title, so `storage` can name a folder that does not exist | HP4 |
| F4 | MAJOR | `suspend` as sketched cannot be called by the dispatcher while the follower owns `wait(self)`; its ack does not mean the job has ended; it is dropped while closing; and an immediate resubmit hits `AlreadyRunning` or `WorkDirInUse`, which the plan maps to Failed | HP1, Engine API phase 1 |
| F5 | MAJOR | Pausing a job in post-processing suspends it and throws away verify, repair and unpack work | HP1 table |
| F6 | MAJOR | The input to the server's post-steps (`JobReport.files`) is never persisted; the `OutputExists` and `finished_earlier` restart branches skip deobfuscation and scripts | HP2, restart sequence |
| F7 | MAJOR | Power loss: the NZB rename is not made durable before the row commit, published files are never synced before `Completed`, and a resumed journal can vouch for bytes that never reached the disk | HP2, G8 |
| F8 | MAJOR | NZB retention and the startup orphan sweep race with adds in flight and can delete an acknowledged job's NZB | Data model retention, HP2 crash table |
| F9 | MAJOR | `SubmitError::DiskFull` pauses the whole queue: a job that is bigger than the free space livelocks against the watchdog's hysteresis; `JobError::DiskFull` auto-retry has no state in the lifecycle | HP17, Job lifecycle |
| F10 | MAJOR | Retry re-picks the folder, so a job that failed mid-publish leaves a half-filled folder in `complete_dir` and needs the space twice | HP2 Retry, Job lifecycle |
| F11 | MAJOR | No data-dir lock: two server processes on one data dir both dispatch, and the loser marks the winner's running job Failed | Process model |
| F12 | MAJOR | Folder uniqueness ignores history rows, so `del_files` on an old archived row can delete a newer job's folder | HP4 |
| F13 | MAJOR | `release` and `job` use reusable rowids, and `release` is pruned while `job.release_id` and `grab.release_id` point at it | Data model |
| F14 | MAJOR | The crash tests kill only at states visible from outside, which cannot reach the windows where the crash-ordering bugs above live | HP2 Proof, verify journeys |
| F15 | MAJOR | Phase 2: a user resume reaches a yielded holder and reopens its connections while the borrower holds the slot; `ensure_room` overcommits across overlapping jobs; restart ordering | Phase 2 |
| F16 | MAJOR | HP11's shared response cache has no size bound and is missing from HP16 | HP11, HP16 |
| F17 to F30 | MINOR | Listed below | various |

## Findings

### F1. BLOCKER: a server outage turns the queue into Failed history

**Section.** HP1 dispatch table, HP17, Job lifecycle (`Active --> Failed: engine wait() Err (not Interrupted)`), Engine API `is_transient`.

**Evidence (read).**
- An auth or protocol failure while connecting disables the server for the job at once (`scheduler/trouble.rs:19-23`). When no server is usable, the job fails with `AllServersFailed` (`scheduler/trouble.rs:102-104`). With no progress for `stall_limit` (600 s, `tuning.rs:75`) the job also fails with `AllServersFailed` (`scheduler/trouble.rs:146-162`).
- The lifecycle sends every `wait()` error except `Interrupted` to `Failed`. The dispatcher then submits the next head, which fails the same way.
- The arrs map a history `Failed` to a failed download, blocklist the release and search again (research `sabnzbd-api.md` lines 312-315, "History mapping").

**Scenario.** The provider account expires, or its auth backend has a 10-minute outage. Job 1 connects, gets `481`/`502` on AUTHINFO, fails in seconds. Job 2, 3, ... N follow. Each becomes a Failed history row, Sonarr blocklists N good releases and burns N more indexer grabs re-searching. A network outage does the same at 10 minutes per job. SABnzbd keeps the queue and retries the servers (**inferred** from its server penalty behaviour; not checked in source).

**Change to the plan.**
1. Add a `held` state to the lifecycle: `Active --> Waiting(hold = servers)`, same `nzo_id`, same folder. The queue shows it `Queued` (or `Paused` with a warning).
2. Dispatcher rule: on `FailureKind::ServerFailure` (and on `Incomplete` when any server was disabled during the job, see `JobEvent::ServerUnavailable`), hold the job, pause dispatch, raise a warning, and probe with `check_servers` on a backoff (30 s, 1, 2, 5, 10 min). Resume dispatch when one server passes.
3. Define `is_transient` in the plan as a table: `ServerFailure`, `DiskFull`, `Io` with `ENOSPC`/`EIO`, `Interrupted` are transient; the rest are not. Only transient errors take the hold edge; none of them ever writes a Failed history row while the hold is active.
4. Test: e2e with `fusenet-testserver` set to reject auth, three jobs queued; assert all three stay in the queue with the same `nzo_id`s and history stays empty; fix the server; all three complete.

### F2. MAJOR: the resubmit identity is incomplete

**Section.** Domain types (`JobRow`, plan lines 243-260), Data model, HP2 ("never re-pick the folder"), HP15 (`[[category]]` "for the next add or dispatch").

**Evidence (read).**
- The engine's target is `options.output_dir.join(name)` (`engine.rs:196`). `was_publishing` compares the stored marker with that exact target (`workdir.rs:155-158`), and `finished` decodes the `published` record only for that exact target (`workdir.rs:177-189`, `workdir.rs:292`).
- `JobRow` stores `folder` and `category` but no output dir; the output dir is re-derived from `complete_dir` and the category's `dir` at each submit. The engine survey said to persist the resolved `output_dir` (`engine-survey.md` §3.5, "persist ... the resolved `name`, `output_dir`, ..."); the plan dropped it.

**Scenario.** Job is mid-publish into `/complete/tv/X` and the process is killed. The user edits category `tv` to `dir = "series"` (or the job's category is changed with `change_cat`, a Tier 2 mode) before the restart. Resubmit targets `/complete/series/X`: `was_publishing` is false, `refuse_occupied` passes, the job republishes everything into the new folder, and `/complete/tv/X` stays half full forever. Same with `complete_dir` changes, and with a suspended job whose category changed while it waited.

**Change to the plan.**
- Add `target TEXT` (absolute `<complete_dir>/<category dir>/<folder>`) to `job`, set in the same commit as `folder` at first submit, and pass `output_dir = parent(target)`, `name = file_name(target)` on every resubmit, retry included.
- State the rule for edits after first submit: `change_cat`, `queue rename`, a category `dir` change and a `complete_dir` change do not change `target` while the engine owns the job. The server applies them in its `Moving` step: rename the folder to the new category dir (same filesystem) or leave it and log, then update `storage`. History `name` follows the final folder name.
- Note in HP15 that `[[category]] dir` and `complete_dir` changes apply to jobs not yet submitted.

### F3. MAJOR: two directory-name rules

**Section.** HP4 "Folder name" and "History `name`".

**Evidence (read).** The engine turns `JobOptions::name` into a directory with its own rule: controls and slashes become `_`, the name is trimmed and truncated to `MAX_NAME_BYTES - 16` bytes, and a name that is empty, `.`, `..` or all underscores is rejected, in which case the engine falls back to the NZB title, then the file stem, then `job-<id>` (`names.rs:72-110`). The plan's server computes the folder "made safe as one path component", adds `.1`, `.2`, and stores it, and history reports it.

**Scenario.** A 300-byte job name: the server stores `<300 bytes>.1`; the engine truncates to about 239 bytes and drops the `.1`, so two jobs collide on one target (the second gets `OutputExists` and, on restart, the first is recorded as the second's output). A name the engine rejects (`"___"`) lands in the NZB title's folder while history `storage` names the stored folder, which does not exist; Sonarr's import fails.

**Change to the plan.** Export the engine's rule (`pub fn job_directory_name(&str) -> Option<String>`) and have the server apply its numbering to the engine's output, truncating the base so the suffix survives. After `submit`, assert `handle.name() == folder` and fail loudly in debug builds. Make the "folder exists" check case-insensitive, as `NameRegistry` already is (`names.rs:112-137`), because SMB and some NAS shares are.

### F4. MAJOR: `suspend` as sketched does not fit the engine or the dispatcher

**Section.** HP1, Process model rule "Only the dispatcher calls ... `suspend`", Engine API phase 1 `suspend(&self)`.

**Evidence (read).**
1. `JobHandle::wait(self)` consumes the handle (`job.rs:92`), and the plan hands the handle to the follower (`D->>F: follow(handle)`). The dispatcher then has no handle to call `suspend(&self)`, `pause` or `cancel` on.
2. Control calls return on the scheduler's ack (`job.rs:84-89`), long before the task ends: closing takes up to `GOODBYE` = 2 s plus the writers' drain (`scheduler/ending.rs:182-215`).
3. While the job post-processes, publishes or closes, the scheduler reads its inbox through `note_while_closing`, which acks Pause and Resume as no-ops and drops anything else (`scheduler/ending.rs:240-254`, called from `scheduler/post.rs:66` and `scheduler/ending.rs:108`). A new `Control::Suspend` would fall into `_ => {}`, its ack sender dropped. A publish ignores shutdown by design (`scheduler/ending.rs:85-88`). So a suspend can be lost and the job can still end `Ok`.
4. The job's `RunningGuard` is dropped after the outcome is sent (`engine.rs:334-338`): even after `wait()` returns, a resubmit can get `SubmitError::AlreadyRunning` (`engine.rs:262-270`). Before `wait()` returns, the journal lock is still held (`journal.rs:483`, released in `close`, `journal.rs:586-591`), giving `WorkDirInUse`.
5. The plan maps "other SubmitError" to Failed (restart sequence) and says nothing for normal dispatch.

**Scenario.** The user pauses the active job and resumes it a second later (LunaSea and nzb360 make this one tap each). The dispatcher suspends, sees the ack, the row goes back to Waiting, the job is head again, `submit` returns `AlreadyRunning` or `WorkDirInUse`, and the job is failed.

**Change to the plan.**
- Engine API: `JobHandle::control() -> JobControl` (Clone: `pause`, `resume`, `cancel`, `suspend`), and `wait(self)` stays with the follower. `suspend` handled in every inbox loop: halts post-processing at the next checkpoint as shutdown does (`scheduler/post.rs:71-75`), and during publish answers "too late" so the caller knows the job will complete.
- Drop the `RunningGuard` before sending the outcome (`engine.rs:334-338`), so `wait()` returning means the id is free.
- Dispatcher invariant: a row is engine-owned from `submit` until its `wait()` resolves, whatever was requested. Commit order for suspend: commit the row's new state (`paused = 1` or `phase = waiting`), send suspend, await the follower's `wait()`, then submit the next head. A crash in between leaves at most one `active` row, as the restart sequence assumes.
- A table for `SubmitError` in dispatch: `DiskFull` hold (F9), `AlreadyRunning`/`WorkDirInUse` retry after the owner ends (never Failed), `EngineShutDown` leave active, `InvalidNzb`/`NothingToDownload`/`WorkDirMismatch` Failed, `OutputExists` see F6, `Io` hold and warn.

### F5. MAJOR: pausing a post-processing job discards its post-processing

**Section.** HP1 table: "User pauses the active job: `suspend` it"; "Active job is in Verifying, Repairing or Extracting: Never preempt".

**Evidence (read).** The "never preempt" row covers only a higher-priority head. A user pause goes to `suspend`, and the plan says suspend in post-processing "takes effect at the next checkpoint". A resubmit reruns verify, repair and unpack from the start (plan HP2 "Mid post-processing"; `scheduler/post.rs:18-37` starts a fresh `PostProcessor`). The plan also puts these jobs in SABnzbd's history list (HP3), where SABnzbd offers no per-job pause.

**Change.** Per-job pause on a job whose live stage is Verifying, Repairing, Extracting, or Downloading after Verifying (recovery fetch) records `paused = 1` for the record and does not suspend; answer `{"status":true}`. Narrow the preemption rule to "first-pass Downloading or Submitted" so a recovery fetch is not preempted either (a suspend there reruns the whole verify).

### F6. MAJOR: the server's post-steps have no durable input

**Section.** HP2 "During server steps: redo idempotent steps", restart sequence `alt post_step set` and `else OutputExists -> completed`, HP4 deobfuscation "a pure planner over `JobReport.files`".

**Evidence (read).** `JobReport` exists only in the follower's memory. After `wait()` returns `Ok`, the engine has already deleted the work dir (`finish.rs:146`), so a resubmit returns `finished_earlier` (only if the run died during the deletion, `workdir.rs:177-189`) or `OutputExists`. Once deobfuscation renamed one file, `finished()` no longer sees every recorded file (`workdir.rs:184-187`), so it is `OutputExists`.

**Walk.**
- Kill after `wait()` returns `Ok` and before `post_step = moving` commits: restart sees `active`, resubmit gives `OutputExists`, the plan records `Completed` without deobfuscation or script. Sonarr may then import obfuscated file names.
- Kill half way through deobfuscation renames: restart sees `post_step = moving`, but the planner's input (`JobReport.files`) is gone and half the files have new names; "redo" has nothing to redo from.

**Change.** In the `post_step = moving` commit, store the step's input: the published file list and the planned renames (`[{from, to}]`) as JSON. Each rename is idempotent (skip when `from` is gone and `to` exists). Route both `OutputExists` and `finished_earlier` into the post-steps with the file list read from the folder, not straight to `Completed`. Store a `script_started` timestamp before spawning the script.

### F7. MAJOR: power loss breaks three of the plan's durability claims

**Section.** HP2 "Add" and crash table, G8, data model ("temp file, fsync, rename, before the row commit").

**Evidence.**
- The plan fsyncs the NZB temp file and renames it, but does not fsync `nzb/` after the rename. With `synchronous=FULL` the row commit is durable while the rename may not be. After a power loss the row is `waiting` and its file is missing; startup marks it Failed "NZB file lost": an acknowledged add is lost (**inferred**, standard POSIX rename durability).
- The engine never syncs downloaded data or the publish: the only `sync_all` in the crate is in the cross-filesystem copy (`fsutil.rs:80`). A same-filesystem publish is a hard link of unsynced pages (`finish.rs:115`). The server then commits `Completed` durably. After a power loss, history says `Completed` and the folder holds short or zero-filled files; the arr imports them (**inferred**).
- The journal is not synced either, and on replay the engine trusts a `Done` record whose file is still there with its size (`journal.rs:20-23`, `resume.rs:1-7`). After a power loss the journal can survive while the data pages did not, so the resumed job keeps zero-filled segments as good. With PAR2 and `pp >= Repair`, verify catches it; with `pp = 0` or no PAR2 the job completes with corrupt data (**inferred**; the plan's crash table says only "more after a power loss" is refetched, which is not what happens to a hole inside a file).

**Change.**
- Add: temp, fsync file, rename, fsync `nzb/`, then commit.
- `Moving` step: `syncfs` (or fsync every published file and the folder) before the `Completed` commit, on `spawn_blocking`. Cost is one flush of pages that are mostly written back already.
- Record `/proc/sys/kernel/random/boot_id` and a clean-exit flag in `meta`. After an unclean stop across a reboot, resubmit active and suspended jobs with a new engine option `JobOptions::trust_journal = false` (replay facts and names, treat `Done` records as unproven, refetch). Or state plainly in G8 that power loss is out of scope and drop "No acknowledged add is lost" to "...on process death".

### F8. MAJOR: NZB file deletion races with adds

**Section.** Data model "Retention: an NZB file is deleted when no row references its hash ... pruned hourly"; HP2 crash table "Before the row commit: delete the orphan file".

**Evidence (walk).** An add writes `nzb/<hash>.nzb` in the handler, then sends the INSERT to the writer (plan sequence "Sonarr adds an NZB by upload", lines 563-566). The hourly prune and the startup orphan sweep decide "no row references it" on their own. If either runs between the rename and the commit, it deletes the file; the row commits, the client gets an `nzo_id`, and the dispatcher later fails it "NZB file lost". The plan does not order the startup sweep before the HTTP listener, and the hourly prune runs while serving.

**Change.** Make the writer thread the only owner of `nzb/`: the handler writes a uniquely named temp file; the writer renames it into place, fsyncs the dir and inserts the row in one step; the writer deletes NZB files only when it deletes or finishes the last referencing row. The startup sweep deletes only temp files and runs before the listener binds.

### F9. MAJOR: disk-full handling livelocks and has no state

**Section.** HP17, Job lifecycle.

**Evidence.** `SubmitError::DiskFull` is a per-job verdict: the job's own estimate (archives counted twice) exceeds free space (`error.rs:50-58`; `engine.rs:227-241`). The watchdog's threshold is global (`download_free`).

**Walk.** `download_free = 10GB`, 60 GB free, head job needs 80 GB. Submit returns `DiskFull`, the plan pauses the queue. The watchdog sees 60 GB > 11 GB and resumes. The dispatcher submits the same head, which reparses the NZB and fails again. Every 5 s, forever; every smaller job behind it waits.

`JobError::DiskFull` "retried when space returns, up to 3 times": the lifecycle has no edge for it. `Failed --> Waiting: retry` issues a new `nzo_id`, and passing through `Failed` exposes a Failed history row to Sonarr's poll.

**Change.** One `hold` state (shared with F1): `Waiting(hold = disk { needed })`, same `nzo_id`. A job-level `SubmitError::DiskFull` holds that job and dispatches the next one that fits; the watchdog releases holds when free space exceeds `needed + download_free`. A mid-job `JobError::DiskFull` goes to the same hold, never through `Failed`, and only the fourth occurrence writes Failed with SABnzbd's disk text. Note in HP17 that pausing does not stop verify, repair, extract or publish (pause is a no-op there, `scheduler/ending.rs:246-248`), so the guard protects downloads only.

### F10. MAJOR: retry abandons a half-published folder

**Section.** HP2 "Retry: insert the new row, delete the old one"; lifecycle "same NZB, same work dir"; HP4 folder chosen "at first submit".

**Evidence.** A publish that fails part way (ENOSPC during a cross-filesystem copy) keeps the work dir with its `publishing` marker naming the target (`finish.rs:90-95`, `scheduler/ending.rs:172-176`). The retry row has `folder = NULL`, so first submit picks a new folder; the old one exists, so it gets `.1`. `was_publishing` is false for the new target, the job publishes everything again, and the half-filled original stays.

**Change.** Retry copies `folder` and `target` (F2) from the old row. Only a retry after the old folder was deleted picks a new one.

### F11. MAJOR: nothing stops two processes on one data dir

**Section.** Process model; restart sequence.

**Evidence (walk).** WAL lets two processes open `fusenet.db`. Each has its own "only writer" and dispatcher; both see the same head. Process A's engine wins the journal lock (`journal.rs:483-485`); process B's `submit` gets `WorkDirInUse`, which the restart sequence maps to Failed, so B marks A's running job Failed; A later writes `Completed` over it or loses the race. Both edit `config.toml`. The port bind may fail only after reconcile ran. This happens with a systemd service plus a hand-run `fusenet serve`, or two containers mapping one volume.

**Change.** First step of `run`: take an exclusive `flock` on `<data_dir>/fusenet.lock` (fs4 is already a dependency) and exit with a clear message if held. Bind the listener before reconcile. Keep the engine's journal lock for the CLI sharing `work_dir`, and treat `WorkDirInUse` as "held, retry" (F4), never Failed.

### F12. MAJOR: folder uniqueness ignores history rows

**Section.** HP4 "If the folder exists or another unfinished row claimed it, add `.1`" and "`del_files=1` ... Completed: remove the folder if it is inside `complete_dir`".

**Walk.** Job A named X completes; Sonarr imports, deletes the folder itself and calls `history delete` with `archive=1` (research `sabnzbd-api.md` lines 320-323), so row A stays, archived, with `storage = .../X`. Job B named X arrives; X does not exist and no unfinished row claims it, so B gets X. Later, the user (or a client) deletes row A with `del_files=1` from the archive: the server removes `.../X`, which is B's unimported download.

**Change.** A folder is taken if any row (finished or not, archived or not) has it as `target`, or it exists. `del_files` removes a folder only if no other row names the same `target`.

### F13. MAJOR: rowid reuse and pruning break links

**Section.** Data model (`job.id`, `release.id INTEGER PRIMARY KEY`, `release` pruned after 30 days, `job.release_id REFERENCES release(id)`, `grab.release_id`), HP7 tokens.

**Evidence (read, SQLite docs).** Without `AUTOINCREMENT`, SQLite may reuse the rowid of a deleted max row. History is kept forever by default, while releases are pruned after 30 days. With `PRAGMA foreign_keys=ON` the prune fails on every referenced release and the table grows; with it off, `job.release_id` dangles, and after reuse it points at a different release, so a history row shows the wrong indexer and title and `indexerstats` counts the wrong grabs.

**Change.** `release.id INTEGER PRIMARY KEY AUTOINCREMENT` (and on `job`). Prune only releases with no `job` or `grab` row, or copy indexer name and title into the job row at link time and set `release_id` NULL on prune.

### F14. MAJOR: the crash tests cannot reach the dangerous windows

**Section.** HP2 Proof ("No hooks in the code: the tests kill from outside at states they observe"), `serve-restart`.

**Evidence.** The windows in F4, F6, F7, F8 and F10 are microseconds to milliseconds wide: between NZB rename and commit, between `wait()` and the `post_step` commit, between two renames, between suspend ack and task end. "Completed but before history" is not observable from outside. Random kills during 200 adds hit them rarely.

**Change.** A `crash-points` cargo feature, off in release builds, with named points (`after_nzb_rename`, `after_wait_ok`, `mid_deobfuscate`, `after_suspend_ack`, `mid_publish`, `before_outcome_commit`) that call `std::process::abort()` when `FUSENET_CRASH_AT` names them. It is a real process death, not a mock. `crash.rs` loops over every point and asserts the end state. For durability ordering (F7), run one e2e under `strace -f -e trace=fsync,fdatasync,rename,syncfs` and assert each acknowledged state is preceded by its sync; no root needed.

### F15. MAJOR (phase 2): the gate has races outside the gate

**Section.** Phase 2.

**Evidence and walks.**
- **User resume reopens a yielded holder.** The holder yields by "pause, close connections, keep writers". Today a user `Resume` on a paused job re-enters Downloading and assigns work (`scheduler.rs:693-699`). If the user or global resume arrives while job N+1 is yielded for job N's recovery fetch, N+1 reopens its connections while N holds the lent slot: two jobs at `max_connections` each. The provider refuses the excess, `connection_limit` parks slots (`scheduler/trouble.rs:79-91`), and the job runs on fewer connections afterwards. Yield must be its own state that a resume cannot leave.
- **Space overcommit.** `ensure_room` checks free space now, for one job (`engine.rs:227-241`). With N post-processing (its unpack still to be written) and N+1 submitted, both pass the check against the same free space. Add an engine-wide reservation of each unpublished job's remaining demand.
- **Restart order.** Phase 2 allows two `active` rows. Both resubmit; if N+1 resubmits first, it takes the download gate, and N, which only needs post-processing, waits behind N+1's whole download unless a job with nothing to fetch skips the download gate.
- **Suspend or cancel of a lender or borrower** while the slot is lent: the gate must return the slot to the next waiter, not to a holder that has ended.

**Change.** Add these to the M11 entry criterion: the TLA+ model includes user pause and resume, suspend, cancel and shutdown of both holder and borrower, and the dispatcher's submit; the gate has a `Yielded` state; `ensure_room` reserves. Also list the server invariants that change (restart's "at most one active row", HP3's `ppslots`, the live snapshot's one active stage), since the plan says the server side changes "only in HP1's table".

### F16. MAJOR: an unbounded cache under the memory budget

**Section.** HP11 "Shared response cache. 5 minutes, keyed by the upstream URL", HP16 table, budget "1,000 waiting jobs: RSS at most idle plus 5 MB".

**Evidence (walk).** HP16 bounds the aggregate cache (8 MiB) and UI search sets (4 MiB) but not HP11's cache. Each entry can be an RSS body up to 16 MiB (HP12). Sonarr's season search sends one query per episode per indexer; 20 episodes times 8 indexers times about 300 KB is about 48 MB held for 5 minutes.

**Change.** Bound the shared cache by bytes (for example 8 MiB, LRU, store the parsed compact form) and list it in HP16; the `serve-idle` and `api` benches include a season search burst.

### MINOR findings

| # | Section | Finding and evidence | Change |
| --- | --- | --- | --- |
| F17 | Engine API `set_servers` | Plan says "read at `begin` after the slot is won", but `Scheduler::new` builds `ServerState` from `Resources.servers` at submit (`engine.rs:303-311`, `scheduler.rs:337-343`); Q10 maps `server_bytes` "through the server list it submitted the job with". Reading at `begin` breaks that mapping whenever `set_servers` runs between submit and begin (a preemption window today, routine in phase 2). | Keep the servers fixed at submit (no scheduler change), and have `submit` return the server list it used. |
| F18 | Engine API `Progress::server_bytes` test | "Bytes per server sum to `bytes_done`" is false: `bytes_done` counts decoded bytes, includes resumed bytes (`scheduler/resuming.rs:32`) and goes down on a reset (`scheduler/outcomes.rs:396`). Each run restarts the counters, so `server_day` must add per-run deltas, never take a max. | Test: per-server sums equal the wire bytes counted by `fusenet-testserver`; follower adds deltas. |
| F19 | `FailureKind::as_str` | The CLI reports both `Cancelled` and `Interrupted` as kind `"interrupted"` (`crates/fusenet-cli/src/exit.rs:80`); a `"cancelled"` string from `as_str` changes the CLI's `--json` output, which M1 says stays unchanged. `SubmitError` has no `kind()`, yet the restart sequence records "the error's kind". | CLI keeps its own string for `Cancelled`; add `SubmitError::kind()` or the table in F4. |
| F20 | Engine API `files()` | A `Control` asking for a snapshot is dropped by `note_while_closing` during post-processing and publish (`scheduler/ending.rs:240-254`), so `get_files` returns nothing for the whole verify and extract. | Answer the snapshot in `note_while_closing` too. |
| F21 | Process model, graceful stop | "Mark the active row interrupted": no such phase exists (schema `CHECK` on `phase`); the row should stay `active`. `Engine::shutdown` waits for a publish to finish (`scheduler/ending.rs:85-88`), which on a cross-filesystem layout (Unraid cache to array) can take minutes, and Docker kills after 10 s. The order omits followers and the writer. | Order: stop listener, stop dispatcher, `shutdown` with a deadline (8 s), let followers commit what finished, stop the writer last, exit. Restart handles the rest. |
| F22 | HP4 `del_files`, queue delete | Ordering is unspecified. `cancel` after the last file is placed completes the job (`job.rs:75-82`), so deleting an active row first leaves an orphan folder. Deleting a history row during `Moving` races the renames. | Delete active: cancel, await `wait`, remove the folder if it completed and `del_files`, then delete the row. Refuse or defer history delete while `post_step` is set. Delete the row before removing a folder (an orphan folder is safer than a row pointing at nothing). |
| F23 | SQLite writer, S4 | No batching rule: per-item release upserts and per-tick `server_day` writes each pay a `synchronous=FULL` fsync, which on a NAS spinning disk or Unraid's FUSE share is tens of ms, queuing adds behind them. Readers "on spawn_blocking" need a connection pool, not an open per request. | Writer drains its channel into one transaction per wake (group commit); one transaction per RSS response; `server_day` once a minute and at job end; a small reader pool. |
| F24 | HP16 upload | The 2-parse semaphore does not bound bodies: each `addfile` is buffered (up to 100 MiB) before the semaphore. | Take the permit before reading the body, or stream the body to the temp file with the cap. |
| F25 | Engine API `leftovers`, `discard` | `leftovers` is a synchronous directory scan, called from async code. `discard` races `WorkDir::sweep`, which every `submit` runs (`engine.rs:486`, `workdir.rs:211-220`) and which demolishes the same `.removing` tree. | `leftovers` async on `spawn_blocking`; `discard` claims the running guard and the journal lock before renaming, and treats `NotFound` while demolishing as success. |
| F26 | Global pause | Global pause, the disk pause and `pause_int` are not persisted (`meta` holds only two keys), so a restart resumes downloading a queue the user paused (for example for a data cap). One `paused` flag cannot express "user paused" and "disk paused" at once, so a user resume undoes a disk pause until the next watchdog tick. | Persist a set of pause reasons with `pause_int`'s end time in `meta`. (**guess** on what SABnzbd persists.) |
| F27 | Restart sequence, HP14 | `grabbing` rows are not covered at restart. Duplicate detection must run inside the writer's insert transaction, or two concurrent identical adds both pass `discard`. | Add grabbing rows to reconcile; do the dup check in the writer. |
| F28 | HP1 preemption | Every preemption discards direct-unpack progress (`scheduler/direct.rs:339-342`) and up to 256 segments. | Note it; preempt only when the active job has more than a minute left, or not within 30 s of its start. |
| F29 | Retention | `history_retention` pruning of a failed row leaves its work dir forever (failed jobs keep it, `scheduler/ending.rs:172-176`). | Pruning a failed row calls `discard` unless another row has the content. |
| F30 | Config | `work_dir` change after restart: active and suspended jobs restart from nothing in the new dir, and failed rows' `storage` point at the old one. | Say so in HP15, or refuse the change while unfinished rows have work dirs. |

## Crash walk: kill -9 and power loss from accept to importable

Assumes the plan as written. "Plan OK" means the plan's handling gives the right result.

| Step | kill -9 | Power loss |
| --- | --- | --- |
| Handler wrote NZB temp, not renamed | Temp file left; client has no id. Plan OK if startup removes temps. | Same. |
| Renamed, row not committed | Orphan file; client has no id. Plan OK, but see F8 for the concurrent case. | Same. |
| Row committed, reply not sent | Row exists; client retries and adds a duplicate (two rows, same content). Acceptable; matches SABnzbd. | Row durable, rename maybe not: F7. |
| Grabbing (`addurl`) | Row `grabbing`; restart behaviour unspecified (F27). | Same. |
| Folder and `active` committed, `submit` not called | Resubmit fresh. Plan OK. | Same. |
| Downloading | Resume, at most 1 s or 256 segments lost. Plan OK. | Zero-filled segments trusted (F7). |
| Suspended, row not yet updated | Row `active`, resubmitted, runs although the user paused it (F4 ordering). | Same. |
| Verify, repair, extract | Rerun from files. Plan OK. | Repair rerun from files that may hold unsynced writes; PAR2 verify catches it. |
| Publish part way | `was_publishing` continues. Plan OK only if `target` unchanged (F2). | Placed hard links may point at unsynced data. |
| Published, work dir being deleted | `finished_earlier`. Plan records Completed but skips post-steps (F6). | Same. |
| `wait()` returned, `post_step` not committed | `OutputExists`: Completed without post-steps (F6). | Completed committed later with unsynced files (F7). |
| Deobfuscating | `post_step = moving`, input lost (F6). | Same. |
| Script running | Not rerun; history says so. Plan OK. | Same. |
| `Completed` committed | Done. | Files may be short until synced (F7). |
| History delete with files | Folder first or row first is unspecified (F22). | Same. |
| Retry | One transaction. Plan OK, but folder re-picked (F10). | Same. |
| Two processes | No lock (F11). | n/a |

## Milestone 0 spikes that would not settle their unknown

| Spike | What it misses | What would settle it |
| --- | --- | --- |
| S1 suspend | "Slot free within 1 s" fails by design: polite close waits up to `GOODBYE` = 2 s plus the writers' drain (`scheduler/ending.rs:182-215`), so the spike triggers its fallback for a non-problem. It does not test the cases that break (F4, F5). | Bound "slot free" at 3 s or close impolitely on suspend. Add cases: suspend then immediate resubmit (expect it to queue, not error); suspend during publish (expect `Ok` and a "too late" answer); suspend during a recovery fetch; 50 pause and resume flips with an fd and segment count check; resubmit with a changed output dir (expect a refusal, F2). |
| S4 store | Only NVMe, only adds, only kill -9. The users this targets run NAS disks and Unraid shares; the load is adds mixed with RSS upserts and polls; durability includes the NZB file. | Run on a spinning disk or an Unraid user share as well, with a concurrent poller (several apps, 1 Hz SSE) and RSS upsert bursts; measure add-ack p99, not commit p99; include the `strace` sync-order check from F14. |
| (missing) | Nothing in M0 tests the dispatcher against server and disk failures (F1, F9), which decide whether an unattended queue survives a night. | Add S7: three queued jobs against `fusenet-testserver` with auth refused, then with the stall timeout shortened; assert no Failed rows and the same `nzo_id`s afterwards. |

## Checked and sound

- Every cited line I opened matches the code: `engine.rs:144` (one-permit semaphore), `engine.rs:47-48`, `engine.rs:160-168` (journal not synced), `scheduler.rs:475-511` (`await_turn`), `scheduler.rs:683-707` (pause keeps the slot), `scheduler.rs:435` and `limiter.rs:25`, `scheduler/ending.rs:165-171`, `scheduler/post.rs:166-186` (Verifying back to Downloading), `finish.rs:31-40`, `workdir.rs:191-221`, `names.rs:155-174`, `ids.rs:7-21`, `crates/fusenet-cli/src/exit.rs:67-88`, `crates/fusenet-cli/src/main.rs:109`; `fs4`, `hmac`, `pbkdf2` and `quick-xml` are workspace dependencies.
- The journal identity is `(JobId, layout digest)`, and the layout digest covers only segment counts and message ids (`plan.rs:180-190`), so changing `pp`, passwords or priority after a partial run does not invalidate the journal.
- `set_rate_limit` as a `watch` plus a `select!` arm in `pump` works: `TokenBucket` is owned by the scheduler; a new bucket starts at level 0, in-flight `settle` corrections apply to it harmlessly, and the stall check already exempts rate waits (`scheduler/trouble.rs:142-145`).
- Suspend is implementable on the existing shutdown checks: `pump`, `await_turn` and `run_processor` each test shutdown (`scheduler.rs:440`, `scheduler.rs:480`, `scheduler/post.rs:71-75`); a per-job flag beside it, plus the F4 changes, is enough. The state table already allows Queued, Paused, Verifying, Repairing and Extracting to Cancelled (`state.rs`).
- `OutputExists` at restart means a completed publish whose work dir is gone, provided the folder is unique (F2, F3, F12): a failed or cancelled publish keeps or takes back its files (`finish.rs:90-131`, `scheduler/ending.rs:150-176`).
- A failed job keeps its work dir (`scheduler/ending.rs:172-176`), so retry, `del_files` through `discard`, and Failed `storage` pointing at the work dir all hold.
- Two rows with one content cannot run at once (`engine.rs:262-270` plus the journal lock), and a second same-content row after the first completes downloads afresh into its own folder.
- Submitting only the head keeps idle memory flat: each submitted job holds an open journal, its plan and a 4,096-slot event ring (`engine.rs:35`, `engine.rs:280`).
- Phase 2's gate ordering (release the download gate before taking the post gate) has no cycle between the two gates on its own; the problems in F15 come from the actions around it.
- No request path in the plan calls a blocking engine function: `submit` does its parse and work-dir preparation on `spawn_blocking` (`engine.rs:184-189`, `engine.rs:217-218`). The exceptions are the proposed `leftovers` (F25) and `set_servers` building connectors.
