# Engine spikes S1 (suspend) and S7 (outage hold)

This file records the two engine spikes that [the web server plan](plan.md) ran in M0. The plan's [HP1](plan.md#hp1-a-one-job-engine-under-a-live-queue), [HP20](plan.md#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them), [Engine API changes](plan.md#engine-api-changes) and [M0](plan.md#m0-engine-groundwork-and-crate-free-spikes) use its results.

Spike code is throwaway, on the local branch `spike-engine` (commits `0fabcd4`, `7899724` and `cc102f3` on base `b4dd295`, never pushed). Every number below was measured on the development machine (Ryzen, 24 threads, NVMe, `/tmp` on tmpfs) against `fusenet-testserver` in the same process, with `nice -n 10`. Labels: **measured** (printed by a run cited here), **read** (seen in code), **inferred**.

Commands, from a checkout of `spike-engine`:

```sh
nice -n 10 cargo test -p fusenet --test spike_suspend -- --nocapture --test-threads=1
FUSENET_SPIKE_IMPOLITE=1 nice -n 10 cargo test -p fusenet --test spike_suspend -- --nocapture --test-threads=1
FUSENET_SPIKE_LATE_GUARD=1 FUSENET_SPIKE_IMPOLITE=1 nice -n 10 cargo test -p fusenet --test spike_suspend s1_resubmit_right_after_wait -- --nocapture
nice -n 10 cargo test -p fusenet --test spike_outage -- --nocapture --test-threads=16
```

Two posts were made with the system `rar` and `par2` for the post-processing cases: `/tmp/fusenet-spike/post` (400 MB payload, stored RAR in 40 MB volumes, 8 % PAR2, payload sha256 `709c6d59...6321`) and `/tmp/fusenet-spike/small` (40 MB, 5 MB volumes, 5 % PAR2). Raw logs: `/tmp/fusenet-spike/*.log`.

## S1. Suspend

### Question

Can the engine stop the running job, keep its work, free its one slot for another job, and later continue the stopped job without refetching, so the server can offer SABnzbd's per-job pause, reordering and `Force`? The review (F4) said the plan's `JobHandle::suspend(&self)` cannot work as drawn: `wait(self)` consumes the handle, the control ack comes before the job ends, closing and post-processing drop unknown controls, and the running guard is dropped after the outcome is sent.

### What was built (commit `0fabcd4`, about 150 lines of engine code)

- `JobHandle::controller() -> JobControl`: a `Clone` remote over the job's existing inbox sender, with `pause`, `resume`, `cancel` and `suspend`. The follower keeps `wait(self)`; the dispatcher keeps a `JobControl`. This answers F4.1.
- `Control::Suspend(oneshot::Sender<Suspension>)`. The scheduler handles it in every inbox loop: in `await_turn` (queued) and `pump` (downloading, paused, recovery fetch) it ends the job at once through the interrupt path as a new `Stop::Suspended`; in `note_while_closing` (post-processing, publishing, closing) it sets `suspend_requested`, which halts the PAR2 or unpack thread at its next meter checkpoint exactly as a cancel does. During a publish it does nothing: the publish finishes.
- The scheduler does not answer the suspend. It parks the oneshot in a list shared with the engine's task; the task drops the `RunningGuard`, sends the outcome, then answers every parked suspend with `Suspended` (the outcome is `JobError::Suspended`) or `Ended` (anything else). So `suspend().await` returns only once the task has ended: the turn permit (dropped with the scheduler), the job id, the journal lock (released in `journal.close()`), connection tasks, writer threads, direct-unpack threads (joined in `DirectUnpack::drop`) and the post-processing blocking task are all gone. This answers F4.2 to F4.4.
- `JobError::Suspended { work_dir }`, separate from `Interrupted`, so the follower can tell a suspend from a shutdown without asking the dispatcher.
- Two spike switches: `FUSENET_SPIKE_IMPOLITE` closes connections at once on suspend instead of the 2 s polite close; `FUSENET_SPIKE_LATE_GUARD` restores main's order (outcome sent before the guard drops).

Tests: `crates/fusenet/tests/spike_suspend.rs` (`s1_suspend_while_downloading_then_b_then_resume_a`, `s1_twenty_suspend_resume_cycles`, `s1_suspend_paused_and_queued`, `s1_suspend_races_completion`, `s1_suspend_in_post_processing`, `s1_suspend_during_recovery_fetch`, `s1_resubmit_right_after_wait`).

### Numbers

**Suspend while downloading, then job B to completion, then resume A** (20-segment file, 4 connections, suspended after 7 segments; `s1_suspend_while_downloading_then_b_then_resume_a`; measured):

| Per-connection rate, article size | Suspend returns (polite close) | Suspend returns (impolite) | B's first segment after suspend | A's run 2: resumed / fetched | Fetched twice | Output |
| --- | --- | --- | --- | --- | --- | --- |
| 600 KB/s, 100 KB | 118 ms | 1.9 ms | 0.40 s | 8 / 12 | 4 | identical |
| 100 KB/s, 100 KB | 1.08 s | 1.2 ms | 1.21 s | 8 / 12 | 4 | identical |
| 30 KB/s, 100 KB | 2.003 s (GOODBYE cap, 0 QUITs sent) | 1.7 ms | 3.80 s | 8 / 12 | 4 | identical |
| 2 MB/s, 700 KB | 401 ms | 1.2 ms | 0.61 s | 8 / 12 | 4 | identical |

`wait()` on the follower returns within 0.1 ms of `suspend()` in every row. "B's first segment" is dominated by B's own connect and the slow server, not by the engine.

**Why the polite close buys nothing (measured, then read).** With the polite close the connections finish the article in hand (118 ms at 600 KB/s is the time to finish a 100 KB article), yet the same 4 articles are fetched again on resume, in both modes. Cause: while closing, `note_while_closing` (`scheduler/ending.rs:240-254`) drops `Inbound::Ready`, so the segment never moves to `Writing`, and `journal_done` (`scheduler/outcomes.rs:224-229`) ignores the writer's report for a segment that is not `Writing` or `Done`. The polite wait therefore costs up to `GOODBYE` = 2 s and saves zero articles; it only sends `QUIT`. This also holds for today's `shutdown` (same `keep_for_resume`), so the existing test `a_shut_down_job_resumes_in_a_new_engine_without_fetching_what_it_wrote` allows "the two in flight" to be fetched twice for this reason (**inferred** from the same code path).

**Refetch bound.** Fetched twice = articles in flight at the suspend = at most the sum over servers of `max_connections x pipeline_depth`, not 256. The plan's "at most 256 segments or 1 s" is the journal's flush policy, which bounds loss on `kill -9`; on a suspend the journal is closed cleanly, so every segment the scheduler saw written is kept (`resume` test and every row above: 8 kept, 4 refetched).

**20 suspend and resume cycles** (120-segment file, 4 connections at 400 KB/s, suspend after 3 new segments each cycle, alternating whether the resubmit follows the suspend's answer or the follower's `wait`; `s1_twenty_suspend_resume_cycles`; measured):

| | Polite close | Impolite close |
| --- | --- | --- |
| Suspend time p50 / max | 272 ms / 279 ms | 1.3 ms / 1.8 ms |
| Resubmits refused (`AlreadyRunning`, `WorkDirInUse`) | 0 of 20 | 0 of 20 |
| Extra fetches over 20 suspends | 80 (4 per suspend) | 80 (4 per suspend) |
| fds / threads / tokio tasks: baseline, each cycle, end | 8 / 22 / 1; 8 / 22 / 1; 8 / 22 / 1 | 8 / 22 / 1; 8 or 12 / 22 / 1 or 5; 8 / 22 / 1 |
| Engine sockets open after each suspend (`ss`) | 0 | 0 |
| Work dir allocated bytes | grows 0.4 MB per cycle (4 segments of real progress), gone after completion | same |
| Output | identical | identical |

The 4 extra fds and tasks seen right after an impolite suspend are transient: `ss` shows no established socket on either side, and they are gone by the next cycle or the end. No leak in either mode.

**Resubmit the moment `wait()` returns** (300 times, `s1_resubmit_right_after_wait`; measured): 0 refusals with the guard dropped before the outcome, and also 0 refusals with main's order (`FUSENET_SPIKE_LATE_GUARD`). F4.4 is real in the code but not reachable in practice: `submit` parses on `spawn_blocking` before it claims the id, and that hop outlasts the nanoseconds between sending the outcome and dropping the guard. Dropping the guard first costs nothing and makes it a guarantee instead of a timing accident.

**Suspend of a paused job** (measured): answered `Suspended` in 2.1 ms; the resubmitted job starts `Downloading`, not `Paused`. The server must re-apply its own pause flag (or not resubmit a paused row).

**Suspend of a queued job** (behind another job; measured): answered `Suspended` in 1.1 ms, outcome `JobError::Suspended`, the job ahead is undisturbed. The queued job's work dir exists (it holds the NZB and an empty journal): `submit` creates it. The server only submits the head, so this case is rare, but a suspended-while-queued job leaves a work dir to resume or discard.

**Suspend racing completion** (40-segment job taking 35 to 53 ms, 60 suspends at random times over 0 to 1.2x the run; `s1_suspend_races_completion`; measured): polite 10 `Suspended` and 50 `Ended`; impolite 13 and 47. In all 120 the answer agreed with `wait()` (`Suspended` iff `Err(Suspended)`, `Ended` iff `Ok`), nothing hung, and every suspended job resumed to identical bytes.

**Suspend in post-processing** (400 MB RAR+PAR2 post with 3 missing articles, so it fetches recovery volumes and repairs 13 slices; output on tmpfs so the publish copies across filesystems; 8 connections; `s1_suspend_in_post_processing`, `s1_suspend_during_recovery_fetch`; measured). Run 1 uninterrupted: verify 146 ms, repair 1.91 s, extract 64 ms, publish about 90 ms.

| Suspended in | Suspend returns | Answer | Run 2 (resubmit) redoes | Run 2 total | Output |
| --- | --- | --- | --- | --- | --- |
| Downloading (300 of 577 segments) | 19 to 31 ms | Suspended | fetch 230 to 241 (8 refetched = in flight), verify 1.18 s, repair 1.83 s, extract | 4.0 to 4.3 s | identical |
| Verifying (fraction 0.84) | 120 ms | Suspended | fetch 9 (3 missing asked again, 6 recovery), verify 1.40 s, repair 1.87 s, extract | 3.48 s | identical |
| Recovery fetch (Downloading after Verifying, one recovery article stalled) | 2.004 s (polite close waits out the stalled connection) | Suspended | fetch 6, verify 1.32 s, repair 1.85 s, extract | 3.65 s | identical |
| Repairing (fraction 0.27) | 7.7 ms | Suspended | fetch 3, verify 1.39 s, repair 1.91 s (from scratch), extract | 3.50 s | identical |
| Extracting (fraction 0.45, repair done) | 7.7 ms | Suspended | fetch 3, verify 1.33 s (files already repaired in place, so no repair), extract | 1.51 s | identical |
| Publishing (output folder exists) | 90 ms (waits for the publish) | Ended, outcome `Ok` | nothing | n/a | identical |

Direct unpack on gives the same table within noise (suspend 7.7 to 123 ms, run 2 the same work). Direct unpack's early output is discarded on any stop (`direct_stop`, `scheduler/direct.rs:339-342`), and run 2 never unpacks early: `direct_unpack_used = false` in every resumed run, because the resumed volumes are already whole and are unpacked after the download.

What a post-processing suspend loses (measured): the slice hashes made while writing, so verify goes from 146 ms (hashes ready) to 1.2 to 1.4 s (every byte read again, about 300 MB/s here; on a NAS disk at 150 MB/s a 50 GB job re-verifies for about 6 minutes, **inferred**); all repair progress; all extraction progress; and the 3 missing articles are asked for again (correct: "articles that were missing are asked for again"). Nothing unsafe: all 13 post-processing cases produced the identical payload.

### Verdict against the plan's S1 criteria

| Criterion as written | Result | Corrected criterion |
| --- | --- | --- |
| Slot free within 1 s while downloading | Fails with the polite close on slow links (2.003 s at 30 KB/s per connection), passes with the impolite close (under 2 ms in every case) | `suspend()` returns within 50 ms while queued, paused or downloading (impolite close); the slot, id and journal lock are free when it returns |
| Slot free at the next checkpoint in post-processing | Passes: 7.7 ms repairing and extracting, 120 ms verifying | Same, measured as "suspend returns within 250 ms" |
| Resubmit refetches at most 256 segments | Passes with margin: 4 or 8, exactly the articles in flight | Refetches at most the articles in flight (`sum(max_connections x pipeline_depth)`) |
| Output matches `expected.sha256` | Passes in every case (download, 20 cycles, 60 races, 13 post-processing cases) | Same |
| (missing) Immediate resubmit after suspend | 0 refusals in 320 tries | `submit` right after `suspend()` or `wait()` returns never gets `AlreadyRunning` or `WorkDirInUse` |
| (missing) Suspend during publish | Publish completes, answer `Ended` | Same |

**S1 passes. Per-job pause stays SABnzbd-compatible; the fallback ("pause keeps the slot") is not needed.**

But suspend in verify, repair, extract and the recovery fetch is safe and wasteful: it throws away the in-write hashes and all stage progress, which on large jobs is minutes of disk and CPU. F5 is confirmed with numbers. Dispatcher policy: suspend only a job that is Queued, Paused or in its first download pass. For a job past its first download pass (Verifying, Repairing, Extracting, a recovery fetch, publishing), a user pause records `paused = 1` and the job runs on; a higher-priority head waits. The engine still honours suspend there (shutdown needs the same path), so the dispatcher's rule is policy, not a safety net.

### Recommended engine API

```rust
// crates/fusenet/src/job.rs
impl JobHandle {
    /// A cloneable remote for this job's controls. One task awaits `wait(self)`; others hold
    /// `JobControl`s.
    pub fn controller(&self) -> JobControl;
    // pause, resume, cancel stay and delegate to the controller.
    pub async fn wait(self) -> Result<JobReport, JobError>; // unchanged
}

#[derive(Debug, Clone)]
pub struct JobControl { /* the job's inbox sender */ }

impl JobControl {
    pub async fn pause(&self);
    pub async fn resume(&self);
    pub async fn cancel(&self);
    /// Stops the job like a shutdown and keeps its work directory. Returns once the job's task
    /// has ended. Queued, paused and downloading jobs stop at once; verifying, repairing and
    /// unpacking stop at the next checkpoint; a publish is finished first.
    pub async fn suspend(&self) -> Suspension;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Suspension {
    /// The job stopped; `wait` returns `JobError::Suspended`.
    Suspended,
    /// The job ended another way before the suspend took hold; `wait` says how.
    Ended,
}

// crates/fusenet/src/error.rs
pub enum JobError {
    // ...
    /// The caller suspended the job. Submitting the same NZB and options resumes it.
    Suspended { work_dir: PathBuf },
}

// crates/fusenet/src/events.rs (optional, for the dispatcher's policy)
// The live `Progress::state` already says Downloading vs Verifying etc.; add
// `Progress::first_pass: bool` (true until the job first leaves Downloading) so the dispatcher
// can tell a first-pass download from a recovery fetch without following events.
```

Invariants a real implementation must keep:

1. `suspend()` returns only after the job's task has ended: the turn permit, the `RunningGuard`, the journal's file lock, connection tasks, writer threads, the direct-unpack thread and the post-processing task are all released. The spike gets this by answering from the engine's task after `scheduler.run()` returns, never from the scheduler.
2. The `RunningGuard` is dropped before the outcome is sent, so `wait()` returning implies the same as invariant 1.
3. The answer agrees with the outcome: `Suspended` if and only if `wait()` gives `Err(JobError::Suspended)`. Several suspends in flight all get the same answer.
4. Every inbox loop handles `Control::Suspend`: `await_turn`, `pump`, `note_while_closing`. No arm may drop the sender (a dropped sender reads as `Ended`, which is a lie while the job still runs).
5. A publish is never interrupted by a suspend. A shutdown already behaves this way (`scheduler/ending.rs:85-88`).
6. Suspend closes connections at once (no `GOODBYE` wait). The polite close saves no article today. If the polite close is kept for `shutdown`, fix `note_while_closing` to accept `Ready::Decoded` (move the segment to `Writing`) so its wait saves the in-flight articles, and measure again.
7. A resubmit of a suspended job starts unpaused; the server re-applies its pause.

Tests the real change needs (in `crates/fusenet/tests/control.rs`, all against `fusenet-testserver`):

- `suspend_while_downloading_frees_the_slot_at_once`: suspend returns in under 50 ms; a second job submitted right after starts downloading; resubmit resumes; fetched twice is at most the in-flight count; output identical.
- `submit_right_after_suspend_or_wait_is_never_refused`: 300 cycles, alternating the trigger, zero `AlreadyRunning`/`WorkDirInUse`.
- `suspend_answer_agrees_with_outcome_whenever_it_lands`: 60 random-time suspends on a short job with `Unpack`.
- `suspend_of_a_queued_job` and `suspend_of_a_paused_job` (resubmit starts unpaused).
- `suspend_in_verify_repair_extract_and_recovery_fetch_resumes_to_identical_output` (a generated RAR+PAR2 post large enough that each stage lasts over 100 ms; the 400 MB post here makes each case about 4 s).
- `suspend_during_publish_completes_the_job_and_answers_ended`.
- `twenty_suspend_cycles_leak_nothing`: fds, threads and runtime alive tasks back to baseline; the work dir grows only with progress.
- `suspend_racing_cancel_and_shutdown`: a cancel or shutdown that wins gives `Ended` with `Cancelled` or `Interrupted` (not measured in the spike).

## S7. Outage hold

### Question

When the news server refuses the login, cannot be reached, or the network drops mid-queue, what does the engine return, how long does it take, can a caller tell "the servers are unavailable" from "this job's articles are missing", and does the job resume cleanly once the server is back? A queue server that cannot tell them apart turns every queued job into a Failed history row, and the arr apps blocklist every release (review F1).

### What was run

`crates/fusenet/tests/spike_outage.rs`, one test per shape, against `fusenet-testserver` faults (`auth_fail`, `disconnect_mid_body`, `stall`, `stall_greeting`, `close_new_sessions`, `missing`), a closed port (connection refused), `DeadAddress` (SYN never answered), and the host `news.fusenet-spike.invalid` (DNS failure). Plain post: one 20 MB file in 200 articles, no PAR2. PAR2 post: `/tmp/fusenet-spike/small`. One server with 4 connections unless stated. Each shape was run with the engine's default `Tuning` (the numbers a user gets) and with the test suite's `quick()` tuning (4 s stall limit, 400 ms penalty and read-idle). After the outage the faults are cleared and the same NZB is submitted again on the same engine.

Commits `7899724` (typed outcome) and `cc102f3` (article probe, `s7_probe_shapes`) add the prototype below.

### Numbers

Default tuning (measured; `quick()` in brackets where the default run was not waited out):

| Shape | Outcome on main | Time to outcome | `check_servers` | `check_article` (prototype) | Resubmit after the fix |
| --- | --- | --- | --- | --- | --- |
| Auth refused (`481`) | `AllServersFailed` (AuthFailed) | 2.6 ms | AuthFailed, 0.3 ms | AuthFailed, 0.2 ms | `Ok`, all 200 fetched (none had been) |
| Connection refused | `AllServersFailed` (Unreachable, refused) | 0.85 s | Unreachable, 0.2 ms | same | n/a (no server to bring back on that port) |
| DNS failure | `AllServersFailed` (Unreachable, lookup) | 14.7 s | Unreachable, 27 ms | same | n/a |
| Connect timeout (SYN unanswered) | `AllServersFailed` (Unreachable, timed out 10 s) | 21.2 s | Unreachable, 10.0 s | same | n/a |
| TCP up, no greeting | `AllServersFailed` (Unreachable, timed out 30 s) | 165 s | Unreachable, 30.0 s | same | `Ok`, 200 fetched |
| Logs in, then drops every body half way | `Incomplete`: "200 of 200 segments are missing" | over 25 min, still downloading when the test's 25-minute guard stopped it (quick: 83 s) | **Ok** (blind to it) | Unreachable, 2.2 ms | `Ok`, 200 fetched, identical |
| Network reset a third into the job (open connections reset, new ones closed) | `AllServersFailed` | 600.2 s after the cut, the stall limit (quick: 4.2 s) | Unreachable, 0.8 ms | same | `Ok`, resumed 76, fetched 124, none twice, identical |
| Network blackholed a third into the job (open connections silent, new ones get no greeting) | `AllServersFailed` | 600.4 s (quick: 4.2 s) | Unreachable, 30 s (0.4 s quick) | same | `Ok`, resumed 76, fetched 124, identical |
| Same two, RAR+PAR2 post | `AllServersFailed` | 600.2 s and 600.4 s (quick: 4.2 s and 4.6 s) | Unreachable | same | `Ok`, resumed 140, fetched 266, unpacked |
| Primary auth refused, backup fine | `Ok`, nothing missing | 0.19 s | primary AuthFailed, backup Ok | | |
| Primary drops every body, backup fine | `Ok`, nothing missing | 1.07 s | both **Ok** | | |
| Primary refused, backup fine | `Ok`, nothing missing | 0.99 s | primary Unreachable, backup Ok | | |
| Contrast: servers fine, 10 % of articles `430`, no PAR2 | `Incomplete` (20 of 200) | 0.19 s | Ok | `Ok(false)` for a missing id | |
| Contrast: 10 % missing, PAR2 too small | `Unrepairable` (fail-fast during download) | 0.12 s | Ok | | |
| Contrast: every article `430` | `Incomplete` (200 of 200) | 4 ms | Ok | | |

Events seen (measured): an outage that fails the job emits `ServerUnavailable { reason }` once per server plus `Warning::ConnectionLost`; a proven server that keeps failing emits `Warning::ServerPenalised` (160 of them in the mid-body case under `quick()`); missing articles emit `SegmentMissing { reason }`, with `ArticleNotFound` for a `430` and `ServerFailed` for a segment lost to failing connections.

### Findings

1. **Every outage that stops the server answering ends in `AllServersFailed`, which is already a reliable "the servers are unavailable" signal.** Auth refused, refused, DNS, connect timeout, no greeting, mid-queue reset and blackhole all land there, with the server's last failure in `failures`. None of them settles a single segment as missing: connection-phase failures set a segment back as `Abandoned`, which costs it no retry (`scheduler/trouble.rs:29-31`). Time to the outcome ranges from 2.6 ms (auth) to the stall limit (600 s by default) for a network that drops mid-queue.
2. **One shape is indistinguishable on main: a server that logs in and then fails every body** (a broken proxy or middlebox, TLS interception, a provider whose spool is down behind working frontends). Login marks the server proven (`servers.rs:137`), so it is penalised and never disabled; half-bodies count as heard bytes, so the stall limit never trips; each segment burns its 3 transient retries and settles `Lost(ServerFailed)`. The job ends `Incomplete: 200 of 200 segments are missing`, the same error, text and work-dir state as a post whose articles are all gone, and `check_servers` says Ok for both. Only the per-segment reason in `SegmentMissing` events differs, and a lagging follower loses events (`JobWarning::EventsDropped`), so the server cannot rely on them. Under `quick()` this took 83 s with 160 penalties; with the default 60 s penalty the same 160 penalties are about 2.7 hours (**inferred**: 160 x 60 s; **measured**: the default run was still downloading at the 25-minute test guard) during which the job holds the engine's only slot.
3. **A partial outage is invisible in the outcome when a backup exists**: the job completes and only warnings say the primary failed. This is the right outcome for the job; the server should surface the warnings as a server-status banner, not per-job state.
4. **Resume after an outage is clean.** Every shape whose server came back resumed with zero articles fetched twice (76 resumed + 124 fetched = 200; 139 + 267 = 406) and identical or correctly unpacked output. A failed job keeps its work dir, and missing segments are asked for again on resubmit (`engine.rs` submit doc), so a `ServersFailed` job loses nothing by being failed and resubmitted.
5. **`check_servers` is a login probe, not a delivery probe**, and it blocks for the full connect or read-idle timeout (10 s, 30 s) on the silent shapes. As a backoff probe it is fine for the "cannot connect or log in" shapes, blind for the "logs in, cannot deliver" shape.

### Prototype (commits `7899724` and `cc102f3`, about 110 lines)

- The scheduler counts segments settled `MissingReason::ServerFailed` (`lost_to_servers`, incremented in `resolve_missing`).
- In `stop(Stop::Failed(error))`, a verdict about the post (`Incomplete`, `Unrepairable`, `Damaged`, `RepairFailed`, `ExtractFailed`) is replaced by `JobError::ServersFailed { lost_segments, failures, verdict: Box<JobError> }` when `lost_to_servers > 0`. The verdict rides along for the caller's last word.
- `JobError::is_server_failure()` is true for `AllServersFailed` and `ServersFailed`.
- `Engine::check_article(message_id)` connects, logs in and fetches one body into `DiscardBody` on every server.

Measured with the prototype (`quick()`): the mid-body shape now ends `ServersFailed { lost_segments: 200, verdict: Incomplete }`, `is_server_failure() = true`; the three contrast cases are unchanged (`Incomplete`, `Unrepairable`, `Incomplete`, `false`); auth refused is `AllServersFailed`, `true`. `check_article` on the first segment's id: healthy `Ok(true)` in 4.4 ms, auth refused `Err(AuthFailed)`, mid-body drop `Err(Unreachable)` in 2.2 ms where `check_servers` said Ok, blackholed bodies `Err(Unreachable)` after 30 s, a `430` id `Ok(false)` in 0.3 ms.

### Verdict

The plan's F1 blocker is real for one shape and absent for the rest. A dispatcher that holds on `AllServersFailed` alone already keeps the queue through auth failures, unreachable hosts, DNS failures and network drops. It does not survive a server that accepts logins and fails deliveries: that job is failed as "articles missing" after up to hours, and the next job does the same. The engine needs the typed outcome; it is small and the spike shows it separates the cases. The review's proposed `Incomplete when any server was disabled during the job` rule (F1 change 2) is not reliable: in the mid-body shape no server is ever disabled.

### Recommended engine API

```rust
// crates/fusenet/src/error.rs
pub enum JobError {
    // ... existing variants ...
    /// Segments were lost because connections to the servers failed, not because a server said
    /// it lacks them, and without them the job fails with `verdict`. The work directory stays;
    /// resubmitting asks for those segments again.
    ServersFailed {
        lost_segments: u32,
        failures: Vec<(ServerId, ServerFailure)>,
        verdict: Box<JobError>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum FailureKind { /* as in the plan */ ServerFailure, /* ... */ }

impl JobError {
    pub fn kind(&self) -> FailureKind;          // AllServersFailed | ServersFailed => ServerFailure
    pub fn is_transient(&self) -> bool;         // ServerFailure, DiskFull, Interrupted, Suspended
}

// crates/fusenet/src/report.rs
pub struct ArticleCheck {
    pub server: ServerId,
    /// `Ok(true)`: the body arrived whole. `Ok(false)`: the server answered 430.
    pub outcome: Result<bool, ServerFailure>,
    pub elapsed: Duration,
}

// crates/fusenet/src/engine.rs
impl Engine {
    /// Logs in to every server and fetches one body, discarding it. Sees a server that lets a
    /// client in and then cannot deliver, which `check_servers` does not.
    pub async fn check_article(&self, message_id: &str) -> Vec<ArticleCheck>;
}
```

Invariants:

1. A job never fails with a verdict about the post (`Incomplete`, `Unrepairable`, `Damaged`, `RepairFailed`, `ExtractFailed`) while any segment it counts as missing was lost to failing connections; such a job fails `ServersFailed`. The count lives in the scheduler, not in events, so a lagging follower cannot lose it.
2. Fail-fast (`hope.rs`) and post-processing still run on the losses, so `verdict` is what the job would say about the post as fetched; the server uses it only after its hold budget is spent.
3. A job that completes (PAR2 covered the transport losses) stays `Ok`; `JobReport::missing` keeps each segment's reason.
4. `AllServersFailed` and `ServersFailed` keep the work dir, and a resubmit asks the lost segments again (already true; keep it tested).
5. `check_article` uses the job's own connector, credentials and timeouts, never disturbs a running job's connections, and is bounded by connect + read-idle timeouts.

Server rule that goes with it (for the plan's HP1/HP17 and the F1 hold state):

- `AllServersFailed`, or `ServersFailed` while `check_article` on one of the job's own segment ids fails on every server: hold the job (`Waiting(hold = servers)`, same `nzo_id`), pause dispatch, raise a server warning, and probe with `check_article` on a backoff (30 s, 1, 2, 5, 10 min). Resume dispatch when one server delivers.
- `ServersFailed` while the probe delivers: the servers are fine for that article, so the losses are specific to this job's articles. Resubmit up to 2 more times; then record Failed with `verdict`'s kind and text.
- Nothing in either path writes a Failed history row while the hold is active.

Optional engine follow-up (not prototyped): a proven server that fails every fetch with no article answered for `k` penalty rounds (for example 3) could be disabled for the job, so the mid-body shape ends `AllServersFailed` in about 3 minutes instead of hours and frees the slot. With `ServersFailed` in place this only shortens the dwell; it is not needed for correctness.

Tests the real change needs (`crates/fusenet/tests/failover.rs` or a new `outage.rs`, all against `fusenet-testserver`):

- `a_server_that_drops_every_body_fails_the_job_servers_failed_not_incomplete` (quick tuning), with `verdict` = `Incomplete` and `is_server_failure()`.
- `missing_articles_still_fail_incomplete_or_unrepairable` (contrast; `is_server_failure()` false).
- `a_mix_of_430s_and_transport_losses_is_servers_failed` (the conservative side of invariant 1).
- One test per outage shape that ends `AllServersFailed` within its bound: auth, refused, DNS (`.invalid`), connect timeout, no greeting, mid-queue reset, mid-queue blackhole.
- `every_outage_resumes_without_refetching_once_the_server_is_back`.
- `check_article_tells_delivered_missing_and_failing_apart` (healthy, `430`, auth refused, mid-body drop, blackhole with a short read-idle).
- Server side (M3): three queued jobs against an auth-refusing server, then against a mid-body-dropping one: all stay queued with their `nzo_id`s, history stays empty, and all complete once the faults clear (review F1 change 4, extended to the second shape).
