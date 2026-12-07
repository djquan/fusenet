---------------------------- MODULE DownloadGate ----------------------------
(***************************************************************************)
(* The engine's download gate and post gate in phase 2: the post-processing *)
(* of one job overlaps the download of the next.                           *)
(*                                                                         *)
(* One job holds the download gate and downloads. A job that has finished  *)
(* downloading closes its connections, leaves the download gate, and waits *)
(* for the post gate, which one job holds at a time. Post-processing may   *)
(* need PAR2 recovery volumes: the job then asks the download gate for a   *)
(* recovery turn. The gate tells a downloading holder to yield; the holder *)
(* stops handing out articles, lets the ones in flight finish, closes its  *)
(* connections and says it has yielded; the gate lends the slot to the     *)
(* recovery job, and gives it back to the holder when that job leaves.     *)
(*                                                                         *)
(* Every job also lives through the caller's pause and resume, suspend,    *)
(* cancel, a failure, and the engine's shutdown, in any state. A pause     *)
(* reaches a job only in its first download: a recovery fetch is part of   *)
(* post-processing, which no pause holds. The dispatcher's submit is free: *)
(* any job may be submitted at any time, with or without anything left to  *)
(* fetch, which covers the dispatcher's rule (submit the next job once the *)
(* last one has left its download and fewer than MaxPostWait wait for the *)
(* post gate), the restart path (resubmit every active row), and a job     *)
(* that asks for a turn only once settling what an earlier run left asks   *)
(* for an article again.                                                   *)
(*                                                                         *)
(* `gate` is what the engine's `DownloadGate` holds under its mutex, and    *)
(* each operator on it is one locked method. Everything a job does is one  *)
(* step of its scheduler, which handles one message at a time.             *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Jobs,           \* the jobs the engine is given
    MaxRecovery,    \* recovery rounds a job's post-processing may ask for
    MaxPauses,      \* user pauses per job, so the state space is finite
    MaxPostWait     \* jobs the dispatcher lets wait for the post gate

None == "none"

VARIABLES
    pc,         \* where each job's scheduler is
    conns,      \* the job may hold sockets to the servers
    paused,     \* the user paused the job and has not resumed it
    pauses,     \* pauses the user has made of the job
    rounds,     \* recovery rounds the job has asked for
    gate,       \* the download gate's state
    post,       \* the job holding the post gate, or None
    down        \* the engine is shutting down

vars == <<pc, conns, paused, pauses, rounds, gate, post, down>>

States == {
    "idle",       \* not submitted yet
    "waiting",    \* waiting for a fresh download turn
    "holding",    \* holds the gate and downloads, or is paused while it holds it
    "yielding",   \* told to yield: the articles in flight finish, then it closes connections
    "yielded",    \* connections closed, waiting for the slot to come back
    "postwait",   \* download done, waiting for the post gate
    "posting",    \* verifying, repairing or unpacking
    "recwait",    \* post-processing waits for a recovery turn
    "fetching",   \* fetching recovery volumes
    "stopping",   \* cancelled, suspended, failed or interrupted: closing down
    "ended"
}

Classes == {"fresh", "recovery"}
Holder == Jobs \cup {None}

GateType == [holder: Holder, class: Classes, hstate: {"downloading", "yielding", "yielded"},
             borrower: Holder, waiters: Seq([job: Jobs, class: Classes])]

TypeOK ==
    /\ pc \in [Jobs -> States]
    /\ conns \in [Jobs -> BOOLEAN]
    /\ paused \in [Jobs -> BOOLEAN]
    /\ pauses \in [Jobs -> 0..MaxPauses]
    /\ rounds \in [Jobs -> 0..MaxRecovery]
    /\ gate \in GateType
    /\ post \in Holder
    /\ down \in BOOLEAN

-----------------------------------------------------------------------------
(* The gate's methods. Each returns the gate's next state.                 *)

Free(g) == g.holder = None /\ g.borrower = None

\* Waiters are ordered by class, then by arrival: recovery first.
Enqueue(g, j, c) ==
    LET w == [job |-> j, class |-> c]
        k == Len(SelectSeq(g.waiters, LAMBDA x: x.class = "recovery"))
    IN IF c = "recovery"
       THEN [g EXCEPT !.waiters = SubSeq(g.waiters, 1, k) \o <<w>>
                                  \o SubSeq(g.waiters, k + 1, Len(g.waiters))]
       ELSE [g EXCEPT !.waiters = Append(g.waiters, w)]

\* A free gate goes to the first waiter.
Promote(g) ==
    IF Free(g) /\ g.waiters # <<>>
    THEN [g EXCEPT !.holder = Head(g.waiters).job, !.class = Head(g.waiters).class,
                   !.hstate = "downloading", !.waiters = Tail(g.waiters)]
    ELSE g

RecoveryFirst(g) == g.waiters # <<>> /\ Head(g.waiters).class = "recovery"

\* A job asks for a turn. A recovery request makes a fresh holder that is
\* downloading yield.
Request(g, j, c) ==
    LET p == Promote(Enqueue(g, j, c))
    IN IF /\ c = "recovery"
          /\ p.holder \notin {None, j}
          /\ p.class = "fresh"
          /\ p.hstate = "downloading"
       THEN [p EXCEPT !.hstate = "yielding"]
       ELSE p

\* The holder has closed its connections. The slot goes to the first
\* recovery waiter, or, when that waiter has gone, back to the holder.
Yielded(g) ==
    IF RecoveryFirst(g)
    THEN [g EXCEPT !.hstate = "yielded", !.borrower = Head(g.waiters).job,
                   !.waiters = Tail(g.waiters)]
    ELSE [g EXCEPT !.hstate = "downloading"]

\* A job leaves the gate, whatever it holds there or waits for.
Leave(g, j) ==
    IF g.borrower = j THEN
        LET h == [g EXCEPT !.borrower = None]
        IN IF h.holder = None THEN Promote(h)
           ELSE IF RecoveryFirst(h)
                THEN [h EXCEPT !.borrower = Head(h.waiters).job, !.waiters = Tail(h.waiters)]
                ELSE [h EXCEPT !.hstate = "downloading"]
    ELSE IF g.holder = j THEN Promote([g EXCEPT !.holder = None])
    ELSE [g EXCEPT !.waiters = SelectSeq(g.waiters, LAMBDA x: x.job # j)]

-----------------------------------------------------------------------------
Init ==
    /\ pc = [j \in Jobs |-> "idle"]
    /\ conns = [j \in Jobs |-> FALSE]
    /\ paused = [j \in Jobs |-> FALSE]
    /\ pauses = [j \in Jobs |-> 0]
    /\ rounds = [j \in Jobs |-> 0]
    /\ gate = [holder |-> None, class |-> "fresh", hstate |-> "downloading",
               borrower |-> None, waiters |-> <<>>]
    /\ post = None
    /\ down = FALSE

Live(j) == pc[j] \notin {"idle", "stopping", "ended"}

(* The dispatcher *)

\* A job with something to fetch asks for a fresh turn.
Submit(j) ==
    /\ ~down /\ pc[j] = "idle"
    /\ gate' = Request(gate, j, "fresh")
    /\ pc' = [pc EXCEPT ![j] = "waiting"]
    /\ UNCHANGED <<conns, paused, pauses, rounds, post, down>>

\* A job with nothing left to fetch skips the download gate.
SubmitFetched(j) ==
    /\ ~down /\ pc[j] = "idle"
    /\ pc' = [pc EXCEPT ![j] = "postwait"]
    /\ UNCHANGED <<conns, paused, pauses, rounds, gate, post, down>>

(* The download *)

\* The job learns it holds the gate. Told to yield before it opened a
\* connection, it yields at once.
Granted(j) ==
    /\ pc[j] = "waiting" /\ gate.holder = j
    /\ IF gate.hstate = "downloading"
       THEN /\ pc' = [pc EXCEPT ![j] = "holding"]
            /\ conns' = [conns EXCEPT ![j] = TRUE]
            /\ UNCHANGED gate
       ELSE LET g == Yielded(gate)
            IN /\ gate' = g
               /\ pc' = [pc EXCEPT ![j] = IF g.hstate = "yielded" THEN "yielded" ELSE "holding"]
               /\ conns' = [conns EXCEPT ![j] = (g.hstate = "downloading")]
    /\ UNCHANGED <<paused, pauses, rounds, post, down>>

\* The holder hears that it must yield, paused or not.
YieldHeard(j) ==
    /\ pc[j] = "holding" /\ gate.holder = j /\ gate.hstate = "yielding"
    /\ pc' = [pc EXCEPT ![j] = "yielding"]
    /\ UNCHANGED <<conns, paused, pauses, rounds, gate, post, down>>

\* The articles in flight are in, the connections are closed, and the gate
\* lends the slot, or gives it straight back. A yielded holder can be told
\* to yield again: the slot came back and another recovery request came
\* before it reopened. It has nothing to close, so it yields at once. TLC
\* found the version without that second guard starving the request.
YieldDone(j) ==
    /\ \/ pc[j] = "yielding"
       \/ pc[j] = "yielded" /\ gate.holder = j /\ gate.hstate = "yielding"
    /\ LET g == Yielded(gate)
       IN /\ gate' = g
          /\ pc' = [pc EXCEPT ![j] = IF g.hstate = "yielded" THEN "yielded" ELSE "holding"]
          /\ conns' = [conns EXCEPT ![j] = (g.hstate = "downloading")]
    /\ UNCHANGED <<paused, pauses, rounds, post, down>>

\* The slot came back. The holder reopens its connections; a paused one
\* stays paused.
GivenBack(j) ==
    /\ pc[j] = "yielded" /\ gate.holder = j /\ gate.hstate = "downloading"
    /\ pc' = [pc EXCEPT ![j] = "holding"]
    /\ conns' = [conns EXCEPT ![j] = TRUE]
    /\ UNCHANGED <<paused, pauses, rounds, gate, post, down>>

\* Every article is in: close the connections, then leave the gate.
Downloaded(j) ==
    /\ pc[j] = "holding" /\ ~paused[j]
    /\ conns' = [conns EXCEPT ![j] = FALSE]
    /\ gate' = Leave(gate, j)
    /\ pc' = [pc EXCEPT ![j] = "postwait"]
    /\ UNCHANGED <<paused, pauses, rounds, post, down>>

(* Post-processing *)

TakePost(j) ==
    /\ pc[j] = "postwait" /\ post = None
    /\ post' = j
    /\ pc' = [pc EXCEPT ![j] = "posting"]
    /\ UNCHANGED <<conns, paused, pauses, rounds, gate, down>>

\* Verify, repair and unpack end, the results are published, and the job
\* ends, leaving the post gate.
Published(j) ==
    /\ pc[j] = "posting"
    /\ post' = None
    /\ pc' = [pc EXCEPT ![j] = "ended"]
    /\ UNCHANGED <<conns, paused, pauses, rounds, gate, down>>

NeedVolumes(j) ==
    /\ pc[j] = "posting" /\ rounds[j] < MaxRecovery
    /\ rounds' = [rounds EXCEPT ![j] = @ + 1]
    /\ gate' = Request(gate, j, "recovery")
    /\ pc' = [pc EXCEPT ![j] = "recwait"]
    /\ UNCHANGED <<conns, paused, pauses, post, down>>

\* The job learns it may fetch: lent the slot, or given a free gate.
Lent(j) ==
    /\ pc[j] = "recwait"
    /\ \/ gate.borrower = j
       \/ gate.holder = j /\ gate.hstate = "downloading"
    /\ pc' = [pc EXCEPT ![j] = "fetching"]
    /\ conns' = [conns EXCEPT ![j] = TRUE]
    /\ UNCHANGED <<paused, pauses, rounds, gate, post, down>>

VolumesIn(j) ==
    /\ pc[j] = "fetching"
    /\ conns' = [conns EXCEPT ![j] = FALSE]
    /\ gate' = Leave(gate, j)
    /\ pc' = [pc EXCEPT ![j] = "posting"]
    /\ UNCHANGED <<paused, pauses, rounds, post, down>>

(* The caller, and the ends that come from outside *)

\* Pause reaches a job in its first download, waiting for or holding a fresh
\* turn. Past it, waiting for the post gate, post-processing and fetching
\* recovery volumes, it is a no-op: a paused borrower would keep the slot
\* from the holder it borrowed it from.
Pausable(j) == pc[j] \in {"waiting", "holding", "yielding", "yielded"}

Pause(j) ==
    /\ Pausable(j) /\ ~paused[j] /\ pauses[j] < MaxPauses
    /\ paused' = [paused EXCEPT ![j] = TRUE]
    /\ pauses' = [pauses EXCEPT ![j] = @ + 1]
    /\ UNCHANGED <<pc, conns, rounds, gate, post, down>>

\* A resume only clears the flag. It never opens a connection: only the
\* gate's grant or give-back does.
Resume(j) ==
    /\ paused[j]
    /\ paused' = [paused EXCEPT ![j] = FALSE]
    /\ UNCHANGED <<pc, conns, pauses, rounds, gate, post, down>>

\* Cancel, suspend and a failure close the connections at once; the job
\* leaves its gates when its task ends.
Halt(j) ==
    /\ Live(j)
    /\ pc' = [pc EXCEPT ![j] = "stopping"]
    /\ conns' = [conns EXCEPT ![j] = FALSE]
    /\ UNCHANGED <<paused, pauses, rounds, gate, post, down>>

Cancel(j) == Halt(j)
Suspend(j) == Halt(j)
Fail(j) == Halt(j)

Shutdown ==
    /\ ~down
    /\ down' = TRUE
    /\ UNCHANGED <<pc, conns, paused, pauses, rounds, gate, post>>

Interrupted(j) == down /\ Halt(j)

\* The task ended: its gate handle and its post permit are dropped.
TaskEnded(j) ==
    /\ pc[j] = "stopping"
    /\ gate' = Leave(gate, j)
    /\ post' = IF post = j THEN None ELSE post
    /\ pc' = [pc EXCEPT ![j] = "ended"]
    /\ UNCHANGED <<conns, paused, pauses, rounds, down>>

\* Every job has ended, or will never be submitted.
Done ==
    /\ \A j \in Jobs : pc[j] = "ended" \/ (pc[j] = "idle" /\ down)
    /\ UNCHANGED vars

-----------------------------------------------------------------------------
JobStep(j) ==
    \/ Granted(j) \/ YieldHeard(j) \/ YieldDone(j) \/ GivenBack(j) \/ Downloaded(j)
    \/ TakePost(j) \/ Published(j) \/ NeedVolumes(j) \/ Lent(j) \/ VolumesIn(j)
    \/ Interrupted(j) \/ TaskEnded(j)

Next ==
    \/ \E j \in Jobs :
        \/ Submit(j) \/ SubmitFetched(j)
        \/ Granted(j) \/ YieldHeard(j) \/ YieldDone(j) \/ GivenBack(j) \/ Downloaded(j)
        \/ TakePost(j) \/ Published(j) \/ NeedVolumes(j) \/ Lent(j) \/ VolumesIn(j)
        \/ Pause(j) \/ Resume(j) \/ Cancel(j) \/ Suspend(j) \/ Fail(j)
        \/ Interrupted(j) \/ TaskEnded(j)
    \/ Shutdown
    \/ Done

\* The engine's own steps are weakly fair. The caller owes nothing: it may
\* pause a job and never resume it.
Fairness ==
    \A j \in Jobs :
        /\ WF_vars(Granted(j)) /\ WF_vars(YieldHeard(j)) /\ WF_vars(YieldDone(j))
        /\ WF_vars(GivenBack(j)) /\ WF_vars(Downloaded(j)) /\ WF_vars(TakePost(j))
        /\ WF_vars(Published(j) \/ NeedVolumes(j)) /\ WF_vars(Lent(j))
        /\ WF_vars(VolumesIn(j)) /\ WF_vars(Interrupted(j)) /\ WF_vars(TaskEnded(j))

Spec == Init /\ [][Next]_vars /\ Fairness

\* The same, and a paused job is resumed sooner or later.
FairSpec == Spec /\ \A j \in Jobs : WF_vars(Resume(j))

PostWaiters == {k \in Jobs : pc[k] = "postwait"}

\* The dispatcher's own rule, as an action constraint: it submits a job only
\* when no other job waits for or holds a fresh turn, and fewer than
\* MaxPostWait jobs wait for the post gate.
DispatcherOrder ==
    \A j \in Jobs :
        (pc[j] = "idle" /\ pc'[j] # "idle") =>
            /\ \A k \in Jobs \ {j} : pc[k] \notin {"waiting", "holding", "yielding", "yielded"}
            /\ Cardinality(PostWaiters) < MaxPostWait

\* The engine under the dispatcher's own rule. A successor that an action
\* constraint would drop is still checked against the invariants, so the
\* rule is part of the next-state relation here.
DispatchSpec == Init /\ [][Next /\ DispatcherOrder]_vars /\ Fairness

\* The chart leaves the shutdown out; the checks keep it.
ChartSteps == DispatcherOrder /\ ~down'

-----------------------------------------------------------------------------
(* Rules *)

\* No two jobs hold connections at once, so no server sees more than its
\* limit. This is the rule a yielded holder and a borrower could break.
OneJobConnected == Cardinality({j \in Jobs : conns[j]}) <= 1

\* A job holds connections only while it holds a download turn: the
\* downloading holder, a holder still letting its articles in, or the
\* borrower. A yielded holder never does, whatever the user resumes.
ConnectedOnlyWithTheSlot ==
    \A j \in Jobs : conns[j] =>
        \/ gate.holder = j /\ gate.hstate \in {"downloading", "yielding"}
        \/ gate.borrower = j

YieldedHolderIsClosed ==
    \A j \in Jobs : pc[j] = "yielded" => ~conns[j]

\* The slot is never left with a job that has ended.
GateHoldsLiveJobs ==
    /\ gate.holder # None => pc[gate.holder] \notin {"idle", "ended"}
    /\ gate.borrower # None => pc[gate.borrower] \notin {"idle", "ended"}
    /\ \A k \in 1..Len(gate.waiters) : pc[gate.waiters[k].job] \in {"waiting", "recwait", "stopping"}

\* The slot is lent only by a holder that has yielded, or that has ended
\* while it was lent.
LentOnlyWhenYielded ==
    gate.borrower # None => (gate.holder = None \/ gate.hstate = "yielded")

\* One job post-processes at a time.
OnePost ==
    \A j \in Jobs : pc[j] \in {"posting", "recwait", "fetching"} => post = j

\* Under the dispatcher's order, at most MaxPostWait jobs wait for the post
\* gate, each with its writers, its open files and its journal.
PostWaitBounded == Cardinality(PostWaiters) <= MaxPostWait

\* Paused is a flag of the first download only.
PausedOnlyInTheDownload ==
    \A j \in Jobs : paused[j] => pc[j] \in {"waiting", "holding", "yielding", "yielded", "stopping", "ended"}

\* A job waits for a turn only once.
WaitsOnce ==
    \A j \in Jobs :
        Cardinality({k \in 1..Len(gate.waiters) : gate.waiters[k].job = j}) <= 1

(* Progress *)

\* A recovery fetch is never starved: not by a paused holder, nor by fresh
\* jobs that keep arriving. Checked under Spec, where the user may never resume.
RecoveryNotStarved ==
    \A j \in Jobs : pc[j] = "recwait" ~> pc[j] \in {"fetching", "stopping", "ended"}

\* A yielded holder gets its slot back, or ends. Under FairSpec.
YieldedComesBack ==
    \A j \in Jobs : pc[j] = "yielded" ~> pc[j] \in {"holding", "stopping", "ended"}

\* Every submitted job ends. Under FairSpec.
EveryJobEnds ==
    \A j \in Jobs : pc[j] # "idle" ~> pc[j] = "ended"
=============================================================================
