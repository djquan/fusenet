# Media management plan

fusenet serve gains Sonarr-shaped TV management: a series library, monitoring, wanted episodes, quality profiles, a calendar, and automatic search and grab. The goal is to **replace Sonarr** for usenet TV. Movies and music stay out of this plan. Torrents stay out (existing non-goal).

This document is the build checklist. An owner runs it PR by PR. The operator audits from the evidence each PR names. Execution starts only on the operator's explicit go.

Related: [`docs/web-server/plan.md`](../web-server/plan.md) remains the download and indexer plan. Where that plan says the *arr apps own RSS, sorting and notifications, this plan takes TV monitoring and release choice back into fusenet. SABnzbd and Prowlarr API compatibility stay. Settings, Apps "Connect Sonarr" stays for migration, then becomes optional.

## What changes for the user

Today a user runs Sonarr beside fusenet: Sonarr holds the library and decides what to grab; fusenet downloads. After this plan, fusenet holds the TV library and decides what to grab, downloads through the engine it already has, and imports into the series folder. Sonarr can leave the stack.

Jellyseerr / Overseerr need Sonarr's HTTP API. That surface is **tabled** for this plan (see [Sonarr API](#sonarr-api-tabled)). Native pages and a fusenet-native API cover the first replace path. A later plan can map the domain onto Sonarr's `/api/v3` once the domain is proven.

## Product decisions

| # | Decision | Why |
| --- | --- | --- |
| P1 | TV only | Experience First: one polished loop beats a thin Sonarr/Radarr/Lidarr clone. |
| P2 | Replace Sonarr, not coexist as the long-term design | User call. Connect Sonarr remains during migration. |
| P3 | Table inbound Sonarr HTTP API for v1 | fusenet already speaks two large external APIs (SABnzbd, Prowlarr). Sonarr's `/api/v3` is a third. See [Sonarr API](#sonarr-api-tabled). |
| P4 | Reuse today's Newznab search and grab | `Indexers::search` / `search_newest` and `Indexers::take` already land a job. Media code scores releases and calls those. No second indexer stack. |
| P5 | Metadata via TMDB (outbound), gated | One provider for the first slice. Needs operator sign-off before MM2 (API key in secrets, outbound host allow). No new crate until a second provider forces one. |
| P6 | Domain and store first, UI second | Foundational Thinking: series / episode / profile tables before pages. |
| P7 | fusenet imports into the library | After a job completes, media code places files under the series root. Sonarr no longer imports from `history.storage` for TV fusenet manages. |

## Hard gates

- [x] Operator signs off this plan (go 2026-12-08, America/Los_Angeles): build on feature branches, not `main`.
- [x] Operator signs off TMDB as the metadata provider (personal API key in secrets; no SkyHook in v1).
- [ ] Any new crate still needs dependency sign-off per [`docs/web-server/plan.md`](../web-server/plan.md#dependency-sign-off). This plan starts with **no** new crate.

## Landing order and dependency graph

Independent PRs branch from `main`. Stacked PRs wait on the named parent.

```mermaid
flowchart TD
  MM0[MM0 design record] --> MM1[MM1 domain and store]
  MM1 --> MM2[MM2 TMDB metadata]
  MM1 --> MM3[MM3 quality profiles and scoring]
  MM2 --> MM4[MM4 series library UI]
  MM3 --> MM4
  MM4 --> MM5[MM5 monitor and wanted]
  MM5 --> MM6[MM6 manual search and grab]
  MM3 --> MM6
  MM6 --> MM7[MM7 import into library]
  MM4 --> MM8[MM8 calendar]
  MM7 --> MM9[MM9 automatic search loop]
  MM8 --> MM9
```

| PR | Depends on | May touch | One change |
| --- | --- | --- | --- |
| MM0 | none | `docs/media/`, `docs/web-server/plan.md` (pointer + non-goal note), `AGENTS.md` docs map, `crates/fusenet-server/README.md` pointer | Design record lands; web-server plan points here |
| MM1 | MM0 | `crates/fusenet-server/src/domain/media/`, `store/migrations/011_*.sql`, `store/media*.rs` | Series, season, episode, profile, root folder tables and types |
| MM2 | MM1 + TMDB gate | `crates/fusenet-server/src/media/tmdb.rs`, `fusenet-config` secrets/settings for the key, `outbound` Purpose | Lookup and refresh of series metadata |
| MM3 | MM1 | `crates/fusenet-server/src/domain/media/score.rs`, `Quality::from_title` in `domain/media/mod.rs` | Pure scoring of a release against a profile and an episode |
| MM4 | MM2, MM3 | `http/ui/` nav and pages, `pages.rs`, `chrome.rs`, settings root folders | Series library UI + root folder settings |
| MM5 | MM4 | media store + Wanted page | Monitor flags and missing/cutoff wanted lists |
| MM6 | MM5, MM3 | media search task → `indexers` | Manual episode search and grab into the existing add path |
| MM7 | MM6 | `post.rs` / media import, library paths | Completed TV job lands in the series folder |
| MM8 | MM4 | Calendar page | Upcoming and aired-uncollected view |
| MM9 | MM7, MM8 | scheduler task in serve loop | RSS + missing search on a timer |

**Review-gated before merge (interaction changes):** MM4, MM7, MM8.

**Tabled (not in this graph):** inbound Sonarr `/api/v3` for Jellyseerr / Overseerr.

## Core loop

```mermaid
sequenceDiagram
  participant U as User
  participant UI as fusenet UI
  participant M as Media domain
  participant T as TMDB
  participant I as Indexers
  participant Q as Job queue
  participant E as Engine

  U->>UI: Add series, set monitor and profile
  UI->>T: Lookup
  T-->>M: Series and episode list
  M-->>UI: Library row
  M->>I: tvsearch for wanted episode
  I-->>M: Releases
  M->>M: Score against quality profile
  M->>I: take best release
  I->>Q: Add job
  Q->>E: Download and post-process
  E-->>M: Completed
  M->>M: Import into series folder
```

## Domain shape (MM1)

Encode the domain in types and tables, not scattered conditionals.

| Concept | Holds | Notes |
| --- | --- | --- |
| `RootFolder` | Absolute path fusenet may write | Same safety rules as category full paths today |
| `QualityProfile` | Ordered qualities, cutoff, upgrades | Start with a small fixed set (HDTV / WEB / BluRay × 720 / 1080 / 2160) |
| `Series` | TMDB id, title, path under a root, profile id, monitor kind | Monitor: all, future, none (enough for v1) |
| `Season` / `Episode` | Numbers, air date, title, monitored | Wanted = monitored and missing or below cutoff |
| `EpisodeFile` | Path relative to series, quality, size, episode id(s) | Multi-episode files allowed later; v1 one file one episode is enough |
| `MediaGrab` | Links episode → job / release | So history and Wanted know an attempt is in flight |

Reuse [`series_key`](../../crates/fusenet-server/src/domain/dupes.rs) only for SABnzbd history `duplicate_key`. Library grabs require a matching normalized series title and a single season and episode marker.

## Sonarr API (tabled)

**Verdict: complex.** Keep it out of this plan. SABnzbd and Prowlarr were large on the wire and small in domain (jobs and indexers fusenet already is). A Sonarr API is a library. Speaking the other two does not shrink that.

Evidence:

- fusenet already maintains SABnzbd Tier 1–3 and Prowlarr Tier 1–2 shapes, fixtures, and client corpora ([`docs/web-server/plan.md`](../web-server/plan.md), [`crates/fusenet-server/docs/sabnzbd-tier3.md`](../../crates/fusenet-server/docs/sabnzbd-tier3.md)).
- Outbound Apps sync only touches Sonarr's `system/status`, `indexer`, and `downloadclient` ([`crates/fusenet-server/src/apps/arr.rs`](../../crates/fusenet-server/src/apps/arr.rs)). That is a client, not an emulator. It never calls `series`, `episode`, `queue`, `command`, `qualityprofile`, or `rootfolder`.
- Jellyseerr / Overseerr talk to Sonarr, not to SABnzbd or Prowlarr. A connection test alone needs `system/status`, one `qualityprofile`, and `rootfolder`. Real add-and-progress needs `series/lookup`, `POST/GET series`, `episode`, `episodefile`, `queue`, and `command` (`SeriesSearch` / `EpisodeSearch`). Those routes only work after metadata seasons, a library row, and episode-file progress exist. A stub that returns green status and zero episodes is worse than nothing.
- Starting from the wire before the domain is the wrong shape. SABnzbd Tier 1 worked as a shim because the rows were jobs fusenet already ran. Put `/api/v3` on top of this plan's domain later, if Seerr users need it. Store `tvdbId` on `Series` when that follow-up starts (Seerr posts by TVDB; Newznab `Ids` already carry both).

Until then, "replace Sonarr" means replace it for operators who use fusenet's UI (and later a fusenet-native API), not yet for Overseerr-driven stacks.

## Reuse map

From a pass over the current tree:

| Need | Existing surface |
| --- | --- |
| TV search | Aggregate `Indexers::search` ([`indexers/aggregate/find.rs`](../../crates/fusenet-server/src/indexers/aggregate/find.rs)); Newznab `Request` / `Function::TvSearch` and `Ids` (tvdb, tmdb, …) in [`fusenet-newznab`](../../crates/fusenet-newznab/src/request.rs); UI form already lifts `SxxExx` ([`http/ui/search/form.rs`](../../crates/fusenet-server/src/http/ui/search/form.rs)) |
| Grab → job | [`release.rs`](../../crates/fusenet-server/src/release.rs) `Grab` / `grab` / `grab_first` → `Indexers::take` ([`indexers/grab.rs`](../../crates/fusenet-server/src/indexers/grab.rs)) → add path; `grab_media` links the job to its episode during insertion |
| Download | Engine + dispatcher unchanged |
| Finished folder today | `job` row with `phase = finished` ([`store/history.rs`](../../crates/fusenet-server/src/store/history.rs)); `storage` is `output_dir/folder` from category `dir` under `complete_dir` ([`add/choice.rs`](../../crates/fusenet-server/src/add/choice.rs)). External Sonarr still imports that path until MM7 takes TV imports in-process |
| Nav shell | [`http/ui/chrome.rs`](../../crates/fusenet-server/src/http/ui/chrome.rs) `Nav`; [`pages.rs`](../../crates/fusenet-server/src/http/ui/pages.rs) `Page` / `of`; templates extend `app.html`. New sentences go in `ui_prose.txt` |
| Store | Migrations through `012_media_grab.sql` (version 12). The library is `store/media.rs` on the writer. Do not edit a shipped migration. `release` stays a search cache, not the library |
| Config | New keys need `Raw*` + `deny_unknown_fields` in [`fusenet-config`](../../crates/fusenet-config/src/raw.rs); edits through `ConfigWriter` then `Live::apply`. Root folders follow the Categories form pattern |
| Outbound HTTP | `Outbound` + purpose (Apps use `Purpose::App`) |
| Fake indexer | `fusenet-testserver` Newznab server for live journeys |
| Proof harness | `.claude/skills/verify` + new feature docs under `features/` |

`series_key` ([`domain/dupes.rs`](../../crates/fusenet-server/src/domain/dupes.rs)) stays for SABnzbd `duplicate_key` only. Media matching uses the series title, season and episode from the TMDB library entry and MM3 scoring. `no_series_dupes` stays unset (`0` in the SABnzbd config table) unless a later PR defines series-dupe policy against the library.

## Implementation and verification

See the [TV library quick start](../../README.md#tv-library) and [UI roadmap](../ui-roadmap.md). The scheduler uses the stored interval in `media_automation`. Downloads and alternative releases are independently opt-in. A search round combines recent TV posts with one targeted search. The library uses the existing UI origin and identifies its jobs through `media_grab`. The separate import worker also runs when search is off.

Run `cargo test -p fusenet-cli --test cli -- serve_media:: serve_ui_browser::library_fits` for the manual, automatic, fallback, recovery and responsive UI journeys. The browser journey uses a seeded library. The metadata tests use recorded responses with a local HTTP server. The live provider, performance and operator reviews remain separate checks.

## PR checklist

### MM0. Design record

- [x] Depends on: operator go on this plan
- [x] Files: `docs/media/build.md` (this file), pointer from `docs/web-server/plan.md` and `AGENTS.md` docs map, short note in `crates/fusenet-server/README.md`
- [x] Change: the product decision and PR graph are in-tree; web-server non-goal row for "RSS / sorting live only in *arr" gains a pointer that TV monitoring moves here
- [x] Result: a reader of either plan sees one story
- [x] Verification
  - [x] Unit: n/a (docs)
  - [x] Live: n/a
  - [x] Perf: n/a
  - [x] Review: operator go 2026-12-08; build continues on feature branches

### MM1. Domain and store

- [x] Depends on: MM0
- [x] Files: `domain/media/`, `store/migrations/011_media.sql`, store accessors; tests beside them
- [x] Change: empty library can round-trip series, episodes, one profile, one root folder in SQLite
- [x] Result: no UI yet; `cargo test -p fusenet-server media::` covers inserts and monitors
- [x] Verification
  - [x] Unit: CRUD and monitor queries; migration up from v10
  - [x] Live: open a data dir, restart, rows survive (`a_library_survives_closing_the_store_and_opening_it_again`)
  - [ ] Perf: 10k episode rows; list-wanted under 50 ms on the CI machine (measure trunk baseline for a comparable store read first; fail if over 50 ms or over 2× baseline of a 10k history list). An ignored probe counts 10k wanted rows and prints the time. It does not fail the run when the clock is over 50 ms.

### MM2. TMDB metadata

- [x] Depends on: MM1, TMDB gate
- [x] Files: `media/tmdb.rs`, config/secrets for `tmdb_api_key`, fixtures of recorded TMDB JSON under `fixtures/media/`
- [x] Change: lookup by name and by id fills series and episodes; refresh updates air dates
- [x] Result: a test with a fake HTTP server (or recorded bodies through outbound) adds a series with seasons
- [x] Verification
  - [x] Unit: parse fixtures; error phrases hold no key
  - [x] Live: against a local stub that speaks the TMDB paths we call; real TMDB only in an `#[ignore]` journey with a key from the environment
  - [ ] Perf: one series refresh under 200 ms local stub; no regression to idle serve RSS beyond existing 20 MB budget when idle with metadata cache cold then warm (measure serve-idle before/after)

### MM3. Quality profiles and scoring

- [x] Depends on: MM1
- [x] Files: `domain/media/score.rs`, `Quality::from_title` in `domain/media/mod.rs`
- [x] Change: given releases and a profile, pick a winner or none (below cutoff, wrong season, sample)
- [x] Result: table-driven tests pin accept / reject / upgrade
- [x] Verification
  - [x] Unit: every row of the accept/reject table (`cargo test -p fusenet-server --lib media::score`)
  - [x] Live: n/a (pure)
  - [ ] Perf: score 1,000 synthetic releases under 5 ms. Left open. `a_better_slot_later_in_a_long_list_beats_a_larger_file` scores 1,000 releases and checks the winner. It does not compare a duration. `scripts/check-test-timing.sh` fails a timed bound a slow machine can miss.

### MM4. Series library UI

- [x] Depends on: MM2, MM3
- [x] Files: `Nav`, `pages.rs`, Series list/detail/add, Settings root folders; `ui_prose.txt` if new sentences
- [x] Change: operator adds a series from search, sets profile and monitor, sees it on Series
- [ ] Result: headless Chrome journey; review-gated
- [x] Verification
  - [x] Unit: form parse / refuse
  - [ ] Live: `serve_ui_browser` (or verify feature) adds a series against TMDB stub + empty indexers; Series page lists it
  - [ ] Perf: Series list of 500 titles first paint holds existing UI budgets in `serve_ui_load` spirit (document number; fail if p95 over 2× trunk Queue page)
  - [ ] Review: operator clicks through add flow

### MM5. Monitor and Wanted

- [x] Depends on: MM4
- [x] Files: Wanted page, monitor edits on series/episode
- [x] Change: monitored missing episodes appear on Wanted; unmonitor removes them
- [x] Result: Wanted count matches seeded missing rows
- [x] Verification
  - [x] Unit: wanted query for each monitor kind
  - [x] Live: seed series with air dates in the past and no files; Wanted lists them; toggle monitor clears
  - [ ] Perf: Wanted over 5k missing rows under 100 ms query time

### MM6. Manual search and grab

- [x] Depends on: MM5, MM3
- [x] Files: episode Search action → `Indexers::search_newest` → score → `take` → add path in category `tv`
- [x] Change: from an episode, Search shows scored releases; Grab queues a job linked as `MediaGrab`
- [x] Result: fake Newznab indexer + news server; job appears in Queue
- [x] Verification
  - [x] Unit: scoring picks the fixture winner
  - [x] Live: `serve_media` covers Wanted → Search → Grab and checks the Queue and History episode links
  - [ ] Perf: manual search uses existing season-search burst budget (RSS idle + 20 MB)

### MM7. Import into library

- [x] Depends on: MM6
- [x] Files: after server post step for a media-linked job, import planner + place files; `EpisodeFile` row
- [x] Change: completed grab ends with the video under `RootFolder/Series Name/...` and Wanted clears
- [ ] Result: review-gated; permissions follow `[downloads] permissions`
- [x] Verification
  - [x] Unit: placement checks for symlinks, conflicts and ambiguous sources
  - [x] Live: end-to-end download of a tiny fixture; file exists on disk; Wanted empty; History still truthful
  - [ ] Perf: import of a 4-file job under 100 ms of server work beyond link/copy (measure; fail if over 500 ms on SSD excluding copy bytes)
  - [ ] Review: operator checks folder naming

### MM8. Calendar

- [x] Depends on: MM4
- [x] Files: Calendar page (month or agenda; match existing UI density, no card soup)
- [x] Change: aired and upcoming monitored episodes show; missing ones link to Wanted/Search
- [ ] Result: review-gated
- [x] Verification
  - [x] Unit: range query
  - [x] Live: seeded air dates render; browser smoke
  - [ ] Perf: 90-day window over 500 series under 100 ms query

### MM9. Automatic search loop

- [x] Depends on: MM7, MM8
- [x] Files: media scheduler beside the watcher and dispatcher, stored interval and aggregate newest search
- [x] Change: on a timer, missing search and RSS grab through the same score + take path; idempotent while a `MediaGrab` is in flight
- [x] Result: with stub indexer holding a release, a monitored missing episode becomes a completed library file without a click
- [x] Verification
  - [x] Unit: scheduler interval, missed rounds and opt-in
  - [x] Live: `serve_media::automatic_search_persists_and_imports_once` waits for an EpisodeFile after restart
  - [ ] Perf: idle serve with scheduler enabled stays within 20 MB RSS and 0.2 % core; measure serve-idle baseline on trunk first

## Out of scope (this plan)

- Radarr / Lidarr / Readarr
- Torrents / Torznab
- Inbound Sonarr `/api/v3`
- Custom formats as rich as Sonarr's (start with quality + resolution + source tokens only)
- Anime absolute numbering (second slice)
- Importing an existing Sonarr Postgres library (possible later via `fusenet import`)
- Notifications, profiles beyond quality, delay profiles
- Unbounded or immediate retries. With fallback enabled the next scheduled round considers another release after failure.

## Perf summary

Every code PR measures against trunk before claiming a number. Fail the PR when:

| Probe | Fail if |
| --- | --- |
| `serve-idle` with media schema empty | RSS over 20 MB or CPU over 0.2 % core (existing G7 budget) |
| `serve-idle` with scheduler on, 100 series | RSS over idle+5 MB |
| Wanted / Calendar queries | Over the per-PR ms caps above |
| Manual/auto search burst | Over existing season-search +20 MB budget |

## What stays unproven until built

- Whether TMDB alone is enough for anime and non-English naming (assumed enough for v1 English TV).
- Whether folder naming should match Sonarr's `{Series Title}` scheme exactly (MM7 review decides from a short sample).
- Whether Jellyseerr users will wait for a fusenet-native API, or force the tabled `/api/v3` map once MM1–MM7 exist (the route list is short; the library under it is not).
- Real-world indexer title parsing quality of MM3 scoring (fixtures first; widen from verify failures).

## Operator go

Reply with go (and TMDB sign-off, or a different metadata provider) to start MM0 on a branch. Until then this file is the proposal.
