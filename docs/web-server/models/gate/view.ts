// How the chart names the model's states and steps.
type Vars = {
  pc: Record<string, string>;
  conns: Record<string, boolean>;
  gate: { holder: string; hstate: string; borrower: string };
};

const words: Record<string, string> = {
  idle: "Not submitted",
  waiting: "Waiting for a turn",
  holding: "Downloading",
  yielding: "Yielding: articles in flight finish",
  yielded: "Yielded, connections closed",
  postwait: "Waiting to post-process",
  posting: "Post-processing",
  recwait: "Waiting for a recovery turn",
  fetching: "Fetching recovery volumes",
  stopping: "Stopping",
  ended: "Ended",
};

export const title = "Job N post-processes while job N+1 downloads";

export const state = (v: Vars) => ({
  "Job N": words[v.pc.n],
  "Job N+1": words[v.pc.n1],
});

const phase: Record<string, string> = {
  holding: "download",
  yielding: "download",
  fetching: "download",
  yielded: "lent",
  posting: "post",
  recwait: "post",
};

export const group = (v: Vars) => phase[v.pc.n] ?? phase[v.pc.n1] ?? "rest";
export const colors = { download: "blue", lent: "orange", post: "purple", rest: "tan" };

const steps: Record<string, string> = {
  Submit: "the dispatcher submits it",
  SubmitFetched: "submitted with nothing left to fetch",
  Granted: "the gate grants it",
  YieldHeard: "a recovery request makes it yield",
  YieldDone: "its connections are closed and the slot is lent",
  GivenBack: "the slot comes back",
  Downloaded: "every article is in",
  TakePost: "it takes the post gate",
  Published: "it publishes",
  NeedVolumes: "it needs recovery volumes",
  Lent: "it gets a recovery turn",
  VolumesIn: "the volumes are in",
  Cancel: "cancelled, suspended or failed",
  Suspend: "cancelled, suspended or failed",
  Fail: "cancelled, suspended or failed",
  Halt: "cancelled, suspended or failed",
  Shutdown: "the engine shuts down",
  Interrupted: "interrupted by the shutdown",
  TaskEnded: "its task ends",
};

type Step = { pc: Record<string, string> };

// The job whose place in the chart the step changes.
const mover = (from: Step, to: Step) => (from.pc.n !== to.pc.n ? "n" : "n1");

export const step = (action: string, from: Step, to: Step) => {
  const after = to.pc[mover(from, to)];
  if (action === "YieldDone" && after === "holding")
    return "the recovery request is gone, so it keeps the slot";
  if (action === "Granted" && after === "yielded") return "granted while told to yield: it yields";
  return steps[action] ?? action;
};
