# fusenet web server: build plan

This plan describes `fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs, so Sonarr, Radarr, Lidarr, dashboards and mobile apps work against it unchanged. A builder can execute it without the research open. Each decision links to the research section or review finding that holds the evidence.

| | |
| --- | --- |
| Version | v3, the hand-off version. v2 was `1385322` on branch `web-plan-v2`; v1 was `77543b0` on branch `web-plan`. |
| Base | `main` at `b4dd295`. Engine claims below were checked against that commit. |
| Evidence | [`research/engine-survey.md`](research/engine-survey.md), [`research/sabnzbd-api.md`](research/sabnzbd-api.md), [`research/prowlarr-api.md`](research/prowlarr-api.md), [`research/web-stack-and-features.md`](research/web-stack-and-features.md), and 150 recorded SABnzbd 4.5.4 responses in [`fixtures/sabnzbd-api/`](../../fixtures/sabnzbd-api/README.md). |
| Reviews of v1 | [`reviews/compat.md`](reviews/compat.md) (finding ids `C-`), [`reviews/engine-state.md`](reviews/engine-state.md) (`E-`), [`reviews/build-security.md`](reviews/build-security.md) (`S-`). Every BLOCKER and MAJOR finding has a row in [`reviews/disposition.md`](reviews/disposition.md). |
| Verification of v2 | [`reviews/v2-verify.md`](reviews/v2-verify.md) (finding ids `V1` to `V21`). Every finding has a row in [`reviews/disposition.md`](reviews/disposition.md#v2-verification). |
| Spikes | S1 (suspend) and S7 (outage hold) ran against the engine at `b4dd295`. Their numbers and the engine API they settled are in [`spikes.md`](spikes.md). |
| Gates | One hard gate: the operator signs off every new crate before any milestone that links one ([Dependency sign-off](#dependency-sign-off)). Engine work needs no new crate and can start before it ([M0](#m0-engine-groundwork-and-crate-free-spikes)). The operator signed off every crate in the table on 2026-12-04, and `rustix` on 2026-12-08. |
| Open questions | Collected in [Open questions for the operator](#open-questions-for-the-operator), the ten that most need the operator first. Apart from the dependency gate, the build proceeds on each default. |
| Labels | **read** (seen in code or a spec), **measured** (run), **inferred** (reasoned, not run), **guess**. |

## Changes since v2

v3 applies the v2 verification ([V1 to V21](reviews/v2-verify.md)) and the results of spikes S1 and S7 ([spikes.md](spikes.md)). The row for each finding is in [disposition.md](reviews/disposition.md#v2-verification).

| Area | v2 | v3 |
| --- | --- | --- |
| First run | One `Engine` built at start, which `Engine::new` refuses with no news server. No rule for where `config.toml` lives. | An engine slot that stays empty until the first enabled server exists. Adds queue meanwhile. The config path is `--config`, then `FUSENET_CONFIG`, then the XDG default, and a missing file is created ([First run and the config file](#first-run-and-the-config-file), V1). The setup token goes to stdout and the log outside the redaction layer (V2). |
| Host check | Every request that no key authenticates, the UI after login included. | SABnzbd's rule: only while no password is set, plus every request `local_bypass` lets in by address. `mode=version`, `mode=auth`, `/ping` and `/static/*` are exempt. Names with no dot are accepted ([HP8](#hp8-auth-first-run-and-exposure), V3). |
| Connection limits | 256 connections, with the 257th left in the kernel backlog. | At most 32 per source address. At the total cap, the longest-idle connection of the busiest address is closed ([HP8](#hp8-auth-first-run-and-exposure), V4). |
| Suspend | `SuspendAnswer { Stopping, NotSuspendable }`, answered before the job ends. | S1's measured API: `JobHandle::controller()`, and `JobControl::suspend()` returns only after the job has ended. The dispatcher never suspends a job past its first download pass. Suspend closes connections at once ([HP1](#hp1-a-one-job-engine-under-a-live-queue), [Phase 1](#phase-1)). |
| Outage holds | Triggered by `AllServersFailed`, or by `Incomplete` after a `ServerUnavailable` event. Probed with `check_servers`. | S7's measured shapes. A typed `JobError::ServersFailed` for a server that logs in and then fails every body, `is_server_failure()`, and `Engine::check_article` as the probe, all in the [groundwork](#groundwork-before-the-slice) ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)). |
| What M3 uses | `discard` and `leftovers` arrived in M4. Nothing released a disk hold before M5. | `discard` and `leftovers` are groundwork (V5). The M3 dispatcher re-checks free space for disk holds (V6). The power-loss discard moves to M3 and covers every unfinished row with a work dir (V8). |
| Storage | Proxied NZB files were never deleted. | An hourly prune deletes them after 24 h (V7). |
| Engine work outside the server | None listed. | [Engine follow-ups](#engine-follow-ups-independent-of-the-server): close connections at once on shutdown, and land `ServersFailed` for the CLI too. |
| MINOR fixes | | `Interrupted` never holds (V9). `queue.paused` follows the user pause only (V10). A revoked feed key answers 410 (V11). Keys travel only in the query (V12). A test-only tuning override (V13). The M3 add rules and default categories (V14). `futures-util` (V15). `content` and `target` live in the phase (V16). The `output_dir` fsync (V19). `password_hash` in `secrets.toml` (V20). "First submit" defined by the work dir (V21). |

## Changes from v1 to v2

| Area | v1 | v2 |
| --- | --- | --- |
| Scope | SABnzbd Tier 3 and XML "later, not scheduled". Prowlarr Tier 3 a non-goal. | SABnzbd: the full surface, with Tier 3, XML output and scripts in [M11](#m11-sabnzbd-full-surface). Prowlarr: Tiers 1 and 2 scheduled, Tier 3 not built by default, and that is [Q1](#open-questions-for-the-operator). |
| Dependencies | "The build proceeds on the defaults." | Sign-off is a hard gate. The list is complete, and each crate the plan avoids says how. |
| Milestone order | Six spikes and engine phase 1 before any server code. Sonarr usable at M4. | Engine groundwork, the gate, the skeleton, then [M3](#m3-first-usable-slice-sonarr-imports-a-download): a Sonarr-shaped client adds, downloads and imports. Engine phase 1 follows the slice. |
| First run and exposure | Passwordless access from private addresses. No Host check. Forwarded headers ignored from untrusted peers but not refused. | A setup token printed at start is the only way to set the first password. A Host allow-list is on by default. A proxied request is never local ([HP8](#hp8-auth-first-run-and-exposure)). |
| Outbound client | A resolver hook and a short address list. | No system proxy, IP literals checked, every redirect hop re-checked, no `Referer`, the full address table, a per-indexer opt-in for private addresses ([HP12](#hp12-ssrf-and-the-outbound-client)). |
| Failures | Every engine error became a Failed history row. | Server outages and full disks **hold** jobs under the same `nzo_id` and probe until the cause clears ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)). |
| Suspend | `suspend(&self)` on a handle the follower consumed. | A cloneable `JobControl`, an answer that says whether the job will stop, and a rule never to suspend post-processing. v3 replaced the answer with S1's measured API. |
| Crash safety | Kill tests from outside. No fsync of directories or published files. | Named crash points, a data-dir lock, directory and publish syncs, a writer that owns `nzb/`, the output target stored at add, and a post-step input stored before any rename ([HP2](#hp2-queue-ownership-and-crash-safety)). |
| Download links | A token alone was the capability. | Links carry a scoped feed key and a token that binds the indexer. Repeat downloads come from a 24-hour cache ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)). |
| Newznab feeds | The aggregate skipped every id-less request, and paging could repeat or skip items. Takedowns answered 502. | RSS requests reach every indexer. Paging serves only down to a horizon. Takedowns and bad bodies answer 404 ([HP10](#hp10-aggregate-feed-rss-paging-and-dedup), [HP7](#hp7-grab-links-that-last-days-without-leaking-keys)). |
| Secrets | Indexer keys in stored URLs and world-readable backups. Redaction by parameter name. | Keys replaced by a placeholder at rest, 0600 backups, redaction by value, a secret-fields table, a config writer with file-safety rules ([HP21](#hp21-secrets-at-rest-and-in-logs), [HP22](#hp22-the-config-writer)). |
| Archived clients | Readarr "retired (guess)". | Readarr and LunaSea are archived upstream (read). Their request shapes keep working where that costs nothing. Nothing is built only for them. |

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

"Full API compatibility" is the operator's word. The tiers in [Compatibility matrices](#compatibility-matrices) are the build order, not the ceiling.

| # | Goal | How we know it is met |
| --- | --- | --- |
| G1 | A SABnzbd-class downloader: add NZBs by upload, URL, local path and a watched folder, with a persistent queue, priorities, categories, post-processing levels, history, speed limit, pause, and output permissions. | SABnzbd conformance passes, and the verify journeys in [Milestones](#milestones) pass against the real binary. |
| G2 | Prowlarr-class indexer search over Newznab indexers, with one-click download into the same process. | A search in the UI and a grab land a job in the queue with the release linked. |
| G3 | One category list for downloads and search. No mapping between a search app and a download app. | A grab picks its category from the result's Newznab category through the one `[[category]]` table. |
| G4 | SABnzbd API: the full surface of 4.5.4. Tier 1 at [M3](#m3-first-usable-slice-sonarr-imports-a-download), Tier 2 at [M9](#m9-tier-2-for-both-apis), Tier 3, `output=xml` and scripts at [M11](#m11-sabnzbd-full-surface). Modes for features listed in [Non-goals](#non-goals) answer with the shape 4.5.4 gives when that feature is empty. | Every fixture replays, with the deviations file as the only exception list. Each named client's contract test passes. |
| G5 | Prowlarr API: Tier 1 (Newznab feeds and downloads) at [M6](#m6-indexers-and-newznab-tier-1) and [M7](#m7-search-and-grab), Tier 2 (the read and search endpoints dashboards use) at [M9](#m9-tier-2-for-both-apis), with the search endpoints early, in M7. Tier 3, management parity, is not built by default ([Q1](#open-questions-for-the-operator)). | Newznab and `/api/v1` shape tests, the client request corpus, and the fake-indexer journeys. |
| G6 | "Connect Sonarr, Radarr or Lidarr" in one step: fusenet becomes the app's indexers and its download client. | The connect journey against a real Sonarr once containers are approved ([Q9](#open-questions-for-the-operator)), else a recorded run. |
| G7 | Keep fusenet's lead. `fusenet serve` driven through its SABnzbd API still beats SABnzbd and NZBGet on wall time, CPU and peak memory on every benchmark post. | The extended bench in [Performance and footprint budgets](#performance-and-footprint-budgets). |
| G8 | Crash safety. No acknowledged add is lost on process death or power loss. An interrupted job resumes after process death. After a power loss its downloaded data is fetched again ([M3](#m3-first-usable-slice-sonarr-imports-a-download)). History says `Completed` only once the files are in place, not synced, like `fusenet download`: the operator chose speed over a final sync on 2026-12-06. | Crash tests at every named crash point, and a sync-order test of the add. |
| G9 | Safe by default on a LAN. First run cannot be taken over by another host or a web page. A malicious indexer, NZB or web page cannot reach the LAN or run script in the UI. | The security tests in [Security model](#security-model). |

### Non-goals

| Not built | Why | Where users get it |
| --- | --- | --- |
| Torrents, Torznab, Cardigann, torrent pass-through | A second product, and the Cardigann definitions are a GPL data corpus ([prowlarr-api §4, §5](research/prowlarr-api.md)) | Keep Prowlarr beside fusenet for torrents |
| NZBGet JSON-RPC API | Every client that speaks it also speaks SABnzbd's ([sabnzbd-api §4](research/sabnzbd-api.md)) | The SABnzbd API |
| Prowlarr Tier 3 by default: provider schemas, `fields[]` forms, app profiles, proxies CRUD, backups, SignalR | Only Prowlarr's own UI and config-as-code tools use it ([prowlarr-api §3.4](research/prowlarr-api.md)). The cost and the users are in [Q1](#open-questions-for-the-operator), the first open question. | fusenet's own UI and config file |
| Non-Newznab usenet search (NZBIndex JSON, BinSearch scraping) | Scrapers break, and v1 needs only Newznab ([prowlarr-api §4](research/prowlarr-api.md)) | Later release, NZBIndex only |
| SABnzbd's RSS downloader, sorters, multi-language UI, self-update, schedules, notifications | The *arr apps do RSS, sorting and notifications ([web-stack B1](research/web-stack-and-features.md)). Their API modes still answer at [M11](#m11-sabnzbd-full-surface), with the shapes SABnzbd gives when nothing is configured. | Later, or never for self-update |
| 7z and zip unpack | Not needed for compatibility; the engine leaves them packed with a warning ([engine-survey §3, gap 30](research/engine-survey.md)) | Separate engine project |
| Multi-user accounts | Single operator product | Never |
| Work only Readarr or LunaSea needs | Both are archived upstream: `Readarr/Readarr` (last push 2025-06-27) and `JagandeepBrar/LunaSea` (last push 2025-04-03) ([C-M4, C-m10](reviews/compat.md)). Their request shapes are the arrs' and the dashboards' shapes, so they keep working at no cost. | Best effort |

## Decisions this plan builds on

The lead made these decisions before the plan. The plan works out each one. Where the operator may want another answer, the alternative is in [Open questions](#open-questions-for-the-operator).

| # | Decision | Worked out in |
| --- | --- | --- |
| D1 | Usenet only: generic Newznab plus our own preset list. No torrents, no Cardigann. | [Non-goals](#non-goals), [Indexers](#indexers-presets-and-the-newznab-client) |
| D2 | Tiers are the build order. SABnzbd reaches its full surface. Prowlarr stops at Tier 2 unless the operator answers Q1 otherwise. | [Compatibility matrices](#compatibility-matrices), [Milestones](#milestones) |
| D3 | The server owns a crash-safe queue and history in SQLite and submits only the job about to run. In-flight state stays in the engine's journal. Engine changes come in three steps: groundwork, phase 1, phase 2. | [HP1](#hp1-a-one-job-engine-under-a-live-queue), [HP2](#hp2-queue-ownership-and-crash-safety), [Engine API changes](#engine-api-changes) |
| D4 | A random server-owned id in SABnzbd's `nzo_id` format. The engine's `JobId` (SHA-256 of the NZB) detects duplicates and ties an upload to the search release it came from. | [HP5](#hp5-stable-ids) |
| D5 | NZB grabs go through our server. Links carry a scoped feed key and a signed token, never an indexer key. | [HP7](#hp7-grab-links-that-last-days-without-leaking-keys) |
| D6 | One category list shared by downloader and search. | [HP13](#hp13-one-category-list) |
| D7 | One fixed URL dispatch table for every API and the UI, matched in order. | [URL dispatch](#url-dispatch) |
| D8 | axum, rusqlite (bundled) with one writer thread and WAL, reqwest with rustls, quick-xml, askama plus vendored htmx plus SSE, no Node. Settings stay in `config.toml`, edited atomically with toml_edit. Every new crate waits for sign-off. | [Dependency sign-off](#dependency-sign-off) |
| D9 | Tests are unit or real end-to-end, no mocks. Conformance replays the SABnzbd fixtures and checks Prowlarr shapes. The fake Newznab indexer is a real HTTP server. Crash points abort the real process. | [Testing strategy](#testing-strategy-and-the-conformance-harness) |

## The product in one page

### What a user does

1. Runs `fusenet serve` (or the Docker image). With no config file, fusenet creates one ([First run and the config file](#first-run-and-the-config-file)). The log and stdout print a one-time setup token and the URL of the setup page. On that page the user enters the token, sets a password, adds one news server, tests it, and picks the download folders. The engine starts once the server is saved, with no restart. `fusenet auth set-password` sets the password from a shell instead.
2. Adds Newznab indexers from a preset list or by URL and key. fusenet reads each indexer's capabilities. An indexer on the LAN or a tailnet needs **Allow private address** ticked.
3. Clicks **Connect Sonarr** (or Radarr or Lidarr) and pastes the app's URL and API key. fusenet adds itself to the app as its indexers and as its SABnzbd download client, and creates the matching category.
4. From then on, Sonarr searches through fusenet's Newznab feeds, grabs through fusenet's download links, and uploads the NZB to fusenet's SABnzbd API. fusenet downloads it, and Sonarr imports from the folder that history reports.
5. By hand, the user searches on the **Search** page and clicks **Grab**. The job appears in the queue, and the search row shows its live state.

### Pages

| Page | What it shows | Main actions |
| --- | --- | --- |
| Queue (home) | Speed, time left, free space, pause state, speed limit, held jobs and why. Rows: name, category, priority, progress, size left, time left, stage | Add by drop, paste URL or file. Pause, resume, pause for N minutes. Reorder, change priority or category, delete. Expand a row for files and the stage log |
| History | Outcome, size, time, final folder, source (indexer and release, or upload) | Search, filter, retry, retry with a password, delete with or without files |
| Search | Query, type (basic, TV, movie, music, book), indexer and category chips. Results stream in per indexer, duplicates group into one row that names its sources and lists each copy, and a grab that its best copy's indexer refuses falls back to the next copy. The results are a table whose columns sort (title, indexer, age, size, grabs, category), over the newest 300 releases of the search ([HP10](#hp10-aggregate-feed-rss-paging-and-dedup), step 7). Results already in the queue or history are marked | Grab one, grab several, pick a category |
| Indexers | Health, limits used today, average response time | Add from preset, edit, test, enable or disable |
| Settings | Servers, Categories, Downloads (folders, post-processing defaults, disk guard, permissions, watched folder), Apps, Security (password, keys, allowed hosts, trusted proxies, sessions), Import, Advanced | Edits apply live except listen address and TLS |
| System | Status, health checks, live log, warnings, orphans, about | Clear warnings, rotate keys, rotate the link secret |

The information architecture follows [web-stack B4](research/web-stack-and-features.md).

### Primary flows

```mermaid
flowchart LR
  subgraph by_hand[By hand in the UI]
    S[Search page] -->|Grab| G[Grab: fetch NZB through the outbound client]
    U[Drop or paste an NZB] --> A
  end
  subgraph by_app[Sonarr, Radarr, Lidarr]
    R[RSS sync or search] -->|"/{id}/api"| F[Per-indexer Newznab feed]
    F -->|download link| DL["/{id}/download?apikey=FEED&link=token"]
    DL --> N[NZB bytes back to the app]
    N -->|"mode=addfile"| A
  end
  G --> A[Add: store NZB, write queue row]
  A --> Q[Queue]
  Q -->|dispatcher submits the head| E[fusenet engine]
  E -->|done| H[History row linked to its release]
  E -->|server down or disk full| HD[Held: same nzo_id, probe, resume]
  HD --> Q
  E -->|failed| HF[History: Failed, app blocklists and searches again]
```

### One-click grab

The Search page and `POST /api/v1/search` both call the same in-process grab:

1. Look up the release row by `(indexer_id, guid)`.
2. Check the indexer's grab limit and backoff.
3. Fetch the NZB from the indexer with the indexer's key, through the outbound client ([HP12](#hp12-ssrf-and-the-outbound-client)).
4. Validate it with `fusenet-nzb`, then add it to the queue with the category picked in the UI. The default category comes from the release's Newznab category ([HP13](#hp13-one-category-list)).

There is no download-client configuration and no category mapping, because the downloader is the same process. One consequence: the arrs list every queue and history item in their own category (`Sabnzbd.GetItems`, [C-m16](reviews/compat.md)). A UI grab into `tv` therefore shows in Sonarr's queue, and Sonarr tries to import it. That is intended. The Search page says so beside the category picker, and a user who does not want it picks a category no app watches.

### Connect Sonarr, Radarr or Lidarr in one step

```mermaid
sequenceDiagram
  participant U as User (Settings, Apps)
  participant F as fusenet
  participant S as Sonarr /api/v3
  U->>F: kind=Sonarr, app URL, app API key, URL the app uses to reach fusenet, category "tv"
  F->>S: GET /system/status (test the key)
  F->>F: create category "tv" if missing
  F->>S: GET /downloadclient/schema, GET /downloadclient
  F->>S: POST or PUT /downloadclient?forceSave=true (Sabnzbd: host, port, useSsl, urlBase, apiKey = full key, tvCategory = tv)
  S->>F: the app tests it as it saves: SABnzbd's version, get_config and get_cats
  F->>S: GET /indexer/schema, GET /indexer
  loop each enabled fusenet indexer that shares a category with the app
    F->>S: POST or PUT /indexer?forceSave=true (Newznab: baseUrl {fusenet}/{id}/, apiPath /api, apiKey = feed key, categories, downloadClientId)
  end
  F-->>U: one line per step: created, updated, unchanged, or failed with the app's message
```

Download-client fields, read from each app's `SabnzbdSettings.cs` ([C-M4](reviews/compat.md)). `SchemaBuilder` camel-cases the property names.

| App | API | Category field | Priority fields | Default category |
| --- | --- | --- | --- | --- |
| Sonarr | `/api/v3` | `tvCategory` | `recentTvPriority`, `olderTvPriority` | `tv` |
| Radarr | `/api/v3` | `movieCategory` | `recentMoviePriority`, `olderMoviePriority` | `movies` |
| Lidarr | `/api/v1` | `musicCategory` | `recentMusicPriority`, `olderMusicPriority` | `music` |

- The common fields are `host`, `port`, `useSsl`, `urlBase`, `apiKey`, `username` and `password`. fusenet derives `host`, `port`, `useSsl` and `urlBase` from `fusenet_url`. The resource level carries `enable`, `protocol`, `priority`, `removeCompletedDownloads` and `removeFailedDownloads`.
- Each synced indexer gets `downloadClientId` set to the fusenet client's remote id, so an app that also has a real SABnzbd sends fusenet's grabs to fusenet ([C-m15](reviews/compat.md)).
- The indexer half follows Prowlarr's app sync, which the research read in source. fusenet reads the app's `/indexer/schema` at run time and fills only `baseUrl`, `apiPath`, `apiKey`, `categories`, `animeCategories`, `animeStandardFormatSearch` and `downloadClientId` ([prowlarr-api §3.1, §6.2](research/prowlarr-api.md)).
- Indexers get the feed key, not the full key ([HP8](#hp8-auth-first-run-and-exposure)). The download client gets the full key, because it controls the queue.
- The download-client half is new: Prowlarr never syncs download clients ([web-stack B2](research/web-stack-and-features.md)).
- Readarr and Whisparr are not Connect targets. Readarr is archived. Whisparr would be one more table row and waits for a user who asks.
- The sync repeats on indexer changes and every 6 hours. It converges by diffing desired and remote state, so a rerun changes nothing ([HP15](#hp15-config-authority-and-live-apply)).
- As built ([M10](#m10-connect-an-app-in-one-step)): the app tests an entry when it saves it, and `forceSave=true` passes only what the app calls a warning, so Sonarr takes an indexer that lists nothing in its categories and Radarr and Lidarr refuse it, with their own words, which the line for that indexer shows. A separate test call is the page's Test button and nothing else. An app lists a key as `********`, so `app_remote` has a `key_digest` and a changed key is an update ([the doc of the build](../../crates/fusenet-server/docs/connect-apps.md)).

## Architecture

### Process model

```mermaid
flowchart TB
  subgraph proc["fusenet serve: one process, one tokio runtime (4 workers, as the CLI)"]
    acc["accept loop (hyper-util): connection cap, header timeout"] --> http["axum router (dispatch table)"]
    http --> auth["auth: Host check, credentials, Access"]
    auth --> sab[SABnzbd API]
    auth --> pv1["Prowlarr /api/v1"]
    auth --> nz[Newznab feeds and download proxy]
    auth --> ui[UI pages, fragments, SSE]
    sab & pv1 & nz & ui --> core[Core: queue, history, categories, grab]
    core --> st[(Store handle)]
    core --> disp[Dispatcher task]
    disp --> eng[fusenet::Engine]
    disp --> fol[Follower task per active job]
    fol --> live[Live snapshot + broadcast]
    live --> ui
    core --> idx[Indexer client: limits, backoff, caps, cache]
    idx --> out[Outbound HTTP client]
    core --> cw[Config writer task]
  end
  st --> w["SQLite writer thread (one connection, WAL, group commit, owns nzb/)"]
  st --> r[SQLite reader pool on spawn_blocking]
  eng --> rayon[rayon post pool, one thread per core]
  eng --> blk[blocking pool: writers, journal, publish]
```

| Rule | Reason |
| --- | --- |
| First step of `run`: take an exclusive `flock` on `<data_dir>/fusenet.lock` (`fs4`, already a workspace dependency). Exit with a message naming the holder's pid if it is held. | Two processes on one data dir would both dispatch, and the loser would mark the winner's running job Failed ([E-F11](reviews/engine-state.md)). |
| Startup order: lock, open and migrate the store, sweep `nzb/tmp/`, bind the listener, reconcile, then serve and dispatch. | The sweep must finish before any add can write a temp file ([E-F8](reviews/engine-state.md)). Binding before reconcile means a port clash fails before any row changes. |
| One process, one runtime, and one engine slot in `AppState`. The slot is empty until the settings hold an enabled `[[server]]`. Once the slot holds an `Engine`, that `Engine` lives for the process life. | `Engine::new` refuses an empty server list (`ConfigError::NoServers`, `crates/fusenet/src/config.rs:170`), and the first server is added after start ([V1](reviews/v2-verify.md)). Dropping the last `Engine` clone aborts jobs ([engine-survey §4](research/engine-survey.md), `engine.rs:47-48`). |
| Runtime capped at 4 workers, as `fusenet download` (`crates/fusenet-cli/src/main.rs:109`). | Decode saturates long before that; the web layer adds little load. |
| Handlers never block a runtime thread. NZB parse, password hashing, file deletes, syncs, directory scans and statvfs go to `spawn_blocking`. Password hashing also waits on a semaphore of 1. | Keeps API latency flat while a job runs, and four logins cannot stall Sonarr's polls ([S-B8](reviews/build-security.md)). |
| Only the writer thread writes SQLite. It drains its channel into one transaction per wake (group commit). Reads use a pool of 4 connections. | One writer removes write contention. Group commit keeps one fsync per wake on a slow NAS disk ([E-F23](reviews/engine-state.md)). An add costs three fsyncs: the staged NZB file, the `nzb/` directory after its rename, and the WAL. Only the WAL fsync is grouped. S4 measured add-ack p99 at 5.1 ms on NVMe with `synchronous=FULL` everywhere ([S4](spikes.md#s4-store)). |
| Only the dispatcher calls `Engine::submit`. Only the dispatcher sends `pause`, `resume`, `cancel` and `suspend` through a job's `JobControl`. Handlers send it commands. | One owner of "what runs now" ([HP1](#hp1-a-one-job-engine-under-a-live-queue)). |
| A row is engine-owned from `submit` until its follower sees `wait()` resolve. The dispatcher submits nothing for that content meanwhile, and suspends the row first when a second row with that content outranks it. | A resubmit while the engine still owns the job id fails with `AlreadyRunning` or `WorkDirInUse` ([E-F4](reviews/engine-state.md)). |
| Only the config writer task writes `config.toml` ([HP22](#hp22-the-config-writer)). | Concurrent edits from the UI, app sync and `set_config` would clobber each other. |
| Graceful stop on SIGTERM: stop the listener, stop the dispatcher with a 2 s deadline, `Engine::shutdown()` with an 8 s deadline, let followers commit what finished, stop the writer last, write the clean-exit flag, exit. A second signal exits at once. The active row stays `active`: a job that ends `JobError::Interrupted` is never held ([V9](reviews/v2-verify.md)). | Docker kills after 10 s, and a cross-filesystem publish can take minutes. Restart handles whatever is left ([E-F21](reviews/engine-state.md)). |

### First run and the config file

`fusenet serve` finds its config file in this order ([V1](reviews/v2-verify.md)):

1. `--config <path>`, the flag the CLI already has.
2. The environment variable `FUSENET_CONFIG`.
3. The CLI's default: `$XDG_CONFIG_HOME/fusenet/config.toml`, else `~/.config/fusenet/config.toml` (`Env::config_path` in `crates/fusenet-config/src/env.rs`).

`[web] data_dir` defaults to the directory that holds the config file, so each deployment needs one volume.

| Deployment | Config file | `data_dir` |
| --- | --- | --- |
| Shell | The XDG default, or `--config` | The config file's directory |
| Docker | The image sets `FUSENET_CONFIG=/config/config.toml` and declares the volume `/config` | `/config` |
| Compose | `packaging/compose.yaml` mounts a volume at `/config` and uses the Docker image unchanged (the operator dropped the Unraid template for a sample Compose file on 2026-12-06) | `/config` |
| systemd | The unit runs `fusenet serve --config /var/lib/fusenet/config.toml` with `StateDirectory=fusenet`, so the config writer can replace the file under `ProtectSystem=strict` | `/var/lib/fusenet` |

What happens at start:

| State at start | What fusenet does |
| --- | --- |
| The config file is missing | The config writer creates it, and its directory if needed, with mode 0600 in a 0700 directory. The file holds the generated keys and `[web] listen`. If the file cannot be created, `fusenet serve` exits with a message that names the path and the three ways to choose another. |
| This data dir has never seeded categories (`meta.categories_seeded` absent) | The config writer adds `tv`, `movies` and `music` with `dir` equal to the name and `newznab` lists 5000, 2000 and 3000, then sets the flag. A user who deletes them does not get them back ([V14](reviews/v2-verify.md)). |
| No enabled `[[server]]` | The engine slot stays empty. Adds are accepted and queue as `waiting`. Nothing is submitted. Each waiting row shows `Queued` with the label `HELD: no news server configured`, and System shows a warning. No row changes phase, so nothing needs undoing later. |
| The first enabled server is saved (setup page, Settings, or an outside edit and a reload) | `settings.rs` builds the `Engine` into the slot, and the dispatcher starts submitting. No restart. |
| An engine exists, and a server edit arrives | Before M4: the edit is saved and the UI says it applies after a restart. From M4: `Engine::set_servers`. An edit that leaves no enabled server stops dispatch with the `HELD: no news server configured` label. A running job finishes with the servers it was submitted with. |

The setup page asks for the token, a password, one news server and the two download folders. The folder fields are filled with `/downloads/incomplete` and `/downloads/complete` when `/downloads` exists (the Docker layout), and otherwise with `incomplete` and `complete` under `data_dir`. The page writes them as `work_dir` and `[downloads] complete_dir`, so `fusenet download` reads the same folders.

### Crates and modules

New crates follow the workspace's naming. Existing crates change only as listed.

| Crate | Owns | Depends on |
| --- | --- | --- |
| `fusenet` (engine, changed) | The groundwork, phase 1 and phase 2 primitives in [Engine API changes](#engine-api-changes), and a `crash-points` cargo feature | unchanged |
| `fusenet-config` (new) | The one `Settings` type: parse, validate, resolve secrets (inline, `_env`, `_file`), and the file-safe writer of [HP22](#hp22-the-config-writer). Used by the CLI and the server. Moves `load`, `Env` and `parse_rate` out of `crates/fusenet-cli/src/config.rs`. | toml, toml_edit, serde |
| `fusenet-newznab` (new) | Pure Newznab: request model, caps and RSS reader, caps and RSS writer, the standard category tree, error codes, RFC 822 dates. No IO. | quick-xml |
| `fusenet-server` (new) | Everything `fusenet serve` runs. Modules below. Has its own `crash-points` feature. | fusenet, fusenet-config, fusenet-newznab, fusenet-nzb, axum, hyper, hyper-util, serde_urlencoded, multer, rusqlite, reqwest, askama, serde_json, flate2, getrandom |
| `fusenet-cli` (changed) | `serve`, `auth set-password`, `auth rotate-key`, and later `import` subcommands. Calls `fusenet_server::run`. Migrates to `JobError::kind()` and `fusenet-config`. | adds fusenet-server, fusenet-config |
| `fusenet-testserver` (changed) | Gains a fake Newznab indexer: a real HTTP server that serves caps, RSS and NZBs pointing at posts the NNTP server serves, and misbehaves on request. Example binary `serve-indexer`. | adds axum, fusenet-newznab |

`fusenet-server` modules. Each row is one owner; nothing else writes the state it owns.

| Module | Owns | Pure or IO |
| --- | --- | --- |
| `domain/` | `NzoId`, `Priority`, `Pp`, `CategoryName`, `Target`, `JobRow`, `Phase`, `Hold`, `Outcome`, `FailKind`, ordering, the dispatch rule, the folder-name picker | pure |
| `store/` | Schema, migrations (`PRAGMA user_version`, about 30 lines, no crate), the writer actor, the `nzb/` files, read queries | IO |
| `dispatch.rs` | Which job the engine runs; submit, suspend, cancel, holds and probes; restart reconciliation | IO |
| `follow.rs` | Per active job: reads `events()`, samples `progress()`, timestamps the stage log, hands the outcome to `post.rs` | IO |
| `post.rs` | Server steps after `wait`: store the step input, acknowledge the engine, deobfuscate, set permissions, (M11) script, then the outcome | IO, with the rename planner pure |
| `live.rs` | The in-memory snapshot (speed, per-job progress, active stage, holds) and one coalescing broadcaster at 1 Hz | in memory |
| `grab.rs` | Release lookup, NZB fetch through `indexers/`, validation, add | IO |
| `indexers/` | Indexer client, caps cache, limits, backoff, the shared response cache, fan-out search, dedup, ranking | IO, with dedup and rank pure |
| `outbound.rs` | The one reqwest client: address classifier, redirect policy, resolver hook, body caps | IO, with the classifier pure |
| `redact.rs` | The secret-value set and the name rules every log line and stored URL passes through | pure |
| `config_writer.rs` | The writer task of [HP22](#hp22-the-config-writer) | IO |
| `http/accept.rs` | The accept loop: connection cap, header and idle timeouts | IO |
| `http/router.rs` | The [dispatch table](#url-dispatch), base-URL handling, the `/api` body rule | pure routing |
| `http/auth.rs` | Host check, credentials to `Access`, the setup token, login throttling | pure plus the session lookup |
| `http/sab/` | `SabParams`, the typed `SabRequest` enum, response structs, formatters, JSON writer, XML writer (M11) | pure mapping |
| `http/prowlarr/` | `/api/v1` Tier 2 handlers and response structs | thin |
| `http/newznab/` | Per-indexer and aggregate feeds, download proxy | thin over `fusenet-newznab` |
| `http/native/` | `/native/v1` JSON for the UI's script and for tests | thin |
| `ui/` | askama templates, the vendored htmx files, the CSS, the asset table with ETags | templates |
| `apps/` | Connect an app, app sync | IO, with the diff pure |
| `settings.rs` | Live apply of a changed `Settings`: the engine slot, rate limit, servers, categories, indexers, web security keys | IO |
| `crash.rs` | `crash_point!(name)`: aborts when `FUSENET_CRASH_AT` names the point; compiled out without the feature | test support |

### Domain types

Sketches. Names are binding; bodies are the builder's.

```rust
/// "SABnzbd_nzo_" followed by 8 characters from [a-z0-9]. Random, stored, never reused.
/// Input parsing accepts [a-z0-9_], the alphabet SABnzbd itself emits.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct NzoId(String);

/// SABnzbd's numbers. Paused (-2) is the `paused` flag, not a priority. Default (-100)
/// resolves to the category's priority at add time and is never stored.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority { Low = -1, Normal = 0, High = 1, Force = 2 }

/// SABnzbd `pp`: 0 download only, 1 +repair, 2 +unpack, 3 +delete.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pp { Download, Repair, Unpack, UnpackDelete }

/// Where the job's folder goes: `output_dir.join(folder)`. Resolved and stored at add.
/// Mutable until the engine has a work dir for the job's content; frozen from then on.
pub struct Target { pub output_dir: PathBuf, pub folder: String }

/// What a job has once its NZB is stored.
pub struct Fetched { pub content: JobId, pub target: Target }

pub struct JobRow {
    pub nzo_id: NzoId,
    pub name: String,                  // job name shown in the queue
    pub category: CategoryName,        // "*" when none
    pub priority: Priority,
    pub paused: bool,
    pub position: i64,                 // order within a priority
    pub pp: Pp,
    pub passwords: Vec<String>,
    pub source: Source,
    pub release: Option<ReleaseLink>,  // copied indexer name and title, plus the id while it lives
    pub bytes_total: u64,
    pub bytes_done: u64,               // persisted at suspend and hold, so progress never jumps back
    pub strikes: u8,                   // ends in a row with the same hold cause and no new bytes (HP20)
    pub added: Timestamp,
    pub first_submit: Option<Timestamp>,
    pub phase: Phase,
}

pub enum Source { Upload { file_name: String }, Url { url: String }, Local { path: PathBuf }, Watched { file_name: String }, Grab { origin: GrabOrigin } }
pub enum GrabOrigin { Ui, ApiV1, NewznabLink }

pub enum Phase {
    Grabbing { attempts: u32, next_try: Timestamp },   // no NZB yet, so no content and no target
    Queued { nzb: Fetched, state: QueueState },
    Finished(Outcome),
}

pub enum QueueState {
    Waiting,                           // queued, not submitted
    Held(Hold),                        // waiting for a cause outside the job to clear
    Active { post: Option<PostStep> }, // submitted; the live stage is in `live.rs`, not the DB
}

pub enum Hold {
    Servers { since: Timestamp, next_probe: Timestamp },     // no server delivers an article
    Disk { needed: u64, path: PathBuf, since: Timestamp },   // this job does not fit on `path`'s disk
    Busy { since: Timestamp, next_try: Timestamp },          // work dir in use elsewhere, or an I/O error
}

pub enum PostStep { Moving, Running }  // Running exists from M11 (scripts)

pub enum Outcome {
    Completed { nzb: Fetched, storage: PathBuf, finished: Timestamp },
    /// `nzb` is `None` only for a failed fetch. `journal_untrusted` is set by the
    /// power-loss rule, and a retry discards the work dir first.
    Failed { nzb: Option<Fetched>, kind: FailKind, message: String, storage: Option<PathBuf>,
             journal_untrusted: bool, finished: Timestamp },
}

/// What the live snapshot says about an Active job. Never persisted.
pub enum LiveStage { Submitted, Downloading, Fetching, PausedInPlace, Verifying, Repairing, Extracting, Moving, Running }
```

Illegal states this shape rules out: a finished job with no outcome, a grabbing job with a content hash or a target, a queued job without them, a completed job without them, a stored "Default" or "Paused" priority, a server step on a job that is not active, and a live stage that outlives a restart ([V16](reviews/v2-verify.md)). The SQL CHECKs in [Data model](#data-model) rule out the same states in the stored row, because the table is flat.

### Job lifecycle

```mermaid
stateDiagram-v2
  [*] --> Grabbing: addurl
  [*] --> Waiting: addfile, addlocalfile, watched folder, grab
  Grabbing --> Waiting: NZB fetched and valid
  Grabbing --> Failed: gave up, NZB invalid, or address refused
  Waiting --> Active: dispatcher submits the head
  Waiting --> Held: submit refused, disk too small
  Active --> Waiting: suspend returned Suspended (M4)
  Active --> Held: server failure and the probe fails, or disk full mid-job
  Held --> Waiting: probe delivered, or space returned
  Active --> Moving: engine wait() Ok
  Moving --> Running: job has a script (M11)
  Moving --> Completed: no script
  Running --> Completed: script exit 0
  Running --> Failed: script exit not 0
  Active --> Failed: engine wait() Err that no hold covers, or a third strike
  Active --> Active: restart (resubmit resumes from the journal)
  Waiting --> Failed: duplicate policy "fail"
  Held --> Failed: Fail now
  Failed --> Waiting: retry (new nzo_id, same NZB, same target)
  Failed --> Moving: retry of a failed script while its folder is there (same nzo_id)
  Failed --> Grabbing: retry of a failed fetch
  Completed --> [*]
  Failed --> [*]
```

`Moving` and `Running` are server steps after the engine finishes. They exist so that history never says `Completed` before every step that touches the folder has finished ([HP4](#hp4-folder-layout-and-the-completed-download-handoff)). `Held` never passes through `Failed`, so the arrs never see a Failed row for an outage ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)).

### Data model

SQLite at `<data_dir>/fusenet.db`, WAL, `foreign_keys=ON`, `synchronous=FULL` (S4 may change this to `NORMAL`, see [M1](#m1-spikes-that-need-the-new-crates)), `cache_size=-512`, file mode 0600 in a 0700 directory. Queue and history are one table: a job's `nzo_id` and row never move, and finishing a job is one `UPDATE`. Every table whose ids other rows point at uses `AUTOINCREMENT`, so a deleted id is never reused ([E-F13](reviews/engine-state.md)).

```sql
CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);
-- keys: link_secret (32 random bytes), history_counter (SABnzbd last_history_update),
--       boot_id (/proc/sys/kernel/random/boot_id at start), clean_exit (0 or 1),
--       pause_reasons (JSON set: user, disk), pause_until (epoch seconds, pause_int),
--       setup_token_hash (until the first password is set), indexer_ids_used (JSON list),
--       categories_seeded (set once the default categories were written)

CREATE TABLE job (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  nzo_id         TEXT NOT NULL UNIQUE,
  content        BLOB,                         -- JobId, 32 bytes; NULL while grabbing or after a failed fetch
  name           TEXT NOT NULL,
  output_dir     TEXT,                         -- absolute; set at add, frozen once the engine has a work dir
  folder         TEXT,                         -- engine-safe, numbered; set at add, frozen once the engine has a work dir
  category       TEXT NOT NULL DEFAULT '*',
  priority       INTEGER NOT NULL,             -- -1..2
  paused         INTEGER NOT NULL DEFAULT 0,
  position       INTEGER NOT NULL,
  pp             INTEGER NOT NULL,             -- 0..3
  script         TEXT,                         -- NULL until M11
  passwords      TEXT NOT NULL DEFAULT '[]',   -- JSON list
  source         TEXT NOT NULL,                -- upload, url, local, watched, grab
  source_name    TEXT,                         -- file name, path, or the URL with key values blanked
  fetch_url      TEXT,                         -- the real addurl URL; kept for grabbing and failed-fetch rows only
  grab_origin    TEXT,                         -- ui, api_v1, newznab_link
  release_id     INTEGER REFERENCES release(id) ON DELETE SET NULL,
  release_indexer TEXT,                        -- copied at link time, survives the release prune
  release_title  TEXT,
  grab_attempts  INTEGER NOT NULL DEFAULT 0,
  next_try       INTEGER,
  hold           TEXT CHECK (hold IN ('servers','disk','busy')),
  hold_needed    INTEGER,                      -- bytes, for a disk hold
  hold_path      TEXT,                         -- the directory on the short disk, for a disk hold
  hold_since     INTEGER,
  strikes        INTEGER NOT NULL DEFAULT 0,   -- HP20: ends in a row with one hold cause and no new bytes
  bytes_total    INTEGER NOT NULL DEFAULT 0,
  bytes_done     INTEGER NOT NULL DEFAULT 0,
  files_total    INTEGER NOT NULL DEFAULT 0,
  added          INTEGER NOT NULL,             -- epoch seconds
  phase          TEXT NOT NULL CHECK (phase IN ('grabbing','waiting','held','active','finished')),
  first_submit   INTEGER,                      -- when the dispatcher first submitted; display only (V21)
  started        INTEGER,
  post_step      TEXT CHECK (post_step IN ('moving','running')),
  post_input     TEXT,                         -- JSON {files:[...], renames:[{from,to}]}, set with post_step
  script_started INTEGER,
  outcome        TEXT CHECK (outcome IN ('completed','failed')),
  fail_kind      TEXT,
  fail_message   TEXT,
  storage        TEXT,
  storage_kind   TEXT CHECK (storage_kind IN ('work','published')), -- a failed job's storage: the engine's, or the folder its server step published to
  finished       INTEGER,
  download_secs  INTEGER,
  postproc_secs  INTEGER,
  bytes_fetched  INTEGER,
  stage_log      TEXT,                         -- JSON [{name, actions:[...]}]
  script_line    TEXT,
  label          TEXT,                         -- ALTERNATIVE, DUPLICATE
  archived       INTEGER NOT NULL DEFAULT 0,   -- SABnzbd history archive
  journal_untrusted INTEGER NOT NULL DEFAULT 0, -- set by the power-loss rule on a retryable Failed row
  CHECK ((phase = 'finished') = (outcome IS NOT NULL)),
  CHECK (phase <> 'grabbing' OR content IS NULL),
  CHECK (phase NOT IN ('waiting','held','active') OR (content IS NOT NULL AND folder IS NOT NULL)),
  CHECK ((phase = 'held') = (hold IS NOT NULL)),
  CHECK (outcome IS NULL OR content IS NOT NULL OR folder IS NULL),
  CHECK (post_step IS NULL OR phase = 'active'),
  CHECK (outcome <> 'completed' OR (storage IS NOT NULL AND content IS NOT NULL AND folder IS NOT NULL)),
  CHECK (journal_untrusted = 0 OR outcome = 'failed')
);
CREATE INDEX job_queue   ON job(phase, priority DESC, position) WHERE phase != 'finished';
CREATE INDEX job_history ON job(finished DESC) WHERE phase = 'finished';
CREATE INDEX job_content ON job(content);
CREATE INDEX job_target  ON job(output_dir, folder COLLATE NOCASE);

CREATE TABLE release (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  indexer_id   INTEGER NOT NULL,
  guid         TEXT NOT NULL,
  title        TEXT NOT NULL,
  size         INTEGER,
  posted       INTEGER,
  category     INTEGER,                        -- Newznab number
  upstream_url TEXT NOT NULL,                  -- the indexer key replaced by {{indexer_key}}
  info_url     TEXT,                           -- http or https only, else NULL
  content      BLOB,                           -- JobId of the last NZB served for it
  content_at   INTEGER,                        -- when; repeats within 24 h come from nzb/
  last_seen    INTEGER NOT NULL,
  UNIQUE (indexer_id, guid)
);

CREATE TABLE grab (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  release_id  INTEGER REFERENCES release(id) ON DELETE SET NULL,
  indexer_id  INTEGER NOT NULL,
  at          INTEGER NOT NULL,
  origin      TEXT NOT NULL,
  user_agent  TEXT,
  content     BLOB,                            -- JobId of the bytes served, NULL on failure
  ok          INTEGER NOT NULL,
  from_cache  INTEGER NOT NULL DEFAULT 0,
  error       TEXT
);
CREATE INDEX grab_content ON grab(content, at);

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
CREATE TABLE app_remote (app TEXT NOT NULL, kind TEXT NOT NULL, local_id INTEGER NOT NULL, -- 0 for the download client
  remote_id INTEGER NOT NULL, key_digest BLOB, -- SHA-256 of the key the entry was last given; the app shows `********`
  PRIMARY KEY (app, kind, local_id));
```

Files beside the database. Directories are 0700 and files 0600.

| Path | Content | Written by |
| --- | --- | --- |
| `<data_dir>/fusenet.lock` | The data-dir lock | `run`, first step |
| `<data_dir>/nzb/tmp/<random>` | An NZB being added | the request handler; swept at startup |
| `<data_dir>/nzb/<content hex>.nzb` | The decompressed NZB, content-addressed, so identical bytes share one file | the writer thread only: rename from `tmp/`, fsync `nzb/`, then the row commit, in one step ([E-F8](reviews/engine-state.md)) |
| `<data_dir>/backups/` | `VACUUM INTO` copies before a migration | the writer, into a file it created empty with mode 0600 first |
| `<data_dir>/secrets.toml` | Keys generated at first run when the configured key source is read-only | the config writer |
| `<work_dir>/<content hex>/` | The engine's work dir and journal | the engine |
| `<output_dir>/<folder>/` | The finished job | the engine's publish, then `post.rs` |

Retention ([E-F8](reviews/engine-state.md), [C-m8](reviews/compat.md), [E-F29](reviews/engine-state.md)):

- The writer deletes an NZB file in the same step that removes or finishes the last row that needs it. A row needs its NZB while it is waiting, held or active, and while it is Failed and retryable. A Completed row, archived or not, does not need it.
- The download proxy keeps each NZB it served for 24 h, for repeat downloads ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)). The writer's hourly prune lists `nzb/` and deletes `nzb/<content>.nzb` when the newest `grab.at` for that content is over 24 h old, or no grab names it, and no waiting, held, active or retryable Failed row has that content. The same prune removes a file left by a crash at `after_nzb_rename`. Without it, every NZB that Sonarr fetched and then rejected or sent elsewhere would stay forever ([V7](reviews/v2-verify.md)).
- Pruning a Failed row also calls `Engine::discard` for its work dir unless another row has the same content.
- A failed job's partial files are deleted a week after it failed, through `Engine::discard`, and its row stays; a retry after that downloads everything again from the stored NZB (the operator, 2026-12-22). The files stay while a job that is not finished has the same content, and while any failure of that content, or the directory's journal, is younger than a week. Without it they stayed for good, up to the size of the post for each failed job.
- `release` rows older than 30 days that no `job` row references are pruned hourly. A referenced release stays. The job row keeps a copy of the indexer name and title in any case, so history never shows a wrong release.
- `indexer_event` and `grab` older than 90 days and `warning` beyond 1,000 rows are pruned hourly. A pruned grab that served an app stays counted in `grab_pruned`, for `/metrics`. History follows `history_retention` (keep all by default).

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
data_dir = "/config"                  # fusenet.db, nzb/, logs, backups; default: the config file's directory
tls_cert_file = ""                    # built-in HTTPS (M12): a PEM chain, the server's certificate first; with tls_key_file; after a restart
tls_key_file = ""                     # its key: PKCS#8, SEC1 or PKCS#1 in PEM. Both paths, or neither, which is plain HTTP for a reverse proxy
api_key_file = "/run/secrets/fusenet_api_key"   # api_key | api_key_env | api_key_file
nzb_key = "..."                       # SABnzbd level 1
feed_key = "..."                      # Newznab feeds and download links only
prowlarr_api_key = ""                 # optional second full key, for imported Prowlarr setups
password_hash = "pbkdf2-sha256$600000$<salt>$<hash>"
auth = "required"                     # required | local_bypass | external
local_networks = []                   # local_bypass only; CIDRs whose peers skip the UI password
auth_header = ""                      # external only, for example "Remote-User"
trusted_proxies = ["192.168.1.5"]     # the reverse proxy's own address, never a whole Docker range
allowed_hosts = []                    # added to the automatic Host allow-list; never "no check"

[downloads]
complete_dir = "/downloads/complete"
download_free = "10GB"                # pause downloading below this
bandwidth_max = "100MB/s"             # what speedlimit percent means
default_pp = 3
permissions = ""                      # for example "0775"; applied to the job folder and files at publish
watch_dir = ""                        # NZBs dropped here are added, then moved to watch_dir/added/
no_dupes = "off"                      # off | discard | pause | fail | tag
history_retention = "all"             # all | days:N | number:N
local_roots = []                      # addlocalfile allowed only under these
addurl_allowed_hosts = []             # private hosts the NZB key may fetch from
scripts_dir = ""                      # M11; settable in this file only, never through an API

[[category]]
name = "tv"
dir = "tv"                            # relative, one or more normal components; a full path only in this file or from a signed-in session (Settings, Categories)
pp = 3                                # omitted: inherit from "*"
priority = "default"
script = ""                           # M11
newznab = [5000]                      # Newznab categories this category covers (5000 covers 5xxx)

[[indexer]]
id = 3                                # stable 1..999; an id once used is never given to another indexer
name = "NZBgeek"
url = "https://api.nzbgeek.info"
api_path = "/api"
api_key_env = "NZBGEEK_KEY"
enabled = true
allow_private = false                 # true lets this indexer and its links reach LAN and tailnet addresses
priority = 25
query_limit = 100                     # per limits_unit; omitted: unlimited
grab_limit = 10
limits_unit = "day"
timeout = "15s"
additional_parameters = ""
download = "proxy"                    # proxy | redirect

[[app]]
name = "sonarr"
kind = "sonarr"                       # sonarr | radarr | lidarr
url = "http://sonarr:8989"
api_key_env = "SONARR_KEY"
fusenet_url = "http://fusenet:7272"   # how the app reaches fusenet
category = "tv"
sync = "full"                         # full | off
```

Rules ([web-stack A3](research/web-stack-and-features.md)):

- Every write goes through the config writer ([HP22](#hp22-the-config-writer)).
- Secrets are never echoed. The API and the UI return `**********`, and writing that value back keeps the stored secret. The [secret fields](#secret-fields) table lists who may read what.
- A missing `api_key`, `nzb_key` and `feed_key` are generated on first run (32 hex characters). They go to `config.toml`, or to `<data_dir>/secrets.toml` when the configured source is an `_env` or a read-only `_file`, or when `config.toml` cannot be replaced atomically. `password_hash` follows the same rule ([HP22](#hp22-the-config-writer)).
- A UI edit of a field whose secret comes from `_env` or `_file` is refused with an explanation.

### URL dispatch

One table, matched in order: the first row that matches wins. Every route below also exists under `url_base`. `routes.rs` pins every row and the order.

| # | Method and path | Condition | Goes to | Auth |
| --- | --- | --- | --- | --- |
| 1 | `GET, POST /api`, `/api/`, `/sabnzbd/api`, `/sabnzbd/api/` | `mode` present | SABnzbd API | by mode level ([HP8](#hp8-auth-first-run-and-exposure)) |
| 2 | same paths | no `mode`, `t` present | Aggregate Newznab (alias of row 5) | feed key or full key |
| 3 | same paths | no `mode`, no `t`, and either an `X-Api-Key` header or no parameters in the merged set | Prowlarr `{"current":"v1","deprecated":[]}` | full key |
| 4 | same paths | no `mode`, no `t`, otherwise | SABnzbd, which gives a missing mode the level of a mode it does not know: a caller with no key gets `403 API Key Required`, a wrong key or the NZB or feed key `403 API Key Incorrect`, and the full key `{"status":false,"error":"not implemented"}` (200), as 4.5.4 does (`err_no_mode` carries the key) | full key |
| 5 | `GET /newznab/api` | | Aggregate Newznab | feed key or full key |
| 6 | `GET /{id}/download`, `GET /api/v1/indexer/{id}/download` | `id` is 1 to 999 | NZB download proxy | feed key or full key, and the signed `link` token ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)) |
| 7 | `GET /{id}/api`, `GET /api/v1/indexer/{id}/newznab` | `id` is 1 to 999 | Per-indexer Newznab | feed key or full key |
| 8 | `* /api/v1/*` | | Prowlarr Tier 2 JSON; anything else 404 | full key |
| 9 | `GET /ping` | | `{"status":"OK"}` | none |
| 10 | `GET /metrics` | | Prometheus text | full key |
| 11 | `* /native/v1/*` | | fusenet's own JSON and SSE for the UI script and tests | session or full key |
| 12 | `GET /static/{hashed name}` | | Vendored assets, `Cache-Control: immutable` | none |
| 13 | `GET, POST /setup` | no password set | First-run page | setup token |
| 14 | `GET, POST /login`, `POST /logout` | | Session | none |
| 15 | `GET /`, `/queue`, `/history`, `/search`, `/series/*`, `/indexers`, `/settings/*`, `/system/*` and their fragment routes | | UI | session |
| 16 | `GET /calendar.ics` | | The calendar feed | calendar key |
| 17 | `* /sonarr`, `* /radarr` and everything under them | | The part of Sonarr's and Radarr's `/api/v3` that Seerr uses; anything else 404. `/sonarr/series/{id}` and `/radarr/movie/{id}` redirect to the page | full key, none for the redirects |

Rows 6 and 7 come before row 8, so `/api/v1/indexer/{id}/download` and `/newznab` never reach the Tier 2 handler ([C-m12](reviews/compat.md), [S-A15](reviews/build-security.md)).

**Reading an `/api` request.** Clients send parameters in the query, in a urlencoded body, in multipart fields, or with no body and no `Content-Type` at all (Prowlarr's `addurl` is a POST with every parameter in the query and `Content-Length: 0`, [C-M5](reviews/compat.md)). One rule covers them all and also bounds what an unauthenticated caller can make the server read ([S-B7](reviews/build-security.md)):

```text
1. Parse the query. Read X-Api-Key and Authorization headers.
2. Read the body whatever the Content-Type says. No extractor that checks the type runs on /api.
   - Before a valid key has been seen (query, header, or an earlier field), everything read
     from the body, framing included, is capped at 64 KiB in total. The cap lifts when a
     valid key is seen. Without it a body of many small fields, or one multipart header with
     no end, is read whole and held (S3).
   - no body, or a missing or unknown Content-Type: no body parameters.
   - application/x-www-form-urlencoded: read at most 64 KiB, parse with serde_urlencoded.
   - multipart/form-data: parse field by field with multer, in order.
       Each non-file field is capped at 64 KiB, before and after the key.
       Before a valid key: a file part is refused with 403.
       After a valid key: a file part streams to nzb/tmp/ with the 100 MiB cap, at most
       4 file parts, and at most 64 KiB of framing (boundaries, part headers, a preamble).
   - A field, urlencoded body, file part or pre-key total over its cap is refused with 413.
3. Merge: query first, then urlencoded body, then multipart fields. For repeated keys the first value wins.
4. Route on the merged set:
     "mode" present          -> SABnzbd
     elif "t" present        -> aggregate Newznab
     elif X-Api-Key present  -> Prowlarr API meta
     elif nothing at all     -> Prowlarr API meta (401 without a key)
     else                    -> SABnzbd with no mode: 403 without the full key, "not implemented" with it
5. At most 4 bodies from callers with no valid key are read at once. A fifth waits, then gets 503.
   At most 4 wait at once, and one more gets 503 at once: callers with no valid key hold at
   most 8 requests in flight, which the connection cap never evicts.
```

- **Methods and trailing slashes.** A method a row does not list answers 405 (`PUT /api`, `POST /newznab/api`). `{base}/`, `/api/v1/` and `/native/v1/` are routes of their own, because a nested root and a `{*rest}` capture do not match them. Other trailing slashes (`/queue/`) are 404 ([S3](spikes.md#s3-dispatch-table)).

- **Why the split is safe.** No SABnzbd client sends `t`, and no Newznab client sends `mode` ([sabnzbd-api §2.1](research/sabnzbd-api.md), [prowlarr-api §2.1](research/prowlarr-api.md)). Homarr's Prowlarr test sends `GET /api` with `X-Api-Key` ([prowlarr-api §3.3](research/prowlarr-api.md)). The only SABnzbd fixture with no mode carries `apikey` and `output` in the query, and still gets 4.5.4's answer, because its key is the full key.
- **Proof against real request shapes.** `crates/fusenet-server/tests/client-requests/` holds request shapes written from client source, one file per entry with a citation, and `routes.rs` routes every entry ([Testing strategy](#client-request-corpus)). Fixtures recorded with curl are not enough, because curl adds a `Content-Type` that Prowlarr does not send.
- **`/sabnzbd/api`.** SABnzbd 4.5.4 answers it only when its own `url_base` is `/sabnzbd` (`version_sabnzbd_prefix` is a 404). fusenet answers it always, because many installs and Dashy default to that prefix. This is a deliberate difference.
- **Per-indexer ids** are 1 to 999 because Prowlarr's app-sync regex `/(\d{1,3})(/api)?/?$` reads at most three digits ([prowlarr-api §3.1](research/prowlarr-api.md)). The importer keeps Prowlarr's ids. An id is never reused after its indexer is deleted (`meta.indexer_ids_used`), because Sonarr caches caps per URL for 7 days ([C-m4](reviews/compat.md)).

**Base URL and reverse proxies.**

| Setting | Behaviour |
| --- | --- |
| `url_base = ""` | Routes at the root. |
| `url_base = "/fusenet"` | Routes match with the prefix. A request without the prefix is accepted too, so a proxy that strips the prefix still works. A path matches the prefixed form first. |
| Reserved bases | `url_base` cannot be the first segment of any row of the table (`/api`, `/sabnzbd`, `/newznab`, `/native`, `/static`, `/ping`, `/metrics`, `/setup`, `/login`, `/logout`, `/queue`, `/history`, `/search`, `/series`, `/indexers`, `/settings`, `/system`) or a number. Validation derives the list from the table in `routes.rs`, so a new row cannot be forgotten; seven of these make axum panic while it builds the router ([S3](spikes.md#s3-dispatch-table)). |
| Links fusenet writes (RSS download links, redirects, cookie `Path`) | `public_url` when set. Otherwise the request's scheme and `Host`, plus `url_base`. `X-Forwarded-Proto`, `X-Forwarded-Host` and `X-Forwarded-Prefix` count only when the TCP peer is in `trusted_proxies`. |
| Forwarded headers from a peer not in `trusted_proxies` | Ignored for links. The request is never local. A health warning on System says "requests arrive with X-Forwarded-* from <peer>, which is not a trusted proxy; set `trusted_proxies` or `public_url`" ([C-m11](reviews/compat.md)). |

The request's `Host` is the right default for feed links: Sonarr reached fusenet with that host, so it can reach the link. Prowlarr builds its links the same way (**read**, `NewznabController` line 63 and `GetServerUrl`, [C, checked and sound](reviews/compat.md)).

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
  H->>H: key from query is valid (level 1), stream file part to nzb/tmp/<random> with the cap, gunzip
  H->>H: parse NZB on spawn_blocking (validate, title, bytes_total, files_total), content = SHA-256
  H->>W: add(tmp path, row): category tv, priority from category, output_dir and folder picked
  W->>W: rename into nzb/<content>.nzb, fsync nzb/, INSERT job (phase waiting), link grab by content
  W-->>H: committed
  H-->>S: {"status":true,"nzo_ids":["SABnzbd_nzo_k3j9x2ab"]}
  H->>D: queue changed
  D->>D: head = highest priority, not paused, not held, lowest position
  D->>W: first_submit = now, phase active
  D->>E: submit(bytes, JobOptions{output_dir, name: folder, passwords, pp})
  E-->>D: JobHandle (name equals folder, asserted)
  D->>F: follow(handle.wait, handle.events, handle.progress), and D keeps handle.controller()
  loop every Sonarr poll (about 1 min)
    S->>H: mode=queue&start=0&limit=0&category=tv, then mode=history&start=0&limit=60&category=tv
    H-->>S: rows from the store, live fields from the snapshot
  end
  E-->>F: wait() Ok(JobReport)
  F->>W: post_step moving, post_input {files, planned renames}
  F->>E: acknowledge(content): the engine drops its finished record
  F->>F: renames (idempotent), permissions
  F->>W: phase finished, outcome completed, storage, stage_log, NZB file released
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
    I->>W: indexer_event(query), upsert release rows (key replaced by placeholder)
    I-->>B: SSE fragment: this indexer's rows and status chip
  end
  B->>U: POST /search/grab {release, category}
  U->>I: grab(release): limits, backoff, fetch through the outbound client
  I->>X: GET upstream_url (placeholder replaced by the key)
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
  participant C as Response cache (5 min, 8 MiB, parsed items)
  participant X as Indexer 3
  participant W as SQLite writer
  S->>N: GET /3/api?t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100&apikey=FEED
  N->>N: check key, indexer 3 enabled, not in backoff
  N->>C: lookup upstream request without apikey
  alt cache miss
    N->>N: query limit left? else 429 + Retry-After
    N->>X: GET .../api?t=tvsearch&cat=...&apikey=INDEXER_KEY
    X-->>N: RSS
    N->>C: store parsed items
    N->>W: indexer_event(rss, user agent), upsert releases
  end
  N-->>S: RSS from the items, links rewritten per request to /3/download?apikey=FEED&link=TOKEN&file=TITLE
  Note over S: hours or days later, after a delay profile
  S->>N: GET /3/download?apikey=FEED&link=TOKEN&file=...
  N->>N: check key, verify HMAC over (3, release, issued), path id equals release.indexer_id
  alt release.content served within 24 h
    N->>N: read nzb/<content>.nzb
  else
    N->>N: grab limit and backoff
    N->>X: GET upstream_url (every hop re-checked by the outbound client)
    X-->>N: NZB
    N->>N: validate, content = SHA-256 of the bytes
  end
  N->>W: grab row (origin newznab_link, content, from_cache)
  N-->>S: 200 application/x-nzb, the same bytes
  S->>N: POST /api?mode=addfile (those bytes)
  Note over N: add finds the newest grab with this content, links release_id to the job
```

The query limit is checked only on a cache miss. A cache hit costs the indexer nothing, and a 429 would make Sonarr back off the indexer (`HttpIndexerBase` lines 245-248, [C-m2](reviews/compat.md)). The cache stores parsed upstream items, never rewritten responses, so a forged `Host` on one request cannot put its links into another app's feed ([S-B16](reviews/build-security.md)).

### Sequence: restart recovery

```mermaid
sequenceDiagram
  participant M as main
  participant W as SQLite writer
  participant D as Dispatcher
  participant E as Engine
  M->>M: flock data_dir/fusenet.lock
  M->>W: open DB, migrate (VACUUM INTO a 0600 backup first if a migration runs)
  M->>W: sweep nzb/tmp/, read boot_id and clean_exit, set clean_exit = 0
  M->>M: bind the listener
  opt the settings hold an enabled server
    M->>E: Engine::new(settings) into the engine slot
  end
  M->>D: start(reconcile = true)
  D->>W: rows with phase grabbing: schedule the next try
  opt unclean stop across a reboot (boot_id differs and clean_exit is 0)
    D->>E: discard(content) for every waiting, held or active row with a work dir
    D->>W: journal_untrusted = 1 on every retryable Failed row
  end
  D->>W: rows with phase active
  loop each active row (at most one before M13)
    alt post_step set (the engine had finished)
      D->>E: acknowledge(content), idempotent
      D->>D: redo the renames in post_input (skip when from is gone and to exists)
      D->>W: outcome (a script that started is not rerun from M11, history says so)
    else engine work, and the engine slot holds an Engine
      D->>E: submit(same bytes, same output_dir and folder, same options)
      alt Ok(handle)
        E-->>D: resumes from the journal, or finished_earlier with the file list
      else OutputExists
        D->>W: no work dir for the content: re-pick the folder, commit, submit again; else failed, "output folder occupied: <path>"
      else DiskFull, AlreadyRunning, WorkDirInUse, Io
        D->>W: held (disk or busy), as the SubmitError table in HP1 says
      else InvalidNzb, NothingToDownload, WorkDirMismatch
        D->>W: failed with the error's kind and text
      end
    end
  end
  D->>W: rows with phase waiting or held whose NZB file is missing become failed ("NZB file lost")
  D->>E: leftovers() not owned by any row: logged and listed by /native/v1/orphans, never deleted silently
  D->>D: continue the queue
```

`OutputExists` at a resubmit can no longer mean "the engine finished and the record was lost". The engine keeps its finished record until the server acknowledges it ([Engine groundwork](#groundwork-before-the-slice)), so that case returns `finished_earlier`. `OutputExists` with a work dir for the content therefore means the target holds something else, and recording `Completed` would make Sonarr import the wrong files ([S-A5](reviews/build-security.md)). `OutputExists` with no work dir means the engine has done nothing for the content yet, so the folder is not frozen and the server picks the next free number ([V21](reviews/v2-verify.md)). The engine checks the target before it creates the work dir (`prepare`, `engine.rs:479-489`), so the work dir is a reliable sign.

### Indexers, presets and the Newznab client

- **Protocol.** Generic Newznab only. Every private usenet indexer in Prowlarr is a Newznab preset: a name, a URL, an API path and default categories ([prowlarr-api §4](research/prowlarr-api.md)).
- **Presets.** fusenet ships its own short list in `fusenet-server/src/indexers/presets.rs`: name, URL, API path and default categories, typed by hand. URLs and API paths are facts, so no GPL definition file is copied ([web-stack A6](research/web-stack-and-features.md)). Tabula Rasa's `/api/v1/api` path is the one non-default path the research found.
- **Reader.** `fusenet-newznab` reads caps and RSS by hand with quick-xml and records what it could not parse instead of failing the whole feed. It accepts the size from `newznab:attr size` or the enclosure length, the date from `usenetdate` or `pubDate`, and an `<error code description>` root as an error ([prowlarr-api §2.6, §3.2](research/prowlarr-api.md)). Entities: the five predefined ones, numeric references, and a fixed table of HTML named entities. DTD-declared entities are never resolved, and `DOCTYPE` is ignored, as `fusenet-nzb` does (`crates/fusenet-nzb/src/parse.rs:170, 262-263`). A billion-laughs caps document parses with bounded memory ([S-B17](reviews/build-security.md)).
- **Known indexer quirks.** Page on a short page, never on `total` (DOGnzb always reports 100). Send `season=00`, not `0` (NNTmux). Fall back to `t=search&q=` for id-less movie, music and book searches (Sphinx indexers). Read `<newznab:apilimits>` when present (nZEDb and NNTmux). Send `extended=1` on every search: without it an indexer lists only `category` and `size`, and NZBgeek and DrunkenSlug leave out `grabs`, the ids and `usenetdate`. Source: [prowlarr-api §4](research/prowlarr-api.md).
- **Writer.** RSS out follows Prowlarr's shape: `newznab` namespace, `guid`, `link` and `enclosure` mandatory, `pubDate` in RFC 822 with a zone written without a colon, control characters stripped ([prowlarr-api §2.5](research/prowlarr-api.md)). fusenet adds `<newznab:response offset total>` on the aggregate feed only. Item attributes from upstream that contain an indexer key (`comments`, `coverurl`, any `newznab:attr` value) are dropped, found by value, not by name ([C-m3](reviews/compat.md)).
- **Dates.** RFC 822 parse and format, and the civil calendar, are hand-written in `fusenet-newznab` (about 120 lines with tests). No date crate is added ([Dependency sign-off](#crates-the-plan-avoids)).

## Hard problems, resolved

Ranked by how much else depends on them and how badly a wrong answer breaks clients. Each gives the decision, the reasoning, and the test that proves it. The research ranked these separately: [engine-survey §6](research/engine-survey.md), [sabnzbd-api §5](research/sabnzbd-api.md), [prowlarr-api §8](research/prowlarr-api.md), [web-stack "Hard problems"](research/web-stack-and-features.md). HP20 to HP22 are new in v2.

### HP1. A one-job engine under a live queue

**Facts (read at `b4dd295`).**

- The engine runs one job at a time. A `Semaphore::new(1)` (`crates/fusenet/src/engine.rs:144`) is held from the first article to the end of the publish, through post-processing, and while paused (`scheduler.rs:475-511`, `scheduler.rs:683-707`).
- Rate limit and servers are fixed at `Engine::new`. Each submitted job holds an open journal, its parsed plan and a 4,096-slot event ring, so submitting a 500-job backlog would cost hundreds of MB and 500 file descriptors ([engine-survey §1.9](research/engine-survey.md)).
- `JobHandle::wait(self)` consumes the handle (`job.rs:92`). Control calls return on the scheduler's ack (`job.rs:84-89`), which comes long before the task ends: closing takes up to 2 s (`GOODBYE`) plus the writers' drain (`scheduler/ending.rs:182-215`).
- While a job post-processes, publishes or closes, the scheduler reads its inbox through `note_while_closing`, which acks Pause and Resume as no-ops, remembers Cancel, and drops anything else (`scheduler/ending.rs:240-254`). It also drops `Inbound::Ready`, so the polite close finishes the articles in flight and then throws them away (**measured** in S1: the same 4 articles are fetched again after a polite or an immediate close).
- The job's `RunningGuard` is dropped after the outcome is sent (`engine.rs:334-338`). A resubmit right after `wait()` returns could get `SubmitError::AlreadyRunning`. S1 tried it 300 times and got no refusal, because `submit` parses on `spawn_blocking` before it claims the id (**measured**). Dropping the guard first makes that a guarantee.

**Spike S1 (measured, [spikes.md](spikes.md#s1-suspend)).** A suspend built on the interrupt path frees the slot in 1.2 to 1.9 ms with an immediate close, and in up to 2.003 s with today's polite close on a slow link. A resubmit refetches exactly the articles that were in flight, 4 to 8 in every run. Twenty suspend and resume cycles leak no descriptor, thread or task. Suspending in verify, repair, extract or a recovery fetch is safe and produces identical output, but loses the slice hashes made while writing: verify of a 400 MB post goes from 146 ms to 1.2 to 1.4 s, and repair and extraction start over. A suspend during publish waits for the publish and answers `Ended`.

**Decision.**

- The server keeps its own queue and submits only the head. The engine's internal queue is never used.
- The handle splits ([E-F4](reviews/engine-state.md)). The follower owns `wait()`, the event stream and the progress watch. The dispatcher keeps the cloneable `JobControl` from `JobHandle::controller()` for `pause`, `resume`, `cancel` and (from M4) `suspend`.
- `suspend()` returns only after the job's task has ended: the slot, the job id, the journal lock, the connections and the post-processing task are all released. It returns `Suspension::Suspended`, and `wait()` then gives `JobError::Suspended`, or `Suspension::Ended` when the job ended another way first. The engine honours a suspend in every stage except a publish, which it finishes first.
- **The dispatcher never suspends a job past its first download pass.** It suspends only a job that is Submitted, paused in place, or Downloading with `Progress::first_pass` set. Past that point (Verifying, Repairing, Extracting, a recovery fetch, publishing), a suspend throws away the slice hashes and the stage's work, which S1 measured at about 1 s more verify per 400 MB and a repair and extraction from scratch. On a 50 GB job on a NAS disk at 150 MB/s, that is about 6 minutes of re-verify (**inferred**). So a pause there records `paused = 1` and the job runs on ([E-F5](reviews/engine-state.md)). If the job leaves its first pass between the check and the call, the engine still stops it safely, and only that stage's work is lost.
- A suspended job resubmits unpaused (**measured**). That fits the dispatcher, which submits only rows that are not paused. A paused row waits until the user resumes it.
- The first usable slice ([M3](#m3-first-usable-slice-sonarr-imports-a-download)) is strictly serial and has no `suspend`: pausing the active job pauses it in place, keeping the slot. [M4](#m4-engine-phase-1-and-the-live-queue) adds `suspend`, preemption and `Force`.
- The dispatcher is the only caller of the engine. Its rule is one pure function over the queue rows and the global state:

| Event | M3 (serial) | From M4 |
| --- | --- | --- |
| No active job, an engine in the slot, and no row held for `servers` | Submit the head: highest priority, then lowest position, not paused, not held, content not engine-owned. Under global pause, nothing. | Same, and under global pause only a `Force` job. |
| Head has a strictly higher priority than the active job | Nothing. | `suspend` the active job if it is in its first pass, it started more than 30 s ago, and it has more than 60 s left. When `suspend()` returns, submit the head ([E-F28](reviews/engine-state.md)). The head may have the active job's own NZB, when one post was added twice: the engine runs one job for an NZB, so it waits for the `suspend` like any other head, and goes on from what the active job fetched. |
| Reorder within the same priority | Nothing. The new order applies at the next dispatch. | Same. |
| User pauses the active job | `pause()` in place. The slot shows `Paused`, and the queue waits behind it. | First pass: commit `paused = 1` and `phase = waiting`, persist `bytes_done`, await `suspend()`, submit the next head. Otherwise: commit `paused = 1` only and answer `{"status":true}`. The job finishes post-processing and reaches history. |
| Global pause | `pause()` the active job in place. Resume is instant. | Same. From M13 the engine takes a pause only in a job's first download: a job waiting for the post gate, post-processing or fetching its recovery volumes runs on, because a paused borrower would keep the download slot from the job it borrowed it from. |
| `Force` job arrives under global pause | Waits for resume. | `suspend` the active job as above, then submit the `Force` job. |
| Active job in Verifying, Repairing, Extracting, recovery fetch or publish | Never preempted. | Same. The dispatcher does not call `suspend`, by the first-pass rule. |
| Queue delete of the active job | `cancel()`, await `wait()`. If the job completed anyway (the cancel came after the last file was placed, `job.rs:75-82`), delete the folder only with `del_files`. Delete the row, then any folder ([E-F22](reviews/engine-state.md)). | Same. |
| History delete of a row still in post-processing | Its stage is Verifying, Repairing or Extracting: `cancel()`, await `wait()`. Its `post_step` is set: wait for the step's commit. Then apply `del_files` and `archive` as for a Failed row ([C-M6](reviews/compat.md)). | Same. |
| `wait()` ends with a server failure, `DiskFull`, or an `Io` error with `ENOSPC` or `EIO` | Hold or resubmit as the outcome table in [HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them) says. | Same. |
| `wait()` ends `Interrupted` | The process is stopping: leave the row `active`. Restart resumes it ([V9](reviews/v2-verify.md)). | Same. |
| `wait()` ends `Suspended` | Cannot happen: M3 never suspends. | The row is already `waiting`, committed before the suspend. Nothing to write. |

What a `SubmitError` does in dispatch. The restart path uses the same table ([E-F4](reviews/engine-state.md), [E-F19](reviews/engine-state.md)):

| `SubmitError` | Action |
| --- | --- |
| `DiskFull` | Hold the job (`disk`, with the needed bytes). Dispatch the next head that fits. |
| `AlreadyRunning`, `WorkDirInUse` | Hold the job (`busy`). Try again in 30 s. Never Failed. |
| `Io` | Hold the job (`busy`) with a strike, and raise a warning. |
| `EngineShutDown` | Leave the row active. Restart resumes it. |
| `OutputExists` | No work dir exists for the content (`<work_dir>/<content hex>`), so the engine has done nothing for it: take the next free folder number, commit the new `folder` in one writer step, then submit again. A work dir exists: Failed, "output folder occupied: <path>" ([V21](reviews/v2-verify.md)). |
| `InvalidNzb`, `NothingToDownload`, `WorkDirMismatch` | Failed, with the error's kind and text. |

**Why.** Two queues would fight. Submit-just-in-time keeps idle memory flat however long the backlog is. `suspend` is the smallest engine change that lets a paused or outranked job stop blocking others, S1 showed it works, and the serial slice works without it.

**Proof.**

- A pure test over the dispatch rule enumerates every row above, for both columns.
- Engine tests in `crates/fusenet/tests/control.rs` (M4), all against `fusenet-testserver`, from S1's list:
  - `suspend_while_downloading_frees_the_slot_at_once`: `suspend()` returns in under 50 ms, a second job submitted right after starts downloading, the resubmit resumes, and the articles fetched twice are at most those in flight (the sum of `max_connections x pipeline_depth` over the servers). Output matches.
  - `submit_right_after_suspend_or_wait_is_never_refused`: 300 cycles, alternating the trigger, with no `AlreadyRunning` or `WorkDirInUse`.
  - `suspend_answer_agrees_with_outcome_whenever_it_lands`: 60 suspends at random times on a short job that unpacks. `Suspended` exactly when `wait()` gives `JobError::Suspended`.
  - `suspend_of_a_queued_job` and `suspend_of_a_paused_job`. The resubmit starts unpaused.
  - `suspend_in_verify_repair_extract_and_recovery_fetch_resumes_to_identical_output`, on a RAR and PAR2 post large enough that each stage lasts over 100 ms. `suspend()` returns within 250 ms.
  - `suspend_during_publish_completes_the_job_and_answers_ended`.
  - `twenty_suspend_cycles_leak_nothing`: descriptors, threads and runtime tasks return to the baseline, and the work dir grows only with progress.
  - `suspend_racing_cancel_and_shutdown`: a cancel or shutdown that wins gives `Ended`, with `Cancelled` or `Interrupted`. S1 did not measure this case.
- The journey `serve-queue-control` drives each row through the SABnzbd API.

### HP2. Queue ownership and crash safety

**Decision.** Every step writes durable state before it reports success, and every startup step is safe to rerun.

| Step | Order |
| --- | --- |
| Add | The handler streams the NZB to `nzb/tmp/<random>` and fsyncs it. The writer renames it to `nzb/<content>.nzb`, fsyncs `nzb/`, and commits the row with its `output_dir` and `folder`, in one step. Then the reply carries the `nzo_id`. |
| Submit | Commit `phase = active` (and `first_submit` the first time), then call `submit`. `output_dir` and `folder` are frozen once the engine has a work dir for the content. Before that, an `OutputExists` re-picks the folder in one writer step ([V21](reviews/v2-verify.md)). |
| Engine finishes | `wait()` returns `Ok`. Commit `post_step = moving` and `post_input` (the published file list and the planned renames). Call `Engine::acknowledge(content)`. Do the renames and set permissions on `spawn_blocking`. Commit the outcome. Nothing is synced first, as `fusenet download` syncs nothing at its end: the operator chose speed over a final sync on 2026-12-06 (it replaced [V19](reviews/v2-verify.md)'s syncs of every file, the job folder and `output_dir`). |
| Engine stops with a hold cause | Commit the hold, `strikes` and `bytes_done` ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)). |
| Suspend (M4) | Commit the row's new state, await `suspend()`, then submit the next head. `suspend()` returns only after the job has ended. |
| Retry | One transaction: insert the new row with the old row's `output_dir` and `folder`, delete the old row. A retry picks a new folder only when the old folder no longer exists ([E-F10](reviews/engine-state.md)). When the old row has `journal_untrusted`, call `Engine::discard(content)` before the new row is submitted. |
| Delete with files | Delete the row, then remove the folder. An orphan folder is safer than a row that points at nothing. |

What a crash at each point leaves, and what startup does. Each point has a name in the `crash-points` feature ([Testing strategy](#crash-points)).

| Crash point | State on disk | Startup |
| --- | --- | --- |
| `after_tmp_write` | A temp file, no row. The client got no id. | The sweep deletes it before the listener binds. The client adds again. |
| `after_nzb_rename` | An NZB file, no row | The writer's hourly prune deletes it ([Data model](#data-model)). Harmless meanwhile. |
| `after_add_commit` | Row `waiting`. The client got no reply. | Normal queue. A client retry adds a second row with the same content, as SABnzbd does. |
| `after_first_submit_commit` | Row `active`, nothing submitted | Resubmit. A fresh start. An `OutputExists` here finds no work dir and re-picks the folder ([V21](reviews/v2-verify.md)). |
| `mid_download` (engine) | Row `active`, journal | Resubmit. Resumes, losing at most the journal's flush window: 1 s or 256 segments. |
| `mid_post` (engine) | Row `active`, files intact | Resubmit. Verify, repair and unpack rerun from the files. |
| `mid_publish` (engine) | Row `active`, half-filled target, publishing marker | Resubmit into the same `output_dir` and `folder`. The engine continues the publish (`finish.rs:31-40`). |
| `after_wait_ok` | Row `active`, full folder, engine finished record kept | Resubmit returns `finished_earlier` with the file list. Continue as after `wait()`. A `pp = 0` job with gaps has no record, by the engine's design, and ends Failed with "output folder occupied". |
| `after_post_step_commit`, `after_acknowledge`, `mid_rename` | Row with `post_step` and `post_input` | Redo the renames from `post_input`. Each rename is skipped when `from` is gone and `to` exists. Commit. |
| `before_outcome_commit` | Renamed folder, row with `post_step` | Same as above. Every step is idempotent. |
| `after_suspend_commit` (M4) | Row `waiting`, journal | Normal queue. The job resumes when it is the head again. |
| `mid_delete` | Row gone, folder still there | An orphan folder. Logged; nothing points at it. |

Power loss adds three cases ([E-F7](reviews/engine-state.md)):

| Case | Handling |
| --- | --- |
| The rename of an NZB file was not durable when the row was | Cannot happen: `nzb/` is fsynced before the commit. |
| History says `Completed` but the published pages never reached the disk | Can happen, as it can for the output of `fusenet download`, SABnzbd and NZBGet: the operator chose speed over a final sync on 2026-12-06. The sync cost 2 to 7 s a job on the comparison posts on the benchmark machine, where the kernel had written back almost none of the 9.3 GiB a 10 GB post unpacks ([benchmarks](../benchmarks.md#fusenet-serve-against-the-plans-budgets-m12-2026-12-05)). A job in its server step is left alone by the power-loss rule, as a completed one is. |
| The engine's journal survived and the data pages did not, so a resumed job trusts zero-filled segments | From M3: when `meta.boot_id` differs and `clean_exit` is 0, the server calls `Engine::discard` for the work dir of every waiting, held or active row, whatever its phase, before any submit. That covers a job a user pause suspended (from M4) and a job held after an outage. A retryable Failed row gets `journal_untrusted = 1`, and its retry discards first, so its files stay inspectable until then ([V8](reviews/v2-verify.md)). A target that was half published before the power loss is left in place, and the resubmit takes the next folder number, because the engine now has no work dir for the content. The half folder is logged as an orphan. |

**Why.** The engine is idempotent per job given the same bytes, `output_dir` and name ([engine-survey §3.5](research/engine-survey.md)). The server persists the bytes, the resolved target and the post-step input before each step that needs them, and never re-picks a folder the engine has started on.

**Proof.**

- `crates/fusenet-server/tests/crash.rs` builds `fusenet serve` with `crash-points`, and for every named point runs a job against `fusenet-testserver` with `FUSENET_CRASH_AT=<point>`. The process aborts at the point. The test restarts it and asserts the end state in the table: the job ends `Completed` with output matching `expected.sha256` under the same `nzo_id`, or the row is absent and the client never got an id.
- A second test adds 200 NZBs while killing the process at random times, and asserts every acknowledged `nzo_id` is still there and the database passes `PRAGMA integrity_check`.
- A sync-order test runs adds under `strace -f -e trace=fsync,fdatasync,rename,renameat,renameat2,pwrite64,openat` and asserts that each acknowledged add is preceded by its syncs: the staged file, `nzb/` and the WAL. It needs no root. It is skipped, with a message, where `strace` is missing. Kill tests alone cannot replace it: a store at `synchronous=OFF` passes every SIGKILL test, because the page cache survives the kill ([S4](spikes.md#s4-store)).
- A power-loss test starts the server with a different boot id (the `crash-points` override `FUSENET_BOOT_ID`) after an unclean stop. It asserts that the work dirs of an active row and a held row were discarded and both jobs refetched and completed, and that a retryable Failed row keeps its files and is discarded at its retry. From M4 the same test adds a row a user pause suspended.

### HP3. Mapping job states onto SABnzbd statuses and JSON types

**Facts.** The *arr apps throw on any status outside 16 names, and one bad value fails the whole poll. `timeleft` must split on `:` into 3 or 4 integers. Strict decoders (Notifiarr's Go `,string` tags, exportarr, LunaSea's Dart casts, Homarr's zod, NZBHydra2's `parseInt`) each fail on a wrong JSON type ([sabnzbd-api §2.2, §2.3, §3](research/sabnzbd-api.md)).

**Decision.** A closed `SabStatus` enum whose serializer writes exactly SABnzbd's strings, one total function from a job to its list and status, and response structs separate from the domain types, with every number-looking field typed as `String` and built by named formatters.

| Server phase | Live stage | List | `status` | Notes |
| --- | --- | --- | --- | --- |
| Grabbing | | queue | `Grabbing` | `filename` is `Trying to fetch NZB from <url>` with key values blanked ([HP21](#hp21-secrets-at-rest-and-in-logs)). `labels` gets `WAIT <n> sec` between tries. `priority` is a string (SABnzbd sends an int here; we do not copy that quirk, T3). |
| Waiting, not paused | | queue | `Queued` | |
| Waiting, paused | | queue | `Paused` | |
| Held | | queue | `Queued` | `labels` gets `HELD: <reason>`. A warning says why. `timeleft` is `0:00:00`. ([Q12](#open-questions-for-the-operator)) |
| Waiting, no engine yet | | queue | `Queued` | `labels` gets `HELD: no news server configured` ([First run](#first-run-and-the-config-file)). |
| Waiting or Active, under global pause | | queue | `Queued`, or `Paused` if paused itself | `Force` jobs show `Downloading` (T6). |
| Active | Submitted | queue | `Queued` | Also a job that yielded its download slot to another job's recovery fetch (M13): the engine shows it `Queued`. |
| Active | PausedInPlace | queue | `Paused` | M3 only, or under global pause. |
| Active | Downloading, first pass | queue | `Downloading` | |
| Active | Waiting: downloaded, waiting for the engine's post gate (M13) | history | `Queued` | As SABnzbd lists a job in its post-processing queue; counts in `ppslots`. |
| Active | Downloading after Verifying (recovery volumes) | queue | `Fetching` | The engine goes `Verifying` to `Downloading` (`scheduler/post.rs:166-186`). |
| Active | Verifying | history | `Verifying` | Post-processing jobs sit at the top of history and count in `ppslots`, as in SABnzbd. |
| Active | Repairing | history | `Repairing` | |
| Active | Extracting | history | `Extracting` | Includes the engine's publish. |
| Active, `post_step = moving` | | history | `Moving` | Renames, permissions. |
| Active, `post_step = running` | | history | `Running` | Script, from M11. |
| Finished | Completed | history | `Completed` | |
| Finished | Failed | history | `Failed` | `storage` is `null` for a failed fetch. |

- Queue header `paused`, `paused_all` and `status` follow only the user's pause: the `user` pause reason or a running `pause_int`. A disk pause, a `servers` hold and the no-server state never set them. Sonarr marks every item Paused when `queue.paused` is true and the item is not `Force` (`Sabnzbd.cs` queue mapping), which would undo the `Queued` that held jobs show ([V10](reviews/v2-verify.md), [Q12](#open-questions-for-the-operator)). Header `status` is `Paused` when `paused` is true, else `Downloading` when a job downloads, else `Idle`. No client reads `status` ([sabnzbd-api §2.2](research/sabnzbd-api.md)).
- Every emitted status is one of Sonarr's 16. A unit test asserts it for every `(phase, hold, stage, paused, global_paused, priority)` combination.
- The fail message for a disk-full failure is exactly `Unpacking failed, write error or disk is full?`. Sonarr maps that text to Warning instead of Failed, so it does not blocklist a good release for a full disk ([sabnzbd-api §2.2](research/sabnzbd-api.md)). Other failures use the engine's `Display` text.
- `mbleft` and `percentage` use the persisted `bytes_done` for a job that is not running, so a suspended or held job's progress never jumps back to 0 % ([C-m6](reviews/compat.md)).

JSON types that clients validate (full tables in [sabnzbd-api §1.4 and T1 to T17](research/sabnzbd-api.md), measured on the fixtures):

| Where | Strings | Numbers | Booleans | Null or string |
| --- | --- | --- | --- | --- |
| Queue header | `version`, `pause_int`, `diskspace1`, `diskspace2`, `diskspacetotal1`, `diskspacetotal2`, `diskspace1_norm`, `diskspace2_norm`, `speedlimit`, `speedlimit_abs`, `have_warnings`, `quota`, `left_quota`, `cache_art`, `cache_size`, `kbpersec`, `speed`, `mbleft`, `mb`, `sizeleft`, `size`, `status`, `timeleft` | `noofslots_total`, `noofslots`, `start`, `limit`, `finish` | `paused`, `paused_all`, `have_quota` | `finishaction` |
| Queue slot | `nzo_id`, `unpackopts`, `priority`, `script`, `filename`, `password`, `cat` (`"None"` when unset), `mbleft`, `mb`, `size`, `sizeleft`, `percentage`, `mbmissing`, `status`, `timeleft`, `avg_age` | `index`, `time_added` | | `direct_unpack`; `labels` is a list of strings |
| History header | `total_size`, `month_size`, `week_size`, `day_size` (no `B` suffix), `version` | `ppslots`, `noofslots`, `last_history_update` | | |
| History slot | `name`, `nzb_name`, `category` (`"*"` for Default), `pp` (`""`, `R`, `U`, `D`), `script`, `report`, `status`, `nzo_id`, `path`, `script_line`, `fail_message`, `url_info`, `md5sum`, `duplicate_key`, `size`, `action_line` | `completed`, `download_time`, `postproc_time`, `downloaded`, `bytes`, `time_added` | `archive`, `loaded`, `retry` | `storage` (null only for a failed fetch), `url`, `completeness`, `meta`, `series`, `password`; `stage_log` is a list of `{name, actions}` |

Formatters, one module, each with its own unit tests: `mb2` (`"%.2f"` of MiB), `units` (`"608 K"`, 1024 based, one decimal from M up), `units_b` (`"300 KB"`), `timeleft` (`H:MM:SS`, then `D:HH:MM:SS` past 24 h; `"0:00:00"` when the job or the queue is paused or not downloading), `percent` (integer string), `avg_age` (`"5h"`, `"12m"`, `"1116d"`).

`noofslots` is the queue length, or the filtered count under `search` or `nzo_ids`. `noofslots_total` counts jobs that are not paused, plus `Force` jobs. `cat`, `status` and `priority` filters change neither (T2). The queue header `mb` and `mbleft` count only jobs that are not paused ([research §1.4](research/sabnzbd-api.md), [C-m7](reviews/compat.md)).

`get_config` `misc` is pinned to the keys clients read, with the types of the fixture `get_config.body` ([C-m1](reviews/compat.md)): `complete_dir`, `download_dir`, `history_retention`, `history_retention_option`, `history_retention_number` (int), `pre_check` (int 0), `api_key`, `nzb_key`, `url_base`, `no_dupes`, `replace_spaces`, `replace_dots`. `tv_categories`, `movie_categories` and `date_categories` are never emitted: Sonarr declares the first two as `string[]` with no converter, so a wrong type there fails the whole deserialization, and with it the client test and every status poll. 4.5.4 omits them too. [M11](#m11-sabnzbd-full-surface) adds the other keys of `get_config_full.body` with their fixture types.

**Proof.** The SABnzbd conformance suite compares key sets and JSON types against the fixtures ([Testing strategy](#testing-strategy-and-the-conformance-harness)). `get_config` is compared as a subset, listed in the deviations file. The client contract tests encode each client's hard requirement (Sonarr's 16 names and `timeleft` split, Notifiarr's quoted fields, Homarr's number fields, NZBHydra2's integer `percentage`). A Sonarr-model test deserializes `get_config`, `queue` and `history` with the field types of Sonarr's `SabnzbdQueue`, `SabnzbdHistory` and `SabnzbdConfig` classes, transcribed by hand with a citation per field.

### HP4. Folder layout and the completed-download handoff

**Facts.**

- The *arr apps import from `history.slots[].storage`. Sonarr remaps `storage`, then takes the topmost ancestor whose name equals the slot `name` (`Sabnzbd.cs` lines 160-176, [C, checked and sound](reviews/compat.md)). So the job folder must be named exactly the history `name`.
- The engine publishes into `output_dir.join(name)` (`engine.rs:196`). It turns the name into a directory with its own rule: control characters, `/` and `\` become `_`, the name is trimmed and cut to `MAX_NAME_BYTES - 16` bytes, and a name that is empty, `.`, `..` or all underscores is rejected, in which case the engine falls back to the NZB title, the file stem, then `job-<id>` (`names.rs:71-110`). It refuses an occupied target (`SubmitError::OutputExists`) unless it was mid-publish into it, and never touches the folder after `Completed` ([engine-survey §1.10](research/engine-survey.md)).

**Decision.**

| Rule | Detail |
| --- | --- |
| Layout | `<complete_dir>/<category dir>/<folder>/`. An empty category `dir` means no subfolder. |
| Target | `output_dir` and `folder` are resolved and stored at add. `change_cat` and `queue rename` re-resolve them while the engine has no work dir for the content, in one writer transaction. A category `dir` edit or a `complete_dir` edit never moves a job already added: it keeps its folder, and the next add takes the new one. Once the engine has a work dir for the content, they are frozen, and every submit, resubmit and retry passes the same pair ([E-F2](reviews/engine-state.md)). The one other change is the `OutputExists` re-pick of [HP1](#hp1-a-one-job-engine-under-a-live-queue), which happens only while no work dir exists ([V21](reviews/v2-verify.md)). |
| Folder name | The server calls the engine's own rule, `fusenet::folder_name(text)`, on the job name with every password form stripped (`{{pw}}`, `name / pw`) ([S-B15](reviews/build-security.md)). If it returns `None`, the server applies the engine's fallback order itself (NZB title, file stem, `job-<id>`). It never leaves the choice to the engine ([E-F3](reviews/engine-state.md), [S-A6](reviews/build-security.md)). |
| Numbering | A folder is taken if it exists on disk, or if any row in any phase (archived history included) has the same `output_dir` and `folder`, compared case-insensitively as `NameRegistry` does (`names.rs:112-137`). A taken name gets `.1`, `.2` and so on. The base is cut so that base plus suffix fits `fusenet::MAX_FOLDER_BYTES`, so the engine never cuts the suffix off ([E-F12](reviews/engine-state.md)). |
| Check | After `submit`, the server asserts `handle.name() == folder`. A mismatch fails the job with an internal error in release builds and panics the test in debug builds. |
| History `name` | The folder name, so the arr's ancestor match always finds it. |
| `storage` | Absolute path of the folder for `Completed`. For `Failed`, the engine's work dir `<work_dir>/<content hex>`, where the files are, or the final folder when the job failed in its server step (its script, or putting the files in place); SABnzbd also reports an incomplete path for failures. `null` for a failed fetch. |
| Category changed after first submit | The category label changes at once. The folder moves in the `Moving` step: a rename to the new category's `dir` when both are on one filesystem, else it stays and the stage log says so. `storage` follows the final place. |
| `misc.complete_dir` | Always absolute, so the arrs never need the `fullstatus` fallback. `fullstatus.completedir` exists anyway. |
| Category `dir` | Never null, never ending in `*` (a null crashes the arrs' `.TrimEnd`). From an API, only one or more normal relative components. A full path only in `config.toml` or from a signed-in session in Settings, Categories, which checks that it exists, is a folder, is writable and is not the work folder or the data directory ([S-B15](reviews/build-security.md)). |
| Permissions (M5) | `[downloads] permissions`, when set, is applied to the folder and every file in the `Moving` step. In Docker, Sonarr often runs as another user and cannot import 0600 files ([S-A8](reviews/build-security.md)). |
| When history says `Completed` | Only after `wait()` returned `Ok` and the server steps finished, with the files in place. They are not synced first: the operator chose speed over a final sync on 2026-12-06. |
| Deobfuscation (M5) | When the largest file's stem looks random (a long hex or base32 run, no spaces or dots), rename it and same-stem siblings to the folder name. A pure planner over the file list, whose output is stored in `post_input` before the first rename ([E-F6](reviews/engine-state.md)). Skipped when PAR2 already restored names. |
| `del_files=1` on a history row | Completed: remove the folder if it is inside `complete_dir`, it still exists, and no other row names the same target. A folder already gone is success, because Sonarr deletes a Completed folder itself before it calls delete ([C, checked and sound](reviews/compat.md)). Failed: `Engine::discard(content)` unless another unfinished row has the same content. `discard` is groundwork, so this works from M3 ([V5](reviews/v2-verify.md)). Sonarr calls this delete for every failed download, because `removeFailedDownloads` defaults to on. |

**Why.** The engine already guarantees the folder is complete and stable from the moment `wait()` returns. The server adds one naming rule, the engine's, and holds `Completed` back until its own steps end and the data is on disk.

**Proof.**

- Journey `serve-history-handoff`: add `dod3-obfuscated-rar` under category `tv`, poll history to `Completed`, assert `storage` ends in `/tv/<name>`, the name equals the slot `name`, the files match `expected.sha256`, and no poll ever showed `Completed` while the folder was still changing.
- Unit tests of the folder picker: a 300-byte name plus collisions keeps its suffix and equals what `folder_name` returns for it; `___` falls back to the title; `{{s3cret}}` never reaches the folder; a name taken only by an archived history row is numbered.
- An e2e test: complete job A named X, archive its row, add job B named X (it gets `X.1`), delete row A with `del_files=1`, and assert `X.1` is untouched.

### HP5. Stable ids

**Decision.**

- `nzo_id` is `SABnzbd_nzo_` plus 8 random characters from `[a-z0-9]`, unique by a database constraint. Input parsing accepts `[a-z0-9_]`, the alphabet SABnzbd emits (`SABnzbd_nzo__kfizp0n`, [S-A14](reviews/build-security.md)). It survives restarts and stays the same from queue to history, and through a hold ([sabnzbd-api §1.7, H4](research/sabnzbd-api.md)).
- A retry that downloads the job again issues a new `nzo_id` and replaces the old row, as SABnzbd does. A retry of a job whose script failed, while its folder is there, runs the script again and keeps the job's id ([sabnzbd-tier2.md](../../crates/fusenet-server/docs/sabnzbd-tier2.md)). The arrs never call retry; LunaSea reads the id from the reply.
- `JobId` (SHA-256 of the decompressed NZB, `crates/fusenet/src/ids.rs:7-21`) is the `content` column. It names the stored NZB file and the work dir, detects duplicates ([HP14](#hp14-duplicate-handling)), and links an upload to the release it was grabbed as ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)).
- Two rows with the same content never run at once: the dispatcher skips a head whose content is engine-owned. The engine would refuse it anyway (`AlreadyRunning`).

**Why.** A content hash cannot be SABnzbd's id: two adds of the same file must get two ids. A random id with the expected prefix passes any client pattern match. None was found, so the prefix is kept for safety ([Q15](#open-questions-for-the-operator)).

**Proof.** Unit test of the generator against `[a-z0-9]{8}` and of the parser against the fixture ids. The crash suite asserts ids survive restarts. The hold test asserts ids survive a hold. A conformance scenario retries a failed job and checks the old id is gone and the new one is in history.

### HP6. The `/api` path collision

**Decision.** The [URL dispatch](#url-dispatch) table, its body rule and its `/api` routing rule. The aggregate Newznab feed lives at `/newznab/api`, and bare `/api?t=` is an alias, so a user who points Sonarr's Newznab indexer at fusenet's root still works.

**Why.** `mode` and `t` never appear together in any client's requests, so the split is unambiguous ([prowlarr-api §8, problem 1](research/prowlarr-api.md)). Reading the body whatever its type means Prowlarr's empty `addurl` POST and Mylar's form-body `addurl` route the same way ([C-M5](reviews/compat.md)).

**Proof.** `crates/fusenet-server/tests/routes.rs` pins every row of the table and its order, with and without `url_base`. It routes every entry of the [client request corpus](#client-request-corpus) and every fixture's request to the expected handler family, with no base, with a base, and with a base a proxy strips. A 50 MiB body with no valid key is refused (403 for a file part, 413 otherwise) after at most 64 KiB reached a parser and at most 128 KiB was read from the socket, in every shape S3 tried: a file part first, one large field, many small fields, a multipart header with no end, and urlencoded with and without a length. With 4 key-less bodies stalled, a request with its key in the query still passes ([S3](spikes.md#s3-dispatch-table)).

### HP7. Grab links that last days without leaking keys

**Facts.**

- Sonarr can grab hours or days after a search (delay profiles, pending releases). Prowlarr answers usenet grabs with a 301 to the upstream URL, which carries the indexer's API key, so the key reaches every app ([prowlarr-api §2.3](research/prowlarr-api.md)).
- Sonarr maps a download that answers HTTP 404 or 410 to "release unavailable", and every other HTTP error to a download failure that backs off the whole indexer (`UsenetClientBase.Download` lines 61-78, `DownloadService` lines 172-181). A non-NZB body fails Sonarr's own validation with no indexer penalty ([C-M3](reviews/compat.md)).
- Sonarr's log cleanser redacts `apikey`, `token` and `r`, not `link` (`CleanseLogMessage.cs`, [S-B13](reviews/build-security.md)). Users paste Sonarr debug logs in public.
- Connect stores fusenet's keys in every app anyway: the full key as the download client's key, a key as each Newznab indexer's key. So a key in the link adds no new place where a key lives.

**Decision.**

- Every release served in a feed or a search is upserted into `release`, keyed `(indexer_id, guid)`, with the upstream URL, the indexer key in it replaced by `{{indexer_key}}` ([HP21](#hp21-secrets-at-rest-and-in-logs)).
- The link written into RSS is `{base}/{indexer_id}/download?apikey=<feed_key>&link=<token>&file=<title>`.
- The token is `base64url(release_id: u64 || issued: u32 || mac)`, where `mac` is the first 16 bytes of HMAC-SHA256 over `"fusenet-dl-2" || indexer_id: u16 || release_id || issued` with `meta.link_secret`. That is 38 characters. `hmac` and `sha2` are already workspace dependencies. base64url is hand-written ([Crates the plan avoids](#crates-the-plan-avoids)).
- A download needs the feed key (or the full key) and the token. The MAC must verify, the path `id` must equal `release.indexer_id`, the release row must exist, and `issued` must be under 30 days old. The MAC and the keys are compared in constant time. The MAC is checked before the key, so a link from before **Rotate feed key** answers 410 and Sonarr drops that one release instead of backing off the whole indexer, as a 401 would make it do.
- The feed key grants Newznab feeds and downloads only, never the SABnzbd or `/api/v1` APIs. A leaked link therefore grants no queue control, and Sonarr's cleanser hides the key in its logs. A token alone is worth nothing ([Q4](#open-questions-for-the-operator)).
- fusenet proxies the bytes: it fetches with the indexer's key, validates with `fusenet-nzb`, stores the NZB in the content-addressed `nzb/` store, records a `grab` row, and answers `200 application/x-nzb`. `Content-Disposition` is built from the stored `release.title`, sanitized, as RFC 6266 `filename*`, never from the unsigned `file=` parameter.
- A repeat download of a release within 24 h is served from `nzb/` without contacting upstream. A replayed link therefore cannot burn the operator's grab quota.
- A bad key or bad MAC writes nothing to the database.
- A per-indexer `download = "redirect"` option answers 301 like Prowlarr, for users who want fusenet out of the byte path. The UI warns that it exposes the indexer key.
- When an upload's content matches a `grab.content`, the job links to the newest such grab's release. Sonarr, Radarr and Lidarr upload the downloaded bytes unchanged (`UsenetClientBase.cs` lines 57-90, read, [C-m13](reviews/compat.md)). One grab can make several `grab` rows when Sonarr retries a second download client, so the newest wins.
- Damage from a leaked link plus the feed key is bounded: the indexer's grab limit applies, each release reaches upstream at most once per 24 h, and **Rotate feed key** or **Rotate link secret** on System revokes every outstanding link.

| Condition | HTTP | Body |
| --- | --- | --- |
| Missing key | 401 | Newznab error `100 Incorrect user credentials` |
| Bad MAC, or path `id` differs from the release's indexer (checked before the key) | 404 | Newznab error `300 No such item` |
| MAC verifies, key wrong: the link was ours and its feed key was rotated ([V11](reviews/v2-verify.md)) | 410 | Newznab error `300 No such item` |
| Release pruned or token over 30 days | 410 | Newznab error `300 No such item` |
| Indexer disabled | 410 | Newznab error |
| Grab limit or backoff | 429 + `Retry-After` | Newznab error `Request limit reached` |
| Upstream 404, 410, or Newznab error `300` (the usual takedown answer) | 404 | Newznab error `300 No such item` |
| Upstream 200 with a body that is not an NZB | 404 | Newznab error `300` with the reason |
| Upstream error code 100 to 199 | 403 | Newznab error from upstream |
| Upstream limit text or 429 | 429 + `Retry-After` | Newznab error |
| Transport error or upstream 5xx | 502 | Newznab error `900` |

**Why.** A signed id is short, stateless to verify, and survives restarts. The row lookup lets the indexer key stay server-side. A takedown is the most common grab failure, and answering it 404 keeps Sonarr from backing off fusenet's whole indexer for one dead release, as Prowlarr's 301 would ([C-M3](reviews/compat.md)).

**Proof.** Unit tests for the token: round trip, every flipped bit rejected, a token for indexer 3 refused under `/4/download`, expiry. A contract test asserts the HTTP status Sonarr would see for each upstream failure class of the fake indexer. Journey `serve-newznab-grab`: fetch a feed through `/{id}/api`, check no response body contains the fake indexer's key or the full key, download through the link, download it again and check the fake indexer saw one request, upload the bytes with `addfile`, and check the history row names the release.

### HP8. Auth, first run and exposure

**Credentials.**

| Credential | Accepted as | Grants |
| --- | --- | --- |
| Full API key | `apikey=` (query, form or multipart), `X-Api-Key` header, `Authorization: Bearer` | Everything on both APIs, feeds, downloads, `/metrics`, `/native/v1` |
| `prowlarr_api_key` (optional) | Same | Same; exists so an imported Prowlarr key keeps working |
| Feed key | `apikey=` or `X-Api-Key` | Newznab feeds (rows 2, 5, 7) and downloads (row 6, with a token) |
| NZB key | `apikey=` | SABnzbd level 1 only: `addfile`, `addurl`, `version`, `auth`. Not `addlocalfile`, which reads a path the caller chose and is the full key's, as the Tier 2 row of [SABnzbd API tiers](#sabnzbd-api-tiers) says ([S-B15](reviews/build-security.md)) |
| Download token | `link=` on `/{id}/download` | That one release, together with the feed key or the full key |
| Setup token | the form on `/setup` | Setting the first password, once |
| UI session | Cookie `fusenet_session`, `HttpOnly; SameSite=Strict; Path=<base>`, `Secure` over HTTPS | UI routes and `/native/v1` |
| None | | `mode=version`, `mode=auth`, `/ping`, static assets, `/login`, `/setup` |

Failure answers, per surface:

| Surface | Missing key | Wrong key or too low a level |
| --- | --- | --- |
| SABnzbd API | 403, `text/html;charset=utf-8`, body `API Key Required` | 403, same type, body `API Key Incorrect` |
| `/api/v1` | 401, empty body | 401 |
| Newznab feeds and downloads | 401, `<error code="100" description="Incorrect user credentials"/>` | same |
| UI | 303 to `/login`, or to `/setup` while no password is set | |

- SABnzbd's 403 plain text is mirrored exactly. A 200 JSON error would give the arrs a nicer message, but Homarr's test would then pass with a wrong key ([sabnzbd-api H6](research/sabnzbd-api.md); [Q13](#open-questions-for-the-operator)).
- `ma_username` and `ma_password` are ignored, as SABnzbd 4.5 ignores them.
- Keys and tokens are compared in constant time.

**First run ([S-B1](reviews/build-security.md), [S-B2](reviews/build-security.md), [S-B10](reviews/build-security.md)).** While no password is set, no request is trusted for its address, and the setup token is what protects the first run. Every UI route redirects to `/setup`, and `/setup` sets nothing without the token from the log. The APIs need keys, which only the log reader and the config file know.

1. At start, fusenet generates a setup token (128 bits) and stores its hash in `meta`. It writes the token and the setup URL straight to stdout and to the log file, outside the tracing layer, so the redaction of [HP21](#hp21-secrets-at-rest-and-in-logs) cannot hide it. `docker logs` shows it ([V2](reviews/v2-verify.md)).
2. Every UI route redirects to `/setup`. `/setup` asks for the token, then a password. A wrong token counts as a failed login ([Login throttling](#hp8-auth-first-run-and-exposure)).
3. When the password is set, the token hash is deleted. The UI then works as normal.
4. `fusenet auth set-password` sets the password from a shell instead, and the running server picks it up through a reload ([HP22](#hp22-the-config-writer)).

The keys work from the first start, because generating them needs no password. The user reads them on Settings after setup.

**Host allow-list.** On by default, with automatic entries. It follows SABnzbd's `check_hostname` (`interface.py:227-262`, comment "Similar to CVE-2019-5702"), which checks the host only while no login is set ([V3](reviews/v2-verify.md)).

| Request | Host checked |
| --- | --- |
| `mode=version`, `mode=auth`, `/ping`, `/static/*` | Never. They reveal nothing secret and change nothing. Mylar3 calls `version` without a key, and uptime monitors call `/ping`, by container or DNS names. |
| Authenticated by a key or a token | Never. A DNS-rebinding page cannot know the key, and the arrs reach fusenet by container names (`http://fusenet:7272`) that no list would hold. That skip is why SABnzbd's whitelist is its top Docker support issue and ours is not ([sabnzbd-api open question 4](research/sabnzbd-api.md)). |
| Let in by its address under `auth = local_bypass` | Always. Here the address is the only credential, which is exactly what rebinding abuses. |
| UI routes, `/setup` and `/login` while no password is set | Yes. The setup token already protects this state; the check is a second layer, as in SABnzbd. |
| UI routes and `/login` once a password is set (`auth = required`) | No. A rebinding page has no session cookie (`SameSite=Strict` binds it to the real host) and cannot pass the login. Checking here would lock out a user who browses `http://tower:7272` on a NAS, because inside a container the hostname is the container's. |

| Accepted `Host` (port ignored) | Why |
| --- | --- |
| An IP literal | No DNS, so no rebinding |
| A name with no dot, such as `tower`, `nas` or `fusenet` | A rebinding attack needs a public domain under the attacker's control, and public domains have a dot. This covers a NAS's default server name and container names. SABnzbd does not accept these; fusenet does, so the passwordless first run works on a NAS. |
| `localhost` and names ending in `.localhost`, `.local`, `.internal` or `.home.arpa` | Reserved for local use, never delegated in public DNS |
| The machine's hostname and its fully qualified name | What a LAN user types |
| The host of `public_url`, and of each `[[app]] fusenet_url` | Configured by the operator |
| Each name in `allowed_hosts` | Tailnet names (`*.ts.net`), proxy names. An empty list adds nothing, and never means "no check" |

A refused request gets 403 with a page that names the host and the setting to add it to.

**Reverse proxies.**

- `X-Forwarded-For`, `Forwarded`, `X-Real-IP`, `X-Forwarded-Proto`, `-Host` and `-Prefix` are honoured only when the TCP peer is in `trusted_proxies`. From a trusted peer, the client address is the rightmost `X-Forwarded-For` entry that is not itself a trusted proxy.
- A request that carries any forwarded header is never local, whoever sent it. A request from loopback with no forwarded header is local. Local matters only to `auth = local_bypass`.
- `trusted_proxies` holds addresses or CIDRs. The documentation example is the proxy's own address, never a whole Docker range such as `172.16.0.0/12`, which would trust every container on the host.

**Auth modes.**

| `auth` | UI | APIs | Notes |
| --- | --- | --- | --- |
| `required` (default) | Password and session | Keys only | |
| `local_bypass` | No password for a local request, or a peer in `local_networks` with no forwarded header | Keys only, never bypassed | The Host check applies. `local_networks` is empty by default, so only loopback is local. |
| `external` | Trusts the user name in `auth_header` | Keys only | Only from a peer in `trusted_proxies`. fusenet refuses to start when `trusted_proxies` is empty. |

**Sessions.** A session expires after 30 days idle or 90 days absolute. A password change, `auth rotate-key` or **Log out everywhere** deletes every session. A key change also triggers app re-sync ([HP15](#hp15-config-authority-and-live-apply)).

**Login throttling.** Hashing runs on `spawn_blocking` behind a semaphore of 1. At most 5 failures per source address per minute and 30 in total per minute. Above either limit, a login (or setup-token try) is refused with 429 before any hashing.

**Connection limits ([S-B8](reviews/build-security.md), [V4](reviews/v2-verify.md)).** The server runs its own accept loop on `hyper-util` with `TokioTimer`. A registry in `http/accept.rs` tracks each open connection's peer address and whether a request is in flight on it.

| Limit | Value | What happens at the limit |
| --- | --- | --- |
| Header read timeout | 10 s | The connection is closed. |
| Keep-alive idle timeout | 60 s | The connection is closed. |
| Connections per source address | 32 | The new connection is accepted and closed at once. A peer in `trusted_proxies` is exempt, because every request behind a proxy shares its address. |
| Open connections in total | 256 | The new connection is admitted, and the server closes the connection that has been idle longest, with no request in flight, from the address that holds the most connections. A connection with a request in flight, an SSE stream included, is never closed this way. |

With these numbers a new poll connection never waits for a slot. An attacker on one address holds at most 32 slots. Attackers on 8 or more addresses fill the 256, but each new connection then closes one of theirs, never the poll's, because the poll's address holds fewer connections. Sonarr's poll therefore stays inside its 25 ms p99 budget ([Performance and footprint budgets](#performance-and-footprint-budgets)).

The systemd unit sets `LimitNOFILE=65536` and the Docker docs set `--ulimit nofile`. At start the server logs a warning when the soft limit is below 4,096. It does not raise the limit itself, which would need a libc binding ([Crates the plan avoids](#crates-the-plan-avoids)).

**Failure logging.** Auth failures are counted in memory and written as one `warning` row per source address per minute, so an unauthenticated flood cannot load the single SQLite writer.

**Proof.**

- The fixtures `err_missing_key_queue`, `err_wrong_key_queue`, `err_nzbkey_on_queue`, `auth_*` and `version_*` in the conformance suite, and a unit test over the `(mode, credential)` grid, the feed key included.
- e2e: with no password set, every UI route redirects to `/setup`, and `/setup` without the token sets nothing. With no password set, `Host: evil.example.com` gets 403 on `/`, `/setup` and `/settings/*`, and `Host: tower` reaches `/setup`. A key-authenticated `mode=queue` with `Host: sonarr-container-name.example` answers. An unauthenticated `mode=version` and `/ping` with `Host: fusenet.example` answer. With a password set, `GET /` with `Host: evil.example.com` redirects to `/login`, and the login works. Under `local_bypass`, a loopback request with `Host: evil.example.com` gets 403. A request from loopback with `X-Forwarded-For` is not local under `local_bypass`. `external` with an empty `trusted_proxies` refuses to start.
- e2e: the test reads the setup token from the server's stdout and completes `/setup` with it ([V2](reviews/v2-verify.md)).
- e2e on loopback, which has a whole `/8` of source addresses: 1,000 idle sockets from `127.0.0.2`, and 1,000 more spread over `127.0.0.3` to `127.0.0.10`, then a Sonarr-shaped poll from `127.0.0.1` on a fresh connection answers inside 25 ms. 20 concurrent wrong logins do not delay a poll by more than 25 ms.

### HP9. Caps re-serving

**Decision.** Fetch each indexer's caps on add, on edit and every 24 hours, and store them raw and parsed in `indexer_state`. The per-indexer feed re-emits them with `<server title="fusenet"/>`, the upstream limits held to the pages it serves (a max of at most 100 and a default no larger than the max; 100 and 100 when absent), every `searching` element with its `available`, `supportedParams` and `searchEngine`, `audio-search` duplicated from `music-search`, and the categories, including site categories numbered 100000 and up. The aggregate emits the union of the enabled indexers' params and standard categories, with `limits max="100" default="100"`.

**Why.** Sonarr caches caps for 7 days and chooses request shapes from them: `searchEngine`, aggregate id search, page size ([prowlarr-api §2.4](research/prowlarr-api.md)). Re-emitting the upstream's truth keeps Sonarr sending each indexer what it supports.

**Proof.** A caps round trip test (upstream caps from the fake indexer, re-emitted, read back, equal). A test of Sonarr's indexer-test rule: `search` supports `q`, or `tv-search` supports one of `q`, `tvdbid`, `rid` and both `season` and `ep`. Sonarr's whole **Test** sequence against `/{id}/api`, `/newznab/api` and `/api?t=`: `t=caps`, then the id-less `tvsearch` with `cat`, which must return at least one item, or Sonarr fails with "No results in configured categories" ([HP10](#hp10-aggregate-feed-rss-paging-and-dedup)).

### HP10. Aggregate feed: RSS, paging and dedup

**Facts.** Sonarr's RSS request is `t=tvsearch&cat=<cats>` with no `q` and no id (`NewznabRequestGenerator.GetRecentRequests` lines 196-212), and its **Test** fetches that request and fails on an empty result (`HttpIndexerBase.TestConnection`). Radarr's RSS request is `t=movie` the same way. Prowlarr and NZBHydra2 test a generic Newznab indexer with an id-less query too. Sonarr reads a page with items older than its last-seen date as "fully updated" (`HttpIndexerBase` lines 172-177), so an item served out of date order is lost for that sync with no warning ([C-B1](reviews/compat.md), [C-M2](reviews/compat.md)).

**Decision.** For `/newznab/api` and `/api?t=`:

1. **Which indexers.** A request with neither `q` nor any id is an RSS request: send it to every enabled indexer whose caps support the function, else as `t=search` with no `q`, as Sonarr does. A request with ids and no `q` skips an indexer whose caps support none of those ids, because an id-less `tvsearch` with only a title filter returns noise and burns a query. A request with `q` goes to every enabled indexer that supports the function or `search`.
2. **Merge and group.** Group duplicates across different indexers by NZBHydra2's rule: same normalized title, poster or group equal when both are known, posted within 2 hours, size within 1 %. The group is one release: its best copy is the one from the indexer with the best priority, then the newest, and the others are kept after it in that order. The feed and `GET /api/v1/search` serve each group's best copy; the UI shows every copy.
3. **Order.** Sort by `usenetdate`, falling back to `pubDate`, newest first.
4. **Horizon.** Serve only items at or above the horizon. The horizon is the latest of the oldest dates fetched from those indexers whose last page was full. An indexer whose last page was short has nothing older, so it sets no horizon.
5. **Deeper pages.** Before serving a slice that reaches below the horizon, fetch the next page from each indexer whose last page was full, merge, and recompute the horizon. Repeat until the slice is above the horizon or no indexer has a full last page.
6. **Cache.** Keep the merged list for 10 minutes under the request minus `offset` and `limit`, inside the 8 MiB aggregate cache ([HP16](#hp16-memory-bounds-per-request)). Serve slices with `<newznab:response offset total>`.

The per-indexer feeds keep Prowlarr's behaviour: upstream order, dedup by exact `guid` only, `limit` and `offset` passed through.

7. **The Search page's sort.** The feed has one order, the newest first, and the page keeps it as its default, read a page at a time. A person can sort the page's table by title, indexer, age, size, grabs or category, and those sorts are the page's own: the feed and `GET /api/v1/search` ignore them. A sort by grabs or size cannot be exact over releases that were never read, and the aggregate reads only as far as a page asks, so a sort over "what happens to be read" would reorder as pages were visited. Prowlarr's search page sorts in the client what one fetch returned (`searchLimit` 100 for each indexer, no paging), and NZBHydra2's sorts what it has loaded, which starts as one chunk of results and grows by its Load more and Load all buttons. fusenet sorts a fixed, honest window: the newest 300 releases of the search. The horizon makes what was served final, so the first 300 are the same releases whatever else was read before or after, and every page of a sort is a page of one list. The window is asked for in one answer (`Indexers::search_newest`), costs three pages of one indexer at most (more for several indexers whose dates do not interleave, never past the 30 pages and 3,000 releases of a search), and shares the cached merged list, so the next sort or page asks no one. A search that lists fewer than 300 is sorted whole and says nothing; one that lists more says `Sorted among the newest 300 releases.` A release with no value in the column is last either way, a tie goes to the newer, and grabs is the sum of what each source of a release reports (the page says so, and the disclosure keeps each source's own).

**Why.** The horizon rule means an item served at offset N can never be preceded later by an unseen newer item from a lazily fetched page, so pages have no repeats and no gaps whatever the indexers' date ranges. Exact-guid dedup never matches across indexers, and Hydra's fuzzy rule does ([prowlarr-api §7](research/prowlarr-api.md)).

**Proof.**

- Pure tests of dedup, ranking and the horizon on built release lists.
- A paging test against three fake indexers with interleaved date ranges, one of them ten times denser than the others and one short: pages 1 to 5 have no repeats and no gaps, and each deeper fetch goes only to indexers whose page was full.
- Through the binary, the Search page's sort: every column both ways, a missing value last, a tie to the newer, a bad sort a sentence and no request, the address and the header links, paging through a sorted list once, a 400-release indexer whose 100 oldest have the most grabs (they are not in the sort, the page says so, and a second sort asks no one), and a browser click on a header that reorders the rows.
- Sonarr's test sequence (HP9 proof) and an id-only `tvsearch` with a mix of id-capable and title-only fake indexers: the title-only indexer is not called.

### HP11. Indexer rate limits, backoff and the shared cache

**Decision.**

- **Limits.** Per indexer, optional `query_limit` and `grab_limit` per hour or day, counted from `indexer_event` over a rolling window with an in-memory mirror. `<newznab:apilimits>` updates the counts when an indexer sends it. A refused request gets `429`, `Retry-After` from the oldest event in the window, and Newznab error text `Request limit reached`, which Sonarr and Prowlarr match ([prowlarr-api §2.2, §2.6](research/prowlarr-api.md)). The limit is checked only on a cache miss.
- **Shared response cache.** 5 minutes, keyed by the upstream request without the key, so several apps' identical RSS syncs and retries cost one upstream hit. It holds parsed items in the compact form, bounded at 8 MiB by bytes, least recently used ([E-F16](reviews/engine-state.md)). Links are rewritten per request from the items, never cached rewritten ([S-B16](reviews/build-security.md)). Per-indexer endpoints otherwise cost each app about 192 hits a day per indexer.
- **Classifier.** One function maps an upstream response to ok, auth, limit, unavailable, gone or malformed. It drives search, grab and the download proxy's status table ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)).
- **Backoff.** Unavailable and malformed escalate 5, 15, 30, 60 and 180 minutes, then stay at 180, and reset on success or a manual test. Limit disables until `Retry-After` or the apilimits reset. Auth disables until the indexer is edited or tested, with a health message. Gone (one release taken down) never backs off the indexer.
- **Timeouts.** Connect 10 s. Query 15 s by default (`timeout` per indexer). Grab 30 s. Searches run concurrently; the UI streams per-indexer results; `/api/v1/search` waits for all or their timeouts, as Prowlarr does.

**Why.** Small daily caps are common and exceeding them gets some accounts banned ([web-stack B2](research/web-stack-and-features.md)). 429 with `Retry-After` is what makes Sonarr back off cleanly.

**Proof.** The fake indexer's limit, 429, error-XML, takedown, slow and malformed modes, each in a journey or an end-to-end test asserting the status, the header, the backoff state and the health message. A test that a cache hit under an exhausted query limit still answers 200. A season-search burst (20 episodes, 8 indexers) keeps the cache under 8 MiB.

### HP12. SSRF and the outbound client

**Facts (read).** hyper-util's `HttpConnector` skips the resolver when the host is already an IP (`hyper-util-0.1.21/src/client/legacy/connect/http.rs:557-560`), so a resolver hook never sees `http://169.254.169.254/` or `http://[::1]/`. reqwest uses system proxies by default (`auto_sys_proxy`), and a proxy resolves the name itself. On a redirect reqwest sends `Referer` with the old URL's query, and on a cross-host hop it strips only `Authorization`, `Cookie`, `Proxy-Authorization` and `WWW-Authenticate`, not `X-Api-Key` ([S-B3](reviews/build-security.md)).

**Decision.** Every outbound request goes through one reqwest client built in `outbound.rs`, from [M3](#m3-first-usable-slice-sonarr-imports-a-download) on, because `addurl` is Tier 1.

| Rule | Applies to |
| --- | --- |
| Built with `.no_proxy()` and `.referer(false)`. No `socks` feature. | all |
| `http` and `https` only | all |
| Classify the URL's host before every request and every redirect hop, whether it is an IP literal or a name. Names resolve through the resolver hook, which classifies every address and connects only to a checked one, so a second DNS answer cannot swap it. | all |
| Custom redirect policy: at most 5 hops, each re-classified with the same opt-ins as the first. | indexer and `addurl` calls |
| Keys travel only in the query string, never in a header. A redirect's `Location` replaces the whole query, so no hop after the first carries a key fusenet added. reqwest 0.13.5's `redirect::Attempt` exposes only the status and the URLs, and strips headers only from a fixed list (`redirect.rs:169-201`, `redirect.rs:239`), so a policy could not drop `X-Api-Key` ([V12](reviews/v2-verify.md)). | indexer and `addurl` calls |
| No redirects at all (`redirect::Policy::none()`) | `[[app]]` calls |
| Body caps: NZB 100 MiB after decompression, RSS 16 MiB, caps 1 MiB; decompression stops at the cap | all |
| Every logged URL and error passes through `redact.rs` ([HP21](#hp21-secrets-at-rest-and-in-logs)) | all |

Address classes. Embedded IPv4 addresses are unwrapped first and classified as IPv4: IPv4-mapped `::ffff:0:0/96`, IPv4-compatible `::/96`, NAT64 `64:ff9b::/96` and `64:ff9b:1::/48`, and 6to4 `2002::/16`. Rust's `is_global` is unstable, so the table is hand-written with one unit test per row ([S-B4](reviews/build-security.md)).

| Class | Ranges | Reachable |
| --- | --- | --- |
| Never | `0.0.0.0/8`, `169.254.0.0/16` (cloud metadata), `192.0.0.0/24`, `192.0.2.0/24`, `198.18.0.0/15`, `198.51.100.0/24`, `203.0.113.0/24`, `224.0.0.0/4`, `240.0.0.0/4`, `255.255.255.255`, `::/128`, `fe80::/10`, `ff00::/8`, `2001::/32` (Teredo), `2001:db8::/32` | Never, by anyone |
| Private | `127.0.0.0/8`, `::1`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10` (CGNAT, Tailscale's tailnet), `fc00::/7`, `fec0::/10` | Only with an opt-in below |
| Public | everything else | Yes |

Opt-ins for private addresses:

| Request | Private allowed when |
| --- | --- |
| Indexer caps, search and grab, and any link an indexer's response supplies (item links, enclosures, every redirect of a grab) | That indexer has `allow_private = true`. Operators run indexers and NZBHydra2 on the LAN or a tailnet, so the opt-in exists, but a hostile public indexer cannot point fusenet at the LAN ([S-B5](reviews/build-security.md)). |
| `[[app]]` calls (Connect, sync) | Always. The operator typed the URL, apps live on the LAN, and these calls never follow redirects. |
| `addurl` with the full key | Always. Prowlarr's and NZBHydra2's own links point at their LAN host. |
| `addurl` with the NZB key | The host is in `addurl_allowed_hosts`. A refusal fails the job at once, with a message that names `addurl_allowed_hosts` ([C-m5](reviews/compat.md)). |

Inbound payloads: uploads are capped the same way and gunzipped with a cap. `fusenet-nzb` refuses custom entities and ignores DOCTYPE, so XXE and entity expansion cannot happen on NZBs; `fusenet-newznab` follows the same rule ([Indexers](#indexers-presets-and-the-newznab-client)). NZB file names are made safe by the engine (`names.rs:46-95`). `addlocalfile` needs the full key ([S-B15](reviews/build-security.md)): the path must canonicalize under `local_roots`; the server reaches it from that root one name at a time, each folder opened in the one before it and none through a link, and returns one uniform error for every refusal. It is refused when `local_roots` is empty.

**Why.** `addurl` is open to anyone with the NZB key, and indexer links come from servers fusenet does not control ([web-stack A5](research/web-stack-and-features.md)).

**Proof.** Tests against real local listeners:

- An `addurl` with the NZB key to `127.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`, `http://2130706433/` and `0.0.0.0` is refused, and the listener receives no request.
- A process started with `HTTP_PROXY` and `ALL_PROXY` set still refuses a private target and never contacts the proxy.
- A redirect from a public-looking host to `169.254.169.254` is refused. A redirected request carries no `Referer` and no header fusenet set from a key, and the second hop's query holds only what the `Location` held.
- The fake indexer serves an item whose link points at `127.0.0.1:<listener>`. With `allow_private = false` the grab fails and the listener receives nothing. With `allow_private = true` it succeeds.
- A 1 GiB gzip bomb stops at the cap. A log line from a failed indexer call contains no key.

### HP13. One category list

**Decision.** One `[[category]]` table in `config.toml`, with `*` always present and first. It feeds:

| Consumer | Use |
| --- | --- |
| `get_cats`, `get_config` sections `categories` and `misc` | SABnzbd's view ([sabnzbd-api §1.5](research/sabnzbd-api.md)) |
| Add | `cat` picks the category: its `dir` (M3), `pp`, `priority` (M5), `script` (M11). In M3, `priority=-100` (Default) means Normal and an absent `pp` means `[downloads] default_pp` ([V14](reviews/v2-verify.md)). An unknown `cat` falls back to `*` (T13). An NZB `<meta type="category">` that names a category picks it when no `cat` is given. |
| Search filter | A category's `newznab` list becomes the `cat=` sent to indexers. |
| Grab default | The release's Newznab number picks the category whose list holds it exactly, else the one holding its thousand (5040 to 5000), else `*`. The user can change it per grab. |
| First run and Connect app | The first start of a data dir writes `tv`, `movies` and `music` with the Newznab lists 5000, 2000 and 3000 ([First run](#first-run-and-the-config-file)). Connect creates its category the same way when the user deleted it. |

**Why.** This is the product's point: no mapping between a search tool's categories and a downloader's. The arrs still filter their queue and history by category name, so the category stays ([web-stack B1](research/web-stack-and-features.md)).

**Proof.** Unit tests of the grab default. Conformance fixtures `get_cats`, `get_config_categories`, `addfile_badcat`. Sonarr's client test with `tvCategory = tv`, Radarr's with `movies` and Lidarr's with `music` ([M3](#m3-first-usable-slice-sonarr-imports-a-download)).

### HP14. Duplicate handling

**Decision.** Implement `no_dupes` with SABnzbd 4.5.4's observed actions ([sabnzbd-api §1.7, H8](research/sabnzbd-api.md)). A duplicate is the same content, or the same name case-insensitively, as a queued job or a completed history job. Default `off`. The check runs inside the writer's insert transaction, so two concurrent identical adds cannot both pass `discard` ([E-F27](reviews/engine-state.md)).

| Policy | Duplicate of a queued job | Duplicate of a completed job |
| --- | --- | --- |
| off | Added normally | Added normally |
| discard | Added paused, label `ALTERNATIVE` | `{"status":false,"nzo_ids":[]}` (the arrs read this as rejected) |
| pause | Added paused, label `ALTERNATIVE` | Added paused, label `DUPLICATE` |
| fail | Added paused, label `ALTERNATIVE` | Id returned, row goes straight to history `Failed`, message `Duplicate NZB` |
| tag | Added, label `ALTERNATIVE` | Added, label `DUPLICATE` |

Under tag a duplicate of a queued job is `ALTERNATIVE`, not `DUPLICATE`, because 4.5.4 labels every duplicate of a queued job `ALTERNATIVE` (`NzbObject.labels`, `sabnzbd/nzbstuff.py` lines 1386 to 1395 and 2054 to 2058 of the 4.5.x branch) and pauses it unless `no_dupes` is 4, which is tag.

The Search page marks results already in the queue or history, which helps a person more than blocking.

**Proof.** Fixtures `addfile_dup_*`, `queue_dups`, `history_dups_after`, and `dup_set_*`. A test with two concurrent identical adds under `discard`.

### HP15. Config authority and live apply

**Decision.** `config.toml` is the authority ([web-stack A3](research/web-stack-and-features.md)). A change is validated in full, then swapped in, then applied per section. On any error the old settings stay.

| Section | Applies |
| --- | --- |
| `rate_limit`, speed limit from the API | At once: `Engine::set_rate_limit` (M4) |
| `[[server]]` | The first enabled server builds the engine ([First run](#first-run-and-the-config-file)). Later edits: after a restart before M4, then for the next job through `Engine::set_servers` (M4). A held job is probed with the new list. |
| `[[category]]`, `[downloads] complete_dir` | For the next add. A job already added keeps its folder ([HP4](#hp4-folder-layout-and-the-completed-download-handoff)). |
| Other `[downloads]` keys | For the next add or dispatch |
| `[[indexer]]` | At once: the indexer set is rebuilt; caps fetched for new or changed ones |
| `[[app]]` | Sync runs |
| `[web]` `api_key`, `nzb_key`, `feed_key`, `prowlarr_api_key`, `password_hash`, `auth`, `allowed_hosts`, `trusted_proxies`, `local_networks`, `auth_header` | At once. A key or password change deletes every session, and a full or feed key change re-syncs every app ([S-A12](reviews/build-security.md)). |
| `[web] listen`, TLS, `url_base`, `data_dir` | After a restart; the UI says so |
| `work_dir`, `dictionary_cap` | After a restart (the engine fixes them at `new`). A `work_dir` change is refused while any unfinished or retryable row has a work dir ([E-F30](reviews/engine-state.md)). |

Pause state is persisted: `meta.pause_reasons` holds a set (`user`, `disk`), and `meta.pause_until` holds the end of a `pause_int`. A restart keeps a paused queue paused. A user resume clears only `user`; a disk pause stays until the watchdog clears it ([E-F26](reviews/engine-state.md)). An outage is not a pause reason: dispatch stops while any row is held for `servers`, which the rows themselves record ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)).

App sync converges: it diffs desired against remote state and changes only what differs, so running it twice changes nothing.

**Proof.** A test edits a commented file through the settings path and checks comments and order survive. A test changes the file behind the server's back and checks the next write is refused until reload. A test pauses, restarts and finds the queue paused.

### HP16. Memory bounds per request

**Decision.** Every request has a ceiling, and nothing grows with the queue length except rows in SQLite.

| Path | Bound |
| --- | --- |
| Request headers and bodies before auth | 64 KiB per field, 4 unauthenticated bodies at once and 4 waiting ([URL dispatch](#url-dispatch)) |
| Upload | Streamed to `nzb/tmp/` after the key check, 100 MiB after decompression; at most 2 NZB parses at once (a semaphore) |
| Queue page | Built from rows plus the live snapshot. No parsed NZBs kept for waiting jobs |
| `get_files` on a waiting job | Parses on demand, one at a time |
| History | SQL paging. `limit=0` or a larger limit returns at most 1,000 rows ([Q33](#open-questions-for-the-operator)) |
| Search fan-out | One upstream page (100 items) per indexer at a time |
| Shared indexer response cache | 8 MiB total, least recently used, by bytes ([HP11](#hp11-indexer-rate-limits-backoff-and-the-shared-cache)) |
| Aggregate cache | 8 MiB total, least recently used, by bytes |
| UI search sets | 10 minutes, 4 MiB total |
| SSE client | The latest snapshot only; a slow client skips to the newest |
| Connections | 256 open, 32 per source address, 10 s to send headers ([HP8](#hp8-auth-first-run-and-exposure)) |
| Outbound bodies | The caps in [HP12](#hp12-ssrf-and-the-outbound-client) |
| Engine | Only the active job is submitted ([HP1](#hp1-a-one-job-engine-under-a-live-queue)) |

**Proof.** The footprint tests in [Performance and footprint budgets](#performance-and-footprint-budgets): idle RSS, RSS with 1,000 waiting jobs, RSS during a 1,000-row search, RSS during a season-search burst.

### HP17. Disk space

**Decision.**

- **Per job, from M3.** A `SubmitError::DiskFull` (the job's own estimate exceeds free space, `engine.rs:227-241`) holds that job with the error's `needed` and `path`, and dispatches the next job that fits. A `JobError::DiskFull` mid-job holds it the same way, never through `Failed`. That error carries the file's `path`, which gives the hold the file's directory, and what the step that failed needs when the engine knows it: what the archives unpack to, what a repair has still to write, or what is still to be copied to an output that takes no hard links. Otherwise the hold takes `needed = bytes_total - bytes_done`. No disk hold asks for less than 1 MiB, and one whose disk had the room it was thought to need and was full again asks for more than is free now, so that a try with no more room uses up no strike. A job that needs more than the disk's whole size writes `Failed` with the same text at once: no wait helps it, and a header may claim any size. `download_free` does not count there, since a person can lower it. A disk whose size cannot be read keeps the hold. So does an output disk that may not be mounted: the nearest folder that is there is then not in a finished folder of the settings, or has nothing in it. Whatever is not in the job's own work directory is output, also when that directory is below the output's. The third disk hold in a row with no new bytes writes `Failed` with SABnzbd's disk text, which Sonarr maps to a warning ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them), [E-F9](reviews/engine-state.md)).
- **Release, from M3.** The dispatcher re-checks free space on each disk hold's `path` every 60 s and before each dispatch, with `fs4`'s `available_space` on `spawn_blocking`. A hold is released when free space reaches `needed` and the disk takes a new file: a user share of Unraid below its "Minimum free space" takes none, and tells of the space all the same. The resubmit's own `ensure_room` then decides: if the estimate still does not fit, the hold returns with the engine's exact `needed`. This needs no setting that M3 lacks ([V6](reviews/v2-verify.md)).
- **Watchdog, from M5.** It replaces the M3 re-check. It checks free space on the work and complete disks every 5 seconds (`fs4`). Below `download_free`, it pauses downloading (pause reason `disk`) and raises a warning. It clears the reason when space is back above the threshold plus 10 %. It releases a disk hold when free space exceeds `needed + download_free`.
- Pausing does not stop verify, repair, extract or publish (pause is a no-op there, `scheduler/ending.rs:246-248`). The guard protects downloads only.

**Proof.** An end-to-end test on a small loop-mounted or tmpfs disk is not possible without root, so the threshold is the lever: set `download_free` above the disk's free space, assert downloading pauses with the warning, lower it, assert it resumes. A job whose estimate exceeds the free space is held while a smaller job behind it runs, and the dispatcher does not resubmit the big one until space returns. In M3 the release is tested without root: the test reads the work disk's free space, writes a 512 MiB filler file, and adds an NZB whose declared segment sizes need the free space minus 256 MiB. The job is held. The test deletes the filler and asserts the job is resubmitted within 60 s.

### HP18. Live UI without per-client cost

**Decision.** One broadcaster task samples the engine's `watch::Receiver<Progress>` and store changes, builds at most one snapshot per second, and sends it on a `tokio::sync::broadcast`. Each SSE stream sends the full snapshot first, then deltas. Progress goes as small JSON applied by about 100 lines of hand-written script, which writes `textContent` only, never `innerHTML`. Structural changes (row added, removed, moved) go as HTML fragments rendered by askama, escaped, that htmx swaps. A lagging client gets the latest snapshot ([web-stack A4](research/web-stack-and-features.md)). The XSS and CSP rules are in [Security model](#security-model).

**Proof.** A real test in M8, not the throwaway S6 spike: a Chrome DevTools performance trace at 4x CPU throttle with 300 rows, updated at 1 Hz as the engine does (one job moves), shows no main-thread task over 16.7 ms in a 30 s window. With every row changing each second no stack S6 tried meets this, so the test does not ask it, and a test with 50 SSE clients asserts server CPU stays inside the idle budget ([S-A10](reviews/build-security.md), [S-A11](reviews/build-security.md)).

### HP19. Proving compatibility without the real apps

**Decision.** Four layers, none of them mocks: the recorded SABnzbd responses replayed against the real server; the client request corpus routed through the real router; client contract tests that encode each client's parsing rules from source reading; and real Sonarr and Radarr containers in nightly CI once the operator approves Docker ([web-stack A7](research/web-stack-and-features.md); [Q9](#open-questions-for-the-operator)).

**Proof.** The suites in [Testing strategy](#testing-strategy-and-the-conformance-harness).

### HP20. Outages and full disks hold jobs instead of failing them

**Facts (read).** An auth or protocol failure while connecting disables the server for the job at once (`scheduler/trouble.rs:19-23`). When no server is usable, the job fails with `AllServersFailed` (`scheduler/trouble.rs:102-104`). With no progress for `stall_limit` (600 s, `tuning.rs:75`), the job also fails with `AllServersFailed`. The arrs map a history `Failed` to a failed download, blocklist the release and search again ([E-F1](reviews/engine-state.md)). Without a hold, an expired account or a ten-minute auth outage turns the whole queue into Failed rows, and Sonarr blocklists every release in it.

**Spike S7 (measured at default tuning, [spikes.md](spikes.md#s7-outage-hold)).** Every outage that stops the server answering ends `AllServersFailed`. No such outage settles a segment as missing, and a resubmit after the server returns refetches nothing.

| Outage shape | Outcome | Time to the outcome |
| --- | --- | --- |
| Login refused (`481`) | `AllServersFailed` | 2.6 ms |
| Connection refused | `AllServersFailed` | 0.85 s |
| DNS failure | `AllServersFailed` | 14.7 s |
| Connect timeout (SYN unanswered) | `AllServersFailed` | 21.2 s |
| TCP up, no greeting | `AllServersFailed` | 165 s |
| Network reset or blackholed a third into the job | `AllServersFailed` | 600 s, the stall limit |
| Logs in, then drops every body half way | `Incomplete`, "200 of 200 segments are missing" | Over 25 min (still downloading when the test stopped it); about 2.7 h by the penalty count (**inferred**) |

The last shape is the one the engine at `b4dd295` cannot tell apart from a post whose articles are gone: a broken proxy, TLS interception, or a provider whose spool is down behind working front ends. Login marks the server proven, so it is penalised and never disabled. Half bodies count as heard bytes, so the stall limit never trips. Each segment spends its retries and settles as lost. The job ends with the same error, text and work-dir state as a dead post, and `check_servers` says Ok, because it only logs in. Only the per-segment reasons in `SegmentMissing` events differ, and a follower that lags loses events. For those hours the job holds the engine's only slot.

S7 prototyped the fix, and it is in the [groundwork](#groundwork-before-the-slice): `JobError::ServersFailed { lost_segments, failures, verdict }` replaces a verdict about the post whenever a segment it counts as missing was lost to failing connections; `JobError::is_server_failure()` is true for `AllServersFailed` and `ServersFailed`; and `Engine::check_article(message_id)` logs in to every server and fetches one body, which sees the shape `check_servers` misses (2.2 ms to `Err(Unreachable)` where `check_servers` said Ok). The previous trigger, "`Incomplete` after a `ServerUnavailable` event", is dropped: in the mid-body shape no server is ever disabled.

**Decision.** A `held` phase, same `nzo_id`, same target, same work dir. The follower maps each outcome of `wait()`:

| Outcome of `wait()` | What the dispatcher does |
| --- | --- |
| `Ok` | The `Moving` step ([HP2](#hp2-queue-ownership-and-crash-safety)). |
| `AllServersFailed` | Hold `servers`. |
| `ServersFailed` | Probe at once with `check_article` on one of the job's own message ids (the first segment of its largest file, read from the stored NZB). No server answers: hold `servers`. A server answers: the servers work, so the losses belong to this job's articles. Resubmit at once with a strike. |
| `DiskFull`, or `Io` with `ENOSPC` | Hold `disk` ([HP17](#hp17-disk-space)). |
| `Io` with `EIO` | Hold `busy`, with a strike ([V18](reviews/v2-verify.md)). |
| `Interrupted` | Leave the row `active`: the process is stopping ([V9](reviews/v2-verify.md)). |
| `Suspended` (M4) | Nothing: the row was committed `waiting` before the suspend. |
| Any other error | Write `Failed` with the error's kind and text. |

| Hold | What the dispatcher does | Released when |
| --- | --- | --- |
| `servers` | Persists `bytes_done`. Submits nothing while any row is held for `servers`, and raises a warning. Probes with `Engine::check_article` on the first held job's message id after 30 s, 1, 2, 5 and 10 min, then every 10 min. A probe is given what a job's connection is given to connect, finish TLS and log in (the connect and TLS timeouts and three read-idle timeouts), then the article deadline for the body. A refused login is kept in one place, the server's status (`ServerStatus`, by name and under a digest of the login it was made with): since some providers lock an account after repeated bad logins, a server whose login, as it is now, was refused is left out of the servers each job is submitted to (`Engine::submit_to`, with the list read once at the submit), of every probe and of the two-minute recheck, and an outcome made with a login the server no longer has is not kept. Once every server has refused, a job is held for the servers without being submitted and no probe is scheduled; a save that changes a server's login, or a Test of it that logs in, gives it back and probes at once, and `unblock_server` asks the refused ones too. | A server answers the probe, with a whole body or with `430`. Every `servers`-held row returns to `waiting` in its old position, and dispatch resumes. |
| `disk` | Holds this job only and dispatches the next head that fits. | Free space on the hold's `path` reaches `needed` (M3), or `needed + download_free` (M5 watchdog) ([HP17](#hp17-disk-space)). |
| `busy` | Holds this job only. Tries again in 30 s. While another job downloads, one that still runs elsewhere (`Engine::is_in_use`) waits another 30 s and is not tried, which would stop that download. `SubmitError::AlreadyRunning`, `WorkDirInUse` and `Io`, and `JobError::Io` with `EIO`, land here. | The submit succeeds. |

- **Strikes.** A job that ends with the same hold cause again without new bytes gets a strike; new bytes reset the count. The third strike writes `Failed`. For `ServersFailed` the row takes the `verdict`'s kind and text, so the arrs see "articles missing" only after the servers answered the probe three times. For a disk hold it takes SABnzbd's disk text. `AlreadyRunning` and `WorkDirInUse` give no strike: they clear when the other owner ends. While a `servers` probe keeps failing, the job is not resubmitted and takes no strike, so an outage of a night costs nothing.
- A held job never writes a Failed row while the hold lasts. The user can delete it, or press **Fail now**, which writes `Failed` with the hold's reason.
- The server does not use the engine's `is_transient` to choose a hold. That method means "resubmitting may succeed" and includes `Interrupted` and `Suspended`, which never hold. The table above is the rule.
- The queue shows a held job as `Queued` with the label `HELD: servers unreachable`, `HELD: servers fail to deliver articles` or `HELD: needs 42 GB free` ([HP3](#hp3-mapping-job-states-onto-sabnzbd-statuses-and-json-types)).
- A partial outage with a working backup server completes the job, and only warnings say the primary failed (**measured**). The server turns `ServerUnavailable` and `Warning::ServerPenalised` events into a server-status warning on System, not into job state.

**Why.** SABnzbd keeps its queue through a server outage and retries the servers (**inferred** from its server penalty behaviour). An unattended queue must survive a night with a provider outage. S7 showed that `AllServersFailed` covers every shape except one, and that the typed `ServersFailed` and the article probe separate that one from a dead post.

**Proof.**

- The engine tests from S7, in M0, against `fusenet-testserver`: `a_server_that_drops_every_body_fails_the_job_servers_failed_not_incomplete`; `missing_articles_still_fail_incomplete_or_unrepairable`; `a_mix_of_430s_and_transport_losses_is_servers_failed`; one test per outage shape that ends `AllServersFailed` within its bound; `every_outage_resumes_without_refetching_once_the_server_is_back`; `check_article_tells_delivered_missing_and_failing_apart`.
- In M3, an e2e test of the real binary. `fusenet-testserver` refuses auth, and three jobs are queued. All three stay in the queue with the same `nzo_id`s, and history stays empty. Clear the fault; all three complete. The same test runs with the server dropping every body half way, and with the network silent. It uses the engine's short test tuning through `FUSENET_TEST_TUNING=quick`, which only a build with the `crash-points` feature reads ([V13](reviews/v2-verify.md)).
- An e2e test where the servers answer the probe but the job's own articles fail in transport: two resubmits, then `Failed` with the `Incomplete` verdict. If `fusenet-testserver` cannot fail the bodies of chosen message ids, M0 adds that fault.
- The disk-hold test in [HP17](#hp17-disk-space).

### HP21. Secrets at rest and in logs

**Decision ([S-B9](reviews/build-security.md), [C-m3](reviews/compat.md)).**

- **Indexer keys never sit in stored URLs.** `release.upstream_url` stores the URL with the indexer's key value replaced by `{{indexer_key}}`, found by value wherever it appears (query, `r=`, a `/fetch/<32>/<32>` path). The placeholder is replaced at fetch time.
- **URL adds.** `source_name` stores the `addurl` URL with the values of key-bearing parameters blanked (`apikey`, `api`, `r`, `token`, `nzbkey`, `key`, `password`). The real URL sits in `fetch_url` only while the row is grabbing or is a retryable failed fetch, and is cleared when the fetch succeeds.
- **Redaction by value.** `redact.rs` holds every configured secret value: server passwords, indexer and app keys, the full, NZB and feed keys, the Prowlarr key and link tokens. The tracing layer replaces each with `***` in every log line, inbound and outbound. On top of that, name rules blank the values of `apikey`, `api`, `r`, `token`, `setup_token`, `password`, `link` and `nzbkey`, and the `value` of every `set_config` request, since the keywords that hold secrets are the ones the allowlist refuses and no list of them is complete.
- **The setup token is the one secret the log must show.** It is not in the value set. Its line goes straight to stdout and the log file, outside the tracing layer ([HP8](#hp8-auth-first-run-and-exposure)). The `/setup` form field `setup_token` is blanked by name in inbound logs, so a mistyped or correct token a user submits is never logged ([V2](reviews/v2-verify.md)).
- **Files.** `fusenet.db` and its WAL take mode 0600. `nzb/`, `logs/` and `backups/` are 0700 with 0600 files. A backup is made by creating the target empty with mode 0600, then `VACUUM INTO` it.
- **Responses.** The [secret fields](#secret-fields) table says who may read each secret field.

**Proof.** A value-level test sets every secret to a known value, runs the e2e suite, calls every endpoint, and greps every response, every log file, the database file and a backup file for each value. The setup token is excluded from the log grep, which instead asserts that the token appears exactly once in the log, on its own line, and never in a request log line. A fake-indexer mode puts its key in `r=` and in a `/fetch/` path.

### HP22. The config writer

**Decision ([S-B11](reviews/build-security.md), [S-A4](reviews/build-security.md)).** One writer task serializes every edit to `config.toml`: UI edits, app sync, `set_config`, key generation. It ships in [M2](#m2-server-skeleton), because key generation and `fusenet auth` need it there.

| Rule | Detail |
| --- | --- |
| Validate first | The edit parses and validates through the same `Settings::parse`, then applies with toml_edit, so comments and order survive. |
| Real file | Symlinks are resolved, and the temp file is written beside the real file, so a symlinked `config.toml` stays a symlink. |
| Temp file | Created with `create_new` (`O_CREAT \| O_EXCL`, which also refuses to follow a planted symlink), mode 0600 (or the original's mode masked with 0600), and the original's owner (`std::os::unix::fs::fchown`). A unique name, so two writers can never share it. |
| Order | Write, fsync the temp file, check the original has not changed, rename, fsync the directory. |
| Change detection | `(inode, size, mtime_ns, SHA-256)` of the file as last read. A write is refused while the file changed behind the server's back, until **Reload config** or SIGHUP. |
| Cannot write atomically | If the directory is not writable or the file is a mount point (a single-file Docker bind mount gives `EBUSY` on rename, a NixOS store symlink is read-only), a settings edit is refused with a message. There is no in-place fallback. |
| `secrets.toml` | Generated keys and `password_hash` go to `<data_dir>/secrets.toml` (0600, written by the same rules) when the configured source is `_env` or a read-only `_file`, or when `config.toml` cannot be replaced atomically. So `/setup` and `fusenet auth set-password` work even then ([V20](reviews/v2-verify.md)). A value is read from `config.toml` first, then from its `_env` or `_file` source, then from `secrets.toml`. If `config.toml` holds a `password_hash` and cannot be written, a password change is refused with a message that says so. |
| Other writers | `fusenet auth set-password` and `fusenet auth rotate-key` write the file, then ask a running server to reload with `POST /native/v1/reload` and the full key, at the listen address the config names. Sending a signal would need a libc binding. The server also rereads the file on SIGHUP (tokio `signal`, already used by the CLI). |

**Proof.** Unit tests for each row: a symlinked config survives an edit as a symlink; the new file has mode 0600 and the old owner; a concurrent outside edit is detected; a read-only directory refuses with the message; with a read-only `config.toml` and no `password_hash`, `/setup` writes the hash to `secrets.toml` and the login works. An e2e test runs `fusenet auth set-password` against a running server and logs in with the new password. An e2e test starts with no config file and finds it created with mode 0600.

## Compatibility matrices

Condensed. The full endpoint-by-client tables with sources are [sabnzbd-api §2.1](research/sabnzbd-api.md) and [prowlarr-api §3.4](research/prowlarr-api.md). Tiers are the build order. Readarr and LunaSea are archived upstream: they stay in the lists because their requests are the shapes other clients send, and nothing is built for them alone.

### SABnzbd API tiers

| Tier | Clients | Modes and actions | Conformance | Milestone |
| --- | --- | --- | --- | --- |
| 1 | Sonarr, Radarr, Lidarr, Prowlarr, NZBHydra2 (Readarr, archived, sends the same requests) | `version`; `get_config` with `section` and `keyword`; `get_cats`; `fullstatus` (and `status` with no name); `addfile` (parts `name` and `nzbfile`); `addurl` (query, form body, or no body); `queue` with `start`, `limit`, `search`, `cat`, `category`, `nzo_ids`, `status`, `priority`; `queue` `delete`, `pause`, `resume`, `priority`; `history` with `start`, `limit`, `search`, `category`, `failed_only`, `nzo_ids`, `archive`, `last_history_update`; `history` `delete` with `del_files` and `archive`, live rows included; global `pause` and `resume`; the 403 auth surface | Fixture replay, the client request corpus, the arr and NZBHydra2 contract tests, the Sonarr-model test | [M3](#m3-first-usable-slice-sonarr-imports-a-download) |
| 2 | Home Assistant, Homepage, Homarr, Organizr, Dashy, Heimdall, nzb360 (manual), Notifiarr, exportarr, sabnzbd_exporter, plus Mylar3, LazyLibrarian, Medusa, SickChill, Headphones (LunaSea, archived, best effort) | `auth`; `translate`; `warnings`; `server_stats`; `config` `speedlimit` and `set_pause`; `switch`; `change_cat`, `change_script` (`None` only until M11), `change_opts`; `queue` `rename`, `sort`, `purge`, `change_complete_action`; `retry`, `retry_all`; `get_files`; `get_scripts` (`["None"]` until M11); `history` `mark_as_completed`; `addlocalfile` (full key); `set_config` and `del_config` for categories and the `misc` keys in the allowlist below | Fixture replay plus each client's contract test | [M9](#m9-tier-2-for-both-apis) |
| 3 | No surveyed client. Built because the operator asked for the full surface. | Every other mode of 4.5.4 (`rss_now`, orphans, `browse`, `showlog`, `test_*`, `eval_sort`, `restart`, `move_nzf_bulk`, `delete_nzf`, `gc_stats` and the rest), each with its 4.5.4 response shape. A mode backed by a fusenet feature works. A mode for a non-goal feature (RSS feeds, sorters) answers as 4.5.4 does with that feature empty. `config&name=set_apikey` rotates the key and re-syncs apps. `output=xml` for every mode. Scripts with the contract in [M11](#m11-sabnzbd-full-surface). | Every fixture replays, XML ones included | [M11](#m11-sabnzbd-full-surface) |

`set_config` and `del_config` may write only these keywords: category `name`, `pp`, `priority`, `dir` (relative, normal components only), `newznab`; `misc` `history_retention*`, `no_dupes`, `download_free`, `bandwidth_max`, `default_pp`. No keyword may write a path outside the category rule (`complete_dir`, `work_dir`, `scripts_dir`, `local_roots`, `watch_dir`, `addurl_allowed_hosts`), a script name, or an auth setting. Every other keyword answers `{"status":false,"error":"not allowed"}` ([S-B12](reviews/build-security.md)).

Hard requirements per client, beyond the mode list:

| Client | Requirement that breaks it if missed | Source |
| --- | --- | --- |
| Sonarr, Radarr, Lidarr (Readarr, archived, shares them) | Status in the 16 names; `timeleft` splits into 3 or 4 ints; `priority` never null; category exists with a non-null `dir` not ending in `*`; no active sorter for the category; `history_retention_option: "all"`; `nzo_ids[0]` present on add; history `storage` folder named like the slot `name`; `misc` free of `*_categories` keys | [sabnzbd-api §2.2](research/sabnzbd-api.md) |
| Prowlarr | Every mapped category exists; `addurl` with an empty POST body | §2.2 |
| NZBHydra2 | `queue.paused` not null; `percentage` an integer string; `timeleft` in `H:MM:SS` (it breaks on the day form, as with real SABnzbd) | §2.3 |
| Home Assistant | `application/json` on every reply; `queue.version` present; `have_warnings` a string | §2.3 |
| Homepage | `/api/` with a trailing slash; top-level `queue`; `speed` as `"<num> <unit>"` | §2.3 |
| Homarr | A wrong key must be non-2xx; `index` a number; `mb` and `percentage` strings; history time and byte fields numbers | §2.3 |
| Notifiarr, exportarr | Number-looking queue fields quoted; `server_stats` with `total` and `servers.<name>.total` | §2.3 |
| LunaSea (archived, best effort) | Every listed string field a string; `switch` returns `{"result":{"position":n}}` | §2.3 |
| Mylar3 | `addurl` in the form body; `version` without a key; `get_config&section=misc&keyword=api_key`; `version` at least 3.2.0 for `nzo_ids` polling | §2.3 |
| CouchPotato, Mylar3 | `version` is a numeric dotted string (T17) | §3 |

`mode=version` returns `"4.5.0"` ([Q8](#open-questions-for-the-operator)), with fusenet's own version in an extra `fusenet_version` field and in the UI.

### Prowlarr API tiers

| Tier | Clients | Endpoints | Conformance | Milestone |
| --- | --- | --- | --- | --- |
| 1 | Sonarr, Radarr, Lidarr (as Newznab clients), plus anything that takes a Newznab URL | `GET /{id}/api` with `t=caps`, `search`, `tvsearch`, `movie`, `music`, `book`, and the alias `/api/v1/indexer/{id}/newznab`; `GET /{id}/download` and its alias; the aggregate `/newznab/api` and `/api?t=` | Newznab shape tests, Sonarr's parsing rules and test sequence as contract tests, fake-indexer journeys | [M6](#m6-indexers-and-newznab-tier-1), aggregate in [M7](#m7-search-and-grab) |
| 2 | Homepage, Homarr, Heimdall, Organizr, Notifiarr (status only), nzb360 (manual) | `GET /api`, `GET /ping`, `GET /api/v1/system/status`, `GET /api/v1/indexer`, `GET /api/v1/indexer/categories`, `GET /api/v1/indexerstatus`, `GET /api/v1/indexerstats`, `GET /api/v1/search`, `POST /api/v1/search`, `POST /api/v1/search/bulk`, `POST /api/v1/indexer/testall`, `GET /api/v1/health`, `GET /api/v1/history`, `GET /api/v1/tag` | Shape tests against field lists taken from Prowlarr's OpenAPI, plus per-client contract tests | [M9](#m9-tier-2-for-both-apis) |
| 3 (not built by default, [Q1](#open-questions-for-the-operator)) | Prowlarr's own UI, Buildarr, Terraform providers, Notifiarr's backup check | Provider CRUD and schemas with `fields[]`, applications, app profiles, download clients, proxies, notifications, backups, commands, config, logs, update, SignalR | 404. Notifiarr's backup check gets 404 and reports backups unsupported | none |

Tier 2 shapes:

| Endpoint | Fields fusenet fills from its own data | Fields given neutral defaults |
| --- | --- | --- |
| `system/status` | `appName` (`"fusenet"`), `version` (fusenet's), `startTime`, `urlBase`, `isLinux`, `isDocker`, `osName` | `isNetCore: false`, `databaseType: "sqLite"`, `authentication`, `branch: "main"`, and the rest typed as in the OpenAPI |
| `indexer` | `id`, `name`, `enable`, `indexerUrls` (array of strings), `protocol: "usenet"`, `privacy: "private"`, `priority`, `capabilities`, `supportsRss`, `supportsSearch`, `added` | `fields: []`, `tags: []`, `implementation: "Newznab"`, `configContract: "NewznabSettings"` |
| `indexerstatus` | Only failing indexers: `indexerId`, `disabledTill`, `mostRecentFailure`, `initialFailure` | |
| `indexerstats` | Per indexer, per user agent and per host from `indexer_event` (a grab is an event of an indexer that was reached) | |
| `search` GET | `ReleaseResource` per result, with `downloadUrl` rewritten to our proxy link | `seeders`, `leechers`, `magnetUrl`, `infoHash` null |
| `search` POST | Grabs `{guid, indexerId}` from the `release` table. 404 when unknown, 409 when the grab fails | `downloadClientId` ignored |

## Engine API changes

Three steps, each with tests in `crates/fusenet/tests/control.rs` or beside the code. None adds a crate. The groundwork is what the first usable slice needs and nothing more. Phase 1 makes the queue live. Phase 2 overlaps post-processing with the next download.

### Groundwork before the slice

Delivered in [M0](#m0-engine-groundwork-and-crate-free-spikes), before the dependency gate.

```rust
// crates/fusenet/src/names.rs, re-exported from lib.rs
/// The engine's own rule for turning text into one directory name. `None` when nothing
/// usable is left. The server picks folder names with it, so the engine never renames one.
pub fn folder_name(text: &str) -> Option<String>;
/// The longest name `folder_name` returns, in bytes (MAX_NAME_BYTES - 16).
pub const MAX_FOLDER_BYTES: usize;

// crates/fusenet/src/job.rs
impl JobHandle {
    /// A cloneable remote for this job's controls. One task awaits `wait(self)`; others hold
    /// `JobControl`s. `pause`, `resume` and `cancel` on the handle delegate to it.
    pub fn controller(&self) -> JobControl;
}
#[derive(Debug, Clone)]
pub struct JobControl { /* the job's inbox sender */ }
impl JobControl {
    pub async fn pause(&self);
    pub async fn resume(&self);
    pub async fn cancel(&self);
}

// crates/fusenet/src/engine.rs
impl Engine {
    /// Drops the finished record a completed job left in the work dir. Until this is called,
    /// submitting the same job again returns `finished_earlier` with its file list.
    /// Idempotent: an absent record is success.
    pub async fn acknowledge(&self, job: JobId) -> Result<(), io::Error>;
    /// Ids of job directories in the work dir that no running job owns. Scans on the
    /// blocking pool.
    pub async fn leftovers(&self) -> Vec<JobId>;
    /// Deletes a job directory with the engine's own removal protocol. Claims the running
    /// guard and the journal lock first; `NotFound` while demolishing is success.
    pub async fn discard(&self, job: JobId) -> Result<(), DiscardError>;
    /// Logs in to each of `servers` and fetches one body, discarding it. Sees a server that
    /// lets a client in and then cannot deliver, which `check_servers` does not. The caller
    /// names the servers, and leaves out one that refused the login; each answer's `ServerId` is
    /// its place in `servers`. Uses the job connector, credentials and timeouts, never touches a
    /// running job's connections, and refuses a list `Engine::new` would refuse.
    pub async fn check_article(
        &self,
        servers: Vec<ServerConfig>,
        message_id: &str,
    ) -> Result<Vec<ArticleCheck>, ConfigError>;
}

#[derive(Debug, thiserror::Error)]
pub enum DiscardError {
    #[error("job {0} is running")] Running(JobId),
    #[error("{} is in use", path.display())] InUse { path: PathBuf },
    #[error("cannot delete {}: {source}", path.display())] Io { path: PathBuf, source: io::Error },
}

// crates/fusenet/src/report.rs
pub struct ArticleCheck {
    pub server: ServerId,
    /// `Ok(true)`: the body arrived whole. `Ok(false)`: the server answered 430.
    pub outcome: Result<bool, ServerFailure>,
    pub elapsed: Duration,
}

// crates/fusenet/src/error.rs
pub enum JobError {
    // ... existing variants ...
    /// Segments were lost because connections to the servers failed, not because a server
    /// said it lacks them, and without them the job fails with `verdict`. The work directory
    /// stays; resubmitting asks for those segments again.
    ServersFailed {
        lost_segments: u32,
        failures: Vec<(ServerId, ServerFailure)>,
        verdict: Box<JobError>,
    },
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum FailureKind {
    Incomplete, Damaged, Unrepairable, RepairFailed, ExtractFailed, PasswordRequired,
    WrongPassword, UnsupportedArchive, ServerFailure, DiskFull, Io, Cancelled, Interrupted, Internal,
}
impl FailureKind { pub fn as_str(self) -> &'static str; } // "incomplete", "damaged", ...
impl JobError {
    pub fn kind(&self) -> FailureKind;              // AllServersFailed | ServersFailed => ServerFailure
    /// True for `AllServersFailed` and `ServersFailed`.
    pub fn is_server_failure(&self) -> bool;
    /// Resubmitting may succeed: ServerFailure, DiskFull, Interrupted (and Suspended from M4).
    /// The server's hold rule is HP20's outcome table, not this method.
    pub fn is_transient(&self) -> bool;
}
impl SubmitError { pub fn kind(&self) -> SubmitKind; }
```

| Change | Why the server needs it | Where it lands | Test |
| --- | --- | --- | --- |
| `controller`, `JobControl` | The follower owns `wait(self)` (`job.rs:92`), and the dispatcher must still pause and cancel the job ([E-F4](reviews/engine-state.md)) | `JobControl` wraps the inbox sender the handle already holds; `JobHandle::pause`, `resume` and `cancel` delegate to it. S1 built it this way (spike commit `0fabcd4`) | Pause, resume and cancel through a clone while another task awaits `wait()` |
| `folder_name`, `MAX_FOLDER_BYTES` | One directory-name rule for server and engine ([HP4](#hp4-folder-layout-and-the-completed-download-handoff)) | Makes `directory_name` (`names.rs:71-95`) public under a new name | Existing name tests, plus `job_name(Some(x), ..) == folder_name(x)` whenever the latter is `Some` |
| `RunningGuard` dropped before the outcome is sent | `wait()` returning must mean the id is free, so a hold or retry can resubmit at once ([E-F4](reviews/engine-state.md)). S1 found no refusal in 300 tries with today's order, because of the `spawn_blocking` hop in `submit`; the reorder turns that timing into a guarantee | `engine.rs:334-338` | Submit the same job the moment `wait()` returns, 300 times: no `AlreadyRunning` |
| Finished record kept until `acknowledge` | A crash between `wait()` and the server's commit must return `finished_earlier`, not `OutputExists` ([S-A5](reviews/build-security.md)) | After `mark_published` (`finish.rs:132-141`), `WorkDir::remove` demolishes with `keep_record = true`, as `sweep` already does (`workdir.rs:195-221`). `acknowledge` is `WorkDir::clear_finished`. The record is written only for a whole result (`scheduler/ending.rs:30-31`): a `pp = 0` job with gaps still gets `OutputExists` on a rerun, by design, so a damaged download never becomes a success after the fact. | Crash after publish, resubmit, get `finished_earlier` with every file; acknowledge, resubmit, get `OutputExists` |
| `kind`, `is_transient`, `SubmitError::kind` | History `fail_kind`, the CLI exit mapping | Moves the mapping out of `crates/fusenet-cli/src/exit.rs:67-88`. The CLI keeps its own string `"interrupted"` for `Cancelled`, so its `--json` output does not change ([E-F19](reviews/engine-state.md)) | Every variant maps; `crates/fusenet-cli/tests/messages.txt` unchanged except for the new `ServersFailed` lines |
| `JobError::ServersFailed`, `is_server_failure` | A server that logs in and then fails every body ends `Incomplete` today, like a dead post, so the server would write Failed and the arrs would blocklist ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)) | The scheduler counts segments settled `MissingReason::ServerFailed` (in `resolve_missing`). In `stop(Stop::Failed(error))`, a verdict about the post (`Incomplete`, `Unrepairable`, `Damaged`, `RepairFailed`, `ExtractFailed`) becomes `ServersFailed` when that count is above zero. The count lives in the scheduler, not in events, so a lagging follower cannot lose it. S7 built it (spike commit `7899724`, about 80 lines) | The S7 tests in [HP20's proof](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them); a job that PAR2 completes despite transport losses stays `Ok` |
| `check_article`, `ArticleCheck` | The `servers` hold's probe ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)). `check_servers` only logs in, so it is blind to the drop-every-body shape | Connects, logs in and fetches one body into a discarding sink on every server. S7 built it (spike commit `cc102f3`) | Healthy `Ok(true)`, a `430` id `Ok(false)`, login refused `Err(AuthFailed)`, bodies dropped `Err(Unreachable)`, bodies blackholed `Err(Unreachable)` after the read-idle timeout |
| `leftovers`, `discard`, `DiscardError` | `del_files` on a Failed row, which Sonarr sends for every failed download; orphans on startup; the power-loss discard. All three are in M3 ([V5](reviews/v2-verify.md), [V8](reviews/v2-verify.md)) | Uses the `*.removing` protocol (`workdir.rs:191-221`), claims the guard and the lock so it cannot race `WorkDir::sweep` ([E-F25](reviews/engine-state.md)) | Refuses a running job; removes a failed job's dir; a sweep during a discard does not error |
| `crash-points` feature | Crash tests that reach the windows inside the engine (`mid_post`, `mid_publish`), and server e2e tests that need a short stall limit | A `crash_point!` macro, compiled out without the feature. Under the same feature, `FUSENET_TEST_TUNING=quick` applies `Tuning::quick()` (stall limit 4 s, penalty and read-idle 400 ms), moved from `crates/fusenet/tests/support/mod.rs:258` ([V13](reviews/v2-verify.md)) | The crash suite ([HP2](#hp2-queue-ownership-and-crash-safety)) and the hold e2e ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)) |

### Phase 1

Delivered in [M4](#m4-engine-phase-1-and-the-live-queue), after the slice.

```rust
// crates/fusenet/src/job.rs
impl JobHandle {
    /// A snapshot of every file, or `None` once the job has ended. Answered in every phase,
    /// post-processing and publish included.
    pub async fn files(&self) -> Option<Vec<FileStatus>>;
}

impl JobControl {
    /// Stops the job like a shutdown and keeps its work directory. Returns once the job's
    /// task has ended. Queued, paused and downloading jobs stop at once; verifying, repairing
    /// and unpacking stop at the next checkpoint; a publish is finished first.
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

pub struct FileStatus {
    pub file: FileIndex, pub name: String, pub kind: FileKind,
    pub bytes: u64, pub bytes_done: u64,
    pub segments: u32, pub segments_done: u32, pub segments_missing: u32,
    pub stage: FileStage,
}
pub enum FileStage { Skipped, Queued, Downloading, Done, Missing }

// crates/fusenet/src/engine.rs
impl Engine {
    /// Applies at once to the running job and to later ones. `None` lifts the limit.
    pub fn set_rate_limit(&self, limit: Option<ByteRate>);
    pub fn rate_limit(&self) -> Option<ByteRate>;
    /// Replaces the servers `submit` gives every job after the call. A submitted job keeps
    /// the list it was submitted with, which `JobHandle::servers` returns. Serve submits with
    /// `submit_to` alone, so to serve it is the check of a new list.
    pub fn set_servers(&self, servers: Vec<ServerConfig>) -> Result<(), ConfigError>;
    /// `submit` with the caller's servers for the job: serve gives it the enabled servers
    /// whose login was not refused, read once with its decision to hold the job.
    pub async fn submit_to(&self, servers: Vec<ServerConfig>, nzb_bytes: Vec<u8>,
        options: JobOptions) -> Result<JobHandle, SubmitError>;
}
impl JobHandle { pub fn servers(&self) -> &[ServerConfig]; }

/// Connects and logs in to one server that need not be configured yet.
pub async fn check_server(server: &ServerConfig, tuning: &Tuning) -> ServerCheck;

// crates/fusenet/src/events.rs
pub struct Progress {
    // existing fields unchanged
    /// Wire bytes fetched from each server in this run, indexed like `JobHandle::servers`.
    pub server_bytes: Arc<[u64]>,
    /// True until the job first leaves Downloading, so the dispatcher can tell a first-pass
    /// download from a recovery fetch without following events.
    pub first_pass: bool,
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
| `JobControl::suspend`, `Suspension`, `JobError::Suspended`, `Progress::first_pass` | Per-job pause and preemption without stalling the queue ([HP1](#hp1-a-one-job-engine-under-a-live-queue)) | S1's spike commit `0fabcd4` (about 150 lines) is the reference; the real change keeps its seven invariants ([spikes.md](spikes.md#recommended-engine-api)). `Control::Suspend(oneshot::Sender<Suspension>)` is handled in every inbox loop: `await_turn` and `pump` end the job through the interrupt path as `Stop::Suspended`; `note_while_closing` sets `suspend_requested`, which halts the PAR2 or unpack thread at its next checkpoint, as a cancel does; a publish is finished first. The scheduler never answers. It parks the sender where the engine's task answers it after `scheduler.run()` returns and the `RunningGuard` is dropped. Suspend closes connections at once, with no `GOODBYE` wait | The suspend cases in [HP1's proof](#hp1-a-one-job-engine-under-a-live-queue) |
| `files` | SABnzbd `get_files`, the UI's expanded row | Scheduler answers a `Control` with a snapshot, in `note_while_closing` too ([E-F20](reviews/engine-state.md)) | Snapshot during download matches the plan; a snapshot during verify is not empty |
| `set_rate_limit` | SABnzbd `config&name=speedlimit`, schedules | `Inner.rate_limit` becomes a `watch`; one more `select!` arm in `Scheduler::pump` rebuilds the token bucket (`scheduler.rs:435`, `limiter.rs:25`) | Limit changes mid-job, measured rate follows within 2 s |
| `set_servers`, `JobHandle::servers` | Server edits, enable and disable, probing a held queue with the new list | `Inner.servers` behind a lock, read at `submit`, as `Scheduler::new` already builds `ServerState` there (`engine.rs:303-311`) ([E-F17](reviews/engine-state.md)) | Job N keeps old servers; job N+1 uses new ones |
| `submit_to` (second UX sprint) | A job logs in to the enabled servers but those whose login was refused, read once with the decision to hold it; serve submits only this way, so `set_servers` is its check of a new list | `submit` with the caller's `ServerList`, checked as `Engine::new` checks one (`SubmitError::Servers`) | The job's servers are the list given; a refused list is `SubmitError::Servers` |
| `Progress::server_bytes` | `server_stats` and history totals, including failed jobs, whose `JobReport` is lost | Scheduler tally of wire bytes | Per-server sums equal the wire bytes `fusenet-testserver` counted. The follower adds per-run deltas to `server_day`, never a maximum ([E-F18](reviews/engine-state.md)) |
| `passwords` | Password list, retry with a password, `name / password` | `names.rs:155-174` tries the list first | First wrong, second right: unpacks |
| `check_server` | **Test server** before saving | Shares `check_servers`' code (`engine.rs:346`) | Good, bad login, refused |

Not in phase 1: a server `name` in the engine. The server maps `server_bytes` positions to names through the list it gave `submit_to`, which `JobHandle::servers` returns ([Q17](#open-questions-for-the-operator)).

### Phase 2: post-processing overlaps the next download

SABnzbd downloads job N+1 while it repairs and unpacks job N. Freeing the slot when the download ends breaks two invariants: job N's connections stay open until post-processing ends, and post-processing may need recovery volumes, which need connections while job N+1 holds the slot ([engine-survey §3.15](research/engine-survey.md)).

```rust
// crates/fusenet/src/gate.rs
/// Replaces the `turn` semaphore. One holder downloads; waiters are ordered by class, then FIFO.
pub(crate) struct DownloadGate { state: Mutex<GateState> }
struct GateState {
    holder: Option<(Entry, HolderState)>,
    /// The recovery job the yielded holder lent the slot to.
    borrower: Option<Entry>,
    waiters: VecDeque<Entry>,
}
struct Entry { seat: u64, class: Class, turn: watch::Sender<Turn> }
/// A yielded holder cannot be resumed by a user resume: only the gate's give-back reopens it.
enum HolderState { Downloading, Yielding, Yielded }
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Class { Recovery, Fresh } // recovery fetches go first
/// What the gate tells one job. The job acts on the latest value wherever it waits.
pub(crate) enum Turn { Wait, Go, Yield }
/// A job's place at the gate, from its request until it is dropped, which leaves the gate
/// whatever the job held there or waited for.
pub(crate) struct Seat { gate: Arc<DownloadGate>, id: u64, turn: watch::Receiver<Turn> }

/// One job post-processes at a time: a `Semaphore` of one permit, in the engine.
/// Free space promised to every job that has not ended, on the filesystems its demand lands on:
/// its demand less what it has downloaded and unpacked.
pub(crate) struct SpaceReservations(Mutex<HashMap<JobId, Promise>>);
```

Flow: download done, close connections, release `DownloadGate`, take `PostGate`, post-process. A job that needs recovery volumes waits as `Class::Recovery`; the gate tells the holder to yield (it hands out no article, lets the ones in flight finish, closes its connections, keeps its writers, shows `Queued`, and calls `yielded`), lends the slot, and gives it back when the borrower leaves. A holder told to yield while it has no connection (granted while a recovery request waits, or given the slot back and told to yield again before it reopened) yields at once. A job with nothing left to fetch skips the download gate; if settling what an earlier run left asks for an article again, it asks for a fresh turn then. The room check measures each filesystem the job needs against its free space less what the other jobs are promised there, and the check and the new promise are one step under the reservations' lock. A refusal (`SubmitError::DiskFull`) names the job's own need and those promises apart, because the promises change as the other jobs write and end: the server's disk hold waits until the disk has the job's need beside the promises as they stand (`Engine::promised_at`).

Entry criteria ([E-F15](reviews/engine-state.md)): a TLA+ model of the gate, checked with the **statechart** skill, that includes user pause and resume, suspend, cancel and shutdown of both holder and borrower, and the dispatcher's submit, and shows no deadlock, no starvation of a recovery fetch, and no state where a yielded holder and a borrower both hold connections.

**The model checks** ([models/gate](models/gate/README.md), 2026-12-06, TLC 2.19). `DownloadGate.tla` models three jobs that are submitted in any order, with or without anything to fetch, through the caller's pause and resume, suspend, cancel, a failure and the engine's shutdown in every state; a pause reaches a job only in its first download. With one recovery round and one pause a job, 83,480 distinct states at depth 30; with two of each, 641,016 states at depth 45. Under the dispatcher's own rule (`DispatchSpec`: submit only when no job is in its first download and fewer than one waits for the post gate), 54,868 and 441,744 states, and at most one job waits for the post gate. Every invariant holds (`OneJobConnected`: no two jobs hold connections at once; `ConnectedOnlyWithTheSlot`: a yielded holder holds none, whatever the user resumes; the slot is never left with an ended job; one post at a time), there is no deadlock, a recovery request is never starved even when the user never resumes a paused holder, and, when a pause is lifted sooner or later, a yielded holder gets its slot back and every job ends. TLC's first run found a counterexample of 14 steps: a holder given the slot back and told to yield again before it heard of the give-back waited for ever, because only a downloading job listened for a yield. The fix is the "yields at once" rule above: a job reads the latest `Turn` wherever it waits.

Server invariants that change: the restart path may find two `active` rows and resubmits the one with nothing left to fetch first; `ppslots` can be 1 while a job downloads; the live snapshot has a download stage and a post stage at once; the dispatcher may submit the next job while the previous one post-processes.

As built in M13: the dispatcher follows every active row, and submits the head when no active row downloads (each is past its first pass, or in its server step) and fewer than `WAITING_TO_POST` (1) jobs have downloaded and wait for the post gate; a row this process does not follow yet counts as downloading. One waiting job keeps the post gate busy from one post to the next, which is all a second would do: when posts outlast downloads the post gate sets the pace, and each waiting job holds two writer threads, its open partial files and its journal. A job says when its download is over (`Progress::first_pass` false, and `waiting_to_post` while another job holds the post gate), and its follower wakes the dispatcher when either changes. Of two rows in their first pass, which a restart leaves, the rule acts on the one whose job holds the engine's slot. A restart gives the active rows engine jobs in the order of the least left to fetch, and the engine gives its download slot in submit order (each job asks the gate as it is submitted), so the order holds whenever the jobs' tasks first run; a job with nothing left to fetch skips the gate anyway. The engine takes a pause only in a job's first download, so the global pause never holds a recovery fetch. A job reports a speed only while its connections run, so the board's speed, the sum of its jobs', counts only the job that downloads. A job past its download that has not verified yet is `LiveStage::Waiting`, `Queued` in history. A judgement of a job's `ServersFailed` end waits for the question to the servers in flight instead of replacing it, since two jobs can end that way at once.

### Engine follow-ups independent of the server

The spikes found two engine problems that `fusenet download` has today, with no server involved. Each can land on `main` before M0's other work, and the CLI gains from each at once.

| Follow-up | What the spike found | Change | Where it is scheduled |
| --- | --- | --- | --- |
| Close connections at once on shutdown and suspend | The polite close waits up to `GOODBYE` (2 s) for the articles in flight, then saves none of them: `note_while_closing` drops `Inbound::Ready`, so the segment never reaches `Writing`, and `journal_done` ignores the writer's report (`scheduler/ending.rs:240-254`, `scheduler/outcomes.rs:224-229`). The same articles are fetched again after a polite or an immediate close (**measured**, 4 per suspend in every run). It only sends `QUIT`. Today's `shutdown` uses the same path, so a Ctrl-C of the CLI waits up to 2 s for nothing. | Close at once on shutdown and suspend. Alternatively, keep the polite close for `shutdown` and make `note_while_closing` move a decoded segment to `Writing`, then measure again. The test `a_shut_down_job_resumes_in_a_new_engine_without_fetching_what_it_wrote` allows "the two in flight" to be fetched twice for this reason (**inferred**). | Suspend needs it in M4. The shutdown half is independent ([Q44](#other-questions)). |
| A typed outcome for servers that fail every body | A server that logs in and then drops every body ends `Incomplete: 200 of 200 segments are missing`, the same as a dead post, after about 2.7 h at default tuning, during which the job holds the only slot (**inferred** from 160 penalties of 60 s; **measured** still downloading at 25 min). The CLI reports articles missing and exits with the missing-articles code. | `JobError::ServersFailed` and `is_server_failure()` (in the [groundwork](#groundwork-before-the-slice)), so the CLI can say the servers failed and use the server-failure exit code. Optional and not prototyped: disable a proven server for the job after it fails every fetch for 3 penalty rounds, so the shape ends `AllServersFailed` in about 3 minutes and frees the slot. | M0, worth landing before the server ([Q44](#other-questions)). The optional part is [Q45](#other-questions). |

## Security model

| Asset | Threat | Control | Test |
| --- | --- | --- | --- |
| First run | Another LAN host or a web page sets the password first | Only the setup token printed at start sets the first password ([HP8](#hp8-auth-first-run-and-exposure)) | e2e: `/setup` without the token sets nothing; the token read from stdout completes setup |
| UI | DNS rebinding | Host allow-list on by default while no password is set and for every request `local_bypass` lets in by address; names with no dot are accepted ([HP8](#hp8-auth-first-run-and-exposure)) | e2e with a foreign `Host` on `/`, `/setup` and `/settings/*` before setup, and under `local_bypass` |
| UI | The internet counted as local behind a proxy on the same host | A request with forwarded headers is never local; forwarded headers count only from `trusted_proxies` | e2e from loopback with `X-Forwarded-For` |
| UI | Password guessing, and hashing as a denial of service | PBKDF2-HMAC-SHA256, 600,000 iterations, random salt (`pbkdf2` and `sha2` already in the workspace); hashing on `spawn_blocking` behind a semaphore of 1; per-source and global failure limits checked before hashing | Unit, and the concurrent-login e2e |
| UI | CSRF | `SameSite=Strict`; state changes need POST and either `HX-Request` or a per-session token, and an `Origin` or `Referer` matching the host. Key-authenticated API calls carry no cookie and are exempt | e2e with a cross-origin form |
| UI | XSS from indexer, NZB and archive strings (release titles, `comments`, NZB names and metas, file and member names, stage-log text, `addurl` URLs, indexer error text) | askama escaping only, no `\|safe` on external data; the delta script writes `textContent` only; links rendered only for `http` and `https` URLs; `Content-Security-Policy: default-src 'self'; script-src 'self'; frame-ancestors 'self'` with htmx configured for no `eval`; `X-Frame-Options: SAMEORIGIN`; `X-Content-Type-Options: nosniff` on every UI page ([S-B6](reviews/build-security.md)) | `serve-ui` step: the fake indexer serves `<title><img src=x onerror=...></title>` and `<comments>javascript:...</comments>`; the Search page holds them escaped and with no `href` |
| Server | Unauthenticated large bodies, slow connections, log floods | The `/api` body rule; the accept loop's per-address and total caps, eviction and timeouts; coalesced failure warnings ([URL dispatch](#url-dispatch), [HP8](#hp8-auth-first-run-and-exposure)) | e2e: a 50 MiB body with no key; 2,000 idle sockets from nine loopback addresses |
| Full API key | Leaks through links, logs, responses | Links carry the feed key and a token, never the full key; logs redact by value; key fields only for the full key ([Secret fields](#secret-fields)) | The value-level secret test ([HP21](#hp21-secrets-at-rest-and-in-logs)) |
| Feed key and links | A pasted log replays links against paid indexer quota | The link needs the feed key and the token; Sonarr's cleanser hides `apikey`; repeats within 24 h come from disk; rotation on System ([HP7](#hp7-grab-links-that-last-days-without-leaking-keys)) | `serve-newznab-grab` |
| Indexer keys | Reach apps through redirects, sit in the database and backups | Proxy by default; redirect mode opt-in with a warning; placeholders at rest; 0600 backups ([HP21](#hp21-secrets-at-rest-and-in-logs)) | The value-level secret test |
| Server | SSRF through `addurl`, indexer links and app URLs | [HP12](#hp12-ssrf-and-the-outbound-client) | [HP12](#hp12-ssrf-and-the-outbound-client) |
| Server | Gzip bombs, huge NZBs, hostile XML | Caps; no DTD entities in `fusenet-nzb` or `fusenet-newznab` | [HP12](#hp12-ssrf-and-the-outbound-client), the billion-laughs test |
| Filesystem | Path traversal through names, `addlocalfile`, category `dir`, scripts | Engine name sanitizing; `local_roots`, with the file reached from its root through folder descriptors and no link; API-set `dir` limited to relative normal components; script names only from a listing of `scripts_dir` (M11) | e2e with `../` names, a symlink under `local_roots`, and `script=../../bin/sh` |
| Filesystem | Archive passwords on disk and in the arrs' databases through the folder name | Password forms stripped before the folder name is chosen ([HP4](#hp4-folder-layout-and-the-completed-download-handoff)) | Unit |
| Code execution | The API key becomes code execution through scripts | Until M11 no script runs: `get_scripts` answers `["None"]` and `change_script` accepts only `None`. From M11: a script is a plain file name found in a fresh listing of `scripts_dir`, run with `execve` and no shell, arguments as argv, the environment cleared and then given a documented allowlist (no `*_KEY`, no `*_PASSWORD`), a timeout, output capped. `scripts_dir` and a category's `script` are set only in `config.toml` ([S-B12](reviews/build-security.md)) | M11 tests for each rule |
| Config | A secrets file left world-readable, a replaced symlink, a lost rename | The config writer ([HP22](#hp22-the-config-writer)) | Its unit tests |
| Secrets at rest | Readable config, DB, backups, NZB store | 0600 files in 0700 directories; the existing world-readable warning kept; secrets by `_env` and `_file` too | Unit, and a mode check in the e2e suite |
| Process | Privilege | Never needs root; Docker runs as a numeric user; the systemd unit uses `ProtectSystem=strict`, `NoNewPrivileges` | Packaging smoke test |

Files in folders others may write are reached through the descriptor of the folder they are in and never through a link, with three windows left. Publish holds descriptors from the job folder's parent down, and resolves that parent (`complete_dir` or a category folder) by name once, following links. The steps after publish (the deobfuscate renames of `post.rs`, the scripts, the app's import) act by path. A link at `watch_dir/added/` is followed only when its owner is the watched folder's owner or root and the watched folder lets no one else replace an entry (no write bit for group or others, or the sticky bit), so only they could swap it between the check and the open; its target is then opened by name.

TLS: terminate at a reverse proxy by default. Built-in HTTPS from cert and key files comes at M12, because rustls is already linked ([Q27](#open-questions-for-the-operator)).

### Secret fields

Who may read each secret, on every surface: SABnzbd `get_config` and `fullstatus`, `/api/v1`, `/native/v1` and the UI ([S-B14](reviews/build-security.md)).

| Field | Full key or UI session | Any other credential |
| --- | --- | --- |
| `api_key`, `nzb_key`, `feed_key` | The value. Mylar reads `api_key` (fixture `get_config_misc_apikey`) | Absent |
| `prowlarr_api_key` | `**********` | Absent |
| Server passwords | `**********` | Absent |
| Indexer and app keys | `**********` | Absent |
| `password_hash` (SABnzbd's `misc.password`) | `**********` | Absent |
| `link_secret`, the setup token, session tokens | Never returned | Absent |

Writing `**********` back keeps the stored value. A value-level contract test sets every secret to a known value, calls every endpoint with each credential, and greps the responses ([HP21](#hp21-secrets-at-rest-and-in-logs)).

## Testing strategy and the conformance harness

The operator's rule holds everywhere: unit tests or real end-to-end tests, no mocks. Every server in a test is a real process on a real socket. A crash point is a real process abort.

| Layer | What runs | Proves |
| --- | --- | --- |
| Unit | Pure functions: status mapping, formatters, dispatch rule, folder picker, deobfuscation planner, dedup, ranking and the horizon, caps writer and reader, token sign and verify, address classifier, redaction, settings edit, grab-default category, RFC 822 dates, base64url | Behaviour a client observes, through the function that decides it |
| Engine | `crates/fusenet/tests/control.rs` against `fusenet-testserver` | Groundwork and phase 1 primitives |
| Server end-to-end | `fusenet serve` as a child process, `fusenet-testserver` for NNTP, the fake Newznab indexer, a reqwest client in the test | Flows, holds, limits, SSRF, auth, body limits |
| Crash | `crash.rs` with the `crash-points` feature, and the `strace` sync-order test | [HP2](#hp2-queue-ownership-and-crash-safety) |
| SABnzbd conformance | The fixture replay below | Wire shapes for every tier |
| Client request corpus | `tests/client-requests/` routed through `routes.rs` | Real request shapes reach the right handler |
| Client contract tests | One test file per client family, encoding its parsing rules from source reading, run against real responses of the running server | Each client's hard requirements, Sonarr's test sequence, the Sonarr model types |
| Prowlarr shapes | Responses checked against `tests/shapes/prowlarr-v1.toml`: endpoint, field name, JSON type, written by hand from Prowlarr's `openapi.json` at `a5cc0a70c556` (facts, no copied text) | Tier 2 shapes |
| Secrets | The value-level grep of responses, logs, the database and a backup | [HP21](#hp21-secrets-at-rest-and-in-logs), [Secret fields](#secret-fields) |
| verify journeys | The project `verify` skill drives the real binary with curl and jq | What a user does, with evidence |
| Real apps (after approval) | Sonarr and Radarr containers, nightly, pinned versions | "Works unchanged" ([Q9](#open-questions-for-the-operator)) |

### Crash points

The `crash-points` cargo feature exists in `fusenet` and `fusenet-server` and is off in release builds. `crash_point!("name")` calls `std::process::abort()` when the environment variable `FUSENET_CRASH_AT` equals `name`, and compiles to nothing without the feature. The windows between an NZB rename and its commit, between `wait()` and the `post_step` commit, between two renames, and between a suspend's commit and the job's end are microseconds wide, so a kill from outside at an observed state cannot reach them ([E-F14](reviews/engine-state.md)). The points and their expected end states are the crash table in [HP2](#hp2-queue-ownership-and-crash-safety). `crash.rs` loops over every point.

### Client request corpus

`crates/fusenet-server/tests/client-requests/` holds one file per request shape: method, path, headers, body bytes, and the source file and line it was written from ([C-M5](reviews/compat.md)). The first entries:

| Entry | Shape |
| --- | --- |
| Sonarr `addfile` | Multipart part `name`, `application/x-nzb`; `mode`, `cat`, `priority`, `apikey` and `output` in the query |
| Prowlarr `addurl` | POST, every parameter in the query, no `Content-Type`, `Content-Length: 0` |
| Mylar `addurl` | Everything in a urlencoded form body |
| Homarr Prowlarr test | `GET /api` with `X-Api-Key`, no query |
| Homepage | `GET /api/?apikey=&output=json&mode=queue` |
| Sonarr Newznab caps | `GET {base}{apiPath}?t=caps&apikey=` against `/3/api`, `/newznab/api` and `/api` |
| Sonarr RSS | `GET /3/api?t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100&apikey=` |
| Sonarr download | `GET /3/download?apikey=&link=&file=` exactly as written in the feed |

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

- **Scenarios.** The fixtures came from one stateful session, so each fixture group gets a setup function: an empty queue, a queue with paused jobs, a completed and a failed job (the same synthetic post and its `@missing.test` copy, [fixtures README](../../fixtures/sabnzbd-api/README.md)), duplicates. Setup runs through fusenet's own API against `fusenet-testserver`. A scenario makes every list that is non-empty in the fixture non-empty in fusenet's response too, so an empty list cannot pass for any list ([S-A10](reviews/build-security.md)).
- **Comparison.** Status code, `Content-Type`, and for JSON a type tree: every key present on both sides, each value's JSON type equal, lists compared by the union of their elements' type trees. Values are ignored: they hold this run's paths, epochs and keys. `get_config` is compared as a subset: fusenet's keys must be present in the fixture with the same types.
- **Deviations.** `crates/fusenet-server/tests/sab-deviations.toml` lists every fixture we differ from on purpose, with the reason: `version_*` (version string), `version_sabnzbd_prefix` (we answer `/sabnzbd/api`), `err_hostname_check` (our Host check skips key-authenticated requests, and with a password set it applies only to `local_bypass`), the Grabbing slot's int `priority`, `get_config*` (subset), the password-stripped folder name (`queue_password_jobs`), `set_config_server` (a news server is not on the `set_config` allowlist), and nothing else: the XML and Tier 3 rows left the file at M11. A deviation without a reason fails the suite.
- **Differences no fixture shows.** The replay compares types and sends the full key, so these deliberate differences from 4.5.4 have no row in the file:
  - `addlocalfile` needs the full key, where 4.5.4 gives it level 1 and the NZB key opens it ([S-B15](reviews/build-security.md)).
  - `set_config` answers `not allowed` for a keyword that does not exist or is off the allowlist, where 4.5.4 says `Config item does not exist` for a name it lacks ([S-B12](reviews/build-security.md)).
- **Shape-only fields that clients still read.** `timeleft`, `status`, `percentage` and the size strings are also checked by format in the contract tests, because a type match alone would pass `"soon"` for `timeleft`.

### The fake Newznab indexer

`fusenet-testserver` gains `serve-indexer`: an axum server with `caps`, `search`, `tvsearch`, `movie` and an NZB download route, built from `fusenet-newznab`'s writer. Its NZBs point at posts the NNTP test server serves, so a grab really downloads. Faults switch at run time, like the NNTP server's `set_faults`: slow, 429 with `Retry-After`, error XML (codes 100, 300, 500 with "Request limit reached"), a takedown (404 or error 300 on download), a non-NZB body, malformed items, missing sizes, `<newznab:apilimits>`, a short last page, a `total` that lies, interleaved and dense date ranges, a key in `r=` or a `/fetch/` path, an item link to `127.0.0.1:<port>`, a redirect to a link-local address, HTML and `javascript:` strings in titles and `comments`.

### verify journeys

The project `verify` skill (`.claude/skills/verify/`) gains a `serve` section in `features/README.md`, a `launch.sh` flag that starts `fusenet serve` beside the test servers, and these feature files:

| Journey | Covers | Milestone |
| --- | --- | --- |
| `serve-add.md` | `addfile` (parts `name` and `nzbfile`), `addurl` (query, form body, empty POST), `.nzb.gz`; the job completes; output matches `expected.sha256` | M3 |
| `serve-history-handoff.md` | Category folder, history `name` equals the folder, `storage`, `Completed` only after the folder is final, `del_files`, delete of a row still post-processing | M3, deobfuscation and permissions in M5 |
| `serve-restart.md` | Crash points while downloading, verifying, extracting, after `wait()`; restart; same `nzo_id`; job completes | M3 |
| `serve-hold.md` | Auth refused, then fixed; a server that drops every body, then fixed; jobs held and completed under the same ids; a disk hold; jobs added before any news server exists, then a server added without a restart | M3 |
| `serve-auth.md` | 403 bodies, NZB and feed key limits, `version` and `auth` without a key, a first start with no config file, the setup token read from the log, Host check | M2, UI login in M8 |
| `serve-queue-control.md` | Pause and resume one job and all; priority and `Force` under global pause; suspend frees the slot; pause in post-processing keeps the work; `pause_int` | M3 serial rows, M4 suspend, preemption and `Force`, M5 `pause_int` ([V17](reviews/v2-verify.md)) |
| `serve-speedlimit.md` | Percent and absolute limits change the measured rate mid-job | M5 |
| `serve-newznab-feed.md` | Sonarr's test sequence, `tvsearch` RSS, id search, paging; links carry no indexer key | M6, aggregate in M7 |
| `serve-newznab-grab.md` | Download through the link, the 24 h cache, 404 on a takedown, 410 after expiry, 429 under a grab limit, upload links the release | M6 |
| `serve-search-grab.md` | UI search across three fake indexers, one-click grab, row state goes Queued, Downloading, Completed | M8 |
| `serve-ui.md` | The pages in a browser (Claude in Chrome on the development machine), live progress, escaped hostile strings | M8 |
| `serve-connect-app.md` | Connect Sonarr (after approval, against a real Sonarr) | M10 |

## Milestones

Each milestone ends in a state someone can verify. Entry criteria name what must be true first. "Deferred" lists what is deliberately not in it. The first milestone a user can run is M3.

```mermaid
flowchart LR
  M0[M0 engine groundwork, crate-free spikes] --> D{{Dependency sign-off}}
  D --> M1[M1 spikes with crates] --> M2[M2 server skeleton] --> M3[M3 first usable slice]
  M3 --> M4[M4 engine phase 1, live queue] --> M5[M5 downloader complete]
  M3 --> M6[M6 indexers, Newznab Tier 1] --> M7[M7 search and grab]
  M5 & M7 --> M8[M8 UI]
  M5 & M7 --> M9[M9 Tier 2, both APIs]
  M8 --> M10[M10 connect an app]
  M9 --> M11[M11 SABnzbd full surface]
  M9 --> M12[M12 bench, footprint, packaging] --> M13[M13 engine phase 2]
  M10 --> M14[M14 imports]
```

M4 and M5 can run beside M6 and M7: they touch the engine and the downloader, M6 and M7 the indexer side.

### M0. Engine groundwork and crate-free spikes

Entry: none. This milestone links no new crate, so it runs before the dependency sign-off ([Dependency sign-off](#what-runs-before-sign-off)).

Spikes S1 and S7 have run. Their numbers and decisions are in [spikes.md](spikes.md), and the plan above already uses them. What remains of M0 is implementation and its tests.

| Spike | Status | Result | Corrected criterion for the real change |
| --- | --- | --- | --- |
| S1 suspend | RUN, passed (spike commit `0fabcd4`, branch `spike-engine`) | The slot is free 1.2 to 1.9 ms after `suspend()` with an immediate close, and up to 2.003 s with today's polite close on a 30 KB/s link. The polite close saves no article, because `note_while_closing` drops `Inbound::Ready`. A resubmit refetches exactly the articles in flight (4 or 8), not up to 256. 320 resubmits right after `suspend()` or `wait()`: no refusal. 20 cycles: no leak. 60 suspends racing completion: the answer always agrees with `wait()`. 13 suspends in post-processing: identical output, at the cost of the slice hashes (verify 146 ms becomes 1.2 to 1.4 s per 400 MB) and of all repair and extraction progress. A suspend during publish waits for the publish and answers `Ended`. A suspended paused job resubmits unpaused. | `suspend()` returns within 50 ms while queued, paused or downloading, with the slot, id and journal lock free when it returns; within 250 ms in post-processing. A resubmit refetches at most the articles in flight (`sum(max_connections x pipeline_depth)`). A `submit` right after `suspend()` or `wait()` is never refused. A suspend during publish finishes the publish and answers `Ended`. Output matches `expected.sha256`. The dispatcher never suspends a job past its first download pass ([HP1](#hp1-a-one-job-engine-under-a-live-queue)). |
| S7 outage hold | RUN, passed with one finding (spike commits `7899724` and `cc102f3`) | Every connect or login outage ends `AllServersFailed`, from 2.6 ms (login refused) to 600 s (the stall limit, for a network that drops mid-queue). A resubmit after recovery refetches nothing. One shape is indistinguishable at `b4dd295`: a server that logs in and drops every body ends `Incomplete` like a dead post, and holds the slot about 2.7 h at default tuning. The prototyped `ServersFailed` and `check_article` separate it. The disk part was not run: `SubmitError::DiskFull` carries `needed` (**read**, `error.rs:57-64`), and the M3 disk-hold test covers it. | The S7 tests in [HP20's proof](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them). |

Deliverables:

- Every row of [Groundwork before the slice](#groundwork-before-the-slice), written properly from the spike commits, which are throwaway: `controller` and `JobControl`, `folder_name`, the `RunningGuard` order, the finished record kept until `acknowledge`, `kind` and `is_transient`, `ServersFailed` and `is_server_failure`, `check_article`, `leftovers` and `discard`, the `crash-points` feature with `FUSENET_TEST_TUNING`.
- The CLI moved to `JobError::kind()`, with `ServersFailed` mapped to the server-failure exit code.
- The two [engine follow-ups](#engine-follow-ups-independent-of-the-server), if the operator agrees to land them on `main` first ([Q44](#other-questions)).

Acceptance: the groundwork tests; S7's engine tests; `crates/fusenet-cli/tests/messages.txt` unchanged except for the new `ServersFailed` lines; the existing verify journeys pass.

Deferred: `suspend` itself (M4); everything that links a new crate.

### Gate: dependency sign-off

The operator approves the crates in [Dependency sign-off](#dependency-sign-off) ([Q2](#open-questions-for-the-operator)). This is a hard stop: no milestone after M0 starts before it. A refused crate takes the alternative its row names, and this plan changes where that alternative differs.

### M1. Spikes that need the new crates

Entry: the gate. Each spike is throwaway code on its own branch; only its numbers and its decision land in `docs/web-server/spikes.md`.

| Spike | Runs | Passes when | If it fails |
| --- | --- | --- | --- |
| S2 shape comparator | The comparator over all 150 fixtures: each fixture against itself, and against a mutated copy (one type flipped per run) | Self-compare passes 150 of 150; every mutation is caught; a response with an empty list where the fixture's list is non-empty fails | Fix the comparator before any API work |
| S3 dispatch table | An axum router with the 15 rows, the body rule and `url_base` handling, routing every fixture request and every entry of the client request corpus | Every request reaches the expected handler family, with and without a base. Prowlarr's empty POST and Mylar's form body reach SABnzbd. A 50 MiB unauthenticated multipart body is refused after 64 KiB | Change the table, then the plan |
| S4 store | The writer thread, WAL, `synchronous=FULL`, group commit. On this machine's NVMe, and on a spinning disk or a NAS share where one is reachable (else `spikes.md` says it was not run). Load: 1,000 adds with random SIGKILLs, mixed with three pollers at 1 Hz and RSS upsert bursts of 100 rows. Includes the `strace` sync-order check | No acknowledged row lost; `integrity_check` ok; add-ack p99 under 10 ms on NVMe and under 100 ms on a spinning disk | Keep `FULL`, record the number, and keep G8 ([S-A10](reviews/build-security.md)). S4 passed on NVMe; bulk writes at `NORMAL` bought nothing there, so the store runs `FULL` everywhere. The spinning-disk run is repeated at M3 on the real target |
| S5 footprint | `fusenet serve` with the stack linked and `/ping`, `mode=version`, one SSE client, no UI assets and empty caches | Idle RSS under 16 MB, which leaves 4 MB of the 20 MB budget for assets and caches; stripped binary growth under 6 MB over today's `fusenet` | Find the heavy crate before M2, cut features |

S6, the UI bake-off, moved to the entry of [M8](#m8-ui), where its result is used.

Deferred: everything else.

### M2. Server skeleton

Entry: M1.

Deliverables:

- `fusenet-config` with the CLI migrated to it, and the config writer of [HP22](#hp22-the-config-writer).
- `fusenet-server`: the config path rule and the first-run file with the default categories ([First run and the config file](#first-run-and-the-config-file)); the engine slot, filled when the first enabled server is saved; the data-dir lock and startup order; the accept loop with its per-address cap, total cap and eviction; the router with the dispatch table and the body rule; auth with every credential, the Host allow-list, the setup token and `/setup` (token, password, one news server, the two folders), trusted proxies, the auth modes and login throttling; the store with migrations and the group-commit writer; `redact.rs`.
- `fusenet serve`, `fusenet auth set-password`, `fusenet auth rotate-key`, `/native/v1/reload`.
- `/ping`; SABnzbd `version`, `auth`, `get_config` (the pinned `misc` keys, category `*`), `get_cats`, `fullstatus` from settings; key generation on first run.

Acceptance: `routes.rs` with the client request corpus; conformance for `version_*`, `auth_*`, `err_*`, `get_cats`, `get_config*`; journey `serve-auth` without UI login; the config writer's tests; a second `fusenet serve` on the same data dir exits with the lock message; the body-limit and idle-socket tests of [HP8](#hp8-auth-first-run-and-exposure); the Host-check tests; the value-level secret test over what exists. A first-run test: start with no config file and no server, read the setup token from stdout, finish `/setup` with a `fusenet-testserver` news server, and find the engine running without a restart (`fullstatus` reports the server), with `tv`, `movies` and `music` in `get_cats` ([V1](reviews/v2-verify.md), [V14](reviews/v2-verify.md)).

Deferred: jobs; every UI page except `/setup`.

### M3. First usable slice: Sonarr imports a download

Entry: M2; M0's groundwork merged.

Deliverables:

- `outbound.rs` with every rule of [HP12](#hp12-ssrf-and-the-outbound-client) and its tests, because `addurl` uses it ([S-A3](reviews/build-security.md)).
- Add: `addfile` (parts `name` and `nzbfile`), `addurl` (query, form body, empty POST; retries; the Grabbing slot; an address refusal fails at once), `.nzb.gz`; the writer-owned `nzb/` store; one `password=` per job. The job name is `nzbname` when given, else the uploaded file name without `.nzb` or `.nzb.gz`, else the NZB title; Sonarr sends no `nzbname`. `priority=-100` means Normal and `pp` defaults to `[downloads] default_pp` until M5's category settings ([V14](reviews/v2-verify.md)).
- `[[category]]` with `name` and `dir`, and `*`. The folder layout, the target resolved at add with `fusenet::folder_name`, numbering across every row ([HP4](#hp4-folder-layout-and-the-completed-download-handoff)).
- The serial dispatcher ([HP1](#hp1-a-one-job-engine-under-a-live-queue), M3 column): priority and position order, pause keeping the slot, global pause and resume with persisted pause reasons, the `SubmitError` table with the `OutputExists` re-pick, the outcome table and the holds for servers, disk and busy with strikes and the `check_article` probe ([HP20](#hp20-outages-and-full-disks-hold-jobs-instead-of-failing-them)), and the free-space re-check that releases disk holds ([HP17](#hp17-disk-space)). With an empty engine slot it submits nothing and labels waiting rows.
- Follower, the `Moving` step (acknowledge, renames), history rows, the stage log.
- `queue` and `history` with their Tier 1 filters and actions, deletes of live rows included.
- Restart reconciliation, grabbing rows included; the crash points of [HP2](#hp2-queue-ownership-and-crash-safety); the power-loss rule (`boot_id` and `clean_exit`, then `discard` for every unfinished row with a work dir, and `journal_untrusted` on retryable Failed rows) ([V8](reviews/v2-verify.md)).

Acceptance:

- **The slice.** `tests/sonarr_slice.rs` plays Sonarr from its source ([C-M1](reviews/compat.md)). It runs Sonarr's client test (`version`, `get_config`, category `tv` exists with a `dir` that does not end in `*`, no sorter, `history_retention_option`). It adds an NZB with `mode=addfile&cat=tv&priority=-100` as a multipart part `name`. It polls `queue&category=tv` and `history&category=tv` at Sonarr's cadence, decoding with the Sonarr model types, until `Completed`. It applies Sonarr's import rule (the topmost ancestor of `storage` named like the slot `name`) and asserts that folder holds files matching `expected.sha256`. It then removes the job as Sonarr does (`history&name=delete&del_files=1&archive=1`). The same client test passes for Radarr with `movies` and Lidarr with `music`.
- SABnzbd Tier 1 fixtures; the NZBHydra2 contract tests; the Prowlarr `addurl` corpus entry downloads.
- `crash.rs` over every M3 crash point; the power-loss test of [HP2](#hp2-queue-ownership-and-crash-safety); the hold e2e tests of HP20, both outage shapes; the disk-hold and release test of HP17.
- Delete a Failed row with `del_files=1` and assert its work dir is gone ([V5](reviews/v2-verify.md)).
- Add an NZB while no news server is configured: it shows `Queued` with the `HELD: no news server configured` label. Add a server through the config writer; the job completes with no restart ([V1](reviews/v2-verify.md)).
- Journeys `serve-add`, `serve-history-handoff` (slice part), `serve-restart`, `serve-hold`, and the M3 rows of `serve-queue-control`.
- When the operator's own Sonarr is reachable, a recorded run against it is added as evidence. It is not the gate.

Deferred: `suspend`, preemption and `Force` (M4); category `pp` and `priority`, duplicates, the password list, deobfuscation, permissions, the watchdog, speed limit, watched folder (M5).

### M4. Engine phase 1 and the live queue

Entry: M3. S1 passed in M0 ([spikes.md](spikes.md#s1-suspend)).

Deliverables: every row of [Engine API changes, phase 1](#phase-1), with suspend closing connections at once; the dispatcher's "From M4" column with the first-pass rule; `bytes_done` persisted at suspend; `Engine::set_servers` behind server edits.

Acceptance: the phase 1 tests in `control.rs`, S1's list among them; the full dispatch-rule test; journey `serve-queue-control` (M4 part); the power-loss test of M3 extended with a row a user pause suspended ([V8](reviews/v2-verify.md)); `crates/fusenet-cli/tests/messages.txt` unchanged; the existing verify journeys pass.

Deferred: phase 2.

### M5. Downloader complete

Entry: M4.

Deliverables: `[[category]]` `pp` and `priority`; deobfuscation with its stored input; `no_dupes` with the check in the writer; password forms (`{{pw}}`, `name / pw`, `password=`) and the list; the disk watchdog, which replaces M3's free-space re-check; speed limit (percent of `bandwidth_max`, and absolute); `pause_int`; `server_day` counters; `[downloads] permissions`; the watched folder (`watch_dir`, polled every 5 s, a file added once it is unchanged for two polls, then moved to `watch_dir/added/`); the retention rules ([Data model](#data-model)).

Acceptance: fixtures `addfile_dup_*`, `queue_dups`, `history_dups_after`, `config_speedlimit_*`, `addfile_password*`, `addfile_badcat`; journeys `serve-history-handoff` (full), `serve-speedlimit`; the watchdog and disk-hold tests; a permissions test; a watched-folder e2e.

Deferred: scripts (M11); schedules and notifications ([Non-goals](#non-goals)).

### M6. Indexers and Newznab Tier 1

Entry: M3. It needs the outbound client and the store, not the live queue.

Deliverables: `fusenet-newznab` (reader with the entity rules, writer, dates); the fake indexer; `[[indexer]]` with `allow_private` and never-reused ids, and presets; caps fetch and store; per-indexer feeds; the download proxy with the feed key, tokens, the status table (410 for a rotated feed key), the 24 h cache with the writer's hourly `nzb/` prune, and `Content-Disposition`; `release` and `grab` rows with key placeholders; limits, backoff and the bounded shared cache.

Acceptance: caps round trip; Sonarr's test sequence against `/{id}/api`; journeys `serve-newznab-feed` (per-indexer part) and `serve-newznab-grab`; HP12's indexer tests; the download-status contract test; the value-level secret test; a prune test that grabs through a link, never adds the NZB, advances the clock past 24 h, and finds `nzb/` without the file ([V7](reviews/v2-verify.md)).

Deferred: aggregate, search UI.

### M7. Search and grab

Entry: M6.

Deliverables: the aggregate feed with the RSS rule, dedup and horizon paging ([HP10](#hp10-aggregate-feed-rss-paging-and-dedup)); `GET` and `POST /api/v1/search` and `/search/bulk`; in-process grab; release to job to history links; the `newznab` lists on categories and the grab default category.

Acceptance: the interleaved paging test; Sonarr's test sequence against `/newznab/api` and `/api?t=`; a grab through `POST /api/v1/search` completes and its history row names the release.

Deferred: UI.

### M8. UI

Entry: M5, M7; spike S6 decided. S6 builds the Queue page twice, askama with htmx and SSE, and Preact over `/native/v1` as a vendored prebuilt ESM file with no bundler and no Node, with 300 jobs and 1 Hz updates. It picks htmx unless Preact is at least 30 % less code, or htmx shows a frame over 16.7 ms in a 30 s Chrome DevTools trace at 4x CPU throttle ([S-A10](reviews/build-security.md)). S6 ran on 2026-12-05 and picked htmx: Preact was 59 % less code on the Queue page, but it went over HP18's frame and 50-client CPU budgets where htmx stayed under ([S6](spikes.md#s6-ui-bake-off)).

Deliverables: login and sessions (expiry, **Log out everywhere**); Queue, History, Search, Indexers, Settings, System pages; SSE; settings edits through the config writer with live apply; the first-run page in its final form; the XSS and CSP rules; the Search page's queue and history marks and its category note.

Acceptance: journeys `serve-ui`, `serve-search-grab`, `serve-auth` (UI login); CSRF, rebinding and proxy tests; the XSS test; HP18's frame and SSE tests.

Deferred: Apps page (M10), imports, statistics graphs.

### M9. Tier 2 for both APIs

Entry: M5, M7.

Deliverables: the SABnzbd Tier 2 modes, with the `set_config` allowlist, `addlocalfile` with the full key and the descriptor check, `retry` keeping the target and re-entering Grabbing for a failed fetch ([C-m9](reviews/compat.md)); the Prowlarr Tier 2 endpoints; `/metrics`.

Acceptance: Tier 2 fixtures; each Tier 2 client's contract test; Prowlarr shape tests.

Deferred: SABnzbd Tier 3, XML and scripts (M11).

### M10. Connect an app in one step

Entry: M8. The field names are already read from source ([Connect](#connect-sonarr-radarr-or-lidarr-in-one-step)), so there is no research entry criterion.

Deliverables: the Apps page; the connect flow for Sonarr, Radarr and Lidarr with the field table, `useSsl` from `fusenet_url`, the feed key on indexers and `downloadClientId`; the 6-hour sync; `app_remote` bookkeeping.

Acceptance: a pure test of the sync diff; journey `serve-connect-app` against a real Sonarr once containers are approved, else a recorded manual run on the operator's Sonarr.

Built: [`crates/fusenet-server/docs/connect-apps.md`](../../crates/fusenet-server/docs/connect-apps.md) has the flow, the diff, what each app holds, the decisions the plan left open, and the tests. The journey `serve-connect-app` ran against Sonarr 4.0.20.3014, Radarr 7.0.3.10918 and Lidarr 3.1.6.5079 (images pinned by digest in [`features/serve-connect-app.md`](../../.claude/skills/verify/features/serve-connect-app.md)).

Deferred: Whisparr, Mylar, LazyLibrarian targets.

### M11. SABnzbd full surface

Entry: M9; the script contract researched ([Q10](#open-questions-for-the-operator)).

Deliverables: every Tier 3 mode with its 4.5.4 shape; `output=xml` for every mode, through one generic writer (`http/sab/xml.rs`) that reads the JSON each answer already is, so no mode has XML code of its own; scripts with the contract in [Security model](#security-model), the `Running` step and `script_started`; `get_scripts` and `change_script` for real; the rest of `get_config_full`'s keys; `config&name=set_apikey` rotating the key and calling the one function (`resync_apps`) where M10 re-syncs apps.

Acceptance: every fixture replays. The deviations file holds only `version_*`, `version_sabnzbd_prefix`, `err_hostname_check`, the Grabbing slot's int `priority`, `get_config*` as a subset, and the password-stripped folder name. The script security tests pass.

Deferred: `pause_pp` and `resume_pp` answer `not implemented` until [M13](#m13-engine-phase-2), because verify, repair and unpack run inside the one job that holds the engine's slot, and a hold would stop the whole queue. `delete_nzf` and `move_nzf_bulk` change no file of a job's NZB (the NZB's digest is the job's identity and the ids `get_files` gives), and say `not implemented` for a job that has the file. `restart` exits with code 75 for a supervisor to start again. Schedules and notifications stay [non-goals](#non-goals) as features. [`sabnzbd-tier3.md`](../../crates/fusenet-server/docs/sabnzbd-tier3.md) has each mode's answer and every decision.

### M12. Bench, footprint, packaging

Entry: M9.

Deliverables: the bench extensions in [Performance and footprint budgets](#performance-and-footprint-budgets); Docker image on a distroless base with CA certificates; a sample Compose file, `packaging/compose.yaml` (the operator dropped the Unraid template for it on 2026-12-06); systemd unit with `LimitNOFILE`; built-in HTTPS.

Acceptance: every budget met in one `suite` run; the container makes a TLS NNTP connection and an HTTPS indexer call.

Deferred: musl static builds if the glibc image meets the budgets.

### M13. Engine phase 2

Entry: M12 numbers show the serial post-processing cost on a queue; the gate's TLA+ model, with everything listed in [Phase 2](#phase-2-post-processing-overlaps-the-next-download), checks.

Deliverables: `DownloadGate` with `Yielded`, `PostGate`, `SpaceReservations`, the dispatcher change, the restart order.

Acceptance: two queued posts finish faster than serially, by the bench; no deadlock under the fake recovery-fetch case; a user resume during a yield does not reopen the yielded job's connections; all earlier suites still pass.

Delivered on `web-m13` (2026-12-06): the model and TLC's results in [models/gate](models/gate/README.md); the engine's gates in `crates/fusenet/src/gate.rs`; the dispatcher's overlap and restart order. Two queued posts finish in 110.6 s (108.8 to 111.9) against 129.8 s (127.9 to 130.0) serially, ranges apart ([benchmarks](../benchmarks.md#two-queued-posts-post-processing-overlaps-the-next-download-m13-2026-12-06)). The fake recovery-fetch case and the resume during a yield are `crates/fusenet/tests/overlap.rs` and `crates/fusenet-server/tests/dispatch_overlap.rs`. An independent review then found seven defects, each fixed with a test that failed first: a job waiting for the post gate kept saying it downloaded (now `waiting_to_post`, with at most one such job before the next submit), a speed reported with no connection, a resumed job that asked for an article again with no seat, a disk hold that counted another job's promise in its own need, a judgement that replaced a question in flight, the rule acting on a job waiting for the slot instead of the holder after a restart, and a pause holding a recovery fetch. After them two queued posts finish in 110.3 s (109.1 to 112.1) against 130.0 s serially, and three in 156.3 s, the third downloading while the second post-processes ([benchmarks](../benchmarks.md#two-and-three-queued-posts-after-the-m13-reviews-fixes-2026-12-06)).

### M14. Imports

Entry: M10.

Deliverables: `fusenet import sabnzbd sabnzbd.ini` (hand parser for configobj nesting; decodes `!!!encoded!!!` passwords; keeps both keys) and `fusenet import prowlarr <backup.zip or folder>` (Newznab indexers with their ids and keys, Applications, the API key), each with `--dry-run` reporting imported and skipped items ([web-stack A3](research/web-stack-and-features.md)).

Acceptance: imports of real files from the operator's installs, compared field by field.

Deferred: NZBHydra2 and NZBGet imports.

As built ([`crates/fusenet-import`](../../crates/fusenet-import/README.md)): `fusenet import sabnzbd` and `fusenet import prowlarr` take `--config`, `--dry-run` and `--replace`. They read the real files, compare them with the config and write through the config writer, and they never print a key or a password. Where the config holds an item with other values they leave it and list it, and `--replace` sets the keys the source gives and keeps the rest of the table. A reader of `configobj`'s dialect, checked against `configobj` itself on 3,200 made-up lines, replaces the hand parser the plan guessed would do. `zip` is read only, and the database is opened on a private copy. What is imported and what is left behind is in `.claude/skills/verify/features/serve-import.md`. The acceptance run on the operator's own files is theirs: `fusenet import sabnzbd <their sabnzbd.ini> --dry-run`, then `fusenet import prowlarr <their backup> --dry-run`.

Later, not scheduled: real Sonarr and Radarr in nightly CI (after Q9), NZBIndex, auto-retry with the next-best release for fusenet's own grabs, schedules, notifications, and Prowlarr Tier 3 unless Q1 says otherwise.

## Performance and footprint budgets

fusenet's selling point is its lead. These budgets keep it. Today's numbers ([docs/benchmarks.md](../benchmarks.md), `a8c3214` on the development machine): peak RSS 18.4 to 48.7 MB on the four comparison posts, 32.2 MB on a 50 GB post, about 10 MB at 1 Gbps line rate, and 0.70 to 0.73 CPU seconds per GB.

| Budget | Limit | Measured by |
| --- | --- | --- |
| Idle `fusenet serve`: no jobs, 5 indexers, 1 SSE client | RSS at most 20 MB; CPU at most 0.2 % of one core over 60 s | New bench section `serve-idle` |
| 1,000 waiting jobs | RSS at most idle plus 5 MB | `serve-idle` with a loaded queue |
| A comparison post driven through the SABnzbd API | Wall within 3 % of `fusenet download`; CPU within 3 %; peak RSS at most the CLI's plus 10 MB; and still better than SABnzbd and NZBGet on wall time, CPU and peak memory, every run | `compare` with a new `fusenet-serve` downloader |
| Sonarr-shaped poll (queue `limit=0` and history `limit=60`) with 1,000 waiting jobs and 10,000 history rows | p99 under 25 ms; CPU per 1,000 polls reported beside SABnzbd's and NZBGet's | New bench section `api` |
| Aggregate search, 5 indexers, 100 results each | Server time beyond the slowest indexer under 10 ms; transient RSS under 5 MB | `api` against fake indexers |
| Season-search burst: 20 episodes, 8 indexers, about 300 KB per response | RSS at most idle plus 20 MB during the burst; the shared cache at or under 8 MiB | `api` against fake indexers |
| Binary | Stripped growth at most 6 MB over today's `fusenet` | Preflight |

How the bench grows (`bench/run.py`):

- **`fusenet-serve` downloader.** A class beside `Sabnzbd` that writes `config.toml` the way `Fusenet` does, starts `fusenet serve`, adds with `mode=addlocalfile` (the post folder is a `local_root`) and polls `mode=history&nzo_ids=`, exactly as the `Sabnzbd` class drives SABnzbd (`bench/run.py:975-1075`). Wall time then starts and ends at the same API events for both. It stops with SIGTERM. The `Moving` step is part of the measured wall time, as it is part of what the user waits for.
- **`api` section.** A poller that mimics Sonarr's cadence against `fusenet serve`, SABnzbd (its own API) and NZBGet (its JSON-RPC `listgroups` and `history`), with the same synthetic queue loaded into each. It records latency percentiles, CPU from `wait4` deltas, and RSS.
- **`serve-idle` section.** Starts the server, waits 60 s, samples RSS and CPU.
- Every new number follows the **benchmark-checklist**: what limits it, the spread over 5 runs, and the load around it.

## Risks

| Risk | Likelihood | Impact | Mitigation |
| --- | --- | --- | --- |
| A client depends on a SABnzbd behaviour no fixture or source read caught | Medium | A poll fails for that client | Tiered contract tests; the client request corpus; real Sonarr and Radarr in CI after approval; nzb360 tested by hand before claiming support |
| A grab from Sonarr does not link to its release | Low: Sonarr, Radarr and Lidarr upload the bytes unchanged (**read**, `UsenetClientBase.cs` lines 57-90, [C-m13](reviews/compat.md)) | History lacks the release link | The newest grab with the same content wins; the link is a convenience, not a dependency |
| Real indexers vary more than the fake one | High | Parse gaps | The reader records what it could not parse; a corpus from the operator's own indexers before release ([Q34](#open-questions-for-the-operator)) |
| The web stack costs more memory than the sample measured | Low | Budget missed | S5 before M2; bounded caches |
| The fsync before `Completed` costs wall time on a cross-filesystem publish | Happened in M12: 2 to 7 s a job on the benchmark machine | The serve bench missed its 3 % | Removed: the operator chose speed over a final sync on 2026-12-06 |
| Holds hide a permanent failure | Low | A dead account keeps the queue held | A warning from the first hold; three strikes without new bytes fail the job; **Fail now** |
| A server that logs in and drops every body holds the only slot for hours before the job ends `ServersFailed` | Low (a broken proxy, TLS interception, a provider spool outage) | Downloads stop for about 2.7 h at default tuning (**inferred** from S7) | The server-status warning from `ServerPenalised` events appears within minutes; the optional engine follow-up ([Q45](#other-questions)) ends the shape in about 3 minutes |
| A suspend past the first download pass loses minutes of verify, repair and extraction on a large job | Low: the dispatcher never does it | About 1 s more verify per 400 MB, repair and extraction from scratch (**measured** in S1) | The first-pass rule in [HP1](#hp1-a-one-job-engine-under-a-live-queue); `Progress::first_pass` |
| Accepting names with no dot in the Host check lets through a name the operator did not expect | Low | A rebinding attack needs a public domain, which has a dot | The check still applies to every request `local_bypass` lets in by address; the UI needs a password after setup |
| Users behind a reverse proxy see links with `http://`, or a 403 from the Host check during setup | Low: the check applies only before a password is set and under `local_bypass` | Support load | The health warning for untrusted forwarded headers; the 403 page names the setting; `public_url` documented |
| Licence: fixtures are GPL program output | Low | Packaging | Fixtures stay out of release artifacts; no copied code or data files |
| Phase 2 gate deadlocks | Medium | Hangs | TLA+ model before code, with the actions in E-F15; phase 1 is correct without it |
| Prowlarr importer meets a newer `prowlarr.db` schema | Medium | Import fails | Dry-run first, skip with reasons; read by column name |

## Dependency sign-off

Each new crate needs the operator's approval, and no milestone that links one starts before it ([Gate](#gate-dependency-sign-off)). Evidence is from the research's registry checks on 2026-12-04 and its sample-binary measurement ([web-stack summary and A1 to A7](research/web-stack-and-features.md)). Rows marked "check at sign-off" were not measured by the research; they are already in the dependency tree of a crate above them, so they add no code of their own.

| Crate | Features | Needed from | Why this one | Evidence | Cost (measured in the sample) | Alternative |
| --- | --- | --- | --- | --- | --- | --- |
| axum 0.8 | `http1`, `tokio`; `json` once a handler returns `axum::Json` (S3 needed no more) | M1 | Runs on the tokio runtime fusenet owns; `Send` handlers hold engine channels directly | 647 M downloads, 191 M in 90 days, 11,461 dependents, tokio project | +0.83 MB binary, about 1.3 MB RSS | actix-web (own runtime model, +1.31 MB) |
| hyper 1 | `http1`, `server` | M2 | The accept loop with a header timeout and a connection cap; `axum::serve` sets no timer | Pulled in by axum and reqwest; check at sign-off | none extra | `axum::serve` with no header timeout, and Slowloris exposure |
| hyper-util | `tokio`, `server`, `http1`, `service` | M2 | `TokioTimer` and the connection builder for the same loop | Pulled in by axum and reqwest; check at sign-off | none extra | as above |
| futures-util | default | M1 (S5's SSE client; the server's SSE streams from M8) | axum's `Sse` takes a `Stream`, and the workspace has neither `futures-util` nor `tokio-stream` ([V15](reviews/v2-verify.md)) | Pulled in by axum; check at sign-off | none extra | `tokio-stream`, which adds a crate axum does not pull in |
| serde_json | default | M1 | The JSON of both APIs, and the comparator | Universal; already in `Cargo.lock` through dev dependencies | small | hand-written JSON (the CLI's), too error-prone for two APIs |
| serde_urlencoded | default | M1 | Parse a buffered urlencoded body whatever its `Content-Type` | A direct dependency; axum's `form` is not enabled | none extra | hand-written percent-decoding |
| multer | default | M1 | Parse multipart field by field with per-field caps before auth | A direct dependency; axum's `multipart` is not enabled | none extra | axum's `Multipart` extractor, which cannot cap fields before the key is known |
| rusqlite (`bundled`) | `bundled` | M1 | History is a query workload; the Prowlarr importer reads SQLite anyway | 0.43.0, 9 releases in 12 months, 75 M in 90 days, 6,637 dependents | +2.08 MB binary, +1.9 MB RSS | redb (every query a hand-built index) |
| reqwest 0.13 | `rustls`, `gzip`; no default features; no `socks` | M1 (S5 links it; first used in M3) | Shares hyper with axum and aws-lc-rs with fusenet's rustls; has the redirect policy and resolver hooks HP12 needs | 303 M in 90 days, 34,202 dependents | +2.30 MB binary | ureq (blocking, brings ring) |
| askama 0.16 | default | M2 (`/setup`) | Compile-time, type-checked, escaping templates | 9 releases in 12 months, 20 M in 90 days | 0.4 KB for a one-line template (S5) | minijinja (runtime templates) |
| toml_edit | default | M2 | Edits `config.toml` keeping comments; same project as `toml` | 0.25.21, 26 releases in 12 months, 329 M in 90 days | small | rewrite the file and lose comments |
| flate2 | `rust_backend` | M3 | Gunzip `.nzb.gz` uploads with a cap | reqwest's `gzip` already pulls it in (inferred) | none extra | `fusenet-nzb` learns gzip ([Q19](#open-questions-for-the-operator)) |
| getrandom 0.4 | default | M2 | `nzo_id`, keys, the setup token, session tokens, salts, `link_secret` | Already in `Cargo.lock` (0.4.3) | none extra | aws-lc-rs's `SystemRandom` |
| htmx 2 and its SSE extension (vendored files, not crates) | | M8 | Server-rendered UI with live rows and no Node | 675 k npm downloads a week; BSD-0 licence | about 16 KB gzipped | Preact as a vendored ESM file (S6 decides) |
| rustix 1 | `fs`, `std`; no default features | The audit pass after M14 | Reaches files and folders where others may write through the descriptor of the folder they are in (`openat`, `mkdirat`, `linkat`, `renameat`, `fchmod`, `O_NOFOLLOW`, `O_PATH`), with no `libc` and no `unsafe` in fusenet | Already in `Cargo.lock` (1.1.6) through `fs4`. Approved by the operator on 2026-12-08 | none extra | `std` paths, and the window between a check and the act that follows it |
| zip | read only | M14 | Read a Prowlarr backup zip directly | 48 releases in 12 months, 120 M in 90 days | not measured | ask the user to extract the zip |

Already in the workspace and reused: tokio (adds the `net`, `signal`, `fs` features; `process` at M11), rustls, quick-xml, serde, toml, hmac, sha2, pbkdf2, fs4, thiserror, tracing, tracing-subscriber.

All together, the sample measured +4.84 MB binary and 8.8 MB RSS after 200 requests for axum, rusqlite and reqwest, against a 3.82 MB, 4.4 MB base ([web-stack summary](research/web-stack-and-features.md)). S5 measured the stack inside the real `fusenet` binary, so shared crates count once: +3.59 MB stripped (rusqlite 2.11 MB, reqwest 0.86 MB, the rest 0.62 MB), and 10.1 MiB idle RSS after 200 requests with an `Engine` held and one SSE client ([S5](spikes.md#s5-footprint)).

### Crates the plan avoids

| Need | How the plan meets it without a crate |
| --- | --- |
| base64url for download tokens | Hand-written encoder and decoder, about 30 lines, with a round-trip property test |
| Dates: RFC 822 `pubDate`, day, week and month sizes | Hand-written RFC 822 parse and format and a civil calendar (days from civil), about 120 lines in `fusenet-newznab`. Day, week and month boundaries are in UTC ([Q41](#open-questions-for-the-operator)) |
| CIDR lists (`trusted_proxies`, `local_networks`) and the address classifier | Hand-written over `std::net`, about 40 lines plus the class table |
| Raising `RLIMIT_NOFILE`, sending signals | Not done: the unit file and Docker docs set the limit; the CLI asks the server to reload over HTTP |
| File safety in the config writer | `std`: `create_new`, `OpenOptionsExt::mode`, `std::os::unix::fs::fchown`, `File::sync_all` on the directory |
| Boot detection | Read `/proc/sys/kernel/random/boot_id` |
| Migrations, rate limits, metrics text, CSP and security headers | Hand-written, each under 50 lines |
| `tower-http`, an OpenAPI generator, argon2 ([Q26](#open-questions-for-the-operator)), `rand`, `url` (reqwest re-exports `Url`) | Not needed |
| A WebSocket crate and a zip writer | Needed only for Prowlarr Tier 3 (SignalR, backups), which is not built unless Q1 says so |

### What runs before sign-off

Only [M0](#m0-engine-groundwork-and-crate-free-spikes): the engine groundwork and the engine follow-ups. Spikes S1 and S7 have already run. M0 changes the `fusenet` engine and the CLI and links nothing new. Everything from M1 on waits for the gate.

## Open questions for the operator

The union of the four research reports' questions, the reviews' and this plan's own, deduplicated. Apart from Q2, the build proceeds on each default. "If not" says what changes. The column v1 gives the question's number in v1. Numbers are unchanged from v2; v3 adds Q44 and Q45.

### The ten that most need the operator

| # | Question | Default this plan builds on | If the answer differs | v1 |
| --- | --- | --- | --- | --- |
| Q1 | Build Prowlarr Tier 3, management parity: provider schemas with `fields[]` forms and validation, applications and app profiles, download clients, proxies CRUD, notifications, backups, commands, logs, SignalR? | No. Who would use it: Prowlarr's own web UI (not shipped with fusenet, so no one), Buildarr and the Terraform providers (config as code), and Notifiarr's backup check. What it would cost: about three milestones the size of M9, plus a WebSocket crate for SignalR, a zip writer for backups, and outbound proxy support, which [HP12](#hp12-ssrf-and-the-outbound-client) deliberately leaves out. | Three milestones after M11, two new crates, and a proxy design for the outbound client | new |
| Q2 | Approve the crates in [Dependency sign-off](#dependency-sign-off)? | **Hard gate.** Nothing after M0 starts until you answer. Answered 2026-12-04: every crate approved | Each refusal takes the alternative its row names | Q3 |
| Q3 | From M4, does pausing the active job release the engine for the next job (suspend)? Until M4 it keeps the slot. | Yes, as SABnzbd, where a paused job never blocks the queue. Spike S1 measured it: the slot is free in under 2 ms and the resume refetches only the 4 to 8 articles in flight. A job past its first download pass is never suspended, because that would throw away its verify, repair and extraction work | Pause keeps the slot for good; the queue waits behind a paused job; no `suspend` | Q1 |
| Q4 | Download links carry `apikey=<feed key>&link=<token>`, where the feed key grants feeds and downloads only? | Yes. v1's reason against a key in links was wrong: Connect stores fusenet's keys in every app anyway, and Sonarr's log cleanser hides `apikey` but not `link` | Token-only links: a pasted Sonarr log lets anyone replay grabs for 30 days | Q31 |
| Q5 | First run: listen on `0.0.0.0` and require the setup token printed at start to set the password? | Yes | `127.0.0.1` by default breaks Docker's first run | Q38 |
| Q6 | A Host allow-list against DNS rebinding, applied as SABnzbd does only while no password is set, plus on every request `local_bypass` lets in by address? Key-authenticated requests, `mode=version`, `mode=auth` and `/ping` are exempt, and names with no dot (`tower`, `fusenet`) are accepted. | Yes | Checking after login would lock out `http://tower:7272` on a NAS; checking key-authenticated API requests would bring back SABnzbd's top Docker support issue; no check at all leaves `local_bypass` open to rebinding | Q17 |
| Q7 | Indexers on private addresses (LAN, tailnet, NZBHydra2) need **Allow private address** ticked per indexer? | Yes; off by default | Allowing private addresses by default lets a hostile public indexer make fusenet send requests into the LAN | new |
| Q8 | What does `mode=version` report? | `"4.5.0"`, plus `fusenet_version` | fusenet's own version breaks Mylar's PEP 440 gate and CouchPotato's `split('.')` | Q4 |
| Q9 | Run real Sonarr and Radarr containers in CI? | Yes, nightly, pinned. Answered 2026-12-04: approved, and Docker is installed on the development machine | Conformance rests on fixtures, the corpus and contract tests only | Q19 |
| Q10 | Post-processing scripts at M11, with SABnzbd's argument contract inside the hardened rules (no shell, cleared environment, names from a listing)? | Yes; the argument and environment contract gets its own research first | No scripts ever: `get_scripts` stays `["None"]` | Q24 |

### Other questions

| # | Question | Default this plan builds on | If the answer differs | v1 |
| --- | --- | --- | --- | --- |
| Q11 | After a power loss, refetch the data of every unfinished job instead of trusting the journal? | Yes, from M3; a retryable Failed job is refetched at its retry | Trust the journal; a job without PAR2 may complete with zero-filled data | new |
| Q12 | A held job shows `Queued` with a `HELD:` label, not `Paused`, and `queue.paused` follows only the user's pause? | `Queued` | `Paused` makes Sonarr show it paused; no other effect found | new |
| Q13 | Bad SABnzbd key: 403 plain text (SABnzbd) or 200 JSON error? | 403 plain text | 200 JSON gives the arrs a nicer message but lets Homarr's test pass with a wrong key | Q5 |
| Q14 | Torrents and Torznab stay out, with no pass-through? | Yes | A second product: Torznab parser, Cardigann engine and its GPL data, torrent clients | Q6 |
| Q15 | Keep the `SABnzbd_nzo_` id prefix? | Yes | A `fusenet_` prefix risks an unknown client's pattern match | Q7 |
| Q16 | Per-indexer endpoints plus app sync as the default wiring, aggregate as an extra? | Yes | Aggregate-only loses the apps' per-indexer status, priority and backoff | Q9 |
| Q17 | A server `name` inside the engine's `ServerConfig`? | No; the server maps positions through `JobHandle::servers` | Small engine change | Q10 |
| Q18 | Default port? | 7272 (not SABnzbd 8080, NZBGet 6789, Prowlarr 9696, Sonarr 8989, Radarr 7878, Lidarr 8686, Readarr 8787; unchecked against other homelab services) | Any free port; only docs change | Q11 |
| Q19 | Gunzip in the server (flate2) or in `fusenet-nzb`? | Server | The engine accepts gzip, and `JobId` must still hash the decompressed bytes | Q12 |
| Q20 | Failed jobs: files stay in the work dir, or move to the complete dir with a marker? | Stay for a week after the failure (Retention in the [data model](#data-model)); `storage` is the work dir | A move step and a `_FAILED_` folder rule | Q13 |
| Q21 | `pp=0` fetches every PAR2 volume (`DownloadOnly`), where SABnzbd may not | Accept the difference | An engine option to skip recovery volumes | Q14 |
| Q22 | Split `keep_intermediates` into `keep_par2` and `keep_archives`? | Not in v1; the research did not confirm SABnzbd's `pp=1` deletes PAR2 | Small engine change if a client cares | Q15 |
| Q23 | Unknown `cat` on add? | Map to `*`, as SABnzbd | An opt-in "create categories clients send" setting | Q16 |
| Q24 | Retry gives a new `nzo_id`? | Yes, as SABnzbd | Same id; LunaSea reads the reply either way | Q18 |
| Q25 | Config authority: `config.toml` or the database? | `config.toml`, edited with comments kept | Settings in SQLite; the CLI and the server stop sharing one file | Q20 |
| Q26 | Password hash: PBKDF2 (no new crate) or argon2? | PBKDF2-SHA256, 600,000 iterations, off the runtime threads | argon2 adds a crate | Q21 |
| Q27 | Built-in HTTPS at M12, or reverse proxy only? | Built in, reverse proxy documented first | Drop the cert and key settings | Q22 |
| Q28 | Auto-retry with the next-best release? | Later, and only for grabs fusenet started; never for the arrs' grabs | Double grabs if done for the arrs | Q23 |
| Q29 | Ship a preset list of popular Newznab indexers? | Yes, short and hand-written | Users type URLs | Q25 |
| Q30 | Prowlarr backup importer? | M14, Newznab indexers and Applications only | Earlier if migration is the launch story | Q26 |
| Q31 | Notifiarr's backup check on `/api/v1/system/backup`? | 404; Notifiarr reports backups unsupported (part of Q1) | Fake a backup list | Q27 |
| Q32 | `system/status.appName` and `version` for Prowlarr clients? | `"fusenet"` and fusenet's version; no client found gating on either | A Prowlarr-like version if one does | Q28 |
| Q33 | History rows per request when `limit=0`? | At most 1,000 | Unbounded, with memory that grows with history | Q29 |
| Q34 | Test against the operator's real indexers before release? | Yes, by hand, with the operator's keys, never in CI | Release on the fake indexer only | Q30 |
| Q35 | One full API key for both APIs? | Yes, with an optional `prowlarr_api_key` for imports, plus the NZB and feed keys | Separate full keys per API | Q32 |
| Q36 | Answer bare `/api?t=` as the aggregate feed? | Yes, alias of `/newznab/api` | Only `/newznab/api` | Q33 |
| Q37 | Non-Newznab public indexers (NZBIndex JSON, BinSearch scraping)? | NZBIndex later, scrapers never | A second reader | Q34 |
| Q38 | ID-to-title conversion (needs TMDB or TVmaze lookups)? | No for v1; the arrs fall back to title searches | Metadata keys and their licences | Q35 |
| Q39 | Compressed uploads beyond `.gz` (zip, rar, 7z, bz2)? | `.nzb` and `.nzb.gz` first | More decoders | Q36 |
| Q40 | nzb360 support claimed? | Only after a manual test against the finished server | | Q37 |
| Q41 | Day, week and month sizes in UTC, to avoid a time-zone crate? | UTC | Add `jiff` (needs sign-off) for local-time boundaries, as SABnzbd uses | new |
| Q42 | Outbound requests ignore `HTTP_PROXY` and have no proxy setting? | Yes; the SSRF checks need direct connections | An explicit `[web] outbound_proxy`, with the address checks moved to the proxy's answer, which cannot be checked | new |
| Q43 | Phase 1 runs jobs strictly one after another, post-processing included? | Yes; overlap is M13 | M13 moves before M5, behind its TLA+ model | Q2 |
| Q44 | Land the two [engine follow-ups](#engine-follow-ups-independent-of-the-server) on `main` first, for the CLI's sake: close connections at once on shutdown, and the typed `ServersFailed` outcome? | Yes, in M0 | They land with the server work in M0 and M4, and the CLI keeps reporting a body-dropping server as missing articles until then | new in v3 |
| Q45 | Disable a server for a job after it fails every fetch for 3 penalty rounds, so a server that logs in and drops every body frees the slot in about 3 minutes instead of about 2.7 hours? | Not by default; after M3, if the operator wants it | The engine change is small (**guess**: a day of work) and needs its own test; without it, the `ServersFailed` outcome is still correct, only late | new in v3 |

v1's Q8 (XML output) is no longer a question: XML is scheduled in M11.
