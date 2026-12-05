# Spikes S1 (suspend), S7 (outage hold), S2 (shape comparator), S3 (dispatch table), S4 (store), S5 (footprint) and S6 (UI bake-off)

This file records the spikes that [the web server plan](plan.md) ran before building. S1 and S7 are the two engine spikes of M0. The plan's [HP1](plan.md#hp1-a-one-job-engine-under-a-live-queue), [HP20](plan.md#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them), [Engine API changes](plan.md#engine-api-changes) and [M0](plan.md#m0-engine-groundwork-and-crate-free-spikes) use their results. S2 to S5 are the four spikes of [M1](plan.md#m1-spikes-that-need-the-new-crates), which links the crates the operator signed off; S2 and S3 are correctness spikes, S4 and S5 measure. [HP2](plan.md#hp2-queue-ownership-and-crash-safety), [Process model](plan.md#process-model) and [Performance and footprint budgets](plan.md#performance-and-footprint-budgets) use S4 and S5. [HP6](plan.md#hp6-the-api-path-collision), [HP8](plan.md#hp8-auth-first-run-and-exposure), [URL dispatch](plan.md#url-dispatch) and [Testing strategy](plan.md#testing-strategy-and-the-conformance-harness) use theirs.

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

## S2. Shape comparator

The spike code for S2 and S3 is in `spikes/m1/` on the local branch `spike-m1` (commit `12acee5` on base `8e2fa79`, never pushed). It is its own Cargo project, excluded from the workspace like `fuzz/`. Numbers below are **measured** on the development machine (Ryzen AI 9 HX 370, 24 threads, loopback sockets, `CARGO_BUILD_JOBS=4`, dev profile at `opt-level = 2`) unless labelled **read** or **inferred**. Crates: axum 0.8.9, hyper 1.13.0, hyper-util 0.1.21, multer 3.1.0, serde_urlencoded 0.7.1, futures-util 0.3.34, with quick-xml 0.42.0, serde_json and toml from the workspace.

```sh
cd spikes/m1
export CARGO_BUILD_JOBS=4
cargo test --test s2_shape -- --nocapture
cargo test --test s3_routes --test s3_body --test s3_memory -- --nocapture --test-threads=1
```

### Question

Does a comparator that reads the status, the `Content-Type` and a type tree of the body tell fusenet's answers from SABnzbd 4.5.4's well enough for the fixture replay to mean something? It must raise no false alarm on a recorded answer, and miss no type flip, no dropped key and no emptied list.

### What was built (`shape.rs`, `mutate.rs`, `fixtures.rs`, about 950 lines with their unit tests)

- A response is a status, a `Content-Type` and a body. The content type is compared after lower-casing and trimming around `;` and `=`, so `application/json;charset=UTF-8` and `application/json; charset=utf-8` match.
- The body is compared by the media type of the expected side: `application/json` as a type tree, `text/xml` as an element-name tree, `text/html` and `text/plain` as exact text (trimmed), anything else not at all. Clients match on the text bodies: Medusa looks for `API Key Required`.
- The JSON type tree is a union type. A node holds the set of JSON types seen there, the members of every object merged into it, and for arrays the union of every element. Values are never read. An empty expected list says nothing about its elements, so a fuller actual list passes; an empty actual list against an expected list with elements fails (`EmptyList`).
- `Mode::Exact` wants every key on both sides. `Mode::Subset` is `get_config*`: every key of the actual response must be in the fixture, and the fixture may have more.
- The XML tree is the element names, with repeated siblings of one name merged. Strict both ways.
- `shutdown.body` is a note, not a body ([fixtures README](../../fixtures/sabnzbd-api/README.md)), so only its status and content type are compared.
- `mutate.rs` makes every single mutation of a JSON document: at each node, a flip to each of the five other JSON types; at each non-empty list, an emptied list; at each object, each member removed, and one member added. Each mutant is serialised and compared through the same path a live response takes.
- `facts()` describes a document a second way: the set of (path, type) pairs, with list elements collapsed. A mutant whose facts equal the original's does not change the shape, so no comparator can see it. The test asserts that the comparator and `facts()` agree on every mutant.

### Numbers

| Check | Result |
| --- | --- |
| Fixtures | 150: 133 JSON, 8 XML, 8 `text/html`, 1 `application/x-download` (`showlog_head`, compared by status and type only) |
| Self-compare | **150 of 150** pass |
| JSON fixtures mutated | 132 (not `shutdown`), 3,995 nodes |
| Single type flips generated | 19,975 (five per node) |
| Flips that change the shape, and were caught | **19,953 of 19,953** |
| Flips that do not change the shape | 22 (below) |
| Member removed | 1,982 of 1,982 that change the shape caught; 1,560 more leave the shape alone because a sibling list element still has the member |
| Member added | 373 of 373 caught |
| List emptied | 102 of 102 that change the shape caught; 78 more leave the shape alone because another list at the same path still has elements |
| Comparator against the `facts()` oracle | no disagreement over all 24,070 mutants, the 1,660 that change nothing included (the comparator raises no mismatch on them) |
| Sabotage check | with the comparator edited to ignore a type mismatch, `every_single_type_flip_is_caught` fails |
| `queue_empty` against `queue_with_jobs` | fails with `EmptyList` at `$.queue.slots[]`, as the plan asks |
| Pairs of different fixtures with equal shapes | 1,903 of 22,350 ordered pairs (many endpoints answer `{"status":true}`); a report, not a criterion |
| Run time | the whole of `s2_shape` takes 4 s |

The 22 flips that change nothing are on fields that already hold two types in the fixture: `queue_with_jobs` `queue.slots[].priority` is a string in ten slots and an int in the Grabbing slot (10 flips of a string slot to a number), and `history_after_retry`, `history_after_run` and `history_last_update_unchanged` have `slots[].url` and `slots[].duplicate_key` as `string|null` across slots (12). Flipping one slot to a type another slot already has leaves the union as it was.

### Verdict against the plan's S2 criteria

| Criterion as written | Result | Corrected criterion |
| --- | --- | --- |
| Self-compare passes 150 of 150 | **Passes**, 150 of 150 | Same |
| Every mutation is caught | **Passes**: 19,953 of 19,953 that change the shape tree. 22 flips (0.11 %) cannot be seen by a union type tree | Every mutation that changes the type tree is caught. A field that holds two types in a fixture is compared as that union: fusenet must send both, or list a deviation. The Grabbing slot's int `priority` is one |
| A response with an empty list where the fixture's list is non-empty fails | **Passes** per path (102 of 102) | Per path, not per instance: the plan's "an empty list cannot pass for any list" ([S-A10](reviews/build-security.md)) holds for the union at a path. A scenario that fills one of three slots' `labels` passes when the other two stay empty. Say so in [SABnzbd fixture replay](plan.md#sabnzbd-fixture-replay), and make the scenarios fill every slot |

**S2 passes. Fix nothing before API work.**

### What the comparator does not see

- **Int against float.** JSON has one number type and the comparator follows it. 4 values in the fixtures have a fraction (`get_config` and `get_config_full`: `100.2` and `0.005`, 872 integers elsewhere). A Go client that decodes into `int` rejects `1.0`. Contract tests cover the fields that matter.
- **Format.** `timeleft`, `percentage` and the size strings are strings of the right type with any text. The plan already puts them in contract tests ([SABnzbd fixture replay](plan.md#sabnzbd-fixture-replay)).
- **Lists of mixed types.** None of the 252 lists in the fixtures holds elements of more than one JSON type, so the union rule is exact for them. Mixed fields exist only as object members (above).
- **XML.** Strict in both directions, so an empty `<nzo_ids></nzo_ids>` fixture rejects a response with items. The plan lists the XML fixtures as deviations until M11.

## S3. Dispatch table

### Question

Does an axum router built from the 15-row table, the `/api` body rule and `url_base` send every real request to the right family? Does the body rule keep an unauthenticated caller from making the server read much? The plan's M1 asks for three things: every fixture request and every client request corpus entry reaches the expected handler family with and without a base; Prowlarr's empty POST and Mylar's form body reach SABnzbd; and a 50 MiB unauthenticated multipart body is refused after 64 KiB.

### What was built (`routes.rs`, `body.rs`, `serve.rs`, `curl.rs`, `corpus.rs`, `rawhttp.rs`, about 1,500 lines with unit tests, and about 1,500 lines of tests under `tests/`)

- **Router.** All 15 rows from `routes.rs`, one handler per family, answering `x-route` and `x-row`. `url_base` is `merge(table)` plus `nest(base, table)`, so a prefixed path matches its own route first (a static segment beats `/{id}`) and an unprefixed path is accepted. `validate_url_base` refuses the plan's reserved names and numbers.
- **Body rule.** `body.rs` follows the plan's five steps. A urlencoded body is read to 64 KiB. A multipart body is parsed with multer field by field. Before a valid key, a file part is refused with 403 (`API Key Required`, or `API Key Incorrect` if a key was seen and was wrong), and each non-file field is capped at 64 KiB. Query parameters come first, then the urlencoded body, then multipart fields, and the first value wins. A body with no `Content-Type`, an unknown one, or `multipart/form-data` with no boundary has no parameters, and the handler never reads it. At most 4 bodies from callers with no valid key are read at once; a fifth waits (300 ms in the test) and gets 503. A valid key can be a query `apikey`, `X-Api-Key`, `Authorization: Bearer`, or an earlier body field.
- **Server.** `serve.rs` is a hyper `http1` accept loop with a socket wrapper that counts the bytes the process reads. Every test uses a real TCP connection and sends exact bytes (`rawhttp.rs`). No mock.
- **Requests.** `curl.rs` reads a fixture's `*.request.txt` and writes the HTTP request curl sent: method, path and query, `-F` fields and file parts (an NZB stand-in for the files the capture host had), `--data` and `--data-urlencode` bodies, `-H` and `-r`. All 150 lines parse. The recorded lines lost their shell quoting, so the parser reads the last quoted word as the URL and lets a `-F` value run over spaces to the next option.
- **Corpus.** `client-requests/<entry>.toml`: method, path, headers in order, body bytes, the expected family and row, and a citation with the client, repository, commit, file, line range, the research doc line it came from, and a `read` or `inferred` label. 19 entries: the 8 rows of the plan's table (10 entries, because the Newznab caps row is three paths: Sonarr `addfile`, Prowlarr `addurl`, Mylar `addurl`, Homarr's Prowlarr test, Homepage, caps against `/3/api`, `/newznab/api` and `/api`, the RSS sync, the download link) and 9 more (the same shapes under `/sabnzbd`, the NZB key, the download link with no key, NZBHydra2 `addfile` and `addurl`, Headphones `nzbfile`, and two more Prowlarr API calls from Homarr and Homepage). The sources were fetched on 2026-12-04 and the lines read in the file at the commit each entry names. 16 are `read`; 3 are `inferred` because the wire format comes from a library (OkHttp, Spring, requests) and not from the client's repository. A test checks that every `research` reference names a real line of a file in this repository.

### Numbers: routing

| Check | Result |
| --- | --- |
| Rows pinned in order | 59 requests (every row, the order-sensitive neighbours, and 8 that match no row) times 3 setups = **177 of 177** as expected |
| Fixture requests | **450 of 450** (150 fixtures x 3 setups) reach the SABnzbd family: 447 row 1, and `err_no_mode` three times at row 4 |
| Fixture requests with a file part | 15 fixtures upload; each is read, 1 file part, bytes counted |
| Corpus entries | **57 of 57** (19 entries x 3 setups) reach the expected family and row |
| Prowlarr's empty POST | POST, query only, `Content-Length: 0`, no `Content-Type`: row 1 SABnzbd, `mode=addurl` read |
| Mylar's form body | POST `/api`, key and `mode` only in a urlencoded body: row 1, `mode=addurl`, key read |
| Row 4 answer | the router's `{"status":false,"error":"not implemented"}` passes the S2 comparator against `err_no_mode` |

The three setups are: no base; base `/fusenet` with the prefix on the path; base `/fusenet` with the prefix stripped, as behind a proxy. A base of two segments (`/a/b`) also routes.

### Numbers: the body rule

All cases below send 50 MiB (a loopback socket takes about 2.5 MiB into its buffers before the server refuses, so "client pushed" is not a measure of the server). "To a parser" is body bytes a parser saw. "Read from socket" is bytes the process read, request head included. Rule under test: the plan's, plus a 64 KiB total before a valid key (see Findings).

| 50 MiB body | Answer | To a parser | Read from socket (default hyper) | Read from socket (`max_buf_size` 16 KiB) |
| --- | --- | --- | --- | --- |
| Multipart, file part first, no key | 403 | 8,026 | 24,576 | 24,576 |
| Multipart, file part after a wrong key | 403 | 8,013 | 24,576 | 24,576 |
| Multipart, one 50 MiB text field | 413 | 57,178 | 98,470 | 90,112 |
| Multipart, 100-byte fields | 413 | 57,178 | 98,470 | 90,112 |
| Multipart, a part header with no end | 413 | 57,178 | 112,806 | 90,112 |
| Urlencoded, `Content-Length` 50 MiB | 413 | 0 | 24,576 | n/a |
| Urlencoded, chunked, no length | 413 | 65,536 | 112,790 | n/a |
| Unknown `Content-Type` | handler answers | 0 | 24,576 | n/a |
| Control: multipart, file part, valid key in the query | 200 | 52,428,800 | 52,429,006 | n/a |

- The worst case read from a socket is 112,806 bytes, 0.2 % of the body. hyper stops reading after the refusal whether or not the answer says `Connection: close` (a 413 without it reads 98,470).
- The control proves the counters see a long read: a keyed 50 MiB file part streams through whole, and the process's peak resident set rises from 4,268 KiB to 5,796 KiB, so multer does not buffer a file part.
- A file part over its cap is refused: a 2 MiB part against a 1 MiB cap gets 413.

**The plan's rule as written is not bounded.** It caps each non-file field and the key-less file part, and nothing caps the whole:

| 20 MiB body, key-less, per-field caps only | Read |
| --- | --- |
| 100-byte fields | 20,971,686 bytes: all of it |
| A part header with no end (50 MiB) | read to the end, and multer holds it: peak RSS 56,700 KiB, against 5,800 KiB with the total cap |

Four such callers at once (the plan's slot count) would hold about 4 x 50 MiB (**inferred**: four times the measured peak). A 64 KiB total on everything read before a valid key, framing included, stops all four shapes at 8 KiB to 113 KiB read (table above). The cost to a legitimate caller is none: a key that arrives in a field arrives in the first bytes, and the budget lifts when it is valid.

### Numbers: the slots and the key

| Case | Result |
| --- | --- |
| 4 callers stall mid urlencoded body; a fifth sends a key-less form body | waits 302 ms (limit set to 300) then **503** |
| A request with the key in the query, while the 4 are stalled | 200, takes no slot |
| A body-less `GET /api?mode=version` while the 4 are stalled | 200, takes no slot |
| One of the 4 finishes | the next key-less body is read |
| 4 callers whose key arrived in a first field, stalled inside a file part | hold no slot: a fifth key-less body gets 200 |
| File part after `apikey` field, `X-Api-Key`, `Authorization: Bearer`, query key | read (200) |
| File part before the `apikey` field | 403 `API Key Required` |
| Query `apikey=wrong` and a right key in a later field | 403: the first value wins |
| Wrong `X-Api-Key` and a right query key | 200: any valid credential opens the body |
| `mode` in query, urlencoded body and multipart, repeated | the query's wins; then the body's; then the first field's |
| `POST /api`, `Content-Type: application/json`, `{"mode":"queue"}` | no parameters: row 3 (Prowlarr meta) |
| `POST /api`, urlencoded `output=json`, no query | row 4 (SABnzbd "not implemented") |

### Verdict against the plan's S3 criteria

| Criterion as written | Result | Corrected criterion |
| --- | --- | --- |
| Every request reaches the expected handler family, with and without a base | **Passes**: 450 of 450 fixture requests and 57 of 57 corpus requests, in three setups; 177 of 177 table requests | Same, with the three setups named |
| Prowlarr's empty POST and Mylar's form body reach SABnzbd | **Passes** | Same |
| A 50 MiB unauthenticated multipart body is refused after 64 KiB | **Passes with the total cap, fails without it.** With the cap: 8 KiB to 57 KiB of body reaches a parser and at most 113 KiB is read from the socket, in every shape. Without it: a body of small fields or one endless part header is read whole, and the header case is held in memory | A body with no valid key is refused after at most 64 KiB reaches a parser, whatever its shape (file part first, one field, many fields, an endless header, urlencoded with or without a length). The process reads at most 128 KiB from the socket, because hyper reads ahead |

**S3 passes once the plan adds a total cap before the key.** The changes the plan needs follow.

### Findings: what the plan got wrong, and the change

1. **The body rule needs a total cap before the key.** [URL dispatch](plan.md#url-dispatch) step 2 caps each non-file field at 64 KiB and refuses a file part. It does not cap the sum, and multer buffers a part header without limit. Change step 2 to say: before a valid key has been seen, the whole body read is capped at 64 KiB in total, framing included, and the cap is lifted when a valid key is seen; each non-file field stays capped at 64 KiB after the key too, and file parts share the 100 MiB cap. The spike's meter is a stream wrapper whose limit the key check raises (`metered` in `body.rs`, 18 lines). Replace the proof sentence in [HP6](plan.md#hp6-the-api-path-collision) with the shapes above.
2. **Name the refusal statuses.** The plan gives 403 for a file part and 503 for the fifth body, and nothing for a cap. The spike answers 413. The plan should say 413 for a field, urlencoded body, file part or total over its cap.
3. **Row 3 and step 4 disagree.** The row says "either an `X-Api-Key` header or an empty query"; step 4 says "elif nothing at all" over the merged set. They differ for a urlencoded body with a parameter and no query. The spike follows step 4, so that request is row 4. Change the row to "no parameters in the merged set". No client sends this, so nothing in the corpus depends on it.
4. **The reserved bases miss every first segment of a UI row.** The plan lists `/api`, `/sabnzbd`, `/newznab`, `/native`, `/static`, `/ping`, `/metrics`, `/setup` and numbers. A base of `/login`, `/queue`, `/history`, `/search`, `/indexers`, `/settings` or `/system` passes that list, and then axum **panics building the router** ("Overlapping method route" or a route conflict). `/logout` builds but would make `GET /logout` the base root. Of the plan's own names, six also refuse to build (`/api`, `/sabnzbd`, `/newznab`, `/ping`, `/metrics`, `/setup`), and `/native` and `/static` build. Add `login`, `logout`, `queue`, `history`, `search`, `indexers`, `settings` and `system` to the reserved list, and derive the list from the table in `routes.rs` so a new row cannot forget it.
5. **Three routes need their trailing-slash form written down.** `nest` serves the base root as `/fusenet` only, so `GET /fusenet/` is a 404 unless the router adds `{base}/` (the URL people type). `/api/v1/{*rest}` needs at least one character, so `/api/v1/` is a 404 unless it has its own route; so does `/native/v1/`. The spike adds all three. Add them to `routes.rs`'s pinned rows. Other trailing slashes (`/queue/`) stay 404, as the plan lists.
6. **A wrong method is a 405, not another row.** `PUT /api`, `POST /newznab/api` and `POST /3/api` answer 405. The plan lists GET for rows 5 to 7 and says nothing more. Keep 405 and say so.
7. **A slot holder can starve form-body clients (inferred).** Mylar's `addurl` has no key in the query, so it needs one of the 4 slots, and 4 slow key-less bodies make it wait and then 503 for as long as they last. The per-address connection cap and the idle timeout in [HP8](plan.md#hp8-auth-first-run-and-exposure) bound how long, and the slots never block a request that has its key in the query. Add a test that holds 4 slots and checks Sonarr's `addfile` still passes. The spike's test does this with a keyed urlencoded request.
8. **Dependency sign-off: axum's `form`, `query` and `multipart` features are not used.** S3 built with axum features `http1` and `tokio` only. The body rule parses urlencoded with `serde_urlencoded` and multipart with `multer`, both direct dependencies. The sign-off row can drop `form`, `query` and `multipart` (and `json`, until a handler returns `axum::Json`), and say that `serde_urlencoded` and `multer` are direct dependencies.
9. **`url_base` and the `/sabnzbd` prefix compose.** `/fusenet/sabnzbd/api` reaches row 1 in all three setups (fixture `version_sabnzbd_prefix` and two corpus entries). Nothing to change.

### What M2 can lift

`shape.rs`, `mutate.rs`, `fixtures.rs`, `curl.rs`, `rawhttp.rs`, `corpus.rs` and `client-requests/*.toml` lift as they are into `crates/fusenet-server/tests/` (`corpus_dir()` points at `tests/client-requests`; the fixtures path `../../fixtures/sabnzbd-api` is the same depth). `body.rs` is the body rule to build on. `routes.rs` is the table skeleton, `pick_row` and `validate_url_base`; its handlers return a family and are not the real ones. `tests/s2_shape.rs`, `s3_routes.rs`, `s3_body.rs` and `s3_memory.rs` adapt to the real router.

## S4. Store

### Question

Does a store with one SQLite writer thread, WAL, `synchronous=FULL` and group commit keep every acknowledged add through a SIGKILL at any point, acknowledge an add only after the disk has the row, and acknowledge it within 10 ms at the 99th percentile on this machine's NVMe? The criteria are the plan's M1 row for S4: no acknowledged row lost, `integrity_check` ok, add-ack p99 under 10 ms on NVMe (under 100 ms on a spinning disk).

### What was built (`src/store.rs`, `src/bin/s4.rs`, `scripts/s4_*`, about 1,550 lines with tests, commits `b0a8c5d` and `71dd0c6` on branch `spike-m1`)

- **Store.** One thread owns the only writing connection (rusqlite 0.43 `bundled`, SQLite 3.54.1; `journal_mode=WAL`, `synchronous=FULL`, `cache_size=-512`, foreign keys on). It blocks on a channel, drains what is queued (up to 256 commands) and runs them in one `BEGIN IMMEDIATE` transaction, then answers every command after `COMMIT` returns. The schema is the plan's `job` and `release` tables, copied. Four read-only connections serve reads. The schema goes to `user_version` 1 in one transaction.
- **Add.** The HP2 order. The client writes the NZB (50,000 random bytes) to `nzb/tmp/<name>` and fsyncs it. The writer renames the staged files of the whole batch to `nzb/<sha256 of content>.nzb`, fsyncs `nzb/` once, inserts the rows, commits, and only then answers. An NZB whose content is already published is removed instead of renamed.
- **Policies.** `full`: every transaction at `FULL`. `bulk-normal`, the plan's fallback: a transaction with a job row in it runs at `FULL`, a transaction of release upserts only runs at `NORMAL`. `PRAGMA synchronous` is switched between transactions on the one connection.
- **Load.** `s4 child` runs 2 add clients (each: stage, add, wait for the ack, sleep 10 to 30 ms), 3 pollers at 1 Hz (`SELECT ... FROM job WHERE phase != 'finished' ORDER BY priority DESC, position LIMIT 1000` on a reader), and one upsert of 100 `release` rows each second (5,000 guids, so inserts and updates mix). After each acknowledged add it appends `nzo_id`, content hash and latencies to `acks.log` with one `write`, which survives a SIGKILL.
- **Crash driver.** `s4 drive` starts a child, kills it with SIGKILL after a random 20 to 600 ms (from process start, so kills also land in startup and recovery), and after every kill opens the database and checks: `PRAGMA integrity_check` is `ok`, `foreign_key_check` is empty, every `nzo_id` in `acks.log` is a row, and every acknowledged job's NZB file exists. It starts the next child, which recovers the WAL and carries on, until 1,000 adds are acknowledged.
- **Sync order.** `s4 child --marker` makes the client call `openat("/fusenet-ack-marker/<nzo_id>/<staged name>")` (it fails with `ENOENT`) right after it sees an ack, so the ack is a system call. `scripts/s4_sync_order.py` reads an `strace -f -tt -e trace=fsync,fdatasync,rename,openat,close,pwrite64` of the child and requires, for each marker, in the order the tracer saw the calls return: fsync of the staged file, rename, fsync of `nzb/`, `pwrite64` to the WAL, fsync of the WAL, marker. The rename, the directory fsync and the WAL calls must come from the one writer thread.

Tests (`tests/s4_store.rs`, `store::tests`): a kill run of 150 adds, the same under `bulk-normal`, a 16-client run that must share transactions, the `strace` order check (skips without `strace`), a duplicate that fails alone inside a batch, and the policy's `FULL` and `NORMAL` choice. All use real child processes, a real database and a real disk.

### Setup

Every run below is the release build at `b0a8c5d`, on `~/fusenet-spike-s45` (ext4, `relatime`, on the WD_BLACK SN850X 4 TB NVMe; `/tmp` is tmpfs here and was not used). Each configuration ran 5 times with seeds 1 to 5, each on a fresh directory. Rust 1.100.1, Linux 7.0.0-44, Ryzen with 24 threads. State recorded beside each run by `scripts/s4_runs.sh`: governor `powersave` (`amd-pstate-epp`, preference `balance_performance`), AC online (`ACAD` 1, USB-C port 4 charging; the battery read "Not charging" at 59 to 60 %), 1 minute load average 0.8 to 3.3. The load was other agents' builds and runs on the same machine, so it was not quiet; the runs were `nice -n 5`. The raw lines are on the machine, in `~/fusenet-spike-s45/results/`. Latencies are in milliseconds, as median (range) over the 5 runs of each run's own percentile.

### Numbers: no acknowledged row lost

| Configuration (5 runs each) | Adds acknowledged | SIGKILLs | Checks after a kill | Rows lost | NZB files missing | `integrity_check` |
| --- | --- | --- | --- | --- | --- | --- |
| `full`, 2 clients, think 10 to 30 ms | 5 x 1,000 | 180 (34 to 38 per run) | 185 | **0** | **0** | ok every time |
| `full`, 16 clients, think 0 to 2 ms, upsert burst every 100 ms, kills after 10 to 80 ms | 5 x 1,000 | 44 (7 to 11 per run) | 47 | **0** | **0** | ok every time |
| `bulk-normal`, 2 clients, think 10 to 30 ms | 5 x 1,000 | 179 (34 to 37 per run) | 184 | **0** | **0** | ok every time |

403 kills in all. What a kill leaves that is not a loss, **measured**:

| Left behind | 2 clients (`full`) | 16 clients (`full`) | Meaning in the plan |
| --- | --- | --- | --- |
| Rows committed whose ack the client never wrote down, at the end of a run | 1 (0 to 3) | 12 (8 to 32) | `after_add_commit`: row `waiting`, no reply. The client retries and gets a second row |
| NZB files published with no row | 1 (0 to 3) | 21 (12 to 38) | `after_nzb_rename`: the hourly prune deletes it |

`SIGKILL` leaves the page cache intact, so this table proves recovery and the commit-then-ack order only against a process crash. It cannot see a missing `fsync`: a store at `synchronous=OFF` would pass it. The next section is the check for that.

### Numbers: the sync order

`s4_sync_order.py` on a trace of 60 adds from 8 clients, so transactions of 1 to 8 adds: **60 of 60 acknowledgements have the order**, and `tests/s4_store.rs` runs the same on 40. One add, from the trace (thread ids dropped; the WAL took 12 `pwrite64` calls, a frame header and a 4,096-byte page for each of 6 pages, because `job` has an `AUTOINCREMENT` counter and four indexes):

```text
openat(nzb/tmp/<staged>) -> fsync(<staged>)                    client, blocking pool
rename(nzb/tmp/<staged>, nzb/<sha256>.nzb)                     writer thread
openat(nzb/) -> fsync(nzb/)                                    writer, once per batch
pwrite64(fusenet.db-wal, 24) + pwrite64(.., 4096)  x 6         writer, the transaction
fsync(fusenet.db-wal)                                          writer, COMMIT at synchronous=FULL
openat("/fusenet-ack-marker/<nzo_id>/<staged>") = ENOENT       client sees the ack
```

An add costs 3 fsyncs, one of them the client's own before the writer sees the add. The check can fail: with each of the three fsyncs removed from the trace in turn (the staged file, `nzb/`, the WAL) it reports all 60 acknowledgements broken, **measured**. SQLite calls `fsync`, not `fdatasync`, here.

### Numbers: add latency

"Stage to ack" is what a handler sees: write and fsync the NZB, send, wait for the answer. "Send to ack" is the writer's share: queue wait, rename, `nzb/` fsync, transaction. The criterion is judged on the longer, stage to ack.

| Configuration | Add, stage to ack p50 | **p99** | max | Add, send to ack p99 | Adds per transaction |
| --- | --- | --- | --- | --- | --- |
| `full`, kills, 1,000 adds | 2.16 (2.12 to 2.26) | **5.13 (4.87 to 5.31)** | 7.05 (5.85 to 19.06) | 3.56 (3.44 to 4.28) | 1.05 |
| `full`, no kills, 1,000 adds | 2.03 (1.99 to 2.04) | **4.56 (4.26 to 4.68)** | 6.29 (6.00 to 7.61) | 3.05 (2.91 to 3.48) | 1.02 |
| `full`, no kills, 10,000 adds | 2.16 (2.10 to 2.20) | **5.02 (4.87 to 5.25)** | 9.24 (7.70 to 82.20) | 3.97 (3.76 to 4.07) | 1.03 |
| `full`, 16 clients, kills | 3.18 (3.10 to 3.73) | **6.48 (5.70 to 6.95)** | 6.69 (5.94 to 7.35) | 5.50 (4.82 to 6.20) | 5.25 |
| `full`, 16 clients, no kills | 2.88 (2.85 to 2.96) | **5.73 (4.57 to 7.23)** | 6.75 (5.35 to 7.81) | 4.31 (3.60 to 6.24) | 5.00 |
| `bulk-normal`, kills | 2.17 (2.07 to 2.26) | **5.14 (4.95 to 5.55)** | 6.69 (6.29 to 9.31) | 3.97 (3.67 to 4.25) | 1.05 |
| `bulk-normal`, no kills | 2.03 (1.95 to 2.05) | **4.53 (4.22 to 5.05)** | 6.64 (5.49 to 9.24) | 3.11 (2.97 to 3.64) | 1.01 |

Beside the adds, same runs: the add transaction's commit (rename to end of `COMMIT`) is 1.25 (1.22 to 1.29) at p50 and 3.08 (3.04 to 3.29) at p99 in the kill run. A poll of the queue (3 pollers at 1 Hz) is 0.57 (0.51 to 0.60) at p50 and 1.25 (1.21 to 1.49) at p99 with up to 1,000 rows, and 2.20 (2.08 to 2.52) at p99 when the table grows to 10,000 rows (the query returns 1,000). A 100-row upsert is 1.24 (1.16 to 1.50) at p50 and 2.56 (2.22 to 3.23) at p99 without kills; with kills its p50 reads 3.00 because most bursts are a new child's first, on a cold cache (the burst timer fires at start), **inferred**.

### What limits the number

- **Three fsyncs, measured around.** A 4 KiB overwrite plus `fsync` on this disk takes 0.16 ms at p50 and 0.42 ms at p99; a new 50 KB file plus `fsync` takes 0.42 ms at p50 and 1.51 ms at p99 (a 2,000-sample and a 500-sample probe, `fsync` max 32 ms). An add does a new-file fsync, a directory fsync and a WAL fsync, so about 1 to 1.5 ms of waiting at p50 and 2 to 3 ms at p99, plus the rename, 6 WAL pages and two thread hops. That fits the 2.0 to 2.2 ms p50 and 4.5 to 5.1 ms p99 (**inferred**: the sum of the probes; the spike did not time the fsyncs inside the run).
- **Group commit works, and costs nothing at one client.** With 2 clients and 10 to 30 ms of think time, adds almost never overlap (1.02 to 1.05 per transaction). With 16 clients adds share transactions (5.0 to 5.25 per transaction, **measured**), and a transaction costs the same 1.3 to 1.5 ms at p50, so 3,000 adds a second still acknowledge in about 3 ms at p50.
- **The fallback buys nothing here.** `bulk-normal` leaves the add p99 where it was (5.14 against 5.13 with kills, 4.53 against 4.56 without). It saves about 0.3 ms on a 100-row upsert (0.94 against 1.24 at p50, no kills). Adds do not wait behind upserts often: a burst each second occupies the writer for about 1.5 ms, 0.15 % of the time.
- **Rare long stalls are not at p99.** The largest single add over 50,000 acknowledgements was 82 ms, once, **inferred** to be an fsync stall (the probe saw 32 ms) or a WAL checkpoint, which runs on the writer after 1,000 pages of WAL (4 MB). With 1 in 10,000 it does not move p99.

### Not run

The spinning disk or Unraid user share: **not run**. The brief said not to touch the Unraid box, and there is no spinning disk on this machine. The plan's 100 ms budget there is untested. The count matters: every add does 3 fsyncs, and a spinning disk's fsync is typically 5 to 20 ms (**guess**, not measured here), so an add would take about 15 to 60 ms (**inferred** from 3 fsyncs, not measured), and the client's own staging fsync and the `nzb/` fsync are not helped by group commit. Run S4 again on the real target at M3, before the add path is called done.

### Verdict against the plan's S4 criteria

| Criterion | Result |
| --- | --- |
| No acknowledged row lost | **Passes.** 0 lost in 403 SIGKILLs over 15 runs of 1,000 adds, in 3 configurations, with every acknowledged NZB file present |
| `integrity_check` ok | **Passes.** `ok` after every one of 416 checks, and `foreign_key_check` empty |
| An add is acknowledged only after the WAL fsync | **Passes.** 60 of 60 acknowledgements in the trace, after the staged-file fsync, the rename, the `nzb/` fsync and the WAL fsync; the check fails when any of the three is removed |
| Add-ack p99 under 10 ms on NVMe | **Passes.** Every run's p99 is 4.2 to 5.6 ms at 2 clients and 4.6 to 7.2 ms at 16 clients, measured from the start of the NZB write |
| Under 100 ms on a spinning disk | **Not run** |
| Fallback | Tried: `bulk-normal` is as safe in 179 kills and changes no add latency. **Keep `FULL` everywhere**; the fallback is not needed on NVMe |

**S4 passes on NVMe**, with one criterion not run.

### Findings: what the plan needs

1. **The crash suite must check sync order, not only kills.** [HP2](plan.md#hp2-queue-ownership-and-crash-safety) and [Testing strategy](plan.md#testing-strategy-and-the-conformance-harness) test crashes with kills from outside. A SIGKILL cannot catch a missing `fsync`, as above. Add the `strace` order check (`s4_sync_order.py` and its marker) to the crash suite for the add and for the `Moving` step's syncs, and keep its negative control (a trace with one fsync removed must fail).
2. **Say that an add is 3 fsyncs and the first is the handler's.** The plan's group commit keeps "one fsync per wake" for the WAL. The staged file's fsync happens in the handler, before the writer sees the add, and is not grouped. On a slow disk this is the cost to watch.
3. **Keep one policy, `FULL`.** The M1 row's fallback (bulk writes at `NORMAL`) is not needed. Keep the switch as a design note only: `PRAGMA synchronous` can change between transactions on one connection, and a bulk-only transaction at `NORMAL` becomes durable with the next `FULL` commit.
4. **The `after_add_commit` and `after_nzb_rename` windows are real and frequent.** A kill left committed-but-unacknowledged rows in 13 of the 15 kill runs and published NZB files with no row in 12 of them. Both are in the plan's crash-point table with the right startup action; a test should assert them (a retry after `after_add_commit` adds a second row).
5. **A duplicate NZB must still be acknowledged after its content is durable.** Identical content shares one file; the writer removes the second staged copy. The spike's first run hid renames behind this (two clients drew the same random bytes), so the trace check counts renames per marker. Keep the case in the crash suite: an add whose content was published in the same batch.

### What M2 can lift

The writer loop in `store.rs` (drain, publish, one transaction, answer after commit), `Readers`, `check` and `verify` in `s4.rs` for the crash suite, and `s4_sync_order.py`. The schema file is a copy of the plan's tables and should be replaced by the real migrations.

## S5. Footprint

### Question

Does a process shaped like `fusenet serve` stay under 16 MB resident when idle after 200 requests, with an SSE client connected, and does its stripped binary grow by under 6 MB over today's `fusenet`? The criteria are the plan's M1 row for S5. The spike also measures what the plan's dependency table marks "not measured": askama.

### What was built (`spikes/m1/footprint/`, `fusenet-cli.patch`, `scripts/s5_measure.py`, about 130 lines of server)

- **The stack, linked and running.** tokio with 4 worker threads; axum 0.8 with `http1` and `tokio` only, behind a hyper-util accept loop (`TokioTimer`, a header-read timeout, `TowerToHyperService`); rusqlite `bundled` with a database opened in WAL and a row written; reqwest 0.13 with `rustls` and `gzip` and no default features, with a client built; askama 0.16 with one template of one line; serde_json; getrandom 0.4 for a key; futures-util for the SSE stream.
- **Served.** `/ping` answers `pong`. `/api?mode=version` answers `{"version":"4.5.0","fusenet_version":...}`. `/hello` renders the template. `/events` is one SSE stream of a `tick` event each second with the default keep-alive. No handler does more.
- **Two binaries from the one `web.rs`.** `footprint/` is a standalone project (its own `[workspace]`, `Cargo.lock` copied from the workspace's so shared crates keep their versions): the stack alone, no engine. `fusenet-cli.patch` adds the same stack to the real `fusenet-cli` behind a feature `serve-spike` and a hidden `serve-spike` subcommand that also builds and holds a `fusenet::Engine`, as `fusenet serve` will. It is applied to a scratch copy of the repository, never to this tree. Built with and without the feature, it gives the growth over today's binary with every shared crate (tokio, rustls, aws-lc-rs, the platform verifier, serde) linked once. A first attempt that linked the engine into the standalone project understated the engine, because the linker drops code nothing calls; the patch route avoids that.
- **The measurement.** `s5_measure.py` starts a fresh process on a fresh data directory, opens the SSE stream and waits for a tick, sends 200 requests (100 `/ping`, 50 `mode=version`, 50 `/hello`, each on its own connection, each answer checked), waits 2 s, checks the SSE client still gets ticks, and reads `VmRSS`, `RssAnon`, `RssFile`, `VmHWM` and `Threads` from `/proc`.

### Numbers

All builds are `cargo build --release` with the workspace's profile (the defaults: `opt-level` 3, no LTO, 16 codegen units, `panic = unwind`), stripped with GNU `strip` 2.46. `fusenet` is the `fusenet-cli` binary built in this tree at `8e2fa79`'s crates; an identical build of it in the scratch copy has the same size, 8,786,856 bytes.

| Binary (stripped) | Bytes | Over today's `fusenet` |
| --- | --- | --- |
| `fusenet`, today (`cargo build --release -p fusenet-cli`) | 8,786,856 | |
| `fusenet` plus the stack and a held `Engine` (`serve-spike`) | 12,380,984 | **+3,594,128 (+3.59 MB)** |
| The standalone spike, stack only, no engine | 7,888,168 | not comparable (no engine, no CLI) |

Where the 3.59 MB goes, from builds of the `serve-spike` binary with one part's code removed, in the real binary where TLS is shared (**measured**, one build each; parts are not exactly additive):

| Removed | Binary | Part's cost |
| --- | --- | --- |
| rusqlite (bundled SQLite) | 10,266,600 | **2.11 MB** |
| reqwest (rustls, gzip) | 11,525,432 | **0.86 MB** (the TLS stack is the engine's) |
| askama (one template) | 12,380,600 | **0.4 KB** (a template is code in the handler; each real one will cost its own) |
| the rest: axum, hyper, hyper-util, futures-util, serde_json, getrandom, the handlers | | **0.62 MB** |

In the standalone project, where nothing else links TLS, reqwest alone is 4.49 MB (7,888,168 against 3,399,248), SQLite is 2.14 MB (against 5,749,648) and askama 1.4 KB. The research's sample measured the same three crates at +4.84 MB over a base that had TLS, with reqwest alone at +2.30 MB (Rust 1.98, thin LTO, reqwest's `socks` feature on). Here reqwest is +0.86 MB in the real binary. The difference is not traced (**guess**: the LTO setting and `socks`).

Idle memory, after 200 requests, one SSE client connected, 5 runs each, 1 minute load 1.0 to 2.0, governor `powersave`, AC online, battery "Not charging" at 59 % (**measured**, `VmRSS`, KiB):

| Process | `VmRSS` median (range) | `RssAnon` | `RssFile` | Threads |
| --- | --- | --- | --- | --- |
| Standalone stack, no engine | **8,284 (8,244 to 8,328)** = 8.1 MiB | 948 | 7,344 | 5 |
| `fusenet serve-spike` without the engine | 9,404 (9,240 to 9,476) | 1,036 | 8,368 | 5 |
| `fusenet serve-spike`, `Engine` held and idle | **10,380 (10,248 to 10,520)** = 10.1 MiB | 1,392 | 8,980 | 17 |

`VmHWM` equals `VmRSS` in every run, so memory did not peak during the 200 requests.

### What limits the number

- **Code pages, not heap.** `RssAnon` is 0.9 to 1.4 MB. The other 7.3 to 9.0 MB is file-backed pages of the binary and shared libraries that the process touched (the proportional size is 5.4 to 7.6 MB). So idle RSS follows the binary's size and how much of it the first requests touch, not what the handlers allocate (**inferred** from the split, not tested by shrinking the binary).
- **The engine adds 1.0 MB and 12 threads.** `Engine::new` starts a rayon post-processing pool of one thread per physical core (`post_threads`, `engine.rs:568`; 12 here), whose stacks are mapped but mostly untouched. The cost in RSS is about 0.4 MB of anonymous memory and 0.6 MB of file pages (`RssAnon` 1,036 to 1,392, `RssFile` 8,368 to 8,980, against the same binary without the engine). The thread count depends on the machine.
- **The spike is a floor.** It has no real handlers, no templates beyond one line, no tracing, no config, no caches, no indexers and no jobs. The plan's own budget (20 MB idle with 5 indexers and 1 SSE client) is for the finished server; this measures the fixed cost of the stack.

### Verdict against the plan's S5 criteria

| Criterion | Result |
| --- | --- |
| Idle RSS under 16 MB after 200 requests with one SSE client | **Passes.** 8.1 MiB without the engine, 10.1 MiB with it. That leaves 5.9 MiB of the 16 MB, which holds the plan's 4 MB for assets and caches |
| Stripped growth under 6 MB over today's `fusenet` | **Passes.** +3.59 MB, 2.41 MB under the limit |

**S5 passes.** No crate needs cutting. The cut to make first, if later code uses the room, is not a crate: SQLite is 59 % of the growth and is signed off.

### Findings: what the plan needs

1. **Fill the sign-off table's cost column** with the figures above: rusqlite +2.11 MB, reqwest +0.86 MB (TLS shared with the engine), askama 0.4 KB for a one-line template (re-measure at M2 with `/setup`'s real template), and the rest of the stack 0.62 MB, +3.59 MB in all, against the +4.84 MB the research's sample measured (reqwest +2.30 MB there, +0.86 MB here, not traced).
2. **The axum features are `http1` and `tokio`, and no more.** SSE (`axum::response::sse`), `RawQuery`, `State` and routing built with those two. This repeats S3's finding. `json` is not needed while handlers build their JSON with `serde_json`. The sign-off row for axum can say `http1`, `tokio`.
3. **The 16 MB idle bound leaves room.** Keep the plan's 16 MB bound for the spike and 20 MB for the finished server; the measured 10.1 MiB with the engine means the server's own state, 5 indexers' caches and the UI assets have about 9.9 MiB of the 20 MB. The M12 `serve-idle` bench re-measures it.
4. **Say which profile the 6 MB is under.** The figures use the default release profile. `lto = "thin"` or `codegen-units = 1` would shrink both binaries and was not tried.

## S6. UI bake-off

### Question

Which stack builds the UI: askama pages with htmx 2 and its SSE extension, or Preact as a vendored prebuilt ESM file over JSON, with no bundler and no Node at build or run time for either? The criteria are the plan's [M8](plan.md#m8-ui) entry. The Queue page is built twice with 300 jobs and one update a second. htmx wins unless Preact is at least 30 % less code, or htmx shows a frame over 16.7 ms in a 30 s Chrome trace at 4x CPU throttle ([S-A10](reviews/build-security.md)). [HP18](plan.md#hp18-live-ui-without-per-client-cost) and the [Security model](plan.md#security-model) set the design and the CSP.

### What was built (`spikes/s6/`, commit `99beda8` on branch `spike-s6`, never pushed)

Its own Cargo project like `spikes/m1`. The server is the fixture both variants share (`main.rs`, `sim.rs`, `web/s6.css`): 300 jobs that move once a second, one broadcaster that builds a message only for a variant that has a subscriber and sends it on a `tokio::sync::broadcast`, an SSE stream that sends the whole queue first, and the plan's headers (`Content-Security-Policy: default-src 'self'; script-src 'self'; frame-ancestors 'self'`, `nosniff`, `X-Frame-Options`). The same CSS is used by both, with rows as `display: grid` and `content-visibility: auto`.

- **A, htmx.** `a.rs`, `a_page.html`, `a_rows.html`, `a.js`, as HP18 describes. The page is rendered by askama. Each second the server sends the summary text, the changed rows as a JSON array of pre-formatted strings that `a.js` writes with `textContent`, and, when the order changed, out-of-band fragments (`hx-swap-oob="delete"` for rows that left, `beforeend:#queue` for rows appended). Any other change of order (a reorder, an insert in the middle) takes a whole-list swap. `htmx-config` in a `<meta>` sets `allowEval` and `includeIndicatorStyles` to false.
- **A0, baseline.** `a0.rs`, `a0_page.html`. Swaps the whole 300-row list each second with `sse-swap`. It is the least htmx code. It is not a candidate.
- **B, Preact.** `b.rs`, `b.html`, `b.js`. A static page, `preact.mjs` 11.3.0 and `htm` 3.1.1 as ES modules (no imports in either, so no import map), and `EventSource` on `/native/v1/events`, which sends the whole queue as JSON each second. `render()` runs on every message. The page reconnects itself when the stream closes. No hooks.
- **BM.** `bm.js`. B with `shouldComponentUpdate` on the row, so unchanged jobs are skipped.
- **Vendored** (`vendor/VENDOR.md` has versions, sources, licences and sha256): `htmx.min.js` 2.0.11 (52,182 B, 16,838 gzipped), `htmx-sse.min.js` 2.2.4 (2,853 B, 1,089), `preact.mjs` 11.3.0 (12,064 B, 4,989), `htm.module.js` 3.1.1 (1,207 B, 660). Downloaded once from the npm registry tarballs.
- **Two workloads.** `stress` moves every job each second (new speed, bytes, stage), removes the first job and appends one every 5 s, and swaps two rows every 7 s. `realistic` moves one job, as the engine does until M13, and replaces one every 30 s. Three job names in every fifty are hostile (`<img src=x onerror=...>`, `"><script>...`, `a</td><td>b&amp;c&lt;i&gt;`).
- **The driver** (`spikes/s6/drive/`) speaks the DevTools protocol over Node's built-in `WebSocket` to `/usr/bin/google-chrome` 158.0.8127.107 (`--headless=new --disable-gpu`, 1280 by 900). Nothing was installed. Each run starts a fresh server and a fresh Chrome, sets `Emulation.setCPUThrottlingRate` to 4 before navigating, waits for 300 rows and 4 s more, then records `Tracing.start` with the DevTools timeline categories for 31 s and analyses the last 30 s. After the window it checks that the rows on the page equal the server's queue (names, order, progress), that no CSP violation or script error fired, that `window.__xss` is unset, that no `img` exists and that the hostile text is on the page as text.

### What counts as a frame

Idle frames in this Chrome last about 17 ms by vsync alone, and a frame that carries an update can span two vsyncs through the pipeline (A's longest presented frame is 29.9 ms on `realistic`, with no main-thread task near that long). A raw 16.7 ms test on the `PipelineReporter` duration cannot tell jank from that. So **a frame is over budget when one main-thread task (`RunTask` on `CrRendererMain`) lasts more than 16.7 ms**. The tables also give the longest presented frame (what the DevTools Frames lane draws) and the main-thread time of one update (the tasks within 250 ms of each other, summed).

### Numbers: code size

What a maintainer writes: lines that are not blank and not comments, and bytes. Vendored files and the shared fixture are left out (`drive/loc.mjs`; **measured**, `rustfmt` applied to the Rust, the JS and HTML as written).

| Variant | Files | Code lines | Bytes |
| --- | --- | --- | --- |
| A (askama, htmx, SSE ext) | `a.rs` 141, `a_page.html` 18, `a_rows.html` 2, `a.js` 14 | **175** | 6,321 |
| B (Preact) | `b.rs` 20, `b.html` 12, `b.js` 39 | **71** | 2,904 |
| BM (B with a skipping row) | `b.rs` 20, `bm.html` 12, `bm.js` 45 | 77 | 3,146 |
| A0 (whole list swapped) | `a0.rs` 34, `a0_page.html` 16, `a_rows.html` 2 | 52 | 2,224 |

B is **59.4 % fewer code lines and 54.1 % fewer bytes** than A. The result does not hang on one choice: without `structure()` (25 lines, the out-of-band diff) A is 150 lines and B is still 52.7 % fewer; B's 20 lines of JSON building are counted although `/native/v1` needs that JSON anyway. A0 is smaller than B, and is the reason the comparison is with A: A0 is 52 lines and costs 187 ms of main thread a second (below).

### Numbers: frames, 4x throttle, 7 interleaved runs per variant and profile

Median of each run's value, with the range over the runs in brackets (**measured**). Load before each run, 1 minute: median 2.29 (0.53 to 9.67). Governor `powersave` (`amd-pstate-epp`). Core clock before each run, median over cores: 2,361 MHz (605 to 3,135). AC power. The machine was not otherwise idle.

Realistic, one job moves:

| | A0 | **A** | **B** |
| --- | --- | --- | --- |
| Longest main-thread task, ms | 126.2 (103.2 to 211.4) | **12.9 (10.9 to 37.2)** | **19.2 (14.3 to 27.8)** |
| Tasks over 16.7 ms in 30 s | 81 (79 to 104) | **0 (0 to 1)** | **1 (0 to 14)** |
| Longest presented frame, ms | 182.5 (157.5 to 327.0) | 29.9 (23.1 to 31.5) | 38.0 (35.8 to 47.6) |
| Main thread per update, median, ms | 186.7 (181.3 to 290.4) | 11.4 (11.1 to 12.1) | 18.7 (17.9 to 25.6) |
| Main thread per update, max, ms | 249.6 (213.9 to 387.6) | 35.4 (28.9 to 61.3) | 35.3 (32.7 to 54.2) |
| Main thread busy, % | 17.2 | 1.3 | 1.9 |
| SSE bytes per tick | 86,374 | 92 | 50,113 |

Stress, every job moves:

| | A0 | **A** | **B** |
| --- | --- | --- | --- |
| Longest main-thread task, ms | 145.3 (114.7 to 180.0) | **148.4 (125.8 to 246.6)** | **59.6 (29.8 to 130.6)** |
| Tasks over 16.7 ms in 30 s | 84 (83 to 94) | **36 (35 to 46)** | **32 (29 to 54)** |
| Longest presented frame, ms | 232.8 (183.3 to 286.5) | 234.4 (199.9 to 355.8) | 89.5 (60.5 to 183.0) |
| Main thread per update, median, ms | 199.4 (189.1 to 248.6) | 38.7 (37.6 to 64.6) | 42.3 (39.4 to 76.9) |
| Main thread per update, max, ms | 311.0 (242.8 to 345.8) | 276.1 (238.6 to 408.3) | 102.7 (58.0 to 197.5) |
| Main thread busy, % | 18.6 | 6.6 | 4.7 |
| SSE bytes per tick | 93,848 | 31,897 | 56,113 |

B against BM, interleaved in a second session (load 3.21, core clock 2,353 MHz): 8 runs of B and 7 of BM on `realistic`, 7 of each on `stress`. B's ranges are wider than in the first session and its medians sit higher, within the first session's range for stress and just above it for the longest task on realistic.

| | B realistic | BM realistic | B stress | BM stress |
| --- | --- | --- | --- | --- |
| Longest main-thread task, ms | 26.1 (14.2 to 47.7) | 21.0 (15.8 to 100.9) | 64.0 (43.7 to 68.5) | 52.9 (46.1 to 686.9) |
| Tasks over 16.7 ms | 1 (0 to 13) | 3 (0 to 7) | 31 (30 to 41) | 34 (29 to 50) |
| Main thread per update, median, ms | 18.3 (17.4 to 25.5) | 13.3 (9.8 to 14.6) | 44.3 (40.9 to 64.0) | 48.8 (42.9 to 73.3) |

Every one of the 71 traced runs (42 in the first session, 29 in the second) passed the checks: the page equalled the server's queue, no CSP violation, no script error, `window.__xss` unset, no injected element, hostile text shown as text, progress moved.

### Numbers: the server

CPU of the server process (all threads, `/proc/<pid>/task/*/schedstat`) over the 30 s window, **measured**. The plan's idle bound is 0.2 % of one core.

| Clients | Workload | A | B |
| --- | --- | --- | --- |
| 1 Chrome page (7 runs, median) | realistic | 0.020 % (0.018 to 0.033) | 0.104 % (0.084 to 0.128) |
| 1 Chrome page | stress | 0.087 % (0.073 to 0.109) | 0.104 % (0.093 to 0.132) |
| 50 SSE clients (1 run) | realistic | 0.17 % | 0.43 % |
| 50 SSE clients (1 run) | stress | 0.35 % | 0.39 % |

Each client of B receives 49 to 55 KB a second, because B sends the whole queue each tick; A receives 0.14 KB (realistic) or 31 KB (stress). The cost grows with the bytes written to each socket, since the message is built once for all clients. At 50 clients only A under the realistic workload is inside 0.2 %. HP18's "deltas" were not built for B.

### What limits the number

- **The page, not the framework, sets the stress floor.** In one B trace (stress, 12 s, not repeated) each second's update cost about 12 ms of script, 12 ms of layout and 15 ms of paint, with style, pre-paint and compositor work on top. Every cell of every visible row changes text, and the paint and layout of the visible rows alone is over 16.7 ms at 4x. B and A both fail the stress workload because of it. Main thread per update for B on `stress`, one 12 s trace each: a `<table>` with `table-layout: auto` 88 ms, with `table-layout: fixed` 80 ms, with `content-visibility: auto` on the rows 91 ms (no help), and grid rows with `content-visibility: auto` 55 ms; the last is what both variants use. No variant passes stress, so the frame test only tells the two apart on `realistic`.
- **htmx's cost is in event and settle work.** A0 dispatches 4,800 to 6,400 DOM events a second (htmx fires `htmx:load` and its swap events for each inserted row), spends 130 to 160 ms a second in `FunctionCall` and 30 to 40 ms in `TimerFire` (htmx's settle timer), in one stress trace and one realistic trace. A's work per update is the JSON loop (11 ms at 4x); its one structural update in the window costs up to 37 ms, once, and that is its only task near the line.
- **B's cost is diffing 300 rows to find one change.** Per update 18 ms on `realistic`, 13 ms with a skipping row.
- **The machine moves.** The second session ran at a higher load, and B's longest task on `realistic` was 26.1 ms there against 19.2 ms in the first. B's result on `realistic` is at the limit (19 to 26 ms against 16.7) and moves with the noise. The long tasks of B and BM were not traced to a cause (the structural update and garbage collection are the candidates).

### Verdict against the plan's S6 criteria

| Criterion | Result |
| --- | --- |
| Preact at least 30 % less code than htmx | **Met.** 71 against 175 code lines (59.4 % less), 2,904 against 6,321 bytes (54.1 % less) |
| htmx shows a frame over 16.7 ms in a 30 s trace at 4x | **Not on `realistic`.** A's longest task is 12.9 ms (median of 7 runs); one run in seven had a 37.2 ms task, from the one structural update. **Yes on `stress`**, with 36 tasks over and a longest of 148 ms, but B has 32 over and 60 ms there, so the stress result is the page's floor and not htmx's. The whole-list htmx (A0) fails both |

**Decision: Preact (B).** The first clause decides it: B is 59.4 % less code. The second clause does not decide it and does not favour B: on the realistic workload A has the fewest long tasks (0 against B's 1 and BM's 3), 11.4 ms of main thread per update against 18.7 (13.3 with a skipping row), and 0.020 % server CPU against 0.104 %.

How far to trust it. The 30 % is the plan's number for the Queue page only. Forms, Settings, Search, Indexers and System pages are mostly markup and POSTs where server-rendered HTML needs little script, and S6 did not build any of them. If M8's remaining pages are mostly forms, an operator can keep htmx for those and use Preact for the Queue; two stacks cost two vendored sets and two escaping rules. That was not decided here.

### The lead's decision: htmx

The plan's rule picks Preact on its first clause, and the lead overrides it for htmx. The rule tests only htmx against the frame budget, so it never asks whether Preact meets the budgets M8 must pass. S6 says it does not:

| M8 acceptance budget | htmx (A) | Preact (B) |
| --- | --- | --- |
| No main-thread task over 16.7 ms at 4x, `realistic` (HP18) | 12.9 ms longest, median of 7 | 19.2 ms, 21 ms with a skipping row: over |
| Server CPU with 50 SSE clients under the 0.2 % idle bound (HP18) | 0.17 % | 0.43 %: over |

The code clause is measured on the Queue page only, and the other six pages are forms, which server-rendered HTML handles with little script. One stack is kept: htmx with its SSE extension, as the sign-off table already lists. M8 takes S6's findings below: the `htmx-config` meta that turns off the inline indicator styles, `<progress>` instead of styled widths, a check of an authenticated URL when the stream closes, askama for every fragment including the out-of-band ones, and a reorder that swaps the list only when the order changed. HP18's frame test runs the engine's real load (one job moves), as finding 1 says.

### Findings: what M8 needs

1. **HP18's proof cannot be "300 rows moving at 1 Hz with no frame over 16.7 ms at 4x" as written.** No variant passes it with every row changing (32 to 36 tasks over, 60 to 148 ms). Write the test for the engine's real load (one job moves, which `realistic` is) and say so, or cut the floor first (fewer visible cells, a virtual list). With Preact, `realistic` is at the line (a longest task of 19 to 26 ms, 21 ms with a skipping row), so the test should be written against the build M8 ships and not assumed to pass.
2. **CSP.** htmx injects an inline `<style>` and the plan's CSP blocks it: one `style-src-elem inline` violation per page load without the `<meta name="htmx-config">` that sets `includeIndicatorStyles` to false, none with it (**measured**; `allowEval` was false in both runs and no `eval` violation came up). Server-rendered HTML can carry no `style="..."`, so progress is a `<progress>` element; a bar with a width needs a class or CSSOM. Preact's `hooks` module imports the bare name `preact` and needs an import map, which is an inline script and is blocked; B uses class components, which need none. A JSX-free page needs `htm` as a fourth vendored file (1.2 KB); the sign-off table's Preact row should list both.
3. **SSE reconnection.** The browser's `EventSource` reconnects by itself after a dropped connection and both pages recovered in about 2 s when the server came back. It closes for good on a non-200 answer. With 6 s of `503` on the stream after the restart, A recovered 9.6 s after the server returned (the extension retries from 0.5 s, doubling to 64 s), B without its own handler never recovered in 60 s, and B with a 12-line `connect` function (counted in its 71 lines) recovered in 9.6 s as well. An expired session answering 401 is the same case (**inferred**, not run): `EventSource` never says why it closed, and neither variant sends the user to `/login`, so M8 needs a `fetch` of a cheap authenticated URL to find out.
4. **Escaping.** Both variants showed all hostile names as text with no element injected. A has two places that assemble HTML by hand, the out-of-band message (`format!` with a `u32` id and askama-rendered rows) and the page's summary swap; both only carry numbers and askama output here, and a later field added to them needs askama too. B has nothing to forget, because Preact writes text nodes. The inline `onerror` would have been blocked by the CSP anyway, so the test is on the DOM (no `img`, text equal), not on `window.__xss`.
5. **Structure in A.** The diff sends deletes and appends. A reorder or an insert in the middle is a whole-list swap, 150 to 250 ms at 4x in `stress` (the 5 s and 7 s events). Real queues reorder when a user changes a priority. B's keyed diff handles any change at no extra code.
6. **B sends the whole queue each second.** 50 KB at 300 jobs, 0.43 % server CPU for 50 clients. HP18's deltas would cut it and were not built.
7. **Versions.** `latest` on 2026-12-05 was htmx 2.0.11, `htmx-ext-sse` 2.2.4, Preact 11.3.0 (not 10) and htm 3.1.1. Gzipped: htmx and its extension 17.9 KB, Preact and htm 5.6 KB. `htmx-ext-sse` carries no `license` field in its package.

### Not run

- A GPU, a real phone, or Chrome with its window shown. The traces are the same events the DevTools Performance panel records, taken by the protocol in `--headless=new --disable-gpu`, so the paint numbers are software ones.
- The 1x control (no throttle).
- B with deltas, or A with a full out-of-band diff for reorders.
- The 100 line hand script of HP18 at its final size, the session login and `/native/v1` as the real server serves it.
- A Safari or Firefox page.

### Commands

From `spikes/s6` of `spike-s6`:

```sh
export CARGO_BUILD_JOBS=6
cargo build --release
node drive/matrix.mjs --out results/matrix-4x.jsonl --runs 7
node drive/summarize.mjs results/matrix-4x.jsonl
node drive/fanout.mjs --variant a --profile realistic --clients 50
node drive/reconnect.mjs --variant b --fail 6
node drive/loc.mjs
```
