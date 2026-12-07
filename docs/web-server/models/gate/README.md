# The download gate, modelled

`DownloadGate.tla` is the TLA+ model of the engine's phase 2 gates: the `DownloadGate` that one job downloads through, the `PostGate` that one job post-processes through, and the recovery turn that lets a post-processing job borrow the download slot for its PAR2 volumes ([plan, Phase 2](../../plan.md#phase-2-post-processing-overlaps-the-next-download)). It is the entry criterion of [M13](../../plan.md#m13-engine-phase-2), and `crates/fusenet/src/gate.rs` follows it method for method.

## What it covers

Each job's scheduler is a process that moves through these states, one step at a time:

| State | The job |
| --- | --- |
| `waiting` | waits for a fresh turn |
| `holding` | holds the gate and downloads, or is paused while it holds it |
| `yielding` | was told to yield: hands out no article, lets the ones in flight finish, then closes its connections |
| `yielded` | has no connection and waits for the slot to come back |
| `postwait`, `posting` | waits for the post gate, then verifies, repairs and unpacks |
| `recwait`, `fetching` | waits for a recovery turn, then fetches recovery volumes |
| `stopping`, `ended` | was cancelled, suspended, failed or interrupted, and closes; its task has ended |

The gate's methods (`Request`, `Yielded`, `Leave`) are one locked step each, as in the code. Around them, every job lives through the caller's pause and resume, suspend, cancel, a failure, and the engine's shutdown, in any state. A pause reaches a job only in its first download (`waiting` to `yielded`): past it, waiting for the post gate, post-processing and fetching recovery volumes go on, because a paused borrower would keep the slot from the holder it borrowed it from. The dispatcher's submit is free: any job is submitted at any time, with something to fetch or with nothing (which skips the download gate), so the model covers the dispatcher's rule, the restart path that resubmits every active row, and a job submitted with nothing to fetch that asks for a fresh turn later, when settling what an earlier run left asks for an article again (the engine's `begin`). `Dispatcher.cfg` checks the engine under the dispatcher's own rule (`DispatchSpec`): a job is submitted only when no job waits for or holds a fresh turn and fewer than `MaxPostWait` jobs wait for the post gate, as `WAITING_TO_POST` says in `crates/fusenet-server/src/domain/dispatch.rs`. `Chart.cfg` adds the same rule as an action constraint, so the chart reads as job N and job N+1.

The engine's steps are weakly fair; the caller is not, so a pause may last for ever. `Fair.cfg` adds that a paused job is resumed sooner or later.

## Rules

| Rule | Says |
| --- | --- |
| `OneJobConnected` | No two jobs hold connections at once, so no server sees more than its limit. This is the rule a yielded holder and a borrower could break |
| `ConnectedOnlyWithTheSlot` | A job holds connections only as the downloading holder, a holder still letting its articles in, or the borrower. A user resume of a yielded holder opens nothing |
| `YieldedHolderIsClosed` | A yielded holder has no connection |
| `GateHoldsLiveJobs` | The slot is never left with a job that has ended, and every waiter is a job that waits (or is closing) |
| `LentOnlyWhenYielded` | The slot is lent only by a holder that has yielded, or that ended while it was lent |
| `OnePost` | One job post-processes at a time |
| `WaitsOnce` | A job waits for one turn at a time |
| `PausedOnlyInTheDownload` | A job is paused only in its first download, or while it stops |
| `PostWaitBounded` | Under the dispatcher's rule, at most `MaxPostWait` jobs wait for the post gate, each with its writers, open files and journal (`Dispatcher.cfg`) |
| `NoDeadlock` | TLC's: some step is always possible until every job has ended |
| `RecoveryNotStarved` | A recovery request is granted or its job ends, even when the user never resumes a paused holder and fresh jobs keep arriving (`Spec`) |
| `YieldedComesBack` | A yielded holder gets its slot back or ends (`FairSpec`) |
| `EveryJobEnds` | Every submitted job ends (`FairSpec`) |

## Results

TLC 2.19 (`tla2tools.jar` 1.7.4), Java Temurin 25.0.5.1, on 2026-12-06, after the M13 review's fixes (a pause only in the first download, and the dispatcher's bound on jobs waiting for the post gate):

| Config | Jobs, recovery rounds, pauses | Distinct states | Depth | Holds |
| --- | --- | --- | --- | --- |
| `DownloadGate.cfg` (`Spec`) | 3, 1, 1 | 83,480 | 30 | every invariant, `NoDeadlock`, `RecoveryNotStarved` |
| `Fair.cfg` (`FairSpec`) | 3, 1, 1 | 83,480 | 30 | `RecoveryNotStarved`, `YieldedComesBack`, `EveryJobEnds` |
| `Dispatcher.cfg` (`DispatchSpec`, `MaxPostWait = 1`) | 3, 1, 1 | 54,868 | 30 | every invariant with `PostWaitBounded`, `NoDeadlock`, `RecoveryNotStarved` |
| `DownloadGate.cfg` with 2 rounds and 2 pauses | 3, 2, 2 | 641,016 | 45 | every invariant, `NoDeadlock`, `RecoveryNotStarved` |
| `Fair.cfg` with 2 rounds and 2 pauses | 3, 2, 2 | 641,016 | 45 | the three properties |
| `Dispatcher.cfg` with 2 rounds and 2 pauses | 3, 2, 2 | 441,744 | 45 | every invariant with `PostWaitBounded`, `NoDeadlock`, `RecoveryNotStarved` |
| `Chart.cfg` | 2, 1, 0, dispatcher order, no shutdown | 246 | 12 | the chart's rules |

Before the fixes, with a pause reaching a recovery fetch, the first two configs had 113,716 states at depth 24, and 1,068,584 at depth 39 with 2 rounds and 2 pauses.

### What an action constraint does not check

The bound was first an action constraint (`ACTION_CONSTRAINT DispatcherOrder`), and TLC reported `PostWaitBounded` broken in two steps: two jobs submitted with nothing to fetch. TLC checks the invariants of a successor before it drops the step that the constraint rejects, so an invariant that only the constraint makes true cannot be checked that way. `DispatchSpec` puts the rule in the next-state relation instead.

### The counterexample TLC found

The first version broke `RecoveryNotStarved` in 14 steps. Job A holds the slot, and job B asks for a recovery turn, so the gate tells A to yield. B is cancelled; A yields and the gate lends the slot to B, which is closing, and when B's task ends the gate gives the slot back to A. Before A hears that, job C, which had waited for the post gate behind B, takes it and asks for a recovery turn, and the gate tells A to yield again. A was still waiting for its slot to come back, and only a job that was downloading listened for a yield, so A waited for a give-back and C for a yield, for ever.

The fix is in the model and the code: a yielded holder that is told to yield again has nothing to close, so it says it has yielded at once (`YieldDone`'s second guard). In the code the job reads the latest value of its turn (`Turn::Yield`, `Turn::Go` or `Turn::Wait`) wherever it waits, and answers `Yield` by yielding, so a give-back it never saw cannot strand it.

## The chart

`chart.mmd`, drawn by `Chart.cfg` and `view.ts`. Each region is one job; a step that changes one job moves only its region. It leaves out the shutdown and the pause (`MaxPauses = 0`), which `DownloadGate.cfg`, `Fair.cfg` and `Dispatcher.cfg` check. The chart hides no step of the model; the ten steps it does not draw stay in one chart state.

```mermaid
---
title: "Job N post-processes while job N+1 downloads"
---
stateDiagram-v2
  direction LR
  state "Legend" as legend {
    lg0: download
    lg1: lent
    lg2: post
  }
  class lg0 blue
  class lg1 orange
  class lg2 purple
  state "At the same time" as all {
    state "Job N" as r0 {
      s0: Not submitted
      s1: Waiting to post-process
      s2: Waiting for a turn
      s3: Post-processing
      s4: Stopping
      s5: Downloading
      s6: Ended
      s7: Waiting for a recovery turn
      s8: Fetching recovery volumes
      s9: Yielded, connections closed
      s10: Yielding: articles in flight finish
      [*] --> s0
      s0 --> s1: submitted with nothing left to fetch [unless Downloading or Waiting for a turn or Waiting to post-process]
      s0 --> s2: the dispatcher submits it [unless Downloading or Waiting for a turn or Waiting to post-process]
      s1 --> s3: it takes the post gate [when Ended or Not submitted or Stopping]
      s1 --> s4: cancelled, suspended or failed
      s2 --> s4: cancelled, suspended or failed
      s2 --> s5: the gate grants it [unless Fetching recovery volumes or Waiting for a recovery turn]
      s3 --> s6: it publishes
      s3 --> s7: it needs recovery volumes [unless Yielded, connections closed]
      s3 --> s4: cancelled, suspended or failed
      s4 --> s6: its task ends
      s5 --> s1: every article is in
      s5 --> s4: cancelled, suspended or failed
      s7 --> s4: cancelled, suspended or failed
      s7 --> s8: it gets a recovery turn [unless Downloading or Yielding: articles in flight finish]
      s2 --> s9: granted while told to yield: it yields [when Stopping or Waiting for a recovery turn]
      s8 --> s4: cancelled, suspended or failed
      s8 --> s3: the volumes are in
      s9 --> s4: cancelled, suspended or failed
      s5 --> s10: a recovery request makes it yield [unless Not submitted or Post-processing]
      s10 --> s4: cancelled, suspended or failed
      s10 --> s9: its connections are closed and the slot is lent [unless Ended]
      s9 --> s5: the slot comes back [unless Fetching recovery volumes or Waiting for a recovery turn]
      s10 --> s5: the recovery request is gone, so it keeps the slot [when Ended]
    }
    --
    state "Job N+1" as r1 {
      s11: Not submitted
      s12: Waiting to post-process
      s13: Waiting for a turn
      s14: Post-processing
      s15: Stopping
      s16: Downloading
      s17: Ended
      s18: Waiting for a recovery turn
      s19: Fetching recovery volumes
      s20: Yielded, connections closed
      s21: Yielding: articles in flight finish
      [*] --> s11
      s11 --> s12: submitted with nothing left to fetch [unless Downloading or Waiting for a turn or Waiting to post-process]
      s11 --> s13: the dispatcher submits it [unless Downloading or Waiting for a turn or Waiting to post-process]
      s12 --> s14: it takes the post gate [when Ended or Not submitted or Stopping]
      s12 --> s15: cancelled, suspended or failed
      s13 --> s15: cancelled, suspended or failed
      s13 --> s16: the gate grants it [unless Fetching recovery volumes or Waiting for a recovery turn]
      s14 --> s17: it publishes
      s14 --> s18: it needs recovery volumes [unless Yielded, connections closed]
      s14 --> s15: cancelled, suspended or failed
      s15 --> s17: its task ends
      s16 --> s12: every article is in
      s16 --> s15: cancelled, suspended or failed
      s18 --> s15: cancelled, suspended or failed
      s18 --> s19: it gets a recovery turn [unless Downloading or Yielding: articles in flight finish]
      s13 --> s20: granted while told to yield: it yields [when Stopping or Waiting for a recovery turn]
      s19 --> s15: cancelled, suspended or failed
      s19 --> s14: the volumes are in
      s20 --> s15: cancelled, suspended or failed
      s16 --> s21: a recovery request makes it yield [unless Not submitted or Post-processing]
      s21 --> s15: cancelled, suspended or failed
      s21 --> s20: its connections are closed and the slot is lent [unless Ended]
      s20 --> s16: the slot comes back [unless Fetching recovery volumes or Waiting for a recovery turn]
      s21 --> s16: the recovery request is gone, so it keeps the slot [when Ended]
    }
  }
  class s3 purple
  class s5 blue
  class s7 purple
  class s8 blue
  class s9 orange
  class s10 blue
```

## Run it again

```sh
STATECHART=<pstack>/skills/statechart/scripts/statechart docs/web-server/models/gate/check.sh
```

The statechart command installs TLC and Java with mise on its first run. The larger runs above are the same configs with `MaxRecovery = 2` and `MaxPauses = 2`, run with plain TLC (`java -cp tla2tools.jar tlc2.TLC -workers 6 -config <file> DownloadGate.tla`); the fair one takes several minutes.
