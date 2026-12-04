# Engine survey: what fusenet offers a long-running download server, and what is missing

Goal of this note: tell the builder of the fusenet web server (SABnzbd-class downloader plus
Prowlarr-class search, both APIs) exactly what the engine gives them today, which gaps the
server can fill on its own, and which need engine changes, sketched as Rust types.

Source: the fusenet repository at branch `perf-pass`, commit `2db14ef`. All paths below are
relative to the repo root. Line numbers are at that commit. Nothing was built or run.
Labels: **read** (seen in code), **inferred** (follows from code, not run), **guess**.

---

## 0. The short version

- The engine is a library (`crates/fusenet`) with a small, clean facade: `Engine::new`,
  `submit`, `check_servers`, `shutdown`, and a `JobHandle` with `pause`, `resume`, `cancel`,
  `progress` (a `watch`), `events` (a `broadcast`) and `wait`. **read**
- **One job downloads at a time per engine, and the job keeps that slot through verify, repair,
  unpack and the move into the output directory.** The next job waits for all of it.
  `crates/fusenet/src/engine.rs:44`, `engine.rs:144` (`Semaphore::new(1)`),
  `scheduler.rs:475-511` (`await_turn`); the permit lives in `Scheduler.turn` and is only freed
  when the scheduler is dropped at the end of `run`. **read**
- A paused job keeps the slot too, so pausing one job stalls everything behind it. **read**
  (`scheduler.rs:683-697` pauses in place; nothing releases `turn`).
- Rate limit and servers are fixed at `Engine::new`; there is no live change. **read**
- Crash safety per job is excellent and already idempotent: resubmitting the same NZB bytes
  with the same output directory and name resumes a download, redoes post-processing from the
  files, finishes a half-done publish, or reports "finished earlier". **read**
  (`engine.rs:152-173` doc, `workdir.rs`, `finish.rs:20-50`).
- No queue, no history, no categories, no persistence, no serde, no per-file view, no
  priorities. A server must own all of that. **read**
- Recommended split: **the server owns a persistent queue and submits to the engine just in
  time** (only the job about to run). The engine gains five small primitives: `suspend` (stop
  one job, keep its work, free the slot), live rate limit, live servers, a per-file snapshot,
  and a stable error vocabulary. Overlapping post-processing with the next download is the one
  large engine change, and it can wait for phase 2.

```mermaid
flowchart LR
  subgraph server [fusenet-server process]
    API[SAB API / Prowlarr API / UI] --> Q[(Queue + History store)]
    Q --> D[Dispatcher: picks next job]
    D -- submit just in time --> E
    E -- JobHandle: progress watch, events broadcast, wait --> D
    D --> H[History writer, stage log, scripts, notifications]
  end
  subgraph engine [fusenet::Engine]
    E[submit] --> T{download slot<br/>Semaphore 1}
    T --> S[Scheduler task<br/>connections + writers]
    S --> P[post-processing on rayon pool]
    P --> M[publish into output_dir/name]
  end
```

---

## 1. The engine's public API today

Facade: `crates/fusenet/src/lib.rs:42-64` re-exports everything public. `#![deny(missing_docs)]`
(lib.rs:3). No `serde` anywhere in the engine (`crates/fusenet/Cargo.toml`); the CLI hand-writes
JSON (`crates/fusenet-cli/src/json.rs:1-4`).

### 1.1 `Engine` (`crates/fusenet/src/engine.rs`)

| Item | Where | What it does |
| --- | --- | --- |
| `Engine` (Clone, `Arc<Inner>`) | 49-52 | "Engines share nothing, so any number can run in one process" (41-42). Dropping the last clone aborts jobs and keeps work dirs (47-48). |
| `Inner` | 54-68 | `work_dir`, `servers: Vec<ServerRuntime>`, `tuning`, `rate_limit: Option<ByteRate>`, `dictionary_cap`, rayon `pool`, `turn: Arc<Semaphore>`, `shutdown: watch::Sender<bool>`, `tasks: Mutex<JoinSet<()>>`, `running: HashSet<JobId>`. All fixed after `new` except the last three. |
| `Engine::new(Config) -> Result<Engine, ConfigError>` | 97-150 | Validates, builds one `Connector` per server (TLS config), builds the rayon post pool (one thread per physical core, `post_threads` 568-578; `RAYON_NUM_THREADS` wins). Connects nothing. Sync; no runtime needed. |
| `submit(nzb_bytes: Vec<u8>, JobOptions) -> Result<JobHandle, SubmitError>` | 174-260 | Parses NZB and builds the plan on a blocking thread, picks the job name, claims the id (`AlreadyRunning` if the same NZB is live, 262-270), opens the work dir and journal (file lock), reconciles what an earlier run left, checks disk room, spawns the scheduler task. Everything refusable is refused here. Must be called inside a tokio runtime (spawns tasks). |
| `check_servers() -> Vec<ServerCheck>` | 346-374 | Connects and logs in to every server in parallel, reports outcome and latency, disturbs no job. This is SAB's "test server" for configured servers. |
| `shutdown(self)` | 379-383 | Raises the flag, waits for every job task. Jobs end `JobError::Interrupted` and keep their work dirs; later `submit` returns `EngineShutDown`. Final: an engine cannot be restarted. |

`JobId` is the SHA-256 of the NZB bytes (`ids.rs:7-21`), hex in `Display`. Same bytes, same id,
same work dir `<work_dir>/<hex>/`.

### 1.2 `JobHandle` (`crates/fusenet/src/job.rs`)

| Method | Line | Semantics |
| --- | --- | --- |
| `id()`, `name()` | 35, 40 | Name is the directory under `output_dir`. |
| `progress() -> watch::Receiver<Progress>` | 46 | Always holds a value; the scheduler publishes every 200 ms (`scheduler.rs:66`) and on every state change. The last value survives after the job ends (watch semantics). |
| `events() -> EventReceiver` | 53-61 | First call replays from the job's first event; later calls start "now". Backlog 4096 (`engine.rs:35`); a lagging reader gets `JobWarning::EventsDropped { count }` (job.rs:111-119). |
| `pause()`, `resume()` | 66, 71 | Ack'd round trip. Pause stops handing out articles; in-flight finish. Works while queued (job starts paused, `scheduler.rs:475-511`). Ignored outside Downloading/Paused (`scheduler.rs:683-707`). **Keeps the engine's slot.** |
| `cancel()` | 80 | Stops the job **and deletes its work dir**; during publish it takes back what was placed. |
| `wait(self) -> Result<JobReport, JobError>` | 92-99 | Consumes the handle. Dropping the handle does not stop the job (job.rs:13). |

There is no per-job "stop but keep the work" (only engine-wide `shutdown`), no per-file query,
no way to change a job's options after submit.

### 1.3 `JobOptions` and `PostProcess` (`crates/fusenet/src/options.rs`)

`PostProcess` (10-23): `DownloadOnly` (fetch everything incl. all PAR2 volumes, missing articles
never fatal), `Verify` (damage fails the job), `Repair`, `Unpack` (default). All but
`DownloadOnly` fetch PAR2 recovery volumes only when verification needs them.

`JobOptions` (27-48): `output_dir`, `name: Option<String>`, `source_name: Option<String>` (the
NZB file name; supplies a name and a `{{password}}`), `password: Option<String>`,
`post_process`, `keep_intermediates: bool` (keep PAR2 and unpacked volumes), `direct_unpack:
bool` (default true).

Name precedence (`names.rs:98-110`): given name, then NZB `<meta type="title">`, then file stem
without `{{password}}`, then `job-<12 hex>`. Sanitised to one path component. **A SAB-compatible
server must always pass `name` explicitly**, because SAB names a job after `nzbname` or the file
name, and the engine would otherwise prefer the NZB's title meta.

Passwords tried in order (`names.rs:155-174`): option, NZB `password` metas, `{{pw}}` in the file
name (`crates/fusenet-nzb/src/name.rs:15-30`). One option password only; no list. SAB's
`name / password` file-name form is not parsed.

### 1.4 State machine (`crates/fusenet/src/state.rs`)

States (7-26): `Queued, Downloading, Paused, Verifying, Repairing, Extracting, Completed, Failed,
Cancelled`. Transitions are one table (37-62); `transition` is the only way to change state.
Notable facts for a server:

- `Queued -> Paused` is not a transition. A job paused while queued still reports `Queued`.
- `Verifying -> Downloading` happens when PAR2 recovery volumes are fetched after verify
  (`scheduler/post.rs:166-186`). SAB calls this "Fetching".
- There is no "Moving" state; the publish happens inside `Extracting`/`Repairing`/`Verifying`
  before `Completed` (`scheduler/ending.rs:8-38`).
- An engine shutdown settles the job as `Cancelled` with `JobError::Interrupted`
  (`scheduler/ending.rs:165-171`). Distinguish by the error, not the state.

### 1.5 Events and progress (`crates/fusenet/src/events.rs`)

`Progress` (15-36): `state, bytes_total, bytes_done, bytes_per_sec, segments_total,
segments_done, segments_missing, connections_active, stage_fraction: Option<f32>`. Enough for
SAB's `mb`, `mbleft`, `percentage`, `kbpersec`, `timeleft` (derived), and a stage progress bar.

`JobEvent` (57-127, `#[non_exhaustive]`): `StateChanged{from,to}`, `ServerUnavailable{server,
reason}`, `SegmentMissing{file,segment,reason}`, `FileRenamed{file,from,to}`,
`Resumed{segments,bytes}`, `RepairPlanned{blocks_needed,blocks_available}`,
`DirectUnpackStarted{archive}`, `DirectUnpackDiscarded{archive,reason}`, `Warning(JobWarning)`.

`JobWarning` (156-235): `NzbRepaired, UnsafeFileName, DisputedFileLayout,
InconsistentFileLayout, ConnectionLost, ServerPenalised, ConnectionLimit, JournalFailed,
NoUsableRecoveryData, UncoveredSegmentsMissing, ArchiveLeftPacked, EventsDropped`.

These map well onto SAB's history `stage_log` (Download / Repair / Unpack lines) once the server
timestamps them. Events carry no timestamps; the server must stamp on receipt.

### 1.6 `JobReport` (`crates/fusenet/src/report.rs:15-70`)

`id, name, output_dir` (the final folder, i.e. SAB `storage`), `files: Vec<OutputFile{file,
path, size, kind}>`, `skipped`, `missing`, `unlisted_segments`, `uncovered_missing`,
`resumed_segments`, `finished_earlier`, `damaged_files`, `repair: Option<RepairReport>`,
`extracted_files/bytes`, `direct_unpack`, `left_packed: Vec<PackedArchive>` (7z and zip are not
unpacked, `report.rs:98-127`), `removed`, `servers: Vec<ServerReport{articles_fetched,
articles_missing, bytes_fetched, retries, unavailable}>`, `timings: StageTimings{download,
verify, repair, extract}`, `buffers`.

A `DownloadOnly` job can complete with missing articles; the CLI treats that as exit 4
(`crates/fusenet-cli/src/exit.rs:119-125`). The server must map it to a SAB failure too.

Gap: **a failed or interrupted job returns `JobError` and no `ServerReport`s**, so per-server
byte counters (SAB `server_stats`) lose everything a failed job fetched.

### 1.7 Errors (`crates/fusenet/src/error.rs`)

`SubmitError` (16-85): `InvalidNzb` (incl. `ParseError::Gzip`, gzip NZBs are refused,
`crates/fusenet-nzb/src/parse.rs:32`), `NothingToDownload`, `OutputExists` (the engine never
overwrites or renumbers), `WorkDirMismatch`, `WorkDirInUse`, `DiskFull{path,needed,available}`,
`AlreadyRunning{job}`, `EngineShutDown`, `Io`.

`JobError` (86-196): `Incomplete`, `AllServersFailed{failures}`, `DiskFull`, `Io`, `Damaged`,
`Unrepairable{needed,available}`, `RepairFailed`, `PasswordRequired`, `WrongPassword`,
`UnsupportedArchive`, `ExtractFailed`, `Cancelled`, `Interrupted{work_dir}`, `Internal`. Every
failure except `Cancelled` keeps the work dir (`scheduler/ending.rs:150-178`), so **a retry is a
resubmit** of the same bytes (optionally with a new password). The `Display` texts are good
user-facing `fail_message`s. The stable snake_case kinds live in the CLI
(`crates/fusenet-cli/src/exit.rs:67-88`), not the engine.

### 1.8 Config, servers, tuning

`Config` (`config.rs:14-28`): `servers` (at most 16, `segments.rs:29`), `work_dir`,
`rate_limit: Option<ByteRate>` (global, bytes off the wire, `ByteRate` is `NonZeroU64`),
`tuning`, `dictionary_cap`.

`ServerConfig` (`config.rs:45-66`): `host, port, tls (Implicit or none; no STARTTLS),
tls_roots, credentials, max_connections, priority: u8, pipeline_depth`. Priority 0 is primary;
higher values are fill servers asked only for what lower ones lack or when they are down
(`scheduler.rs:346`, `servers.rs`). Servers with equal priority share work. No `enabled`,
`retention`, `optional/required`, `name`, `quota`, `ssl_verify` toggle (beyond custom roots), or
per-server timeouts. `ServerId` is the position in the list, so it is not stable across config
edits.

`Tuning` (`tuning.rs:12-58`): timeouts, backoff, penalty box, stall limit (10 min, then
`AllServersFailed`), journal flush policy. Reasonable defaults; a server need not expose it.

### 1.9 Several jobs on one engine

- Scheduling: serial. A tokio `Semaphore` with one permit (`engine.rs:144`), fair FIFO, so the
  run order is the order of `submit` calls. No priorities, no reordering, no "force".
- The permit is held from the first article to the end of the publish, through all
  post-processing, and while paused. **read** (`scheduler.rs:81`, 420-430; `ending.rs:8-38`)
- Connections are per job: each job's scheduler spawns its own connection tasks
  (`scheduler.rs` `start_connections`) and per-server health state (penalty, failures) is per
  job. Nothing is shared between jobs except the rayon post pool and the slot.
- Each submitted job, even queued, holds: an open, locked journal file; its parsed NZB and plan
  in memory; a `broadcast` channel of 4096 slots (allocated up front by tokio); a scheduler
  task. **inferred** cost: a few hundred KB per queued job for the broadcast ring alone, so
  submitting a 500-item Sonarr backlog to the engine would cost hundreds of MB and 500 fds.
  This is the main reason the server should keep its own queue and submit just in time.
- Disk room is checked per job at submit (`space.rs:202-224`), ignoring other queued jobs.
- Pause-all, live speed and live servers: none.
- Per job: output dir, name, password, post-processing level, keep intermediates, direct
  unpack. No category concept (but the NZB's `<meta type="category">` is parsed,
  `crates/fusenet-nzb/src/model.rs:21`).

### 1.10 Work dir and publish semantics (the part *arr apps care about)

`workdir.rs:1-15` documents the layout: `job.nzb`, `journal`, `partial/`, `files/`,
`extracted/`, `early-N/`, `publishing`, `placed`, `published`. Results are linked (hard link
when same filesystem) or copied into `<output_dir>/<name>/` file by file
(`finish.rs:20-50`), recorded one by one, then the work dir is renamed `*.removing` and deleted.
The target must be empty or absent. Implications:

- The complete folder fills while the job is still `Extracting`, then the job becomes
  `Completed`. An *arr app only imports on the history status `Completed`, so this is safe as
  long as the server reports the job as not yet completed until `wait` returns `Ok` and any
  server-side steps (deobfuscation, script) are done. **inferred**
- After `Completed`, the engine never touches the folder again. The folder is stable until the
  *arr app moves it. **read**
- A failed job publishes nothing; its files stay in the work dir. SAB behaviour differs (see
  open questions).

---

## 2. The CLI as the existing front end (`crates/fusenet-cli`)

- **Config file** (`config.rs:15-38`): TOML at `$XDG_CONFIG_HOME/fusenet/config.toml`, keys
  `work_dir`, `rate_limit` (`"50MB/s"`), `[[server]]` with `host, port, tls, username,
  password | password_env, connections, priority, pipeline_depth, ca_file`. `deny_unknown_fields`,
  a password is never echoed, a warning when the file is readable by others. Reusable as the
  server's `[[server]]` section and loader almost as is; move `load`, `Env`, `parse_rate` into
  a small shared crate or into the server.
- **Download flow** (`download.rs:120-242`): load config, build engine, `submit`, then one
  `select!` loop over events, `wait`, Ctrl-C (first: `engine.shutdown()`, second: exit 130) and a
  250 ms progress tick. This loop is the template for the server's per-job follower task.
- **JSON events** (`download.rs:484-600`, `json.rs`): `job`, `progress`, `state`, `warning`,
  `failed`, `completed` lines. Hand-written writer, no JSON dependency (json.rs:1-4). The server
  will need a real JSON library (serde_json) for the SAB and Prowlarr APIs anyway; the event
  vocabulary (event names, `warning_kind`, `discard_kind`, `reason_text` at
  `download.rs:593-727`) is reusable as the UI's event names.
- **Exit codes and failure kinds** (`exit.rs:10-18`, 45-88, 119-125, 129+): a complete,
  tested mapping from `SubmitError`/`JobError` to a stable `kind` string plus a hint. This is the
  best existing source for the history `fail_message` and for classifying retryable failures.
  Recommend moving the kind mapping into the engine as `JobError::kind()` (see 3.x).
- **Runtime** (`main.rs:99-116`): multi-thread tokio capped at 4 workers because decode work
  saturates long before that; the server should use the same cap plus whatever the web layer
  needs (it needs little).
- **Messages catalog test** (`tests/messages.txt`, `src/messages.rs` under `cfg(test)`): pins
  every user-facing string; the server can adopt the same trick for API error messages.

Reuse: config loader, rate parser, failure kinds and hints, the follow loop, the event names.
Not reusable: the progress bar, the text summary, `std::process::exit` paths.

---

## 3. Gaps for a SABnzbd-class daemon, with proposals

Legend for "Where": **S** = server only, no engine change; **E-small** = engine change under a
day or two; **E-large** = engine redesign.

| # | Capability | Today | Where | Proposal (sketch below) |
| --- | --- | --- | --- | --- |
| 1 | Persistent multi-job queue with order and priorities (force/high/normal/low, paused) | Serial FIFO of submitted jobs, in memory | S + E-small | Server queue; submit only the head; `JobHandle::suspend` to move the active job back to the queue |
| 2 | Per-job pause in a queue | `pause` keeps the slot, stalls the queue | E-small | `suspend` frees the slot and keeps the work |
| 3 | Global pause/resume, pause for N minutes | none | S | Pause the active handle; dispatcher stops submitting; timer |
| 4 | Live speed limit | fixed at `new` | E-small | `Engine::set_rate_limit` via `watch` |
| 5 | Add from bytes / URL / file upload | bytes only; gzip refused | S (+ dep) | Server fetches URL, gunzips, stores bytes; or gzip in `fusenet-nzb` |
| 6 | Stable job identity (nzo_id) | `JobId` = content hash | S | Server `QueueId` (random, SAB-shaped), `JobId` kept as content key for dupes |
| 7 | Restart recovery of queue and active job | per-job resume is idempotent | S | Persist resolved options; resubmit the active job on boot |
| 8 | History with stage logs and fail reasons | none | S + E-small | Server history; `JobError::kind()`; per-server totals on failure |
| 9 | Categories (dir, priority, pp, script) | none | S | Category table resolves to `JobOptions` + queue priority + script |
| 10 | pp 0..3 mapping | close fit | S | Table in 3.9 |
| 11 | Scripts and notifications | none | S | Run after `wait`, before history shows Completed |
| 12 | Duplicate detection | `AlreadyRunning` for identical bytes only | S | `JobId` match plus name match in history |
| 13 | Disk-space guard, pause on low space | submit-time check; mid-job ENOSPC fails the job | S (+ optional E-small) | Server watchdog pauses; engine failure stays the backstop |
| 14 | Per-file info (`files` mode) | none | E-small | `JobHandle::files()` snapshot |
| 15 | Retry failed jobs | resubmit resumes | S + E-small | Resubmit; `passwords: Vec` for retry-with-password |
| 16 | Delete with/without files | `cancel` deletes work only for live jobs | E-small | `Engine::discard(JobId)` for leftovers |
| 17 | Move/rename job, change category of queued job | options fixed at submit | S | Only queued (not submitted) jobs are editable; suspend then edit for the active one |
| 18 | Password handling | option + metas + `{{pw}}` | S + E-small | Parse `name / pw` server-side; password list |
| 19 | Deobfuscated final names, folder naming | PAR2 rename only; folder from name | S | Post-step rename of the largest obfuscated file; server picks the folder name and numbering |
| 20 | Sorting (TV/movie folder renames) | none | out of scope | *arr apps do this |
| 21 | RSS | none | out of scope | Prowlarr side covers search; no SAB RSS |
| 22 | Server stats, quotas | per-job report on success only | S + E-small | Aggregate deltas from `Progress`; quota disables a server via live servers |
| 23 | Servers: priority, backup, optional, retention, enable | priority and fill only | E-small | `ServerConfig { name, enabled, retention }`, live `set_servers` |
| 24 | Connection test (SAB `test_server` for an unsaved server) | `check_servers` for configured ones | E-small | `fusenet::check_server(&ServerConfig, &Tuning)` free function |
| 25 | Article cache | n/a | not needed | Engine writes through its own writers |
| 26 | Scheduling (speed or pause by time) | none | S | Server scheduler calls 3 and 4 |
| 27 | *arr handoff semantics | sound | S | Report Completed only after all steps; `storage` = `JobReport.output_dir` |
| 28 | Live UI events (SSE/websocket) | watch + broadcast per job | S | Server fan-in to one broadcast; snapshot plus deltas |
| 29 | Post-processing overlapping the next download | serial | E-large | Two gates and preemption, phase 2 |
| 30 | 7z/zip unpack | left packed with a warning | E-large (separate) | Not needed for compat; flag |

### 3.1 Queue, priorities, per-job pause (gaps 1, 2, 3, 17)

The server owns the queue. Only the dispatcher calls `submit`, and only for the job that should
run now. Everything SAB does to queue order (`mode=queue&name=priority`, `switch`, `move`,
`pause`/`resume` of one job, `sort`) is then a row update in the server's store, with one
exception: when the change affects the job the engine is running, the dispatcher suspends it
and submits the new head. Resuming the suspended job later continues from its journal.

Engine change (E-small): a per-job stop that keeps the work dir and frees the slot. The code path
already exists for engine shutdown (`Stop::Interrupted`, `scheduler/ending.rs:165-171`); this
exposes it per job.

```rust
// crates/fusenet/src/messages.rs
pub(crate) enum Control {
    Pause(oneshot::Sender<()>),
    Resume(oneshot::Sender<()>),
    Cancel(oneshot::Sender<()>),
    /// Stop like a shutdown: keep the work dir, free the slot, end with Interrupted.
    Suspend(oneshot::Sender<()>),
}

// crates/fusenet/src/job.rs
impl JobHandle {
    /// Stops the job and keeps its work directory, as `Engine::shutdown` does for every job.
    /// `wait` returns `JobError::Interrupted`; submitting the same NZB with the same options
    /// resumes it. During post-processing it takes effect at the processor's next checkpoint.
    pub async fn suspend(&self);
}
```

Server-side types (sketch):

```rust
/// SAB-shaped id, random, stable across restarts: "SABnzbd_nzo_" + 8..12 base32 chars.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct QueueId(String);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority { Force = 2, High = 1, Normal = 0, Low = -1 } // SAB numbers; Paused (-2) is a flag

pub enum QueueStatus {
    Queued,
    Paused,                       // user paused this item
    Active { handle: JobHandleRef },
    PostProcessing,               // phase 2: engine slot released, post running
}

pub struct QueueEntry {
    pub id: QueueId,
    pub content: JobId,           // SHA-256 of the stored NZB bytes
    pub nzb_path: PathBuf,        // server-owned copy, by QueueId
    pub name: String,             // resolved once, before first submit, never changes after
    pub category: Option<CategoryName>,
    pub priority: Priority,
    pub position: u32,
    pub options: ResolvedOptions, // everything that becomes JobOptions, persisted
    pub added: SystemTime,
    pub paused: bool,
    pub bytes_total: u64,         // from the parsed NZB at add time
}
```

Dispatch rule: the head is the highest priority non-paused entry, then lowest position; a
`Force` entry runs even when the queue is globally paused. If the head changes and the engine
is downloading something else, suspend it. Hysteresis: only preempt for a strictly higher
priority, not for a reorder within the same priority while a job is mid-download (SAB does not
interrupt either, it just moves articles; guess on exact SAB behaviour, see the SAB worker).

### 3.2 Live speed limit (gap 4) and scheduling (gap 26)

```rust
// crates/fusenet/src/engine.rs
impl Engine {
    /// Applies at once to the running job and to every later one. `None` lifts the limit.
    pub fn set_rate_limit(&self, limit: Option<ByteRate>);
    pub fn rate_limit(&self) -> Option<ByteRate>;
}
```

`Inner.rate_limit` becomes a `watch::Sender<Option<ByteRate>>`; `Resources.rate_limit` a
`watch::Receiver`; `Scheduler::pump` (`scheduler.rs:432-470`) gets one more `select!` arm that
rebuilds the `TokenBucket` (`scheduler.rs:351-353`, `limiter.rs:25`). SAB's percent form
(`speedlimit=50` meaning 50 percent of `bandwidth_max`) is resolved server-side. Time-of-day
schedules are a server timer that calls this.

### 3.3 Add from bytes, URL, file (gap 5)

`submit` takes bytes, which is right. The server handles `addfile` (multipart), `addurl` (HTTP
GET with the indexer's headers, follow redirects, honour `Content-Disposition` for the name and
an `X-DNZB-*` header set for name, category, password), and `addlocalfile`. Gzip: either the
server gunzips before storing (needs `flate2`), or `fusenet-nzb` accepts gzip (the parser
already detects the magic, `parse.rs:32`). Recommend the server gunzips: the engine keeps
"bytes are an NZB", and `JobId` is then the hash of the decompressed document, so the same NZB
fetched gzipped or plain dedupes. Zip/rar archives of several NZBs (SAB accepts them) are a
later feature.

### 3.4 Identity and duplicates (gaps 6, 12)

`JobId` is a content hash and cannot be SAB's `nzo_id` (which clients treat as opaque and which
must differ for two adds of the same file). Keep both: `QueueId` for the API, `JobId` for the
engine and for duplicate detection. Two queue rows with the same `JobId` cannot run at the same
time on one engine (`AlreadyRunning`, `engine.rs:262-270`) and share one work dir; the server
must either refuse the second add (SAB "duplicate" handling: discard, pause, or tag) or let it
run after the first finishes. Name-based duplicate checks (SAB compares job names in history)
are server queries.

### 3.5 Restart recovery (gap 7) and crash-safe queue state

The engine side is already idempotent for one job, given the same bytes, `output_dir` and
`name`:

| Crash point | What resubmit does | Evidence |
| --- | --- | --- |
| Queued, never submitted | Nothing exists in the engine; server resubmits | server only |
| Mid-download | Resumes from the journal; loses at most 1 s or 256 segments | `engine.rs:160-168` |
| Mid post-processing | Files are intact (post never moves downloaded files); verify/repair/unpack rerun | `postprocess/mod.rs:36-40` |
| Mid publish | `was_publishing` continues into the half-filled target | `finish.rs:31-40`, `workdir.rs:155` |
| After publish, during work-dir deletion | `Completed` at once, `finished_earlier = true` | `engine.rs:169-173`, `workdir.rs:173-190` |
| After `wait` returned, before the server recorded history | Same as above if the `published` record survived; otherwise the target is non-empty and submit says `OutputExists` | inferred from `workdir.rs:191-206` |

So the server's job is to persist, before acknowledging an add: the NZB bytes (its own copy,
because the engine deletes `job.nzb` with the work dir), and the resolved `name`, `output_dir`,
`post_process`, `keep_intermediates`, passwords. On boot: reconcile every row whose status was
Active or PostProcessing by resubmitting it first, then continue the queue. Treat
`OutputExists` on a row that was Active as "completed, history lost": verify the folder and
record Completed. History rows are written in one transaction with the queue row's deletion.

Orphans: work dirs no queue row knows about (a crash between engine submit and row update
cannot cause one if the row is written first, but a manual cleanup can). Needs (E-small):

```rust
impl Engine {
    /// Ids of the job directories in the work dir that no running job owns.
    pub fn leftovers(&self) -> Vec<JobId>;
    /// Deletes a leftover job directory. Refuses a running job.
    pub async fn discard(&self, job: JobId) -> Result<(), DiscardError>;
}
#[derive(Debug, thiserror::Error)]
pub enum DiscardError { Running, InUse { path: PathBuf }, Io { path: PathBuf, source: io::Error } }
```

`discard` also serves "delete a failed job with its files" (gap 16), since failed jobs keep their
work dir and the layout and the `*.removing` deletion protocol (`workdir.rs:191-221`) belong to
the engine.

### 3.6 History, stage logs, failure reasons (gap 8)

Server-side table with one row per finished job: `QueueId`, `JobId`, name, category, status
(`Completed | Failed`), `fail_message`, `storage` (= `JobReport.output_dir`), bytes, timings,
completed time, per-stage log lines, script output, and the downloaded-bytes figure. The stage
log is built from timestamped `JobEvent`s plus the `JobReport` (repair blocks, extracted files,
left-packed archives).

Engine changes (E-small):

```rust
impl JobError {
    /// Stable snake_case name: "incomplete", "damaged", "unrepairable", "repair_failed",
    /// "extract_failed", "password_required", "wrong_password", "unsupported_archive",
    /// "server_failure", "disk_full", "io", "cancelled", "interrupted", "internal".
    pub fn kind(&self) -> &'static str;
    /// Whether running the same job again can succeed without the user changing anything
    /// (servers, disk, interruption), as opposed to needing a password or a new NZB.
    pub fn is_transient(&self) -> bool;
}
```

The CLI's `Failure::job` (`exit.rs:67-88`) then calls `kind()`. Per-server totals for failed
jobs: add them to `Progress` so the last snapshot carries them even when `wait` returns `Err`:

```rust
pub struct Progress {
    // ...existing fields...
    /// Body bytes fetched from each server so far, by `ServerId`.
    pub server_bytes: Arc<[u64]>,
}
```

### 3.7 Categories and pp levels (gaps 9, 10)

A category resolves, at add time, to: output dir (relative to the complete dir or absolute),
priority, pp level, script, and optional per-category server restriction (SAB 4 has none by
default; skip). Precedence like SAB: explicit API parameter, then category, then the `*`
default category. NZB `<meta type="category">` can pick a category when none is given.

SAB pp to engine:

| SAB `pp` | SAB meaning | Engine |
| --- | --- | --- |
| 0 | Download only | `PostProcess::DownloadOnly` (fetches every PAR2 volume; SAB may not, see open questions) |
| 1 | +Repair | `PostProcess::Repair`, `keep_intermediates: true` (archives left packed; PAR2 files kept) |
| 2 | +Unpack | `PostProcess::Unpack`, `keep_intermediates: true` |
| 3 | +Delete | `PostProcess::Unpack`, `keep_intermediates: false` |

`keep_intermediates` couples "keep PAR2" with "keep archive volumes"; SAB treats them
separately (pp 1 typically deletes PAR2 after a good repair). If the SAB worker confirms that,
split the flag:

```rust
pub struct JobOptions {
    // replaces keep_intermediates
    pub keep_par2: bool,
    pub keep_archives: bool,
    // ...
}
```

`PostProcess::Verify` has no SAB level; leave it unused by the API.

### 3.8 Scripts, notifications, deobfuscation, folder naming (gaps 11, 19)

All server-side, run by the job's follower task after `wait` returns and before the history row
says `Completed`:

1. Deobfuscate final names: when the largest file's stem looks random (hex/base32 run, no
   spaces or dots), rename it, and same-stem siblings, to the job name. Pure function over
   `JobReport.files`; testable without IO.
2. Script: spawn with SAB's positional arguments and `SAB_*` environment (the SAB worker owns
   the exact contract), capture output for the history, a non-zero exit marks the job failed
   with the script's last line.
3. Notification: Apprise-style URL or webhook; out of scope for phase 1 beyond a log line.

Folder naming: the engine refuses an occupied target (`SubmitError::OutputExists`). The server
picks the name once (SAB style: the `nzbname` or file stem, then `.1`, `.2` if the folder
exists), persists it, and passes it as `JobOptions::name`. It must never re-pick on resubmit or
resume breaks.

### 3.9 Disk-space guard (gap 13)

Today: submit refuses a job that cannot fit (`space.rs:202-224`) and a mid-download ENOSPC
fails the job with `JobError::DiskFull` (work kept, resumable). SAB instead pauses the queue
when free space drops below a threshold. Recommend:

- Server watchdog every 5 s: free space on the work and complete filesystems (`fs4` is already a
  workspace dependency). Below `download_free`, pause the active job and the queue, set a
  `paused_for_disk` flag the SAB `queue` output reports; resume automatically when space
  returns above threshold plus hysteresis.
- Before each submit, check the job's own estimate plus the threshold; a `SubmitError::DiskFull`
  pauses the queue instead of failing the item.
- A `JobError::DiskFull` that still happens is retried automatically once space returns
  (resume makes this cheap). No engine change needed for phase 1.

### 3.10 Per-file view (gap 14)

SAB's `mode=get_files&value=<nzo_id>` lists files with `filename, mb, mbleft, bytes,
bytes_left, status (finished/active/queued), nzf_id, age, set`. The scheduler has the state
(`FileState`, `SegmentTable`) but publishes nothing per file. Pull model, so the hot path is
untouched:

```rust
pub struct FileStatus {
    pub file: FileIndex,
    pub name: String,                // current best name (NZB guess, then article/PAR2 rename)
    pub kind: FileKind,
    pub bytes: u64,                  // estimated
    pub bytes_done: u64,
    pub segments: u32,
    pub segments_done: u32,
    pub segments_missing: u32,
    pub stage: FileStage,
}
pub enum FileStage { Skipped, Queued, Downloading, Done, Missing }

impl JobHandle {
    /// A snapshot of every file, or `None` once the job has ended.
    pub async fn files(&self) -> Option<Vec<FileStatus>>;
}
```

For a queued (not yet submitted) job the server answers from its own parse of the NZB with
`fusenet::nzb::parse`. File-level actions (SAB lets you drop or prioritise single files) are out
of scope.

### 3.11 Passwords (gap 18)

Server parses `name / password` and `name{{password}}` forms from `nzbname`, takes the
`password` API parameter, and keeps a global password list (SAB "password file"). Engine change
(E-small): `password: Option<String>` becomes `passwords: Vec<String>`, tried in order before the
NZB metas (`names.rs:155-174`). Retry-with-password is `discard` nothing, resubmit with the new
list; the work dir is reused.

### 3.12 Servers: live edit, enable, retention, quota, stats, test (gaps 22, 23, 24)

```rust
pub struct ServerConfig {
    // existing fields...
    /// Shown in reports and stable across edits, unlike ServerId.
    pub name: String,
    /// Articles older than this are not asked of this server.
    pub retention: Option<Duration>,
}

impl Engine {
    /// Replaces the servers for every job that starts downloading after the call. The running
    /// job keeps the servers it started with. A disabled server is simply left out.
    pub fn set_servers(&self, servers: Vec<ServerConfig>) -> Result<(), ConfigError>;
}

/// Connects and logs in to one server, as `check_servers` does, for a server that is not
/// configured yet (SAB's "Test server" button).
pub async fn check_server(server: &ServerConfig, tuning: &Tuning) -> ServerCheck;
```

`Inner.servers` becomes `Mutex<Arc<[ServerRuntime]>>` read at `begin` (after the slot is won)
rather than at `submit` (`engine.rs:303-311`). Retention filters per file by
`NzbFile.date` (`crates/fusenet-nzb/src/model.rs:35`) in `WorkQueue::next_for`. Quotas and
`server_stats` (total/month/week/day bytes per server) are server-side aggregates of
`Progress::server_bytes` deltas; hitting a quota calls `set_servers` without that server.
SAB's "optional" server (failure does not fail the job) is already the engine's behaviour:
only `AllServersFailed` ends a job.

### 3.13 *arr handoff (gap 27)

What Sonarr and Radarr rely on (confirm details with the SAB worker): the job keeps its
`nzo_id` from add to history; status moves Queued/Downloading/Paused -> post states
(Verifying/Repairing/Extracting/Moving/Running) -> Completed or Failed; `storage` in history is
the final folder and does not change until the app deletes the history item; `fail_message`
is set on failure; `mode=history&name=delete&del_files=1` removes a failed job's data.

Mapping: engine `Queued`/`Downloading`/`Paused` -> SAB queue statuses; `Verifying` ->
`Verifying`, `Repairing` -> `Repairing`, `Extracting` -> `Extracting`; server steps after
`wait` -> `Running` (script) or `Moving`; then a history row `Completed` with `storage =
JobReport.output_dir`. The engine guarantees the folder is complete and untouched from the
moment `wait` returns `Ok`. A failed job has no folder in the complete dir (files are in the
work dir); `del_files=1` calls `Engine::discard`.

### 3.14 Live UI events (gap 28)

Per active job the follower task reads `events()` and samples `progress()`. Fan-in to one
server-wide `tokio::sync::broadcast<UiEvent>` (job added/removed/moved, state change, warning,
throughput tick at 1 Hz, history row added). SSE is enough (one direction, auto-reconnect,
works through proxies); a client gets a full snapshot first, then deltas, and refetches the
snapshot on a lag error. The engine's own `EventsDropped` already models lag.

### 3.15 Post-processing overlap (gap 29, E-large, phase 2)

SAB downloads job N+1 while it repairs and unpacks job N. Today fusenet cannot: the slot is
held through post (`scheduler/ending.rs:8-38`). The naive fix (drop the permit when the
download ends) breaks two invariants:

1. Connection limits: job N's connections stay open until they idle out (15 s,
   `tuning.rs:44-46`) and `close_connections` runs only after post (`ending.rs:14`). Job N must
   close its connections before freeing the slot.
2. Recovery fetches: post-processing may need PAR2 volumes (`post.rs:26-34`), which need
   connections while job N+1 holds the slot. Waiting for N+1 to finish could take hours.

Proposed design:

```rust
/// Replaces the `turn` semaphore. One holder downloads; waiters are ordered by class, then FIFO.
pub(crate) struct DownloadGate { state: Mutex<GateState>, changed: Notify }
struct GateState {
    holder: Option<(JobId, mpsc::Sender<Inbound>)>,
    waiters: VecDeque<(JobId, Class, oneshot::Sender<GatePermit>)>,
}
#[derive(PartialOrd, Ord, PartialEq, Eq)]
enum Class { Recovery, Fresh } // Recovery first

pub(crate) struct PostGate(Semaphore); // 1 permit: one job post-processes at a time
```

Flow: download done -> close connections -> release `DownloadGate` -> take `PostGate` -> post.
On `NeedRecoveryVolumes`, enqueue as `Class::Recovery`; the gate sends the holder an
`Inbound::Yield`, which parks it (pause, close connections, keep writers and state, state shows
`Paused` or a new `Waiting`), hands the permit to the recovery job, and gives it back after. The
parked job then reopens connections (`start_connections` already exists). This touches the
scheduler's lifecycle in three places and adds one state; it needs its own design review and a
statechart check, which is why it is phase 2. Phase 1 ships with serial jobs, which are correct,
just slower for big queues.

---

## 4. Process model

```mermaid
flowchart TB
  subgraph rt [tokio multi-thread runtime, 4 workers]
    axum[HTTP: axum or similar] --> state[AppState: Engine clone, Store handle, UI broadcast]
    disp[Dispatcher task] --> eng[Engine::submit, JobHandle]
    follow[Follower task per active job] --> eng
    sched[Engine scheduler + connection tasks]
  end
  blocking[tokio blocking pool: 2 writers + journal per job, NZB parse, publish] --- sched
  rayon[rayon pool, one thread per core: verify, repair, unpack] --- sched
  db[(store: SQLite in WAL, via spawn_blocking or one owner thread)] --- state
```

- One process, one tokio runtime, one `Engine`. The engine needs only a runtime context (it
  spawns with `JoinSet::spawn`, `engine.rs:334`); it builds its own rayon pool (`engine.rs:128`)
  and uses `spawn_blocking` for writers (`writer.rs:67`), the journal (`journal.rs:512`),
  post-processing (`scheduler/post.rs:50`) and publish (`ending.rs:98`). Writers and the journal
  are long-lived blocking tasks, two or three per active job, far below the blocking pool's
  default cap of 512.
- Async: HTTP handlers, dispatcher, followers, SSE, URL fetches. Blocking: NZB parse for the
  queue display, store writes (unless the store is async), file deletes, script spawns (use
  `tokio::process`), statvfs. Never call rayon or long file IO from a handler.
- Worker count: keep the CLI's cap of 4 (`main.rs:99-116`); the web layer adds little load.
- Graceful shutdown (SIGTERM from systemd): stop accepting new requests, stop the dispatcher,
  call `Engine::shutdown().await` (downloads stop at once; post-processing stops at its next
  checkpoint; a publish in progress finishes, `ending.rs:86-89`), mark the active row
  `Interrupted` in the store, flush, exit. A second signal exits immediately; everything is
  resumable either way. Set systemd `TimeoutStopSec` to cover a cross-filesystem publish (guess:
  120 s).
- Keep the `Engine` alive in `AppState` for the life of the process: dropping the last clone
  aborts jobs (`engine.rs:47-48`).
- Config reload: rate limit and servers through the setters in 3.2 and 3.12; `work_dir` and
  `dictionary_cap` need a restart (rare, acceptable).

---

## 5. Testing assets to reuse

- `crates/fusenet-testserver`: a real NNTP server (BODY, STAT, GROUP, DATE, AUTHINFO, TLS) with
  fault injection that can change while it runs (`lib.rs:1-7`, `server.rs:187`
  `set_faults`), counters (`faults.rs:81-120`: connections, peaks, bodies per message id,
  timings). Faults cover missing, corrupt, bad CRC, truncation, stalls, slow links, latency,
  auth failure, connection limits. This is the backend for every server end-to-end test,
  including SAB-API golden tests.
- `crates/fusenet/tests/support/mod.rs`: `Scratch` dirs and a real engine against a real test
  server; `crates/fusenet/tests/control.rs` already tests queueing behind each other (229-296),
  pause/resume, cancel while queued, shutdown during post (325-473), two engines (475-528). New
  engine primitives (`suspend`, `set_rate_limit`, `set_servers`, `files`, `discard`) slot into
  this file.
- `crates/fusenet-testserver/examples/serve.rs` plus `.claude/skills/verify/scripts/launch.sh`:
  a standalone server on a free port, a matching `post.nzb`, `config.toml` and `env.sh`, with
  `FIXTURE=<case>` and fault flags. The server's verify journeys (curl and jq against our SAB
  API) can launch the same way and add a `serve-web` step. The feature map
  (`.claude/skills/verify/features/README.md`) is the place to add server features.
- `fixtures/e2e/`: `dod2-repair`, `dod3-obfuscated`, `dod3-obfuscated-rar`,
  `dod4-stored-multivolume`, `dod5-password-data`, `dod5-password-headers`, `dod9-rar4-solid`,
  `dod9-rar5-compressed`, `nested-archive`, each with `expected.sha256`. Enough for history,
  repair, unpack, password and deobfuscation paths.
- SABnzbd 4.5.4 on this machine can be pointed at the same test server to record golden API
  responses for the compatibility suite (the brief allows a plain process with a temp config).

---

## 6. Hard problems, ranked, with resolution and sequencing

1. **Queue ownership and crash-safe queue state.** Resolution: the server owns the queue in a
   transactional store (SQLite WAL is the obvious candidate, needs sign-off); NZB bytes stored
   by `QueueId` before the add is acknowledged; the resolved name and options persisted before
   the first submit; boot reconciles Active rows first by resubmitting (the engine's resume is
   idempotent, 3.5). Submit just in time, never the whole queue (memory and fd cost, 1.9).
   Sequence: first, everything else depends on it.
2. **Per-job pause and reordering on a serial engine.** Resolution: `JobHandle::suspend`
   (E-small, reuses the shutdown path). Sequence: with 1, before any SAB queue endpoint.
3. **History storage, stage logs and the *arr status contract.** Resolution: history table
   written in the same transaction that removes the queue row; stage log from timestamped
   events; `JobError::kind()` and per-server bytes in `Progress` (E-small). The status sequence
   must never show Completed before deobfuscation and scripts finish. Sequence: right after 1
   and 2; Sonarr and Radarr cannot work without it.
4. **Live configuration: speed limit and servers.** Resolution: `set_rate_limit` via `watch`,
   `set_servers` read at `begin`, `ServerConfig::name`. Sequence: phase 1 (SAB `config
   speedlimit` is used by dashboards and mobile apps); `retention` can follow.
5. **Disk space.** Resolution: server watchdog pauses the queue, submit-time `DiskFull` pauses
   instead of failing, auto-retry `JobError::DiskFull`. No engine change. Sequence: phase 1.
6. **Identity and duplicates.** Resolution: `QueueId` for clients, `JobId` for content; refuse
   or hold a second row with a live `JobId`. Sequence: with 1.
7. **Post-processing overlap with the next download, and recovery-fetch preemption.**
   Resolution: `DownloadGate` with recovery class plus `PostGate` (3.15). Sequence: phase 2,
   after a statechart model of the gate. Correctness does not need it.
8. **Per-file view.** Resolution: `JobHandle::files` pull snapshot. Sequence: phase 1.5 (some
   mobile apps show it; *arr apps do not).
9. **Final-name deobfuscation and folder naming.** Resolution: server post-step and server-side
   name picking with numbering. Sequence: phase 1, small.
10. **7z/zip unpack.** Not needed for API compatibility; the engine warns
    (`ArchiveLeftPacked`). Separate project.

Suggested build order: (a) engine primitives `suspend`, `set_rate_limit`, `JobError::kind`,
`Progress::server_bytes`, `discard`/`leftovers`, `passwords: Vec`; each with a test in
`crates/fusenet/tests/control.rs`; (b) server store and dispatcher with restart recovery, tested
by killing the process mid-download, mid-post and mid-publish against the test server; (c) SAB
API queue/history/add endpoints with golden tests against SABnzbd 4.5.4; (d) categories, pp,
scripts, deobfuscation, disk guard; (e) `set_servers`, `files`, `check_server`; (f) phase 2
overlap.

---

## Open questions for the operator

1. **Should a SAB "pause this job" release the engine for the next job (suspend), or hold it?**
   Recommended: release (suspend), which matches SAB where a paused item never blocks the queue.
2. **Is phase 1 allowed to run jobs strictly one after another, including post-processing?**
   Recommended: yes; overlap is phase 2 behind its own design review. It is correct, only slower
   on large queues with long unpacks.
3. **Persistence store dependency.** Recommended: SQLite through `rusqlite` with the `bundled`
   feature (most used, WAL gives crash safety, history paging and search are plain SQL).
   Alternatives: `redb` (pure Rust, key-value, no SQL), a JSON file rewritten atomically (no
   dependency, poor for history at thousands of rows). Needs your sign-off either way.
4. **Gzip NZBs: in the server or in `fusenet-nzb`?** Recommended: server gunzips with `flate2`
   (needs sign-off), the engine keeps taking plain NZB bytes.
5. **Failed jobs: leave files in the work dir (fusenet today) or move them to the complete dir
   with a `_FAILED_` style marker (SAB-like)?** Recommended: leave them in the work dir and let
   `del_files` and retry act on them; confirm with the SAB worker whether *arr apps read a failed
   job's `storage`.
6. **pp 0 fetching every PAR2 volume (`DownloadOnly`) versus SAB's behaviour.** Recommended:
   accept the difference for phase 1 unless the SAB worker finds a client that depends on it.
7. **Split `keep_intermediates` into `keep_par2` and `keep_archives`?** Recommended: yes, if the
   SAB worker confirms pp 1 and 2 delete PAR2 after success; it is a small engine change.
8. **Duplicate add of byte-identical NZB while the first is queued or active.** Recommended:
   refuse the second add and return the existing `nzo_id`; the SAB worker should confirm SAB 4's
   default duplicate action so a setting can offer the same choices.
9. **Server identity: add `name` to `ServerConfig` in the engine, or map positions in the
   server?** Recommended: add it in the engine; reports outlive config edits.
