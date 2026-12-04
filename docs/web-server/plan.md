# fusenet web server: build plan

This plan describes `fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs, so Sonarr, Radarr, Lidarr, Readarr, dashboards and mobile apps work against it unchanged. A builder can execute it without the research open. Each decision links to the research section that holds the evidence.

| | |
| --- | --- |
| Base | `main` at `b4dd295`. Engine claims below were checked against that commit. |
| Evidence | [`research/engine-survey.md`](research/engine-survey.md), [`research/sabnzbd-api.md`](research/sabnzbd-api.md), [`research/prowlarr-api.md`](research/prowlarr-api.md), [`research/web-stack-and-features.md`](research/web-stack-and-features.md), and 150 recorded SABnzbd 4.5.4 responses in [`fixtures/sabnzbd-api/`](../../fixtures/sabnzbd-api/README.md). |
| Open questions | Collected in [Open questions for the operator](#open-questions-for-the-operator), each with the default this plan builds on. The build proceeds on the defaults. |
| Labels | **read** (seen in code or a spec), **measured** (run), **inferred** (reasoned, not run), **guess**. |

## Contents

1. [Goals and non-goals](#goals-and-non-goals)
2. [Decisions this plan builds on](#decisions-this-plan-builds-on)
3. [The product in one page](#the-product-in-one-page)
4. [Architecture](#architecture)
5. [Hard problems, resolved](#hard-problems-resolved)
6. [Compatibility matrices](#compatibility-matrices)
7. [Engine API changes](#engine-api-changes)
8. [Security model](#security-model)
9. [Testing strategy and the conformance harness](#testing-strategy-and-the-conformance-harness)
10. [Milestones](#milestones)
11. [Performance and footprint budgets](#performance-and-footprint-budgets)
12. [Risks](#risks)
13. [Dependency sign-off](#dependency-sign-off)
14. [Open questions for the operator](#open-questions-for-the-operator)

## Goals and non-goals

### Goals

| # | Goal | How we know it is met |
| --- | --- | --- |
| G1 | A SABnzbd-class downloader: add NZBs by upload, URL and local path, with a persistent queue, priorities, categories, post-processing levels, history, speed limit and pause. | SABnzbd Tier 1 conformance passes, and the verify journeys in [Milestones](#milestones) pass against the real binary. |
| G2 | Prowlarr-class indexer search over Newznab indexers, with one-click download into the same process. | A search in the UI and a grab land a job in the queue with the release linked. |
| G3 | One category list for downloads and search. No mapping between a search app and a download app. | A grab picks its category from the result's Newznab category through the one `[[category]]` table. |
| G4 | SABnzbd API compatibility for the named clients, by tier. | The tiered conformance suites (SABnzbd fixtures replay, client contract tests). |
| G5 | Prowlarr API compatibility for the named clients, by tier. | Newznab and `/api/v1` shape tests, plus the fake-indexer journeys. |
| G6 | "Connect Sonarr or Radarr" in one step: fusenet becomes the app's indexers and its download client. | The connect journey against a real Sonarr, once containers are approved (open question Q19). |
| G7 | Keep fusenet's lead. `fusenet serve` driven through its SABnzbd API still beats SABnzbd and NZBGet on wall time, CPU and peak memory on every benchmark post. | The extended bench in [Performance and footprint budgets](#performance-and-footprint-budgets). |
| G8 | Crash safety. No acknowledged add is lost, and an interrupted job resumes. | Kill-9 tests at every phase of a job. |

### Non-goals

| Not built | Why | Where users get it |
| --- | --- | --- |
| Torrents, Torznab, Cardigann, torrent pass-through | A second product, and the Cardigann definitions are a GPL data corpus ([prowlarr-api §4, §5](research/prowlarr-api.md)) | Keep Prowlarr beside fusenet for torrents |
| NZBGet JSON-RPC API | Every client that speaks it also speaks SABnzbd's ([sabnzbd-api §4](research/sabnzbd-api.md)) | The SABnzbd API |
| Prowlarr Tier 3: provider schemas, `fields[]` forms, app profiles, proxies CRUD, backups, SignalR | Only Prowlarr's own UI and config-as-code tools use it ([prowlarr-api §3.4](research/prowlarr-api.md)) | fusenet's own UI and config file |
| Non-Newznab usenet search (NZBIndex JSON, BinSearch scraping) | Scrapers break, and v1 needs only Newznab ([prowlarr-api §4](research/prowlarr-api.md)) | Later release, NZBIndex only |
| SABnzbd's RSS downloader, sorters, multi-language UI, self-update | The *arr apps do RSS and sorting; others are low reliance ([web-stack B1](research/web-stack-and-features.md)) | Later, or never for self-update |
| 7z and zip unpack | Not needed for compatibility; the engine leaves them packed with a warning ([engine-survey §3, gap 30](research/engine-survey.md)) | Separate engine project |
| Multi-user accounts | Single operator product | Never |

## Decisions this plan builds on

The lead made these decisions before the plan. The plan works out each one. Where the operator may want another answer, the alternative is in [Open questions](#open-questions-for-the-operator).

| # | Decision | Worked out in |
| --- | --- | --- |
| D1 | Usenet only: generic Newznab plus our own preset list. No torrents, no Cardigann. | [Non-goals](#non-goals), [Indexer presets](#indexers-presets-and-the-newznab-client) |
| D2 | Tiered compatibility, each tier with a named client set and conformance tests. | [Compatibility matrices](#compatibility-matrices) |
| D3 | The server owns a crash-safe queue and history in SQLite and submits only the job about to run. In-flight state stays in the engine's journal. Engine changes come in two phases. | [HP1](#hp1-a-one-job-engine-under-a-live-queue), [HP2](#hp2-queue-ownership-and-crash-safety), [Engine API changes](#engine-api-changes) |
| D4 | A random server-owned id in SABnzbd's `nzo_id` format. The engine's `JobId` (SHA-256 of the NZB) detects duplicates and ties an upload to the search release it came from. | [HP5](#hp5-stable-ids) |
| D5 | NZB grabs go through our server with signed opaque tokens, never a redirect that leaks indexer keys. Releases are stored so a grab links search result, queue item and history. | [HP7](#hp7-grab-links-that-last-days-without-leaking-keys) |
| D6 | One category list shared by downloader and search. | [HP13](#hp13-one-category-list) |
| D7 | One fixed URL dispatch table for every API and the UI. | [URL dispatch](#url-dispatch) |
| D8 | axum, rusqlite (bundled) with one writer thread and WAL, reqwest with rustls, quick-xml, askama plus vendored htmx plus SSE, no Node. Settings stay in `config.toml`, edited atomically with toml_edit. | [Dependency sign-off](#dependency-sign-off) |
| D9 | Tests are unit or real end-to-end, no mocks. Conformance replays the SABnzbd fixtures and checks Prowlarr shapes. The fake Newznab indexer is a real HTTP server. | [Testing strategy](#testing-strategy-and-the-conformance-harness) |

## The product in one page

### What a user does

1. Runs `fusenet serve` (or the Docker image). On first run the UI asks for a password and one news server, tests the server, and offers imports.
2. Adds Newznab indexers from a preset list or by URL and key. fusenet reads each indexer's capabilities.
3. Clicks **Connect Sonarr** (or Radarr, Lidarr, Readarr) and pastes the app's URL and API key. fusenet adds itself to the app as its indexers and as its SABnzbd download client, and creates the matching category.
4. From then on, Sonarr searches through fusenet's Newznab feeds, grabs through fusenet's download links, and uploads the NZB to fusenet's SABnzbd API. fusenet downloads it, and Sonarr imports from the folder that history reports.
5. By hand, the user searches on the **Search** page and clicks **Grab**. The job appears in the queue, and the search row shows its live state.

### Pages

| Page | What it shows | Main actions |
| --- | --- | --- |
| Queue (home) | Speed, time left, free space, pause state, speed limit. Rows: name, category, priority, progress, size left, time left, stage | Add by drop, paste URL or file. Pause, resume, pause for N minutes. Reorder, change priority or category, delete. Expand a row for files and the stage log |
| History | Outcome, size, time, final folder, source (indexer and release, or upload) | Search, filter, retry, retry with a password, delete with or without files |
| Search | Query, type (basic, TV, movie, music, book), indexer and category chips. Results stream in per indexer, duplicates fold together | Grab one, grab several, pick a category |
| Indexers | Health, limits used today, average response time | Add from preset, edit, test, enable or disable |
| Settings | Servers, Categories, Downloads (folders, post-processing defaults, disk guard), Apps, Security (password, keys, allowed hosts, trusted proxies), Import, Advanced | Edits apply live except listen address and TLS |
| System | Status, health checks, live log, warnings, about | Clear warnings |

The information architecture follows [web-stack B4](research/web-stack-and-features.md).

### Primary flows

```mermaid
flowchart LR
  subgraph by_hand[By hand in the UI]
    S[Search page] -->|Grab| G[Grab: fetch NZB through the proxy]
    U[Drop or paste an NZB] --> A
  end
  subgraph by_app[Sonarr, Radarr, Lidarr, Readarr]
    R[RSS sync or search] -->|"/{id}/api"| F[Per-indexer Newznab feed]
    F -->|download link| DL["/{id}/download?link=token"]
    DL --> N[NZB bytes back to the app]
    N -->|"mode=addfile"| A
  end
  G --> A[Add: store NZB, write queue row]
  A --> Q[Queue]
  Q -->|dispatcher submits the head| E[fusenet engine]
  E -->|done| H[History row linked to its release]
  E -->|failed| HF[History: Failed, app blocklists and searches again]
```

### One-click grab

The Search page and `POST /api/v1/search` both call the same in-process grab:

1. Look up the release row by `(indexer_id, guid)`.
2. Check the indexer's grab limit and backoff.
3. Fetch the NZB from the indexer with the indexer's key, through the outbound client that enforces the SSRF rules.
4. Validate it with `fusenet-nzb`, then add it to the queue with the category picked in the UI. The default category comes from the release's Newznab category ([HP13](#hp13-one-category-list)).

There is no download-client configuration and no category mapping, because the downloader is the same process.

### Connect Sonarr or Radarr in one step

```mermaid
sequenceDiagram
  participant U as User (Settings, Apps)
  participant F as fusenet
  participant S as Sonarr /api/v3
  U->>F: kind=Sonarr, app URL, app API key, URL the app uses to reach fusenet, category "tv"
  F->>S: GET /system/status (test the key)
  F->>F: create category "tv" if missing
  F->>S: GET /downloadclient/schema, GET /downloadclient
  F->>S: POST or PUT /downloadclient (Sabnzbd: host, port, urlBase, apiKey, category tv)
  F->>S: POST /downloadclient/test
  F->>S: GET /indexer/schema, GET /indexer
  loop each enabled fusenet indexer that shares a category with the app
    F->>S: POST or PUT /indexer?forceSave=true (Newznab: baseUrl {fusenet}/{id}/, apiPath /api, apiKey, categories)
  end
  F-->>U: one line per step: created, updated, unchanged, or failed with the app's message
```

- Lidarr and Readarr use `/api/v1` with the same shapes ([prowlarr-api §3.1](research/prowlarr-api.md)).
- The indexer half follows Prowlarr's app sync, which the research read in source. fusenet reads the app's `/indexer/schema` at run time and fills only `baseUrl`, `apiPath`, `apiKey`, `categories`, `animeCategories` and `animeStandardFormatSearch` ([prowlarr-api §3.1, §6.2](research/prowlarr-api.md)).
- The download-client half is new: Prowlarr never syncs download clients ([web-stack B2](research/web-stack-and-features.md)). Its field names (`tvCategory`, `movieCategory`, `musicCategory`, `bookCategory`) are **inferred** and must be confirmed from the apps' OpenAPI documents before M9 starts ([M9 entry criteria](#m9-connect-an-app-in-one-step)).
- The sync repeats on indexer changes and every 6 hours. It converges by diffing desired and remote state, so a rerun changes nothing ([HP15](#hp15-config-authority-and-live-apply)).

## Architecture

### Process model

```mermaid
flowchart TB
  subgraph proc["fusenet serve: one process, one tokio runtime (4 workers, as the CLI)"]
    http["axum router (dispatch table)"] --> auth[auth: Access]
    auth --> sab[SABnzbd API]
    auth --> pv1["Prowlarr /api/v1"]
    auth --> nz[Newznab feeds and download proxy]
    auth --> ui[UI pages, fragments, SSE]
    sab & pv1 & nz & ui --> core[Core: queue, history, categories, grab]
    core --> st[(Store handle)]
    core --> disp[Dispatcher task]
    disp --> eng[fusenet::Engine]
    eng --> fol[Follower task per active job]
    fol --> live[Live snapshot + broadcast]
    live --> ui
    core --> idx[Indexer client: limits, backoff, caps]
    idx --> out[Outbound HTTP client: SSRF policy]
  end
  st --> w["SQLite writer thread (one connection, WAL)"]
  st --> r[SQLite readers on spawn_blocking]
  eng --> rayon[rayon post pool, one thread per core]
  eng --> blk[blocking pool: writers, journal, publish]
```

| Rule | Reason |
| --- | --- |
| One process, one runtime, one `Engine` held in `AppState` for the process life. | Dropping the last `Engine` clone aborts jobs ([engine-survey §4](research/engine-survey.md), `engine.rs:47-48`). |
| Runtime capped at 4 workers, as `fusenet download` (`crates/fusenet-cli/src/main.rs:109`). | Decode saturates long before that; the web layer adds little load. |
| Handlers never do blocking IO or rayon work. NZB parse, file deletes and statvfs go to `spawn_blocking`; scripts use `tokio::process`. | Keeps API latency flat while a job runs. |
| Only the writer thread writes SQLite. Reads use separate connections. | One writer removes write contention by construction ([web-stack A2](research/web-stack-and-features.md)). |
| Only the dispatcher calls `Engine::submit`, `suspend`, `pause` and `resume`. Handlers send it commands. | One owner of "what runs now" ([HP1](#hp1-a-one-job-engine-under-a-live-queue)). |
| Graceful stop on SIGTERM: stop accepting requests, stop the dispatcher, `Engine::shutdown().await`, mark the active row interrupted, exit. A second signal exits at once. | Everything is resumable either way ([engine-survey §4](research/engine-survey.md)). |

### Crates and modules

New crates follow the workspace's naming. Existing crates change only as listed.

| Crate | Owns | Depends on |
| --- | --- | --- |
| `fusenet` (engine, changed) | Phase 1 primitives in [Engine API changes](#engine-api-changes) | unchanged |
| `fusenet-config` (new) | The one `Settings` type: parse, validate, resolve secrets (inline, `_env`, `_file`), and edit in place with toml_edit and an atomic rename. Used by the CLI and the server. Moves `load`, `Env` and `parse_rate` out of `crates/fusenet-cli/src/config.rs`. | toml, toml_edit, serde |
| `fusenet-newznab` (new) | Pure Newznab: request model, caps and RSS reader, caps and RSS writer, the standard category tree, error codes. No IO. | quick-xml |
| `fusenet-server` (new) | Everything `fusenet serve` runs. Modules below. | fusenet, fusenet-config, fusenet-newznab, fusenet-nzb, axum, rusqlite, reqwest, askama, serde_json, flate2 |
| `fusenet-cli` (changed) | `serve`, `auth set-password`, `auth rotate-key`, and later `import` subcommands. Calls `fusenet_server::run`. Migrates to `JobError::kind()` and `fusenet-config`. | adds fusenet-server, fusenet-config |
| `fusenet-testserver` (changed) | Gains a fake Newznab indexer: a real HTTP server that serves caps, RSS and NZBs pointing at posts the NNTP server serves, and misbehaves on request (slow, 429, error XML, malformed items, limits). Example binary `serve-indexer`. | adds axum, fusenet-newznab |

`fusenet-server` modules. Each row is one owner; nothing else writes the state it owns.

| Module | Owns | Pure or IO |
| --- | --- | --- |
| `domain/` | `NzoId`, `Priority`, `Pp`, `CategoryName`, `JobRow`, `Phase`, `Outcome`, `FailKind`, ordering and the dispatch rule | pure |
| `store/` | Schema, migrations (`PRAGMA user_version`, about 30 lines, no crate), the writer actor, read queries | IO |
| `dispatch.rs` | Which job the engine runs; submit, suspend, pause, resume; restart reconciliation | IO |
| `follow.rs` | Per active job: reads `events()`, samples `progress()`, timestamps the stage log, writes the outcome | IO |
| `post.rs` | Server steps after `wait`: final-name deobfuscation, script, then the outcome | IO, with the rename planner pure |
| `live.rs` | The in-memory snapshot (speed, per-job progress, active stage) and one coalescing broadcaster at 1 Hz | in memory |
| `grab.rs` | Release lookup, NZB fetch through `indexers/`, validation, add | IO |
| `indexers/` | Indexer client, caps cache, limits, backoff, fan-out search, dedup, ranking | IO, with dedup and rank pure |
| `outbound.rs` | The one reqwest client: SSRF policy, redirect hook, resolver hook, body caps, key redaction | IO |
| `http/router.rs` | The [dispatch table](#url-dispatch) and base-URL handling | pure routing |
| `http/auth.rs` | Credentials to `Access` | pure plus the session lookup |
| `http/sab/` | `SabParams` extractor, the typed `SabRequest` enum, response structs, formatters, JSON writer, XML writer later | pure mapping |
| `http/prowlarr/` | `/api/v1` Tier 2 handlers and response structs | thin |
| `http/newznab/` | Per-indexer and aggregate feeds, download proxy | thin over `fusenet-newznab` |
| `http/native/` | `/native/v1` JSON for the UI's script and for tests | thin |
| `ui/` | askama templates, the vendored htmx files, the CSS, the asset table with ETags | templates |
| `apps/` | Connect an app, app sync | IO, with the diff pure |
| `settings.rs` | Live apply of a changed `Settings`: rate limit, servers, categories, indexers | IO |

### Domain types

Sketches. Names are binding; bodies are the builder's.

```rust
/// "SABnzbd_nzo_" followed by 8 characters from [a-z0-9]. Random, stored, never reused.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct NzoId(String);

/// SABnzbd's numbers. Paused (-2) is the `paused` flag, not a priority. Default (-100)
/// resolves to the category's priority at add time and is never stored.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority { Low = -1, Normal = 0, High = 1, Force = 2 }

/// SABnzbd `pp`: 0 download only, 1 +repair, 2 +unpack, 3 +delete.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pp { Download, Repair, Unpack, UnpackDelete }

pub struct JobRow {
    pub nzo_id: NzoId,
    pub content: Option<JobId>,        // None while an addurl fetch is pending
    pub name: String,                  // job name (nzbname, else file stem); shown in the queue
    pub folder: Option<String>,        // final folder name, chosen once at first submit
    pub category: CategoryName,        // "*" when none
    pub priority: Priority,
    pub paused: bool,
    pub position: i64,                 // order within a priority
    pub pp: Pp,
    pub script: Option<String>,
    pub passwords: Vec<String>,
    pub source: Source,
    pub release: Option<ReleaseId>,
    pub bytes_total: u64,
    pub added: Timestamp,
    pub phase: Phase,
}

pub enum Source { Upload { file_name: String }, Url { url: String }, Local { path: PathBuf }, Grab { origin: GrabOrigin } }
pub enum GrabOrigin { Ui, ApiV1, NewznabLink }

pub enum Phase {
    Grabbing { url: String, attempts: u32, next_try: Timestamp },
    Waiting,                           // queued, not submitted
    Active,                            // submitted; the live stage is in `live.rs`, not the DB
    Finished(Outcome),
}

pub enum Outcome {
    Completed { storage: PathBuf, finished: Timestamp },
    Failed { kind: FailKind, message: String, storage: PathBuf, finished: Timestamp },
}

/// What the live snapshot says about an Active job. Never persisted.
pub enum LiveStage { Submitted, Downloading, Fetching, PausedInPlace, Verifying, Repairing, Extracting, Moving, Running }
```

Illegal states this shape rules out: a finished job with no outcome, a grabbing job with a content hash, a stored "Default" or "Paused" priority, and a live stage that outlives a restart.

### Job lifecycle

```mermaid
stateDiagram-v2
  [*] --> Grabbing: addurl
  [*] --> Waiting: addfile, addlocalfile, grab
  Grabbing --> Waiting: NZB fetched and valid
  Grabbing --> Failed: fetch gave up, or NZB invalid
  Waiting --> Active: dispatcher submits (head of queue)
  Active --> Waiting: suspend (paused item, preempted by higher priority)
  Active --> Moving: engine wait() Ok
  Moving --> Running: category or job has a script
  Moving --> Completed: no script
  Running --> Completed: script exit 0
  Running --> Failed: script exit not 0
  Active --> Failed: engine wait() Err (not Interrupted)
  Active --> Active: restart (resubmit resumes from the journal)
  Waiting --> Failed: duplicate policy "fail"
  Failed --> Waiting: retry (new nzo_id, same NZB, same work dir)
  Completed --> [*]
  Failed --> [*]
```

`Moving` and `Running` are server steps after the engine finishes. They exist so that history never says `Completed` before every step that touches the folder has finished ([HP4](#hp4-folder-layout-and-the-completed-download-handoff)).

### Data model

SQLite at `<data_dir>/fusenet.db`, WAL, `synchronous=FULL`, `cache_size=-512`, file mode 0600. Queue and history are one table: a job's `nzo_id` and row never move, and finishing a job is one `UPDATE`.

```sql
CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);
-- keys: link_secret (32 random bytes), history_counter (SABnzbd last_history_update)

CREATE TABLE job (
  id             INTEGER PRIMARY KEY,
  nzo_id         TEXT NOT NULL UNIQUE,
  content        BLOB,                         -- JobId, 32 bytes; NULL while grabbing
  name           TEXT NOT NULL,
  folder         TEXT,                         -- set once at first submit
  category       TEXT NOT NULL DEFAULT '*',
  priority       INTEGER NOT NULL,             -- -1..2
  paused         INTEGER NOT NULL DEFAULT 0,
  position       INTEGER NOT NULL,
  pp             INTEGER NOT NULL,             -- 0..3
  script         TEXT,
  passwords      TEXT NOT NULL DEFAULT '[]',   -- JSON list
  source         TEXT NOT NULL,                -- upload, url, local, grab
  source_name    TEXT,                         -- uploaded file name, URL or path
  grab_origin    TEXT,                         -- ui, api_v1, newznab_link
  release_id     INTEGER REFERENCES release(id),
  grab_attempts  INTEGER NOT NULL DEFAULT 0,
  next_try       INTEGER,
  bytes_total    INTEGER NOT NULL DEFAULT 0,
  files_total    INTEGER NOT NULL DEFAULT 0,
  added          INTEGER NOT NULL,             -- epoch seconds
  phase          TEXT NOT NULL CHECK (phase IN ('grabbing','waiting','active','finished')),
  started        INTEGER,
  post_step      TEXT,                         -- moving, running: set before a server step starts
  outcome        TEXT CHECK (outcome IN ('completed','failed')),
  fail_kind      TEXT,
  fail_message   TEXT,
  storage        TEXT,
  finished       INTEGER,
  download_secs  INTEGER,
  postproc_secs  INTEGER,
  bytes_fetched  INTEGER,
  stage_log      TEXT,                         -- JSON [{name, actions:[...]}]
  script_line    TEXT,
  label          TEXT,                         -- ALTERNATIVE, DUPLICATE
  archived       INTEGER NOT NULL DEFAULT 0,   -- SABnzbd history archive
  CHECK ((phase = 'finished') = (outcome IS NOT NULL)),
  CHECK ((phase = 'grabbing') = (content IS NULL))
);
CREATE INDEX job_queue   ON job(phase, priority DESC, position) WHERE phase != 'finished';
CREATE INDEX job_history ON job(finished DESC) WHERE phase = 'finished';
CREATE INDEX job_content ON job(content);

CREATE TABLE release (
  id           INTEGER PRIMARY KEY,
  indexer_id   INTEGER NOT NULL,
  guid         TEXT NOT NULL,
  title        TEXT NOT NULL,
  size         INTEGER,
  posted       INTEGER,
  category     INTEGER,                        -- Newznab number
  upstream_url TEXT NOT NULL,                  -- holds the indexer key; never sent to clients
  info_url     TEXT,
  last_seen    INTEGER NOT NULL,
  UNIQUE (indexer_id, guid)
);

CREATE TABLE grab (
  id          INTEGER PRIMARY KEY,
  release_id  INTEGER NOT NULL REFERENCES release(id),
  at          INTEGER NOT NULL,
  origin      TEXT NOT NULL,
  user_agent  TEXT,
  content     BLOB,                            -- JobId of the bytes served, NULL on failure
  ok          INTEGER NOT NULL,
  error       TEXT
);
CREATE INDEX grab_content ON grab(content);

CREATE TABLE indexer_event (                   -- limits, backoff, /api/v1/history, indexerstats
  id INTEGER PRIMARY KEY, indexer_id INTEGER NOT NULL, at INTEGER NOT NULL,
  kind TEXT NOT NULL,                          -- query, rss, grab, auth, caps
  ok INTEGER NOT NULL, millis INTEGER, user_agent TEXT, host TEXT, error TEXT
);
CREATE INDEX indexer_event_window ON indexer_event(indexer_id, kind, at);

CREATE TABLE indexer_state (
  indexer_id INTEGER PRIMARY KEY, caps BLOB, caps_fetched INTEGER,
  failures INTEGER NOT NULL DEFAULT 0, disabled_until INTEGER, last_error TEXT, apilimits TEXT
);

CREATE TABLE server_day (                      -- SABnzbd server_stats and history *_size
  server TEXT NOT NULL, day TEXT NOT NULL, bytes INTEGER NOT NULL,
  articles_tried INTEGER NOT NULL, articles_ok INTEGER NOT NULL,
  PRIMARY KEY (server, day)
);

CREATE TABLE session (token_hash BLOB PRIMARY KEY, created INTEGER NOT NULL, last_seen INTEGER NOT NULL);
CREATE TABLE warning (id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE app_remote (app TEXT NOT NULL, kind TEXT NOT NULL, local_id INTEGER, remote_id INTEGER NOT NULL,
  PRIMARY KEY (app, kind, local_id));
```

Files beside the database:

| Path | Content | Written |
| --- | --- | --- |
| `<data_dir>/nzb/<content hex>.nzb` | The decompressed NZB, content-addressed, so identical bytes share one file | temp file, fsync, rename, before the row commit |
| `<work_dir>/<content hex>/` | The engine's work dir and journal | by the engine |
| `<complete_dir>/<category dir>/<folder>/` | The finished job | by the engine's publish |

Retention: an NZB file is deleted when no row references its hash and no failed row could retry it. `release` rows older than 30 days, `indexer_event` older than 90 days, and `warning` beyond 1,000 rows are pruned hourly. History follows `history_retention` (keep all by default).

### Config file additions

`config.toml` stays the authority for settings. Rows that grow (queue, history, stats, sessions) live in SQLite ([web-stack A3](research/web-stack-and-features.md)). Every new section is optional, so `fusenet download` reads the same file. The shared `Settings` type in `fusenet-config` knows every section, so `deny_unknown_fields` still catches typos.

```toml
work_dir = "/downloads/incomplete"    # exists today
rate_limit = "50MB/s"                 # exists today; the server's live limit starts here

[[server]]                            # exists today; two keys added
name = "primary"                      # new: stable label for stats and the UI; default host
enabled = true                        # new
host = "news.example.com"
port = 563
tls = true
username = "u"
password_env = "NEWS_PASSWORD"        # password | password_env | password_file
connections = 20
priority = 0

[web]
listen = "0.0.0.0:7272"
url_base = ""                         # "/fusenet" nests every route
public_url = ""                       # optional; links otherwise use the request's Host
data_dir = "/config"                  # fusenet.db, nzb/, logs
api_key_file = "/run/secrets/fusenet_api_key"   # api_key | api_key_env | api_key_file
nzb_key = "..."
prowlarr_api_key = ""                 # optional second full key, for imported Prowlarr setups
password_hash = "pbkdf2-sha256$600000$<salt>$<hash>"
auth = "required"                     # required | local_bypass | external
trusted_proxies = ["172.16.0.0/12"]
allowed_hosts = []                    # Host header check for cookie sessions

[downloads]
complete_dir = "/downloads/complete"
download_free = "10GB"                # pause the queue below this
bandwidth_max = "100MB/s"             # what speedlimit percent means
default_pp = 3
no_dupes = "off"                      # off | discard | pause | fail | tag
history_retention = "all"             # all | days:N | number:N
local_roots = []                      # addlocalfile allowed only under these
addurl_allowed_hosts = []             # private hosts the NZB key may fetch from
scripts_dir = ""

[[category]]
name = "tv"
dir = "tv"
pp = 3                                # omitted: inherit from "*"
priority = "default"
script = ""
newznab = [5000]                      # Newznab categories this category covers (5000 covers 5xxx)

[[indexer]]
id = 3                                # stable 1..999, chosen by the user or importer
name = "NZBgeek"
url = "https://api.nzbgeek.info"
api_path = "/api"
api_key_env = "NZBGEEK_KEY"
enabled = true
priority = 25
query_limit = 100                     # per limits_unit; omitted: unlimited
grab_limit = 10
limits_unit = "day"
timeout = "15s"
additional_parameters = ""
download = "proxy"                    # proxy | redirect

[[app]]
name = "sonarr"
kind = "sonarr"
url = "http://sonarr:8989"
api_key_env = "SONARR_KEY"
fusenet_url = "http://fusenet:7272"   # how the app reaches fusenet
category = "tv"
sync = "full"                         # full | off
```

Rules ([web-stack A3](research/web-stack-and-features.md)):

- The server is the only writer while it runs. An edit parses and validates through the same `Settings::parse`, applies with toml_edit (comments survive), writes `config.toml.tmp`, fsyncs and renames.
- The server refuses to write a file whose mtime changed since it last read it. SIGHUP and a **Reload config** button reread it.
- Secrets are never echoed. The API and the UI return `**********`, and writing that value back keeps the stored secret.
- A missing `api_key` and `nzb_key` are generated on first run (32 hex characters) and written to the file.

### URL dispatch

One table. Every route below also exists under `url_base`. A route test pins every row.

| # | Method and path | Condition | Goes to | Auth |
| --- | --- | --- | --- | --- |
| 1 | `GET, POST /api`, `/api/`, `/sabnzbd/api`, `/sabnzbd/api/` | `mode` present | SABnzbd API | by mode level ([HP8](#hp8-auth-and-key-levels)) |
| 2 | same paths | no `mode`, `t` present | Aggregate Newznab (alias of row 5) | full key |
| 3 | same paths | no `mode`, no `t`, and either an `X-Api-Key` header or an empty query | Prowlarr `{"current":"v1","deprecated":[]}` | full key |
| 4 | same paths | no `mode`, no `t`, otherwise | SABnzbd `{"status":false,"error":"not implemented"}` (200), as 4.5.4 does (`err_no_mode`) | none |
| 5 | `GET /newznab/api` | | Aggregate Newznab | full key |
| 6 | `GET /{id}/api`, `GET /api/v1/indexer/{id}/newznab` | `id` is 1 to 999 | Per-indexer Newznab | full key |
| 7 | `GET /{id}/download`, `GET /api/v1/indexer/{id}/download` | `id` is 1 to 999 | NZB download proxy | the signed `link` token ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)) |
| 8 | `* /api/v1/*` | | Prowlarr Tier 2 JSON; anything else 404 | full key |
| 9 | `GET /ping` | | `{"status":"OK"}` | none |
| 10 | `GET /metrics` | | Prometheus text | full key |
| 11 | `* /native/v1/*` | | fusenet's own JSON and SSE for the UI script and tests | session or full key |
| 12 | `GET /static/{hashed name}` | | Vendored assets, `Cache-Control: immutable` | none |
| 13 | `GET, POST /login`, `POST /logout` | | Session | none |
| 14 | `GET /`, `/queue`, `/history`, `/search`, `/indexers`, `/settings/*`, `/system/*` and their fragment routes | | UI | session |

The `/api` rule, stated once:

```text
path in {/api, /api/, /sabnzbd/api, /sabnzbd/api/} (after stripping url_base):
  if params has "mode"          -> SABnzbd           (params = query + urlencoded body + multipart fields)
  elif params has "t"           -> aggregate Newznab
  elif X-Api-Key header present -> Prowlarr API meta
  elif params is empty          -> Prowlarr API meta (401 without a key)
  else                          -> SABnzbd "not implemented"
```

- **Why it is safe.** No SABnzbd client sends `t`, and no Newznab client sends `mode` ([sabnzbd-api §2.1](research/sabnzbd-api.md), [prowlarr-api §2.1](research/prowlarr-api.md)). Homarr's Prowlarr test sends `GET /api` with `X-Api-Key` ([prowlarr-api §3.3](research/prowlarr-api.md)). The only SABnzbd fixture with no mode carries `apikey` and `output` in the query, and still gets 4.5.4's answer.
- **Parameter merge.** Parameters come from the query string, a urlencoded body and multipart fields, in that order. For repeated keys the first value wins ([sabnzbd-api §1.1](research/sabnzbd-api.md)). The routing decision reads the merged set, so a Mylar `addurl` with everything in the form body routes to SABnzbd.
- **`/sabnzbd/api`.** SABnzbd 4.5.4 answers it only when its own `url_base` is `/sabnzbd` (`version_sabnzbd_prefix` is a 404). fusenet answers it always, because many installs and Dashy default to that prefix. This is a deliberate difference.
- **Per-indexer ids** are 1 to 999 because Prowlarr's app-sync regex `/(\d{1,3})(/api)?/?$` reads at most three digits ([prowlarr-api §3.1](research/prowlarr-api.md)). The importer keeps Prowlarr's ids.

**Base URL and reverse proxies.**

| Setting | Behaviour |
| --- | --- |
| `url_base = ""` | Routes at the root. |
| `url_base = "/fusenet"` | Routes match with the prefix. A request without the prefix is accepted too, so a proxy that strips the prefix still works. A path matches the prefixed form first. |
| Reserved bases | `url_base` cannot be `/api`, `/sabnzbd`, `/newznab`, `/native`, `/static`, `/ping`, `/metrics`, or a number. Validation refuses them. |
| Links fusenet writes (RSS download links, redirects, cookie `Path`) | `public_url` when set. Otherwise the request's scheme and `Host`, plus `url_base`. `X-Forwarded-Proto`, `X-Forwarded-Host` and `X-Forwarded-Prefix` count only when the TCP peer is in `trusted_proxies`. |

The request's `Host` is the right default for feed links: Sonarr reached fusenet with that host, so it can reach the link (**inferred**; Prowlarr builds its links the same way, [prowlarr-api §2.3](research/prowlarr-api.md)).

### Sequence: Sonarr adds an NZB by upload

```mermaid
sequenceDiagram
  participant S as Sonarr
  participant H as SABnzbd API handler
  participant W as SQLite writer
  participant D as Dispatcher
  participant E as Engine
  participant F as Follower
  S->>H: POST /api?mode=addfile&cat=tv&priority=-100&apikey=K (multipart part "name")
  H->>H: SabParams merge, Access check (level 1), cap and gunzip body
  H->>H: parse NZB on spawn_blocking (validate, bytes_total, files_total), content = SHA-256
  H->>H: write nzb/<content>.nzb (tmp, fsync, rename)
  H->>W: INSERT job (phase waiting, priority from category, link grab by content)
  W-->>H: committed
  H-->>S: {"status":true,"nzo_ids":["SABnzbd_nzo_k3j9x2ab"]}
  H->>D: queue changed
  D->>D: head = highest priority, not paused, lowest position
  D->>W: set folder (first submit), phase active
  D->>E: submit(bytes, JobOptions{name: folder, output_dir, passwords, pp})
  E-->>D: JobHandle
  D->>F: follow(handle)
  loop every Sonarr poll (about 1 min)
    S->>H: mode=queue&start=0&limit=0&category=tv, then mode=history&start=0&limit=60&category=tv
    H-->>S: rows from the store, live fields from the snapshot
  end
  E-->>F: wait() Ok(JobReport)
  F->>W: post_step moving
  F->>F: deobfuscate names, run script if any
  F->>W: phase finished, outcome completed, storage, stage_log
  S->>H: mode=history (sees Completed, imports from storage)
```

### Sequence: search and one-click grab

```mermaid
sequenceDiagram
  participant B as Browser (Search page)
  participant U as UI handler
  participant I as Indexer client
  participant X as Indexers 1..n
  participant W as SQLite writer
  B->>U: GET /search?q=...&type=tv (htmx)
  U->>I: search(request) fan-out
  par each enabled indexer, bounded by its limits and timeout
    I->>X: GET {url}{api_path}?t=tvsearch&q=...&apikey=INDEXER_KEY
    X-->>I: RSS
    I->>W: indexer_event(query), upsert release rows
    I-->>B: SSE fragment: this indexer's rows and status chip
  end
  B->>U: POST /search/grab {release, category}
  U->>I: grab(release): limits, backoff, fetch through outbound client
  I->>X: GET upstream_url
  X-->>I: NZB bytes
  I->>W: grab row (ok, content)
  U->>U: add (same path as addfile, source grab, release linked)
  U-->>B: row now says "Queued", then SSE moves it to "Downloading 43%"
```

### Sequence: Sonarr RSS sync through the Newznab feed

```mermaid
sequenceDiagram
  participant S as Sonarr
  participant N as Newznab handler
  participant C as Response cache (5 min)
  participant X as Indexer 3
  participant W as SQLite writer
  S->>N: GET /3/api?t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100&apikey=K
  N->>N: check full key, indexer 3 enabled, not in backoff, query limit left
  N->>C: lookup upstream URL without apikey
  alt cache miss
    N->>X: GET .../api?t=tvsearch&cat=...&apikey=INDEXER_KEY
    X-->>N: RSS
    N->>C: store
    N->>W: indexer_event(rss, user agent), upsert releases
  end
  N-->>S: RSS, every link and enclosure rewritten to /3/download?link=TOKEN&file=TITLE
  Note over S: hours or days later, after a delay profile
  S->>N: GET /3/download?link=TOKEN&file=...
  N->>N: verify HMAC, load release, grab limit and backoff
  N->>X: GET upstream_url (redirects re-checked by the SSRF policy)
  X-->>N: NZB
  N->>N: validate, content = SHA-256 of the bytes served
  N->>W: grab row (origin newznab_link, content)
  N-->>S: 200 application/x-nzb, the same bytes
  S->>N: POST /api?mode=addfile (those bytes)
  Note over N: add finds grab.content = content, links release_id to the job
```

### Sequence: restart recovery

```mermaid
sequenceDiagram
  participant M as main
  participant W as SQLite writer
  participant D as Dispatcher
  participant E as Engine
  M->>W: open DB, migrate (VACUUM INTO a backup first if a migration runs)
  M->>E: Engine::new(settings)
  M->>D: start(reconcile = true)
  D->>W: rows with phase active, or post_step set
  loop each such row (at most one in phase 1)
    alt post_step set (engine had finished)
      D->>D: redo idempotent steps (deobfuscate), a script that started is not rerun, history says so
      D->>W: outcome
    else engine work
      D->>E: submit(same bytes, same folder, same options)
      alt Ok(handle)
        E-->>D: resumes from the journal, or finished_earlier
      else OutputExists
        D->>W: completed, storage = the folder (the engine had published, the record was lost)
      else other SubmitError
        D->>W: failed with the error's kind and text
      end
    end
  end
  D->>W: rows with phase waiting whose nzb file is missing become failed ("NZB file lost")
  D->>E: leftovers() not owned by any row: listed on System as orphans, never deleted silently
  D->>D: continue the queue
```

### Indexers, presets and the Newznab client

- **Protocol.** Generic Newznab only. Every private usenet indexer in Prowlarr is a Newznab preset: a name, a URL, an API path and default categories ([prowlarr-api §4](research/prowlarr-api.md)).
- **Presets.** fusenet ships its own short list in `fusenet-server/src/indexers/presets.rs`: name, URL, API path and default categories, typed by hand. URLs and API paths are facts, so no GPL definition file is copied ([web-stack A6](research/web-stack-and-features.md)). Tabula Rasa's `/api/v1/api` path is the one non-default path the research found.
- **Reader.** `fusenet-newznab` reads caps and RSS by hand with quick-xml and records what it could not parse instead of failing the whole feed. It accepts the size from `newznab:attr size` or the enclosure length, the date from `usenetdate` or `pubDate`, and an `<error code description>` root as an error ([prowlarr-api §2.6, §3.2](research/prowlarr-api.md)).
- **Known indexer quirks.** Page on a short page, never on `total` (DOGnzb always reports 100). Send `season=00`, not `0` (NNTmux). Fall back to `t=search&q=` for id-less movie, music and book searches (Sphinx indexers). Read `<newznab:apilimits>` when present (nZEDb and NNTmux). Source: [prowlarr-api §4](research/prowlarr-api.md).
- **Writer.** RSS out follows Prowlarr's shape: `newznab` namespace, `guid`, `link` and `enclosure` mandatory, `pubDate` in RFC 822 with a zone written without a colon, control characters stripped ([prowlarr-api §2.5](research/prowlarr-api.md)). fusenet adds `<newznab:response offset total>` on the aggregate feed only.

## Hard problems, resolved

Ranked by how much else depends on them and how badly a wrong answer breaks clients. Each gives the decision, the reasoning, and the test that proves it. The research ranked these separately: [engine-survey §6](research/engine-survey.md), [sabnzbd-api §5](research/sabnzbd-api.md), [prowlarr-api §8](research/prowlarr-api.md), [web-stack "Hard problems"](research/web-stack-and-features.md).

### HP1. A one-job engine under a live queue

**Facts (read at `b4dd295`).** The engine runs one job at a time: a `Semaphore::new(1)` (`crates/fusenet/src/engine.rs:144`) is held from the first article to the end of the publish, through post-processing, and while paused (`scheduler.rs:475-511`, `scheduler.rs:683-707`). Rate limit and servers are fixed at `Engine::new`. Each submitted job holds an open journal, its parsed plan and a 4,096-slot event ring, so submitting a 500-job backlog would cost hundreds of MB and 500 file descriptors ([engine-survey §1.9](research/engine-survey.md)).

**Decision.**

- The server keeps its own queue and submits only the head. The engine's internal queue is never used.
- New engine primitive `JobHandle::suspend`: stop like a shutdown, keep the work dir, free the slot, end with `JobError::Interrupted`. Resubmitting the same bytes and options resumes. It reuses the shutdown path (`scheduler/ending.rs:165-171`).
- The dispatcher is the only caller of the engine. Its rule, as one pure function over the queue rows and the global state:

| Event | Dispatcher action |
| --- | --- |
| No active job | Submit the head: highest priority, then lowest position, not paused, and when globally paused only a `Force` job. |
| Head has a strictly higher priority than the active job, and the active job is still downloading | `suspend` the active job, submit the head. |
| Reorder within the same priority | Nothing. The new order applies at the next dispatch. SABnzbd does not interrupt either ([engine-survey §3.1](research/engine-survey.md), guess on SABnzbd). |
| User pauses the active job | `suspend` it, so it never blocks the queue (open question Q1). |
| Global pause | `pause()` the active job in place. It keeps the slot, and resume is instant. |
| `Force` job arrives under global pause | `suspend` the active job, submit the `Force` job. |
| Active job is in Verifying, Repairing or Extracting | Never preempt. A higher-priority head waits for the post-processing to end. |
| User deletes the active job | `cancel()`; the engine deletes the work dir. |

**Why.** Two queues would fight. Submit-just-in-time keeps idle memory flat however long the backlog is. `suspend` is the smallest engine change that lets a paused or outranked job stop blocking others.

**Proof.** Engine tests in `crates/fusenet/tests/control.rs`: suspend mid-download frees the slot within 1 s, and a resubmit refetches at most 256 segments; suspend while queued; suspend during post-processing takes effect at the next checkpoint. A pure test over the dispatch rule enumerates every row above. The journey `serve-queue-control` drives it through the SABnzbd API.

### HP2. Queue ownership and crash safety

**Decision.** Every step writes durable state before it reports success, and every startup step is safe to rerun.

| Step | Order |
| --- | --- |
| Add | Write `nzb/<content>.nzb` (temp, fsync, rename), then commit the row, then reply with the `nzo_id`. |
| First submit | Choose `folder`, commit `folder` and `phase = active`, then call `submit`. |
| Engine finishes | `wait()` returns. Commit `post_step = moving`, run the server steps, commit the outcome. |
| Retry | One transaction: insert the new row, delete the old one. |

What a crash at each point leaves, and what startup does:

| Crash point | State on disk | Startup |
| --- | --- | --- |
| Before the row commit | An NZB file with no row | Delete the orphan file. The client got no id, so it adds again. |
| Row committed, never submitted | Row `waiting` | Normal queue. |
| Mid-download | Row `active`, journal | Resubmit. Resumes, losing at most 1 s or 256 segments; more after a power loss, because the journal is not synced (`engine.rs:160-168`). |
| Mid post-processing | Row `active`, files intact | Resubmit. Verify, repair and unpack rerun from the files. |
| Mid publish | Row `active`, half-filled target | Resubmit. The engine continues into the target (`finish.rs:31-40`). |
| After publish, record lost | Row `active`, full folder | Resubmit returns `OutputExists`. Record `Completed` with that folder. |
| During server steps | Row with `post_step` | Redo idempotent steps. A script that started is not rerun; history says so. |

**Why.** The engine is already idempotent per job given the same bytes, output dir and name ([engine-survey §3.5](research/engine-survey.md)). The server only has to persist the bytes and the resolved options before the first submit, and never re-pick the folder.

**Proof.** `crates/fusenet-server/tests/crash.rs` runs the real `fusenet serve` against `fusenet-testserver`, waits for each observed state (downloading, verifying, extracting, completed but before history), sends SIGKILL, restarts, and asserts the job ends `Completed` with output matching `expected.sha256`. A second test adds 200 NZBs while killing the process at random times and asserts every acknowledged `nzo_id` is still there and the database passes `PRAGMA integrity_check`. No hooks in the code: the tests kill from outside at states they observe.

### HP3. Mapping job states onto SABnzbd statuses and JSON types

**Facts.** The *arr apps throw on any status outside 16 names, and one bad value fails the whole poll. `timeleft` must split on `:` into 3 or 4 integers. Strict decoders (Notifiarr's Go `,string` tags, exportarr, LunaSea's Dart casts, Homarr's zod, NZBHydra2's `parseInt`) each fail on a wrong JSON type ([sabnzbd-api §2.2, §2.3, §3](research/sabnzbd-api.md)).

**Decision.** A closed `SabStatus` enum whose serializer writes exactly SABnzbd's strings, one total function from a job to its list and status, and response structs separate from the domain types, with every number-looking field typed as `String` and built by named formatters.

| Server phase | Live stage | List | `status` | Notes |
| --- | --- | --- | --- | --- |
| Grabbing | | queue | `Grabbing` | `filename` is `Trying to fetch NZB from <url>`, `labels` gets `WAIT <n> sec` between tries, `priority` is a string (SABnzbd sends an int here; we do not copy that quirk, T3). |
| Waiting, not paused | | queue | `Queued` | |
| Waiting, paused | | queue | `Paused` | |
| Waiting or Active, under global pause | | queue | `Queued`, or `Paused` if paused itself | `Force` jobs show `Downloading` (T6). |
| Active | Submitted | queue | `Queued` | |
| Active | Downloading, first pass | queue | `Downloading` | |
| Active | Downloading after Verifying (recovery volumes) | queue | `Fetching` | The engine goes `Verifying` to `Downloading` (`scheduler/post.rs:166-186`). |
| Active | Verifying | history | `Verifying` | Post-processing jobs sit at the top of history and count in `ppslots`, as in SABnzbd. |
| Active | Repairing | history | `Repairing` | |
| Active | Extracting | history | `Extracting` | Includes the engine's publish. |
| Finished pending | `post_step = moving` | history | `Moving` | Deobfuscation. |
| Finished pending | `post_step = running` | history | `Running` | Script. |
| Finished | Completed | history | `Completed` | |
| Finished | Failed | history | `Failed` | |

- Queue header `status`: `Downloading` when a job downloads, `Paused` under global or disk pause, else `Idle`. No client reads it ([sabnzbd-api §2.2](research/sabnzbd-api.md)).
- Every emitted status is one of Sonarr's 16. A unit test asserts it for every `(phase, stage, paused, global_paused, priority)` combination.
- The fail message for a disk-full failure is exactly `Unpacking failed, write error or disk is full?`. Sonarr maps that text to Warning instead of Failed, so it does not blocklist a good release for a full disk ([sabnzbd-api §2.2](research/sabnzbd-api.md)). Other failures use the engine's `Display` text.

JSON types that clients validate (full tables in [sabnzbd-api §1.4 and T1 to T17](research/sabnzbd-api.md), measured on the fixtures):

| Where | Strings | Numbers | Booleans | Null or string |
| --- | --- | --- | --- | --- |
| Queue header | `version`, `pause_int`, `diskspace1`, `diskspace2`, `diskspacetotal1`, `diskspacetotal2`, `diskspace1_norm`, `diskspace2_norm`, `speedlimit`, `speedlimit_abs`, `have_warnings`, `quota`, `left_quota`, `cache_art`, `cache_size`, `kbpersec`, `speed`, `mbleft`, `mb`, `sizeleft`, `size`, `status`, `timeleft` | `noofslots_total`, `noofslots`, `start`, `limit`, `finish` | `paused`, `paused_all`, `have_quota` | `finishaction` |
| Queue slot | `nzo_id`, `unpackopts`, `priority`, `script`, `filename`, `password`, `cat` (`"None"` when unset), `mbleft`, `mb`, `size`, `sizeleft`, `percentage`, `mbmissing`, `status`, `timeleft`, `avg_age` | `index`, `time_added` | | `direct_unpack`; `labels` is a list of strings |
| History header | `total_size`, `month_size`, `week_size`, `day_size` (no `B` suffix), `version` | `ppslots`, `noofslots`, `last_history_update` | | |
| History slot | `name`, `nzb_name`, `category` (`"*"` for Default), `pp` (`""`, `R`, `U`, `D`), `script`, `report`, `status`, `nzo_id`, `storage`, `path`, `script_line`, `fail_message`, `url_info`, `md5sum`, `duplicate_key`, `size`, `action_line` | `completed`, `download_time`, `postproc_time`, `downloaded`, `bytes`, `time_added` | `archive`, `loaded`, `retry` | `url`, `completeness`, `meta`, `series`, `password`; `stage_log` is a list of `{name, actions}` |

Formatters, one module, each with its own unit tests: `mb2` (`"%.2f"` of MiB), `units` (`"608 K"`, 1024 based, one decimal from M up), `units_b` (`"300 KB"`), `timeleft` (`H:MM:SS`, then `D:HH:MM:SS` past 24 h; `"0:00:00"` when the job or the queue is paused or not downloading), `percent` (integer string), `avg_age` (`"5h"`, `"12m"`, `"1116d"`).

`noofslots` is the queue length, or the filtered count under `search` or `nzo_ids`. `noofslots_total` counts jobs that are not paused, plus `Force` jobs. `cat`, `status` and `priority` filters change neither (T2).

**Proof.** The SABnzbd conformance suite compares key sets and JSON types against the fixtures ([Testing strategy](#testing-strategy-and-the-conformance-harness)). The client contract tests encode each client's hard requirement (Sonarr's 16 names and `timeleft` split, Notifiarr's quoted fields, Homarr's number fields, NZBHydra2's integer `percentage`).

### HP4. Folder layout and the completed-download handoff

**Facts.** The *arr apps import from `history.slots[].storage`. They take any ancestor folder whose name equals the slot `name` as the output path, so the job folder must be named exactly the history `name` ([sabnzbd-api §2.2, H3](research/sabnzbd-api.md)). The engine publishes into `<output_dir>/<name>/`, refuses an occupied target (`SubmitError::OutputExists`), and never touches the folder after `Completed` ([engine-survey §1.10](research/engine-survey.md)).

**Decision.**

| Rule | Detail |
| --- | --- |
| Layout | `<complete_dir>/<category dir>/<folder>/`. An empty category `dir` means no subfolder. |
| Folder name | The job name, made safe as one path component. If the folder exists or another unfinished row claimed it, add `.1`, `.2` and so on. Chosen once at first submit, stored, passed as `JobOptions::name`, never chosen again. |
| History `name` | The folder name, so the arr's ancestor match always finds it. |
| `storage` | Absolute path of the folder for `Completed`. For `Failed`, the engine's work dir `<work_dir>/<content hex>`, where the files are; SABnzbd also reports an incomplete path for failures. |
| `misc.complete_dir` | Always absolute, so the arrs never need the `fullstatus` fallback. `fullstatus.completedir` exists anyway. |
| Category `dir` | Never null, never ending in `*` (a null crashes the arrs' `.TrimEnd`). |
| When history says `Completed` | Only after `wait()` returned `Ok` and the server steps (`Moving`, `Running`) finished. |
| Deobfuscation | When the largest file's stem looks random (a long hex or base32 run, no spaces or dots), rename it and same-stem siblings to the folder name. A pure planner over `JobReport.files`, then renames. Skipped when PAR2 already restored names. |
| `del_files=1` on a history row | Completed: remove the folder if it is inside `complete_dir`. Failed: `Engine::discard(content)` unless another unfinished row has the same content. |

**Why.** The engine already guarantees the folder is complete and stable from the moment `wait()` returns. The server adds the naming rule and holds `Completed` back until its own steps end.

**Proof.** Journey `serve-history-handoff`: add `dod3-obfuscated-rar` under category `tv`, poll history to `Completed`, assert `storage` ends in `/tv/<name>`, the name equals the slot `name`, the files match `expected.sha256`, and no poll ever showed `Completed` while the folder was still changing. A unit test covers folder numbering.

### HP5. Stable ids

**Decision.**

- `nzo_id` is `SABnzbd_nzo_` plus 8 random characters from `[a-z0-9]`, unique by a database constraint. It survives restarts and stays the same from queue to history ([sabnzbd-api §1.7, H4](research/sabnzbd-api.md)).
- Retry issues a new `nzo_id` and replaces the old row, as SABnzbd does. The arrs never call retry; LunaSea reads the new id from the reply.
- `JobId` (SHA-256 of the decompressed NZB, `crates/fusenet/src/ids.rs:7-21`) is the `content` column. It names the stored NZB file and the work dir, detects duplicates ([HP14](#hp14-duplicate-handling)), and links an upload to the release it was grabbed as ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)).
- Two rows with the same content never run at once: the dispatcher skips a head whose content is active. The engine would refuse it anyway (`AlreadyRunning`).

**Why.** A content hash cannot be SABnzbd's id: two adds of the same file must get two ids. A random id with the expected prefix passes any client pattern match. None was found, so the prefix is kept for safety (open question Q7).

**Proof.** Unit test of the id format against the fixture regex. The crash suite asserts ids survive restarts. A conformance scenario retries a failed job and checks the old id is gone and the new one is in history.

### HP6. The `/api` path collision

**Decision.** The [URL dispatch](#url-dispatch) table and its `/api` rule. The aggregate Newznab feed lives at `/newznab/api`, and bare `/api?t=` is an alias, so a user who points Sonarr's Newznab indexer at fusenet's root still works.

**Why.** `mode` and `t` never appear together in any client's requests, so the split is unambiguous ([prowlarr-api §8, problem 1](research/prowlarr-api.md)).

**Proof.** `crates/fusenet-server/tests/routes.rs` pins every row of the table, with and without `url_base`, and replays every fixture's request path to check that it reaches the SABnzbd handler.

### HP7. Grab links that last days without leaking keys

**Facts.** Sonarr can grab hours or days after a search (delay profiles, pending releases). Prowlarr answers usenet grabs with a 301 to the upstream URL, which carries the indexer's API key, so the key reaches every app ([prowlarr-api §2.3](research/prowlarr-api.md)).

**Decision.**

- Every release served in a feed or a search is upserted into `release`, keyed `(indexer_id, guid)`, with the upstream URL.
- The link written into RSS is `{base}/{indexer_id}/download?link=<token>&file=<title>`. The token is `base64url(release_id: u64 || issued: u32 || mac)`, where `mac` is the first 16 bytes of HMAC-SHA256 over `"fusenet-dl-1" || release_id || issued` with `meta.link_secret`. That is 38 characters. `hmac` and `sha2` are already workspace dependencies.
- The token is the capability: the link carries no API key. A valid MAC, a live release row and `issued` under 30 days old are required. The MAC is compared in constant time.
- fusenet proxies the bytes: it fetches with the indexer's key, validates with `fusenet-nzb`, records a `grab` row with the content hash of the bytes it serves, and answers `200 application/x-nzb` with `Content-Disposition`.
- A per-indexer `download = "redirect"` option answers 301 like Prowlarr, for users who want fusenet out of the byte path. The UI warns that it exposes the indexer key.
- When an upload's content matches a recent `grab.content`, the job gets `release_id`. No NZB byte cache is needed.

| Condition | HTTP | Body |
| --- | --- | --- |
| Bad MAC | 404 | Newznab error `300 No such item` |
| Release pruned or token over 30 days | 410 | Newznab error `300 No such item` |
| Indexer disabled | 410 | Newznab error |
| Grab limit or backoff | 429 + `Retry-After` | Newznab error `Request limit reached` |
| Upstream error code 100 to 199 | 403 | Newznab error from upstream |
| Upstream limit text or 429 | 429 + `Retry-After` | Newznab error |
| Upstream not an NZB | 422 | Newznab error `900` |
| Other upstream failure | 502 | Newznab error `900` |

**Why.** A signed id is short, stateless to verify, and survives restarts. The row lookup lets the key stay server-side. Rotating `link_secret` (a System button) revokes every outstanding link at once. Matching the upload by content hash ties Sonarr's grab to the job with no state in the link.

**Proof.** Unit tests for the token (round trip, every flipped bit rejected, expiry). Journey `serve-newznab-grab`: fetch a feed from the fake indexer through `/{id}/api`, check no response body contains the fake indexer's key, download through the link, upload the bytes with `addfile`, and check the history row names the release.

### HP8. Auth and key levels

**Decision.**

| Credential | Accepted as | Grants |
| --- | --- | --- |
| Full API key | `apikey=` (query, form or multipart), `X-Api-Key` header, `Authorization: Bearer` | Everything on both APIs, feeds, `/metrics` |
| `prowlarr_api_key` (optional) | Same | Same; exists so an imported Prowlarr key keeps working |
| NZB key | `apikey=` | SABnzbd level 1 only: `addfile`, `addurl`, `addlocalfile`, `version`, `auth` |
| Download token | `link=` on `/{id}/download` | That one release |
| UI session | Cookie `fusenet_session`, `HttpOnly; SameSite=Strict; Path=<base>`, `Secure` over HTTPS | UI routes and `/native/v1` |
| None | | `mode=version`, `mode=auth`, `/ping`, static assets, `/login` |

Failure answers, per surface:

| Surface | Missing key | Wrong key or too low a level |
| --- | --- | --- |
| SABnzbd API | 403, `text/html;charset=utf-8`, body `API Key Required` | 403, same type, body `API Key Incorrect` |
| `/api/v1` | 401, empty body | 401 |
| Newznab feeds | 401, `<error code="100" description="Incorrect user credentials"/>` | same |
| UI | 303 to `/login` | |

- SABnzbd's 403 plain text is mirrored exactly. A 200 JSON error would give the arrs a nicer message, but Homarr's test would then pass with a wrong key ([sabnzbd-api H6](research/sabnzbd-api.md); open question Q5).
- `ma_username` and `ma_password` are ignored, as SABnzbd 4.5 ignores them.
- No hostname whitelist on the API: it is SABnzbd's top Docker support issue, and the key already covers the threat ([sabnzbd-api open question 4](research/sabnzbd-api.md)). Cookie sessions do check `Host` against `allowed_hosts` when it is set, against DNS rebinding.
- Keys are compared in constant time.
- With no UI password set, the UI and the full key work only from loopback and private addresses, and a banner asks for a password, as SABnzbd's `inet_exposure` does ([web-stack A5](research/web-stack-and-features.md)).

**Proof.** The fixtures `err_missing_key_queue`, `err_wrong_key_queue`, `err_nzbkey_on_queue`, `auth_*` and `version_*` in the conformance suite, and a unit test over the `(mode, credential)` grid.

### HP9. Caps re-serving

**Decision.** Fetch each indexer's caps on add, on edit and every 24 hours, and store them raw and parsed in `indexer_state`. The per-indexer feed re-emits them with `<server title="fusenet"/>`, keeping the upstream limits (100 and 100 when absent), every `searching` element with its `available`, `supportedParams` and `searchEngine`, `audio-search` duplicated from `music-search`, and the categories, including site categories numbered 100000 and up. The aggregate emits the union of the enabled indexers' params and standard categories, with `limits max="100" default="100"`.

**Why.** Sonarr caches caps for 7 days and chooses request shapes from them: `searchEngine`, aggregate id search, page size ([prowlarr-api §2.4](research/prowlarr-api.md)). Re-emitting the upstream's truth keeps Sonarr sending each indexer what it supports.

**Proof.** A caps round trip test (upstream caps from the fake indexer, re-emitted, read back, equal). A test of Sonarr's indexer-test rule: `search` supports `q`, or `tv-search` supports one of `q`, `tvdbid`, `rid` and both `season` and `ep`. A test that an id-less RSS query returns at least one item, or Sonarr's **Test** fails with "No results in configured categories".

### HP10. Aggregate paging and dedup

**Decision.** For `/newznab/api` and `/api?t=`:

1. Fan out per enabled indexer, sending only the ids each indexer's caps support. With no `q` and no supported id, skip that indexer: id-less `tvsearch` returns garbage and burns a query.
2. Merge, then fold duplicates across different indexers by NZBHydra2's rule: same normalized title, poster or group equal when both are known, posted within 2 hours, size within 1 %. Keep the copy from the indexer with the best priority, then the newest.
3. Sort by `usenetdate`, falling back to `pubDate`, newest first.
4. Cache the merged list for 10 minutes under the request minus `offset` and `limit`. Serve slices with `<newznab:response offset total>`.
5. When a slice runs past what was fetched, fetch the next upstream page only from indexers whose last page was full.

The per-indexer feeds keep Prowlarr's behaviour: upstream order, dedup by exact `guid` only, `limit` and `offset` passed through.

**Why.** Sonarr pages by `offset` until a short page and detects RSS gaps by date, so the aggregate must be date-ordered and stable across pages ([prowlarr-api §8, problem 4](research/prowlarr-api.md)). Exact-guid dedup never matches across indexers, and Hydra's fuzzy rule does ([prowlarr-api §7](research/prowlarr-api.md)).

**Proof.** Pure tests of dedup and ranking on built release lists. A paging test against three fake indexers (one slow, one short): pages 1 to 3 have no repeats and no gaps, and the third fetches only from indexers whose page was full.

### HP11. Indexer rate limits and backoff

**Decision.**

- **Limits.** Per indexer, optional `query_limit` and `grab_limit` per hour or day, counted from `indexer_event` over a rolling window with an in-memory mirror. `<newznab:apilimits>` updates the counts when an indexer sends it. A refused request gets `429`, `Retry-After` from the oldest event in the window, and Newznab error text `Request limit reached`, which Sonarr and Prowlarr match ([prowlarr-api §2.2, §2.6](research/prowlarr-api.md)).
- **Shared response cache.** 5 minutes, keyed by the upstream URL without `apikey`, so several apps' identical RSS syncs and retries cost one upstream hit. Per-indexer endpoints otherwise cost each app about 192 hits a day per indexer.
- **Classifier.** One function maps an upstream response to ok, auth, limit, unavailable or malformed. It drives both search and grab.
- **Backoff.** Unavailable and malformed escalate 5, 15, 30, 60 and 180 minutes, then stay at 180, and reset on success or a manual test. Limit disables until `Retry-After` or the apilimits reset. Auth disables until the indexer is edited or tested, with a health message.
- **Timeouts.** Connect 10 s. Query 15 s by default (`timeout` per indexer). Grab 30 s. Searches run concurrently; the UI streams per-indexer results; `/api/v1/search` waits for all or their timeouts, as Prowlarr does.

**Why.** Small daily caps are common and exceeding them gets some accounts banned ([web-stack B2](research/web-stack-and-features.md)). 429 with `Retry-After` is what makes Sonarr back off cleanly.

**Proof.** The fake indexer's limit, 429, error-XML, slow and malformed modes, each in a journey or an end-to-end test asserting the status, the header, the backoff state and the health message.

### HP12. SSRF and untrusted payloads

**Decision.** Every outbound request goes through one reqwest client built in `outbound.rs`.

| Rule | Applies to |
| --- | --- |
| `http` and `https` only | all |
| Resolve, check every address, then connect to the checked address (reqwest's `dns_resolver` hook), so a second DNS answer cannot swap it | all |
| Refuse link-local (covers cloud metadata at 169.254.0.0/16), multicast and unspecified addresses | all |
| Also refuse loopback, RFC 1918 and ULA unless the host is in `addurl_allowed_hosts` | `addurl` made with the NZB key |
| Re-check every redirect hop, at most 5 | all |
| Body caps: NZB 100 MiB after decompression, RSS 16 MiB, caps 1 MiB; decompression stops at the cap | all |
| Redact `apikey=` and `X-Api-Key` from every logged URL and error | all |

Inbound payloads: uploads are capped the same way and gunzipped with a cap. quick-xml does not expand external entities or DTDs, so XXE cannot happen. NZB file names are made safe by the engine. `addlocalfile` accepts only paths that canonicalize under `local_roots`, and is refused when `local_roots` is empty.

**Why.** `addurl` is open to anyone with the NZB key, and indexer and app URLs are fetched with full-key authority ([web-stack A5](research/web-stack-and-features.md)). Full-key callers keep loopback and LAN access, because NZBHydra2 and LAN indexers live there.

**Proof.** Tests against real local listeners: a redirect from a public-looking host to 169.254.169.254 is refused; a name that resolves to 127.0.0.1 is refused for the NZB key and allowed for the full key; a 1 GiB gzip bomb stops at the cap; a log line from a failed indexer call contains no key.

### HP13. One category list

**Decision.** One `[[category]]` table in `config.toml`, with `*` always present and first. It feeds:

| Consumer | Use |
| --- | --- |
| `get_cats`, `get_config` sections `categories` and `misc` | SABnzbd's view ([sabnzbd-api §1.5](research/sabnzbd-api.md)) |
| Add | `cat` picks the category: its `dir`, `pp`, `priority`, `script`. An unknown `cat` falls back to `*` (T13). An NZB `<meta type="category">` that names a category picks it when no `cat` is given. |
| Search filter | A category's `newznab` list becomes the `cat=` sent to indexers. |
| Grab default | The release's Newznab number picks the category whose list holds it exactly, else the one holding its thousand (5040 to 5000), else `*`. The user can change it per grab. |
| Connect app | Creates `tv`, `movies`, `music` or `books` with the default Newznab lists (5000, 2000, 3000, 7000) when missing. |

**Why.** This is the product's point: no mapping between a search tool's categories and a downloader's. The arrs still filter their queue and history by category name, so the category stays ([web-stack B1](research/web-stack-and-features.md)).

**Proof.** Unit tests of the grab default. Conformance fixtures `get_cats`, `get_config_categories`, `addfile_badcat`.

### HP14. Duplicate handling

**Decision.** Implement `no_dupes` with SABnzbd 4.5.4's observed actions ([sabnzbd-api §1.7, H8](research/sabnzbd-api.md)). A duplicate is the same content, or the same name case-insensitively, as a queued job or a completed history job. Default `off`.

| Policy | Duplicate of a queued job | Duplicate of a completed job |
| --- | --- | --- |
| off | Added normally | Added normally |
| discard | Added paused, label `ALTERNATIVE` | `{"status":false,"nzo_ids":[]}` (the arrs read this as rejected) |
| pause | Added paused, label `ALTERNATIVE` | Added paused, label `DUPLICATE` |
| fail | Added paused, label `ALTERNATIVE` | Id returned, row goes straight to history `Failed`, message `Duplicate NZB` |
| tag | Added, label `DUPLICATE` | Added, label `DUPLICATE` |

The Search page marks results already in the queue or history, which helps a person more than blocking.

**Proof.** Fixtures `addfile_dup_*`, `queue_dups`, `history_dups_after`, and `dup_set_*`.

### HP15. Config authority and live apply

**Decision.** `config.toml` is the authority ([web-stack A3](research/web-stack-and-features.md)). A change is validated in full, then swapped in, then applied per section. On any error the old settings stay.

| Section | Applies |
| --- | --- |
| `rate_limit`, speed limit from the API | At once: `Engine::set_rate_limit` |
| `[[server]]` | For the next job: `Engine::set_servers` |
| `[[category]]`, `[downloads]` | For the next add or dispatch |
| `[[indexer]]` | At once: the indexer set is rebuilt; caps fetched for new or changed ones |
| `[[app]]` | Sync runs |
| `[web] listen`, TLS, `url_base`, `data_dir` | After a restart; the UI says so |
| `work_dir`, `dictionary_cap` | After a restart (the engine fixes them at `new`) |

App sync converges: it diffs desired against remote state and changes only what differs, so running it twice changes nothing.

**Proof.** A test edits a commented file through the settings path and checks comments and order survive. A test changes the file behind the server's back and checks the next write is refused until reload.

### HP16. Memory bounds per request

**Decision.** Every request has a ceiling, and nothing grows with the queue length except rows in SQLite.

| Path | Bound |
| --- | --- |
| Upload | 100 MiB after decompression; at most 2 NZB parses at once (a semaphore) |
| Queue page | Built from rows plus the live snapshot. No parsed NZBs kept for waiting jobs |
| `get_files` on a waiting job | Parses on demand, one at a time |
| History | SQL paging. `limit=0` or a larger limit returns at most 1,000 rows (open question Q29) |
| Search fan-out | One upstream page (100 items) per indexer at a time |
| Aggregate cache | 8 MiB total, least recently used, by bytes |
| UI search sets | 10 minutes, 4 MiB total |
| SSE client | The latest snapshot only; a slow client skips to the newest |
| Outbound bodies | The caps in [HP12](#hp12-ssrf-and-untrusted-payloads) |
| Engine | Only the active job is submitted ([HP1](#hp1-a-one-job-engine-under-a-live-queue)) |

**Proof.** The footprint tests in [Performance and footprint budgets](#performance-and-footprint-budgets): idle RSS, RSS with 1,000 waiting jobs, RSS during a 1,000-row search.

### HP17. Disk space

**Decision.** A watchdog checks free space on the work and complete disks every 5 seconds (`fs4` is already a workspace dependency). Below `download_free`, it pauses the active job and the queue and raises a warning. It resumes when space is back above the threshold plus 10 %. A `SubmitError::DiskFull` pauses the queue instead of failing the job. A `JobError::DiskFull` is retried when space returns, up to 3 times, then fails with SABnzbd's disk message ([engine-survey §3.9](research/engine-survey.md)).

**Proof.** An end-to-end test on a small loop-mounted or tmpfs disk is not possible without root, so the threshold is the lever: set `download_free` above the disk's free space, assert the queue pauses with the warning, lower it, assert it resumes.

### HP18. Live UI without per-client cost

**Decision.** One broadcaster task samples the engine's `watch::Receiver<Progress>` and store changes, builds at most one snapshot per second, and sends it on a `tokio::sync::broadcast`. Each SSE stream sends the full snapshot first, then deltas. Progress goes as small JSON applied by about 100 lines of hand-written script; structural changes (row added, removed, moved) go as HTML fragments that htmx swaps. A lagging client gets the latest snapshot ([web-stack A4](research/web-stack-and-features.md)).

**Proof.** The UI gate spike S6, and a test with 50 SSE clients asserting server CPU stays inside the idle budget.

### HP19. Proving compatibility without the real apps

**Decision.** Three layers, none of them mocks: the recorded SABnzbd responses replayed against the real server, client contract tests that encode each client's parsing rules from source reading, and real Sonarr and Radarr containers in nightly CI once the operator approves Docker ([web-stack A7](research/web-stack-and-features.md); open question Q19).

**Proof.** The suites in [Testing strategy](#testing-strategy-and-the-conformance-harness).

## Compatibility matrices

Condensed. The full endpoint-by-client tables with sources are [sabnzbd-api §2.1](research/sabnzbd-api.md) and [prowlarr-api §3.4](research/prowlarr-api.md).

### SABnzbd API tiers

| Tier | Clients | Modes and actions | Conformance |
| --- | --- | --- | --- |
| 1 | Sonarr, Radarr, Lidarr, Readarr, Prowlarr, NZBHydra2 | `version`; `get_config` with `section` and `keyword`; `get_cats`; `fullstatus` (and `status` with no name); `addfile` (parts `name` and `nzbfile`); `addurl` (query or form body); `queue` with `start`, `limit`, `search`, `cat`, `category`, `nzo_ids`, `status`, `priority`; `queue` `delete`, `pause`, `resume`, `priority`; `history` with `start`, `limit`, `search`, `category`, `failed_only`, `nzo_ids`, `archive`, `last_history_update`; `history` `delete` with `del_files` and `archive`; global `pause` and `resume`; the 403 auth surface | Fixture replay plus the arr and NZBHydra2 contract tests. Blocks M3 |
| 2 | Home Assistant, Homepage, Homarr, Organizr, Dashy, Heimdall, LunaSea, nzb360 (manual), Notifiarr, exportarr, sabnzbd_exporter, plus Mylar3, LazyLibrarian, Medusa, SickChill, Headphones | `auth`; `translate`; `warnings`; `server_stats`; `config` `speedlimit` and `set_pause`; `switch`; `change_cat`, `change_script`, `change_opts`; `queue` `rename`, `sort`, `purge`, `change_complete_action`; `retry`, `retry_all`; `get_files`; `get_scripts`; `history` `mark_as_completed`; `addlocalfile`; `set_config` and `del_config` for categories and a few `misc` keys | Fixture replay plus each client's contract test. Blocks M8 |
| 3 | No surveyed client | Everything else (`rss_now`, orphans, `browse`, `showlog`, `test_*`, `eval_sort`, `restart`, `move_nzf_bulk`, `delete_nzf`, `gc_stats`) answers `{"status":false,"error":"not implemented"}`, as 4.5.4 does for an unknown mode. `output=xml` is deferred (open question Q8) | The `err_unknown_mode` shape |

Hard requirements per client, beyond the mode list:

| Client | Requirement that breaks it if missed | Source |
| --- | --- | --- |
| Sonarr, Radarr, Lidarr, Readarr | Status in the 16 names; `timeleft` splits into 3 or 4 ints; `priority` never null; category exists with a non-null `dir` not ending in `*`; no active sorter for the category; `history_retention_option: "all"`; `nzo_ids[0]` present on add; history `storage` folder named like the slot `name` | [sabnzbd-api §2.2](research/sabnzbd-api.md) |
| Prowlarr | Every mapped category exists; `addurl` with an empty POST body | §2.2 |
| NZBHydra2 | `queue.paused` not null; `percentage` an integer string; `timeleft` in `H:MM:SS` (it breaks on the day form, as with real SABnzbd) | §2.3 |
| Home Assistant | `application/json` on every reply; `queue.version` present; `have_warnings` a string | §2.3 |
| Homepage | `/api/` with a trailing slash; top-level `queue`; `speed` as `"<num> <unit>"` | §2.3 |
| Homarr | A wrong key must be non-2xx; `index` a number; `mb` and `percentage` strings; history time and byte fields numbers | §2.3 |
| Notifiarr, exportarr | Number-looking queue fields quoted; `server_stats` with `total` and `servers.<name>.total` | §2.3 |
| LunaSea | Every listed string field a string; `switch` returns `{"result":{"position":n}}` | §2.3 |
| Mylar3 | `addurl` in the form body; `version` without a key; `get_config&section=misc&keyword=api_key`; `version` at least 3.2.0 for `nzo_ids` polling | §2.3 |
| CouchPotato, Mylar3 | `version` is a numeric dotted string (T17) | §3 |

`mode=version` returns `"4.5.0"` (open question Q4), with fusenet's own version in an extra `fusenet_version` field and in the UI.

### Prowlarr API tiers

| Tier | Clients | Endpoints | Conformance |
| --- | --- | --- | --- |
| 1 | Sonarr, Radarr, Lidarr, Readarr (as Newznab clients), plus anything that takes a Newznab URL | `GET /{id}/api` with `t=caps`, `search`, `tvsearch`, `movie`, `music`, `book`, and the alias `/api/v1/indexer/{id}/newznab`; `GET /{id}/download` and its alias; the aggregate `/newznab/api` and `/api?t=` | Newznab shape tests, Sonarr's parsing rules as contract tests, fake-indexer journeys. Blocks M5 and M6 |
| 2 | Homepage, Homarr, Heimdall, Organizr, Notifiarr (status only), nzb360 (manual) | `GET /api`, `GET /ping`, `GET /api/v1/system/status`, `GET /api/v1/indexer`, `GET /api/v1/indexer/categories`, `GET /api/v1/indexerstatus`, `GET /api/v1/indexerstats`, `GET /api/v1/search`, `POST /api/v1/search`, `POST /api/v1/search/bulk`, `POST /api/v1/indexer/testall`, `GET /api/v1/health`, `GET /api/v1/history`, `GET /api/v1/tag` | Shape tests against field lists taken from Prowlarr's OpenAPI, plus per-client contract tests. Blocks M8 |
| 3 (out of scope) | Prowlarr's own UI, Buildarr, Terraform providers | Provider CRUD and schemas, applications, app profiles, download clients, proxies, notifications, backups, commands, config, logs, update, SignalR | 404. Notifiarr's backup check gets 404 and reports backups unsupported (open question Q27) |

Tier 2 shapes:

| Endpoint | Fields fusenet fills from its own data | Fields given neutral defaults |
| --- | --- | --- |
| `system/status` | `appName` (`"fusenet"`), `version` (fusenet's), `startTime`, `urlBase`, `isLinux`, `isDocker`, `osName` | `isNetCore: false`, `databaseType: "sqLite"`, `authentication`, `branch: "main"`, and the rest typed as in the OpenAPI |
| `indexer` | `id`, `name`, `enable`, `indexerUrls` (array of strings), `protocol: "usenet"`, `privacy: "private"`, `priority`, `capabilities`, `supportsRss`, `supportsSearch`, `added` | `fields: []`, `tags: []`, `implementation: "Newznab"`, `configContract: "NewznabSettings"` |
| `indexerstatus` | Only failing indexers: `indexerId`, `disabledTill`, `mostRecentFailure`, `initialFailure` | |
| `indexerstats` | Per indexer and per user agent from `indexer_event` and `grab` | `hosts` from the request host |
| `search` GET | `ReleaseResource` per result, with `downloadUrl` rewritten to our proxy link | `seeders`, `leechers`, `magnetUrl`, `infoHash` null |
| `search` POST | Grabs `{guid, indexerId}` from the `release` table. 404 when unknown, 409 when the grab fails | `downloadClientId` ignored |

## Engine API changes

Phase 1 is small additions, each with a test in `crates/fusenet/tests/control.rs` or beside the code. Phase 2 is the overlap of post-processing with the next download.

### Phase 1

```rust
// crates/fusenet/src/job.rs
impl JobHandle {
    /// Stops the job like a shutdown: keeps the work dir, frees the engine for the next job,
    /// and ends `wait` with `JobError::Interrupted`. Submitting the same NZB with the same
    /// options resumes it. During post-processing it takes effect at the next checkpoint.
    pub async fn suspend(&self);

    /// A snapshot of every file, or `None` once the job has ended. Pull model: the hot path
    /// publishes nothing new.
    pub async fn files(&self) -> Option<Vec<FileStatus>>;
}

pub struct FileStatus {
    pub file: FileIndex,
    pub name: String,
    pub kind: FileKind,
    pub bytes: u64,
    pub bytes_done: u64,
    pub segments: u32,
    pub segments_done: u32,
    pub segments_missing: u32,
    pub stage: FileStage,
}
pub enum FileStage { Skipped, Queued, Downloading, Done, Missing }

// crates/fusenet/src/engine.rs
impl Engine {
    /// Applies at once to the running job and to later ones. `None` lifts the limit.
    pub fn set_rate_limit(&self, limit: Option<ByteRate>);
    pub fn rate_limit(&self) -> Option<ByteRate>;

    /// Replaces the servers for every job that starts downloading after the call. The running
    /// job keeps the servers it started with.
    pub fn set_servers(&self, servers: Vec<ServerConfig>) -> Result<(), ConfigError>;

    /// Ids of job directories in the work dir that no running job owns.
    pub fn leftovers(&self) -> Vec<JobId>;

    /// Deletes a leftover job directory with the engine's own removal protocol.
    pub async fn discard(&self, job: JobId) -> Result<(), DiscardError>;
}

#[derive(Debug, thiserror::Error)]
pub enum DiscardError {
    #[error("job {0} is running")] Running(JobId),
    #[error("{} is in use", path.display())] InUse { path: PathBuf },
    #[error("cannot delete {}: {source}", path.display())] Io { path: PathBuf, source: io::Error },
}

/// Connects and logs in to one server that need not be configured yet.
pub async fn check_server(server: &ServerConfig, tuning: &Tuning) -> ServerCheck;

// crates/fusenet/src/error.rs
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FailureKind {
    Incomplete, Damaged, Unrepairable, RepairFailed, ExtractFailed, PasswordRequired,
    WrongPassword, UnsupportedArchive, ServerFailure, DiskFull, Io, Cancelled, Interrupted, Internal,
}
impl FailureKind { pub fn as_str(self) -> &'static str; } // "incomplete", "damaged", ...
impl JobError {
    pub fn kind(&self) -> FailureKind;
    /// Whether running the same job again can succeed without the user changing anything.
    pub fn is_transient(&self) -> bool;
}

// crates/fusenet/src/events.rs
pub struct Progress {
    // existing fields unchanged
    /// Body bytes fetched from each server so far, indexed by the job's server position.
    pub server_bytes: Arc<[u64]>,
}

// crates/fusenet/src/options.rs
pub struct JobOptions {
    // `password: Option<String>` becomes:
    /// Tried in order, before the NZB's password metas and `{{password}}` in its name.
    pub passwords: Vec<String>,
    // other fields unchanged
}
```

| Change | Why the server needs it | Where it lands | Test |
| --- | --- | --- | --- |
| `suspend` | Per-job pause and preemption without stalling the queue ([HP1](#hp1-a-one-job-engine-under-a-live-queue)) | `messages.rs` gains `Control::Suspend`; the scheduler ends with `Stop::Interrupted` | Suspend while queued, downloading, verifying; resubmit resumes; slot freed |
| `set_rate_limit` | SABnzbd `config&name=speedlimit`, schedules | `Inner.rate_limit` becomes a `watch`; one more `select!` arm in `Scheduler::pump` rebuilds the token bucket (`scheduler.rs:435`, `limiter.rs:25`) | Limit changes mid-job, measured rate follows within 2 s |
| `set_servers` | Server edits, enable and disable, quotas | `Inner.servers` behind a lock, read at `begin` after the slot is won | Job N keeps old servers; job N+1 uses new ones |
| `kind`, `is_transient` | History `fail_kind`, auto-retry, CLI exit mapping | Moves the mapping out of `crates/fusenet-cli/src/exit.rs:67-88`; the CLI calls `kind()` in the same change | Every variant maps; CLI messages catalog unchanged |
| `Progress::server_bytes` | `server_stats` and history totals, including failed jobs, whose `JobReport` is lost | Scheduler tally | Bytes per server sum to `bytes_done` |
| `files` | SABnzbd `get_files`, the UI's expanded row | Scheduler answers a `Control` with a snapshot | Snapshot during download matches the plan |
| `passwords` | Password list, retry with a password, `name / password` | `names.rs:155-174` tries the list first | First wrong, second right: unpacks |
| `check_server` | **Test server** before saving | Shares `check_servers`' code | Good, bad login, refused |
| `leftovers`, `discard` | Orphans on startup, `del_files` on failed jobs | Uses the `*.removing` protocol (`workdir.rs:191-221`) | Refuses a running job; removes a failed job's dir |

Not in phase 1: a server `name` in the engine. The server maps `server_bytes` positions to names through the server list it submitted the job with, which `set_servers` cannot change for a running job (open question Q10).

### Phase 2: post-processing overlaps the next download

SABnzbd downloads job N+1 while it repairs and unpacks job N. Freeing the slot when the download ends breaks two invariants: job N's connections stay open until post-processing ends, and post-processing may need recovery volumes, which need connections while job N+1 holds the slot ([engine-survey §3.15](research/engine-survey.md)).

```rust
/// Replaces the `turn` semaphore. One holder downloads; waiters are ordered by class, then FIFO.
pub(crate) struct DownloadGate { state: Mutex<GateState>, changed: Notify }
struct GateState {
    holder: Option<(JobId, mpsc::Sender<Inbound>)>,
    waiters: VecDeque<(JobId, Class, oneshot::Sender<GatePermit>)>,
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Class { Recovery, Fresh } // recovery fetches go first

/// One job post-processes at a time.
pub(crate) struct PostGate(Semaphore);
```

Flow: download done, close connections, release `DownloadGate`, take `PostGate`, post-process. A job that needs recovery volumes waits as `Class::Recovery`; the gate tells the holder to yield (pause, close connections, keep writers), lends the slot, and gives it back. Entry criterion: a TLA+ model of the gate checked with the **statechart** skill, showing no deadlock and no starvation of a recovery fetch. The server side changes only in [HP1's](#hp1-a-one-job-engine-under-a-live-queue) table: the dispatcher may submit the next job while the previous one post-processes.

## Security model

| Asset | Threat | Control | Test |
| --- | --- | --- | --- |
| Full API key | Leaks through links, logs, responses | Download links carry tokens, not keys; logs redact; `fullstatus.apikey` and `get_config` key fields only for the full key, as SABnzbd does (T16) | Grep every response and log of the e2e suite for the key |
| Indexer keys | Reach apps through redirects | Proxy by default; redirect mode is opt-in with a warning | [HP7](#hp7-grab-links-that-last-days-without-leaking-keys) journey |
| UI | Password guessing | PBKDF2-HMAC-SHA256, 600,000 iterations, random salt (`pbkdf2` and `sha2` already in the workspace); one failed login costs a fixed delay | Unit |
| UI | CSRF | `SameSite=Strict`; state changes need POST and either `HX-Request` or a per-session token, and an `Origin` or `Referer` matching the host. Key-authenticated API calls carry no cookie and are exempt | e2e with a cross-origin form |
| UI | DNS rebinding | `allowed_hosts` checked for cookie sessions and for unauthenticated local access | e2e with a foreign `Host` |
| UI | Spoofed `X-Forwarded-For` defeating local bypass | Forwarded headers count only from `trusted_proxies` | e2e |
| Server | SSRF through `addurl`, indexer and app URLs | [HP12](#hp12-ssrf-and-untrusted-payloads) | [HP12](#hp12-ssrf-and-untrusted-payloads) |
| Server | Gzip bombs, huge NZBs, hostile XML | Caps, quick-xml without DTDs | [HP12](#hp12-ssrf-and-untrusted-payloads) |
| Filesystem | Path traversal through names or `addlocalfile` | Engine name sanitizing; `local_roots` | e2e with `../` names |
| Secrets at rest | Readable config or DB | Files created 0600; the existing world-readable warning kept; secrets by `_env` and `_file` too | Unit |
| Process | Privilege | Never needs root; Docker runs as a numeric user; the systemd unit uses `ProtectSystem=strict`, `NoNewPrivileges` | Packaging smoke test |

TLS: terminate at a reverse proxy by default. Built-in HTTPS from cert and key files comes at M10, because rustls is already linked (open question Q22).

## Testing strategy and the conformance harness

The operator's rule holds everywhere: unit tests or real end-to-end tests, no mocks. Every server in a test is a real process on a real socket.

| Layer | What runs | Proves |
| --- | --- | --- |
| Unit | Pure functions: status mapping, formatters, dispatch rule, folder naming, deobfuscation planner, dedup and ranking, caps writer and reader, token sign and verify, SSRF address classes, settings edit, grab-default category | Behaviour a client observes, through the function that decides it |
| Engine | `crates/fusenet/tests/control.rs` against `fusenet-testserver` | Phase 1 primitives |
| Server end-to-end | `fusenet serve` as a child process, `fusenet-testserver` for NNTP, the fake Newznab indexer, a reqwest client in the test | Flows, crash recovery, limits, SSRF |
| SABnzbd conformance | The fixture replay below | Wire shapes for Tier 1 and Tier 2 |
| Client contract tests | One test file per client family, encoding its parsing rules from the research, run against real responses of the running server | Each client's hard requirements |
| Prowlarr shapes | Responses checked against `tests/shapes/prowlarr-v1.toml`: endpoint, field name, JSON type, written by hand from Prowlarr's `openapi.json` at `a5cc0a70c556` (facts, no copied text) | Tier 2 shapes |
| verify journeys | The project `verify` skill drives the real binary with curl and jq | What a user does, with evidence |
| Real apps (later) | Sonarr and Radarr containers, nightly, pinned versions | "Works unchanged" (needs approval, Q19) |

### SABnzbd fixture replay

```mermaid
flowchart LR
  F["fixtures/sabnzbd-api/NAME.request.txt"] --> P[Parse curl line: method, path, query, form, file part]
  P --> S["Scenario setup for NAME (adds, pauses, failures) through our own API"]
  S --> R[Send the same request to fusenet serve, keys swapped]
  R --> C{Compare}
  B["NAME.response.txt and NAME.body"] --> C
  C -->|status code, content type, JSON key sets and types, XML element names| V[Pass, or a listed deviation]
```

- **Scenarios.** The fixtures came from one stateful session, so each fixture group gets a setup function: an empty queue, a queue with paused jobs, a completed and a failed job (the same synthetic post and its `@missing.test` copy, [fixtures README](../../fixtures/sabnzbd-api/README.md)), duplicates. Setup runs through fusenet's own API against `fusenet-testserver`.
- **Comparison.** Status code, `Content-Type`, and for JSON a type tree: every key present on both sides, each value's JSON type equal, lists compared by the union of their elements' type trees. Values are ignored: they hold this run's paths, epochs and keys.
- **Deviations.** `crates/fusenet-server/tests/sab-deviations.toml` lists every fixture we differ from on purpose, with the reason: `version_*` (version string), `version_sabnzbd_prefix` (we answer `/sabnzbd/api`), `err_hostname_check` (no whitelist), the Grabbing slot's int `priority`, XML fixtures while XML is deferred, Tier 3 fixtures. A deviation without a reason fails the suite.
- **Shape-only fields that clients still read.** `timeleft`, `status`, `percentage` and the size strings are also checked by format in the contract tests, because a type match alone would pass `"soon"` for `timeleft`.

### The fake Newznab indexer

`fusenet-testserver` gains `serve-indexer`: an axum server with `caps`, `search`, `tvsearch`, `movie` and an NZB download route, built from `fusenet-newznab`'s writer. Its NZBs point at posts the NNTP test server serves, so a grab really downloads. Faults switch at run time, like the NNTP server's `set_faults`: slow, 429 with `Retry-After`, error XML (codes 100, 500 with "Request limit reached"), malformed items, missing sizes, `<newznab:apilimits>`, a short last page, a `total` that lies, a redirect to a link-local address.

### verify journeys

The project `verify` skill (`.claude/skills/verify/`) gains a `serve` section in `features/README.md`, a `launch.sh` flag that starts `fusenet serve` beside the test servers, and these feature files:

| Journey | Covers |
| --- | --- |
| `serve-add.md` | `addfile` (parts `name` and `nzbfile`), `addurl` (query and form body), `.nzb.gz`; the job completes; output matches `expected.sha256` |
| `serve-queue-control.md` | Pause and resume one job and all; priority and `Force` under global pause; suspend frees the slot; `pause_int` |
| `serve-restart.md` | SIGKILL while downloading, verifying, extracting; restart; same `nzo_id`; job completes |
| `serve-history-handoff.md` | Category folder, history `name` equals the folder, `storage`, `Completed` only after the folder is final, `del_files` |
| `serve-auth.md` | 403 bodies, NZB key limits, `version` and `auth` without a key, UI login |
| `serve-speedlimit.md` | Percent and absolute limits change the measured rate mid-job |
| `serve-newznab-feed.md` | Sonarr-shaped `caps`, `tvsearch` RSS, id search, paging; links carry no key |
| `serve-newznab-grab.md` | Download through the link, 410 after expiry, 429 under a grab limit, upload links the release |
| `serve-search-grab.md` | UI search across three fake indexers, one-click grab, row state goes Queued, Downloading, Completed |
| `serve-ui.md` | The pages in a browser (Claude in Chrome on the development machine), live progress |
| `serve-connect-app.md` | Connect Sonarr (after approval, against a real Sonarr) |

## Milestones

Each milestone ends in a state someone can verify. Entry criteria name what must be true first. "Deferred" lists what is deliberately not in it.

```mermaid
flowchart LR
  M0[M0 spikes] --> M1[M1 engine phase 1] --> M2[M2 skeleton] --> M3[M3 queue and SAB Tier 1]
  M3 --> M4[M4 downloader complete]
  M2 --> M5[M5 indexers and Newznab Tier 1]
  M4 & M5 --> M6[M6 search and grab]
  M4 & M6 --> M7[M7 UI]
  M4 & M6 --> M8[M8 Tier 2 both APIs]
  M7 --> M9[M9 connect an app]
  M8 --> M10[M10 bench, footprint, packaging]
  M10 --> M11[M11 engine phase 2]
  M9 --> M12[M12 imports]
```

### M0. Spikes that settle the riskiest unknowns

Entry: operator sign-off on the [dependencies](#dependency-sign-off) the spikes link (axum, rusqlite, reqwest, askama). Each spike is throwaway code on its own branch; only its numbers and its decision land, in `docs/web-server/spikes.md`.

| Spike | Runs | Passes when | If it fails |
| --- | --- | --- | --- |
| S1 suspend | `JobHandle::suspend` through the shutdown path, against `fusenet-testserver`, suspended while downloading, verifying and extracting | Slot free within 1 s while downloading and at the next checkpoint in post-processing; resubmit refetches at most 256 segments; output matches `expected.sha256` | Fall back to "pause keeps the slot" and make per-job pause SABnzbd-incompatible (the queue stalls); redesign before M3 |
| S2 shape comparator | The comparator over all 150 fixtures: each fixture against itself, and against a mutated copy (one type flipped per run) | Self-compare passes 150 of 150; every mutation is caught | Fix the comparator before any API work |
| S3 dispatch table | An axum router with the 14 rows and `url_base` handling, routing every fixture request path and the Prowlarr and Newznab paths | Every path reaches the expected handler family, with and without a base | Change the table, then the plan |
| S4 store | The writer thread, WAL, `synchronous=FULL`, on this NVMe: 1,000 adds with random SIGKILLs | No acknowledged row lost; `integrity_check` ok; commit p99 under 10 ms | Measure `synchronous=NORMAL`; ask the operator |
| S5 footprint | `fusenet serve` with the stack linked and `/ping`, `mode=version`, one SSE client | Idle RSS under 16 MB; stripped binary growth under 6 MB over today's `fusenet` | Find the heavy crate before M2, cut features |
| S6 UI gate | The Queue page twice, askama with htmx and SSE, and Preact over `/native/v1`, with 300 jobs and 1 Hz updates | Pick htmx unless Preact is at least 30 % less code or htmx misses 60 fps on a phone during updates | Use Preact with a committed bundle; Node stays out of `cargo build` |

Deferred: everything else.

### M1. Engine phase 1

Entry: S1 passed. Deliverables: every row of [Engine API changes, phase 1](#phase-1), the CLI moved to `JobError::kind()`. Acceptance: the tests in that table; `crates/fusenet-cli/tests/messages.txt` unchanged; the existing verify journeys pass. Deferred: phase 2.

### M2. Server skeleton

Entry: M1, S2 to S5. Deliverables: `fusenet-config` with the CLI migrated to it; `fusenet-server` with the router, auth, store, migrations; `fusenet serve`, `fusenet auth set-password`, `fusenet auth rotate-key`; `/ping`; SABnzbd `version`, `auth`, `get_config`, `get_cats`, `fullstatus` from settings; key generation on first run. Acceptance: `routes.rs` passes; conformance for `version_*`, `auth_*`, `err_*`, `get_cats`, `get_config*`; journey `serve-auth`. Deferred: jobs.

### M3. Queue, history and SABnzbd Tier 1

Entry: M2. Deliverables: add (`addfile`, `addurl` with retries and the Grabbing slot, gunzip), dispatcher, follower, history rows, stage log, `queue` and `history` with their actions, global pause and resume, restart recovery, orphans listed. Acceptance: SABnzbd Tier 1 fixtures; the arr and NZBHydra2 contract tests; `crash.rs`; journeys `serve-add`, `serve-queue-control`, `serve-restart`. Deferred: categories beyond `*`, duplicates, disk guard, speed limit.

### M4. Downloader complete

Entry: M3. Deliverables: `[[category]]` with `dir`, `pp`, `priority`; folder layout and numbering; deobfuscation; `no_dupes`; password forms (`{{pw}}`, `name / pw`, `password=`) and the list; disk watchdog; speed limit (percent of `bandwidth_max` and absolute); `pause_int`; `server_day` counters. Acceptance: fixtures `addfile_dup_*`, `queue_dups`, `history_dups_after`, `config_speedlimit_*`, `addfile_password*`, `addfile_badcat`; journeys `serve-history-handoff`, `serve-speedlimit`. Deferred: scripts (the SABnzbd script contract was not researched, open question Q24), schedules, notifications.

### M5. Indexers and Newznab Tier 1

Entry: M2. Deliverables: `fusenet-newznab`; the fake indexer; `[[indexer]]` and presets; caps fetch and store; per-indexer feeds; the download proxy with tokens; `release` and `grab` rows; limits, backoff, the response cache; `outbound.rs` with the SSRF policy. Acceptance: caps round trip; Sonarr test rule; journeys `serve-newznab-feed`, `serve-newznab-grab`; SSRF tests. Deferred: aggregate, search UI.

### M6. Search and grab

Entry: M4, M5. Deliverables: aggregate feed with dedup and paging; `GET` and `POST /api/v1/search` and `/search/bulk`; in-process grab; release to job to history links; the grab default category. Acceptance: paging test; a grab through `POST /api/v1/search` completes and its history row names the release. Deferred: UI.

### M7. UI

Entry: S6 decided; M4, M6. Deliverables: login and sessions; Queue, History, Search, Indexers, Settings, System pages; SSE; settings edits through toml_edit with live apply; first-run flow. Acceptance: journeys `serve-ui`, `serve-search-grab`; CSRF, rebinding and proxy tests. Deferred: Apps page, imports, statistics graphs.

### M8. Tier 2 for both APIs

Entry: M4, M6. Deliverables: the SABnzbd Tier 2 modes; the Prowlarr Tier 2 endpoints; `/metrics`. Acceptance: Tier 2 fixtures; each Tier 2 client's contract test; Prowlarr shape tests. Deferred: SABnzbd Tier 3, XML.

### M9. Connect an app in one step

Entry: M7; the download-client field names for Sonarr, Radarr, Lidarr and Readarr confirmed from each app's OpenAPI document (the research covered only the indexer half). Deliverables: the Apps page, the connect flow, the 6-hour sync, `app_remote` bookkeeping. Acceptance: a pure test of the sync diff; journey `serve-connect-app` against a real Sonarr once containers are approved, else a recorded manual run on the operator's Sonarr. Deferred: Whisparr, Mylar, LazyLibrarian targets.

### M10. Bench, footprint, packaging

Entry: M8. Deliverables: the bench extensions in [Performance and footprint budgets](#performance-and-footprint-budgets); Docker image on a distroless base with CA certificates; Unraid template; systemd unit; built-in HTTPS. Acceptance: every budget met in one `suite` run; the container makes a TLS NNTP connection and an HTTPS indexer call. Deferred: musl static builds if the glibc image meets the budgets.

### M11. Engine phase 2

Entry: M10 numbers show the serial post-processing cost on a queue; the gate's TLA+ model checks. Deliverables: `DownloadGate`, `PostGate`, the dispatcher change. Acceptance: two queued posts finish faster than serially, by the bench; no deadlock under the fake recovery-fetch case; all earlier suites still pass.

### M12. Imports

Entry: M9. Deliverables: `fusenet import sabnzbd sabnzbd.ini` (hand parser for configobj nesting; decodes `!!!encoded!!!` passwords; keeps both keys) and `fusenet import prowlarr <backup.zip or folder>` (Newznab indexers with their ids and keys, Applications, the API key), each with `--dry-run` reporting imported and skipped items ([web-stack A3](research/web-stack-and-features.md)). Acceptance: imports of real files from the operator's installs, compared field by field. Deferred: NZBHydra2 and NZBGet imports.

Later, not scheduled: SABnzbd Tier 3, XML output, scripts and notifications, schedules, real Sonarr and Radarr in nightly CI, NZBIndex, auto-retry with the next-best release for fusenet's own grabs.

## Performance and footprint budgets

fusenet's selling point is its lead. These budgets keep it. Today's numbers ([docs/benchmarks.md](../benchmarks.md), `a8c3214` on the development machine): peak RSS 18.4 to 48.7 MB on the four comparison posts, 32.2 MB on a 50 GB post, about 10 MB at 1 Gbps line rate, and 0.70 to 0.73 CPU seconds per GB.

| Budget | Limit | Measured by |
| --- | --- | --- |
| Idle `fusenet serve`: no jobs, 5 indexers, 1 SSE client | RSS at most 20 MB; CPU at most 0.2 % of one core over 60 s | New bench section `serve-idle` |
| 1,000 waiting jobs | RSS at most idle plus 5 MB | `serve-idle` with a loaded queue |
| A comparison post driven through the SABnzbd API | Wall within 3 % of `fusenet download`; CPU within 3 %; peak RSS at most the CLI's plus 10 MB; and still better than SABnzbd and NZBGet on wall time, CPU and peak memory, every run | `compare` with a new `fusenet-serve` downloader |
| Sonarr-shaped poll (queue `limit=0` and history `limit=60`) with 1,000 waiting jobs and 10,000 history rows | p99 under 25 ms; CPU per 1,000 polls reported beside SABnzbd's and NZBGet's | New bench section `api` |
| Aggregate search, 5 indexers, 100 results each | Server time beyond the slowest indexer under 10 ms; transient RSS under 5 MB | `api` against fake indexers |
| Binary | Stripped growth at most 6 MB over today's `fusenet` | Preflight |

How the bench grows (`bench/run.py`):

- **`fusenet-serve` downloader.** A class beside `Sabnzbd` that writes `config.toml` the way `Fusenet` does, starts `fusenet serve`, adds with `mode=addlocalfile` (the post folder is a `local_root`) and polls `mode=history&nzo_ids=`, exactly as the `Sabnzbd` class drives SABnzbd (`bench/run.py:975-1075`). Wall time then starts and ends at the same API events for both. It stops with SIGTERM.
- **`api` section.** A poller that mimics Sonarr's cadence against `fusenet serve`, SABnzbd (its own API) and NZBGet (its JSON-RPC `listgroups` and `history`), with the same synthetic queue loaded into each. It records latency percentiles, CPU from `wait4` deltas, and RSS.
- **`serve-idle` section.** Starts the server, waits 60 s, samples RSS and CPU.
- Every new number follows the **benchmark-checklist**: what limits it, the spread over 5 runs, and the load around it.

## Risks

| Risk | Likelihood | Impact | Mitigation |
| --- | --- | --- | --- |
| A client depends on a SABnzbd behaviour no fixture or source read caught | Medium | A poll fails for that client | Tiered contract tests; real Sonarr and Radarr in CI after approval; nzb360 tested by hand before claiming support |
| Sonarr re-serializes the NZB before `addfile`, so the content hash differs from the grab | Low (inferred from `UsenetClientBase` reading the response bytes) | Grabs from Sonarr do not link to releases | Fall back to matching title and size within an hour; the link is a convenience, not a dependency |
| `suspend` during post-processing is slow to take effect on a large repair | Medium | Preemption waits | The dispatcher never preempts post-processing ([HP1](#hp1-a-one-job-engine-under-a-live-queue)) |
| The download-client half of Connect app differs between apps | Medium | M9 slips | Read each app's OpenAPI first (M9 entry criterion); fill fields from `/downloadclient/schema` at run time |
| Real indexers vary more than the fake one | High | Parse gaps | The reader records what it could not parse; a corpus from the operator's own indexers before release (Q30) |
| The web stack costs more memory than the sample measured | Low | Budget missed | S5 before M2; bounded caches |
| Readarr is retired upstream (guess from the research) | Medium | Wasted work | Readarr shares Lidarr's code path; no Readarr-only work |
| Licence: fixtures are GPL program output | Low | Packaging | Fixtures stay out of release artifacts; no copied code or data files |
| Phase 2 gate deadlocks | Medium | Hangs | TLA+ model before code; phase 1 is correct without it |
| Prowlarr importer meets a newer `prowlarr.db` schema | Medium | Import fails | Dry-run first, skip with reasons; read by column name |

## Dependency sign-off

Each new crate needs the operator's approval. Evidence is from the research's registry checks on 2026-12-04 and its sample-binary measurement ([web-stack summary and A1 to A7](research/web-stack-and-features.md)).

| Crate | Features | Why this one | Evidence | Cost (measured in the sample) | Alternative |
| --- | --- | --- | --- | --- | --- |
| axum 0.8 | `http1`, `json`, `form`, `query`, `tokio`, `multipart` | Runs on the tokio runtime fusenet owns; `Send` handlers hold engine channels directly | 647 M downloads, 191 M in 90 days, 11,461 dependents, tokio project | +0.83 MB binary, about 1.3 MB RSS | actix-web (own runtime model, +1.31 MB) |
| serde_json | default | The JSON of both APIs | Universal; already in `Cargo.lock` through dev dependencies | small | hand-written JSON (the CLI's), too error-prone for two APIs |
| rusqlite (`bundled`) | `bundled` | History is a query workload; the Prowlarr importer reads SQLite anyway | 0.43.0, 9 releases in 12 months, 75 M in 90 days, 6,637 dependents | +2.08 MB binary, +1.9 MB RSS | redb (every query a hand-built index) |
| reqwest 0.13 | `rustls`, `gzip`, `socks`; no default features | Shares hyper with axum and aws-lc-rs with fusenet's rustls; has the redirect and resolver hooks the SSRF rules need | 303 M in 90 days, 34,202 dependents | +2.30 MB binary | ureq (blocking, brings ring) |
| askama 0.16 | default | Compile-time, type-checked templates | 9 releases in 12 months, 20 M in 90 days | not measured; S5 measures it | minijinja (runtime templates) |
| toml_edit | default | Edits `config.toml` keeping comments; same project as `toml` | 0.25.21, 26 releases in 12 months, 329 M in 90 days | small | rewrite the file and lose comments |
| flate2 | `rust_backend` | Gunzip `.nzb.gz` uploads with a cap | reqwest's `gzip` already pulls it in (inferred) | none extra | `fusenet-nzb` learns gzip (open question Q12) |
| getrandom 0.4 | default | `nzo_id`, keys, session tokens, salts, `link_secret` | Already in `Cargo.lock` | none extra | aws-lc-rs's `SystemRandom` |
| htmx 2 and its SSE extension (vendored files, not crates) | | Server-rendered UI with live rows and no Node | 675 k npm downloads a week; BSD-0 licence | about 16 KB gzipped | Preact (S6 decides) |
| zip (M12 only) | | Read a Prowlarr backup zip directly | 48 releases in 12 months, 120 M in 90 days | not measured | ask the user to extract the zip |

Already in the workspace and reused: tokio, rustls, quick-xml, serde, toml, hmac, sha2, pbkdf2, fs4, thiserror, tracing. Not added: tower-http, a migration crate, a rate-limit crate, a metrics crate, an OpenAPI generator, argon2 (open question Q21).

All together, the sample measured +4.84 MB binary and 8.8 MB RSS after 200 requests for axum, rusqlite and reqwest, against a 3.82 MB, 4.4 MB base ([web-stack summary](research/web-stack-and-features.md)).

## Open questions for the operator

The union of the four reports' questions and this plan's own, deduplicated. The build proceeds on each default. "If not" says what changes.

| # | Question | Default this plan builds on | If the answer differs |
| --- | --- | --- | --- |
| Q1 | Does pausing one job release the engine for the next (suspend)? | Yes, as SABnzbd, where a paused job never blocks the queue | Pause keeps the slot; the queue stalls behind a paused job; no `suspend` needed |
| Q2 | May phase 1 run jobs strictly one after another, post-processing included? | Yes; overlap is M11 | M11 moves before M3, behind its TLA+ model |
| Q3 | Approve the new crates in [Dependency sign-off](#dependency-sign-off)? | Yes, all | Each refusal names its alternative in that table |
| Q4 | What does `mode=version` report? | `"4.5.0"`, plus `fusenet_version` | fusenet's own version breaks Mylar's PEP 440 gate and CouchPotato's `split('.')` |
| Q5 | Bad SABnzbd key: 403 plain text (SABnzbd) or 200 JSON error? | 403 plain text | 200 JSON gives the arrs a nicer message but lets Homarr's test pass with a wrong key |
| Q6 | Torrents and Torznab stay out, with no pass-through? | Yes | A second product: Torznab parser, Cardigann engine and its GPL data, torrent clients |
| Q7 | Keep the `SABnzbd_nzo_` id prefix? | Yes | A `fusenet_` prefix risks an unknown client's pattern match |
| Q8 | XML output (`output=xml`)? | Deferred; no surveyed client uses it | A generic writer over the response structs, about one milestone of work |
| Q9 | Per-indexer endpoints plus app sync as the default wiring, aggregate as an extra? | Yes | Aggregate-only loses the apps' per-indexer status, priority and backoff |
| Q10 | A server `name` inside the engine's `ServerConfig`? | No; the server maps positions | Reports outlive config edits in the engine too; small engine change |
| Q11 | Default port? | 7272 (not SABnzbd 8080, NZBGet 6789, Prowlarr 9696, Sonarr 8989, Radarr 7878, Lidarr 8686, Readarr 8787; unchecked against other homelab services) | Any free port; only docs change |
| Q12 | Gunzip in the server (flate2) or in `fusenet-nzb`? | Server | The engine accepts gzip, and `JobId` must still hash the decompressed bytes |
| Q13 | Failed jobs: files stay in the work dir, or move to the complete dir with a marker? | Stay; `storage` is the work dir | A move step and a `_FAILED_` folder rule |
| Q14 | `pp=0` fetches every PAR2 volume (`DownloadOnly`), where SABnzbd may not | Accept the difference | An engine option to skip recovery volumes |
| Q15 | Split `keep_intermediates` into `keep_par2` and `keep_archives`? | Not in v1; the research did not confirm SABnzbd's `pp=1` deletes PAR2 | Small engine change if a client cares |
| Q16 | Unknown `cat` on add? | Map to `*`, as SABnzbd | An opt-in "create categories clients send" setting |
| Q17 | Hostname verification on the API? | No | A `host_whitelist` like SABnzbd's, and its Docker support load |
| Q18 | Retry gives a new `nzo_id`? | Yes, as SABnzbd | Same id; LunaSea reads the reply either way |
| Q19 | Run real Sonarr and Radarr containers in CI? Docker is not installed here | Yes, nightly, pinned, after approval | Conformance rests on fixtures and contract tests only |
| Q20 | Config authority: `config.toml` or the database? | `config.toml`, edited with comments kept | Settings in SQLite; the CLI and the server stop sharing one file |
| Q21 | Password hash: PBKDF2 (no new crate) or argon2? | PBKDF2-SHA256, 600,000 iterations | argon2 adds a crate |
| Q22 | Built-in HTTPS at M10, or reverse proxy only? | Built in, reverse proxy documented first | Drop the cert and key settings |
| Q23 | Auto-retry with the next-best release? | Later, and only for grabs fusenet started; never for the arrs' grabs | Double grabs if done for the arrs |
| Q24 | Post-processing scripts with SABnzbd's argument and environment contract? | Later; the contract needs its own research | Scripts in M4 after that research |
| Q25 | Ship a preset list of popular Newznab indexers? | Yes, short and hand-written | Users type URLs |
| Q26 | Prowlarr backup importer? | M12, Newznab indexers and Applications only | Earlier if migration is the launch story |
| Q27 | Notifiarr's backup check on `/api/v1/system/backup`? | 404; Notifiarr reports backups unsupported | Fake a backup list |
| Q28 | `system/status.appName` and `version` for Prowlarr clients? | `"fusenet"` and fusenet's version; no client found gating on either | A Prowlarr-like version if one does |
| Q29 | History rows per request when `limit=0`? | At most 1,000 | Unbounded, with memory that grows with history |
| Q30 | Test against the operator's real indexers before release? | Yes, by hand, with the operator's keys, never in CI | Release on the fake indexer only |
| Q31 | Download links carry no API key (the signed token is the capability)? | Yes | Add `apikey=` to links as Prowlarr does, which puts the full key in every app's database |
| Q32 | One API key for both APIs? | Yes, with an optional `prowlarr_api_key` for imports | Separate keys always |
| Q33 | Answer bare `/api?t=` as the aggregate feed? | Yes, alias of `/newznab/api` | Only `/newznab/api` |
| Q34 | Non-Newznab public indexers (NZBIndex JSON, BinSearch scraping)? | NZBIndex later, scrapers never | A second reader |
| Q35 | ID-to-title conversion (needs TMDB or TVmaze lookups)? | No for v1; the arrs fall back to title searches | Metadata keys and their licences |
| Q36 | Compressed uploads beyond `.gz` (zip, rar, 7z, bz2)? | `.nzb` and `.nzb.gz` first | More decoders |
| Q37 | nzb360 support claimed? | Only after a manual test against the finished server | |
| Q38 | First-run listen address? | `0.0.0.0` with private-address-only access until a password is set | `127.0.0.1` breaks Docker's first run |
