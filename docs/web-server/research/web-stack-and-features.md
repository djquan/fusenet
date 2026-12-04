# fusenet web server: technology choices and product feature inventory

Goal: one `fusenet serve` process that is a SABnzbd-class downloader and a Prowlarr-class indexer manager, speaks both APIs, and stays lean (fusenet's selling point: 52 to 114 MB peak RSS under load, far less idle, per `docs/benchmarks.md`). This file covers the web server's technology (Part A), the product features (Part B), the UI's information architecture, the CLI shape, and the hard problems in this area, ranked.

Evidence labels: **measured** (run on the development machine on 2026-12-04), **source** (read in SABnzbd 4.5.4's installed Python at `/usr/share/sabnzbdplus/sabnzbd/`, in the Servarr wiki sources at `github.com/Servarr/Wiki`, or in fusenet), **registry** (crates.io / npm API on 2026-12-04), **inferred**, **guess**.

## Summary of recommendations

| Area | Pick | Runner-up | New crates (operator sign-off) |
| --- | --- | --- | --- |
| HTTP server | axum 0.8 (`http1`, `json`, `form`, `query`, `tokio`, `multipart`; `ws` not needed) | actix-web 4 | axum (pulls hyper, hyper-util, tower, http, multer), serde_json, serde_urlencoded via axum |
| Live updates | Server-Sent Events (axum built in) | WebSocket | none |
| Persistence | SQLite through rusqlite (`bundled`), one writer thread, `PRAGMA user_version` migrations written by hand | redb | rusqlite (+ libsqlite3-sys) |
| Config | `config.toml` stays the single authority for settings (shared with the CLI); the server edits it with toml_edit, atomic rename; runtime data in SQLite | settings in SQLite, TOML for bootstrap only | toml_edit (same project as `toml`) |
| UI | Server-rendered HTML (askama templates) + vendored htmx 2 + a few hundred lines of hand JS, no Node at build time | Preact SPA, prebuilt bundle committed | askama; htmx.min.js vendored as a file (BSD-0 licence) |
| Static assets | `include_bytes!` table with precomputed ETags | rust-embed | none |
| Auth | Full API key + NZB-only key (SABnzbd model), form login with session cookie, password hashed with PBKDF2-SHA256 (already a workspace dependency) | argon2 | none (pbkdf2, sha2, hmac already in the workspace) |
| HTTP client | reqwest 0.13 (`rustls`, `gzip`, `socks`), shares aws-lc-rs with fusenet's rustls | ureq 3 | reqwest (+ hyper-rustls, url, idna, ...) |
| XML | quick-xml (already a dependency): hand reader for Newznab, Writer for SABnzbd/Newznab output | quick-xml `serialize` | none |
| Imports | SABnzbd ini: hand parser (configobj nesting) ; Prowlarr backup: read `prowlarr.db` with rusqlite, zip via the `zip` crate or ask for the extracted folder | `rust-ini` cannot parse `[[nested]]` | zip (optional) |
| API docs | None generated at MVP: the public APIs are SABnzbd's and Prowlarr's, documented as a compatibility matrix | utoipa later, only if a native API appears | none |
| Metrics | Hand-written Prometheus text at `/metrics` (v1) | metrics-exporter-prometheus | none |
| Packaging | One binary; Docker `gcr.io/distroless/static` (has CA certs and a nonroot user); Unraid template; systemd unit | scratch image (no CA store: breaks `rustls-platform-verifier`) | none |

The cost of the whole new stack, **measured** with a sample binary (stripped, thin LTO, Rust 1.98, release) holding tokio + tokio-rustls/aws-lc-rs + rustls-platform-verifier as a stand-in for fusenet's existing networking, then adding the candidates:

| Sample | Stripped size | Delta over base | RSS after 200 requests (VmRSS) |
| --- | --- | --- | --- |
| base (tokio, rustls/aws-lc-rs, platform verifier) | 3.82 MB | | 4.4 MB (process exits right after start) |
| + axum (json, form, query, multipart, ws) + serde_json + quick-xml | 4.65 MB | +0.83 MB | 5.7 MB |
| + actix-web (macros only, no compression) + serde_json | 5.13 MB | +1.31 MB | 5.7 MB |
| + rusqlite bundled (10,000 inserts in WAL) | 5.90 MB | +2.08 MB | 6.3 MB |
| + reqwest 0.13 (rustls, gzip, socks) | 6.12 MB | +2.30 MB | 6.5 MB |
| + ureq 3 (rustls, gzip, socks) | 5.84 MB | +2.02 MB | 5.4 MB |
| combo: axum + rusqlite + reqwest | 8.66 MB | +4.84 MB | 8.8 MB |

Unique crates in the dependency tree: base sample 37, combo 178; `fusenet-cli` today 111 (**measured**, `cargo tree -e normal`). So the web stack roughly adds 100 to 140 crates and about 5 MB of binary, and about 4 MB of resident memory, almost all of it code pages. Against a 20 MB idle target this is affordable; the memory that matters is per-request buffering (NZB uploads, search result sets), which design controls, not crate choice. Sample sources: `/tmp/fwp-bench/` (throwaway). Limits of the measurement: no askama templates, no real handlers, one run each, thin LTO; the numbers bound the crates' fixed cost, not a finished server's.

ureq's size is close to reqwest's only because its `rustls` feature brings `ring` alongside the aws-lc-rs fusenet already links (**inferred** from its feature list `rustls -> _ring`); reqwest 0.13's `rustls` feature uses aws-lc-rs, so the TLS stack is shared.

---

## Part A: technology

### A1. HTTP framework

Crate evidence (**registry**, crates.io, 2026-12-04; "90d" is crates.io's recent-downloads window; "rdeps" counts crates that depend on it):

| Crate | Latest | Last release | Releases, last 12 months | Total downloads | 90 days | rdeps | Notes |
| --- | --- | --- | --- | --- | --- | --- | --- |
| axum | 0.8.9 | 2026-04-14 | 2 | 647 M | 191 M | 11,461 | tokio-rs project; hyper 1 + tower |
| actix-web | 4.21.0 | 2026-12-04 | 12 | 94 M | 14.5 M | 1,812 | own runtime model (actix-rt, per-worker single-thread runtimes) |
| rocket | 0.5.4 | 2026-11-21 | 4 | 15 M | 2.3 M | 637 | slow major cadence historically |
| salvo | 1.2.2 | 2026-12-02 | 27 | 13.6 M | 1.1 M | 112 | very fast churn, small user base |
| poem | 3.1.12 | 2025-07-28 | 0 | 6.6 M | 0.9 M | 141 | no release in 16 months |
| hyper (direct) | 1.13.0 | 2026-11-23 | 7 | 1,221 M | 327 M | | too low level: routing, extractors, multipart by hand |

**Recommendation: axum.** Reasons, in order:

1. It runs on the tokio runtime fusenet already owns. Handlers are `Send` futures that can hold an `Engine` clone and `watch::Receiver<Progress>` directly. actix-web runs each worker on its own single-threaded runtime with `!Send` handlers; sharing fusenet's multi-threaded runtime and its channels works, but every engine call crosses a runtime boundary (**inferred** from actix-rt's design; actix docs: "each worker thread runs its own System").
2. Smallest delta in the measurement (+0.83 MB with multipart and ws, against +1.31 MB for actix with fewer features).
3. Largest user base and the tokio project's maintenance. Its release cadence is slow (2 in 12 months) because the API is stable, not because it is abandoned; hyper and tower underneath release often.

Fit for this product's odd wire contracts:

- **SABnzbd API.** One URL (`/api`, also `/sabnzbd/api`), dispatch on `mode=`, parameters may arrive in the query string, a urlencoded POST body, or a multipart body (Sonarr's SABnzbd client posts `mode=addfile` as multipart with the NZB in field `name`; SABnzbd also accepts `nzbfile`; **source** `api.py:_api_addfile`). axum's `Query`, `Form` and `Multipart` extractors each cover one location, so the server needs one custom extractor, `SabParams`, that merges all three into a flat map plus at most one uploaded file. Write it once at the boundary; handlers take typed structs parsed from it.
- **Output selection.** SABnzbd answers JSON or XML by `output=` (and plain text for some modes). Newznab answers RSS XML. Use serde_json for JSON and quick-xml's `Writer` for XML; render both from the same typed response struct (a small `ToSab` trait with `to_json` and `to_xml`). Do not pull quick-xml's `serialize` feature: SABnzbd's XML shapes (list element names like `<slots><slot>`) do not follow serde's mapping cleanly, and Newznab needs namespaced `newznab:attr` elements.
- **Prowlarr API.** REST JSON under `/api/v1/...` plus per-indexer Newznab at `/{id}/api` and `/api/v1/indexer/{id}/newznab` (**source**, Servarr wiki `prowlarr/search.md`). Plain axum routes.
- **Uploads.** `axum::extract::Multipart` (multer underneath) streams; cap NZB uploads with `DefaultBodyLimit` (SABnzbd has no hard cap; 100 MiB is plenty for the largest NZBs, which are tens of MB, **guess**) and decompress `.nzb.gz` with a size cap.
- **Live updates.** `axum::response::sse::Sse` is built in. WebSocket (`ws` feature) is not needed: updates flow one way, and SSE survives reverse proxies with no `Upgrade` configuration (Prowlarr's wiki has a whole health-check page about SignalR websockets failing behind proxies, **source** `prowlarr/system.md` "Could not connect to signalR").
- **Static assets.** See A4.

Middleware: skip tower-http at MVP. What it would bring (compression, request tracing, timeouts) is either unnecessary on a LAN, done better by precompressing static assets at build time, or a few lines with `tower::ServiceBuilder` and tracing spans. Revisit if a need appears.

Alternatives and why not: actix-web (runtime mismatch, bigger); rocket/salvo/poem (small or stagnant user bases); raw hyper (rebuilds routing and multipart by hand for no gain).

### A2. Persistence

What must persist, and who owns it:

| Data | Write rate | Query needs | Owner |
| --- | --- | --- | --- |
| In-flight job state (segments done, files, repair state) | high | none | **fusenet's journal and work dir** (exists today) |
| Queue: order, priority, category, options, paused flag, source NZB path, link to search result | a few per minute | ordered list, paging | SQLite |
| History: name, status, sizes, timings, stage log, fail message, category, storage path, retry link | per job | search by name, filter by category/status, paging, counts, totals per day/week/month | SQLite |
| Stats: bytes per server per day, indexer queries/grabs/failures/response times | per minute (batched) | aggregates by period | SQLite |
| Search history, grab history, release candidates for retry | per search | by indexer, date | SQLite |
| Indexer limits counters (queries/grabs per hour/day) | per query | windowed counts | SQLite (in-memory cache) |
| Sessions | per login | by token | SQLite (survive restarts) |
| Settings | rare, human | none | `config.toml` (A3) |

Candidates (**registry**):

| Crate | Latest | Releases 12 mo | Downloads (90 d) | rdeps | Shape |
| --- | --- | --- | --- | --- | --- |
| rusqlite | 0.43.0 | 9 | 75 M | 6,637 | sync SQLite binding; `bundled` compiles SQLite into the binary |
| sqlx | 0.9.1 | 2 | 67 M | 4,556 | async, multi-database; compile-time query checks need a database or offline metadata at build |
| redb | 5.0.1 | 13 | 7.7 M | 622 | pure-Rust embedded KV, ACID, copy-on-write B-trees |
| fjall | 3.1.13 | 8 | 0.9 M | 101 | LSM KV, built for write-heavy loads |
| sled | 0.34.7 | 0 | 3.7 M | | stalled beta since 2021 releases; reject |
| rusqlite_migration | 2.9.0 | 7 | 1.5 M | | small; unnecessary (see below) |
| refinery | 0.10.0 | 3 | 4.1 M | | migrations for several drivers; unnecessary |

**Recommendation: SQLite via rusqlite with `bundled`.**

- History is a query workload (search, filter, sort, page, aggregate). SQL does that in one line each; a KV store makes every one a hand-written index (redb, fjall).
- The Prowlarr migration path reads `prowlarr.db`, which is SQLite. With rusqlite in the tree the importer costs nothing extra; with redb it needs rusqlite anyway.
- Users already know the model: SABnzbd keeps history in `history1.db` (SQLite) and NZBGet and Prowlarr also use files/SQLite. Users and dashboards sometimes read these files directly (**inferred**).
- sqlx's async API buys nothing here: SQLite is in-process and its sqlx driver runs a worker thread per connection anyway (**source**, sqlx-sqlite design). Its compile-time checking needs `DATABASE_URL` or `.sqlx` metadata at build time, and it is heavier. Reject.
- Cost: +2.08 MB binary, +1.9 MB RSS in the sample (**measured**, 10,000 inserts). Set `PRAGMA cache_size=-512` (512 KiB) to keep the page cache small; the default is 2 MiB per connection.
- `bundled` matters: it pins the SQLite version rusqlite was tested with, independent of the distro, and Docker/static builds have no system libsqlite.

Design rules:

1. **One writer.** A dedicated OS thread owns the read-write connection and receives commands over a channel (an actor). Reads use a second connection (WAL allows concurrent readers) on `spawn_blocking`. This keeps SQLite's blocking calls off the async workers and removes write contention by construction.
2. **WAL mode, `synchronous=FULL`.** Writes are rare (human-scale), so FULL's extra fsync per commit costs nothing measurable and a committed queue add survives power loss. Do not write progress to SQLite: progress lives in memory (engine `watch` channels) and durable per-job progress is the engine journal's job.
3. **Crash consistency between SQLite and the journal.** Order of operations for an add: write the NZB to `admin/nzb/<id>.nzb` (temp + fsync + rename), then commit the queue row. On start, reconcile: a queue row whose NZB file is gone is marked failed in history; a stored NZB with no row is re-added (or deleted, by policy); a work dir with a journal but no row is orphaned and offered in the UI (SABnzbd has "Queue repair" and orphaned-jobs scanning for the same reason). Engine-side resume already reconciles the work dir against the journal (`resume.rs`).
4. **Migrations.** `PRAGMA user_version` plus an ordered `&[&str]` of SQL scripts, each applied in one transaction, written by hand (about 30 lines). No migration crate. Back up the DB file (`VACUUM INTO`) before applying a migration.
5. **History retention** as SABnzbd: keep all / keep N / keep N days / delete on completion, a periodic job.

### A3. Configuration model

Today: `~/.config/fusenet/config.toml`, `deny_unknown_fields`, servers as `[[server]]`, `password` or `password_env`, a warning when the file is readable by others (**source** `crates/fusenet-cli/src/config.rs`).

Options:

| Option | For | Against |
| --- | --- | --- |
| A. `config.toml` stays the authority; the server rewrites it from UI edits | one source of truth for CLI and server; diffable, easy to back up and to template in Docker/Unraid/NixOS; matches SABnzbd's ini + db split that users already understand | concurrent hand edits while the server runs; comments lost unless the writer preserves them |
| B. All settings in SQLite; TOML only for bootstrap (listen address, data dir) | transactional, no file races; Prowlarr does this (config.xml for host/port/keys, DB for indexers, apps, clients) | the CLI's servers and the server's servers become two sources of truth; config-as-code users lose; backup means DB export |
| C. Both, with TOML overriding DB | infra-as-code plus UI | two authorities: the UI shows a value the file then overrides; confusing |

**Recommendation: A**, with these rules:

- The server is the only writer while it runs. Writes go through the same parse-and-validate path as reading (a single `Settings::parse(&str) -> Result<Settings>` used by `config check`, the CLI and the server), then `toml_edit` applies the change to the document so comments and ordering survive, then write to `config.toml.tmp`, fsync, rename. toml_edit is the `toml` project's format-preserving layer (**registry**: 0.25.21, 26 releases in 12 months, 329 M downloads in 90 days); `toml` itself already depends on parts of it.
- **Live apply.** Each settings section maps to an apply action: listen address and TLS need a restart (say so in the UI); servers, speed limit, categories, indexers, schedules apply live. Validation happens before the swap; on any error the old settings stay in force. Hand edits while the server runs are picked up by SIGHUP and by a "Reload config" button; the server refuses to overwrite a file whose mtime changed since it last read it and asks to reload first.
- **Secrets.** Every secret field takes three forms: inline (`password = "..."`), environment (`password_env = "NAME"`, exists today), and file (`password_file = "/run/secrets/x"`, for Docker secrets). The API and UI never echo a stored secret: they return `**********` as SABnzbd does (**source** `config.py` `OptionPassword.get_stars`) and a blank write keeps the old value. Keep the existing 0600 warning; the server creates the file 0600.
- **What lives where.** Settings (servers, categories, folders, post-processing defaults, schedules, indexers, RSS feeds, notifications, API keys, UI password hash) in TOML; everything with a row count that grows (queue, history, stats, sessions, limits counters, search cache) in SQLite.
- Server-only sections (`[web]`, `[[category]]`, `[[indexer]]`, ...) are optional, so the CLI reads the same file unchanged (its `deny_unknown_fields` must learn the new sections, or the CLI ignores sections it does not use; recommend the shared `Settings` type knows them all).

**Imports (migration path).**

- **SABnzbd `sabnzbd.ini`.** It is a configobj file with nested sections (`[servers]` then `[[host]]`, `[categories]` then `[[tv]]`, `[rss]`, `[sorters]`), which `rust-ini` (0.21.3, no release in 15 months) does not model. Write a small parser (sections, `[[subsections]]`, `key = value`, quoted values, lists). Passwords may be stored as `!!!encoded!!!` followed by hex (**source** `config.py` `encode_password`/`decode_password`); decode. Map: `[misc]` host/port/api_key/nzb_key/username/password (re-hash), download_dir/complete_dir, bandwidth_max, schedlines, history_retention, quota; `[servers]` host/port/ssl/username/password/connections/priority/enable/optional/required/retention/quota; `[categories]` name/dir/pp/priority/script/newzbin(aliases). Keeping the API key and NZB key on import is the feature that makes migration painless: Sonarr/Radarr keep working without touching them. Output: a dry-run report (imported, ignored with reason) before writing.
- **Prowlarr backup** (`prowlarr_backup_*.zip` with `prowlarr.db` and `config.xml`). Read the `Indexers` table (Implementation, Settings JSON with baseUrl/apiPath/apiKey/categories, Priority, Enable, Tags), `config.xml` for ApiKey/UrlBase/Port. Only Newznab-type indexers are importable (torrent and Cardigann definitions are out of scope; report them as skipped). Keeping Prowlarr's API key and the indexer ids lets Sonarr's synced indexers (`http://prowlarr:9696/{id}/api`) keep working if fusenet takes over Prowlarr's host and port: a strong migration story, but ids must be preserved, so indexer ids in fusenet are stable integers chosen by the user or importer, not positions. Unzipping needs the `zip` crate (9.9.0, 48 releases in 12 months, 120 M in 90 days: very active, high churn) or the user extracts the zip first; recommend accepting both and adding `zip` only at v1.
- **NZBHydra2** and **NZBGet** imports: later.

### A4. Web UI approach

Candidates:

| Approach | Build tooling | Runtime JS | Fit |
| --- | --- | --- | --- |
| **Server-rendered (askama) + htmx + SSE** | cargo only; htmx is one vendored file | htmx 2.0.11 (~16 KB gzipped) + own code | queue/history/settings are tables and forms; live rows via SSE fragments |
| Preact/Svelte/Solid SPA, bundle committed | Node at dev time only; CI checks the committed bundle matches the source | 10 to 40 KB + app | best for heavy client interaction (drag, multi-select, client sort of 1,000 rows) |
| SPA built at cargo build time | Node required for every build (bad for packagers and `cargo install`) | same | reject |
| Datastar | cargo only | small | 1.0.0-beta, 707 weekly npm downloads; too young |

npm evidence (**registry**, last week): htmx.org 2.0.11, 675 k/week; preact 11.2.0, 60 M/week; svelte 5.60.2, 10 M/week; solid-js 2.0.4, 13 M/week; alpinejs 3.17.6, 1.4 M/week.

Template engines (**registry**): askama 0.16.1 (9 releases in 12 months, 20 M in 90 days, compile-time and type-checked, no runtime parser); minijinja 3.1.0 (runtime templates, 24 releases); maud 0.27.0 (last release Feb 2025). rinja merged back into askama (rinja is marked deprecated).

**Recommendation: askama + htmx + SSE, no Node anywhere.**

- Every page except Search is a table or a form, which is what server rendering does best, and the HTML stays accessible by default (real `<form>`, `<table>`, `<button>`, labels).
- The SABnzbd API already exists as a JSON API for third-party UIs (nzb360, LunaSea, Glitter itself is an SPA over it), so mobile apps are covered by the compatibility layer, not by our UI.
- Live updates: one `/events` SSE stream per tab. The server coalesces engine `watch::Receiver<Progress>` changes and queue/history mutations to at most 1 Hz per client and sends named events carrying either small JSON (speed, ETA, per-job percent) applied by ~100 lines of hand JS, or HTML fragments swapped by htmx's SSE extension (one more vendored file). Prefer JSON for the hot path (progress) and fragments for structural changes (row added/removed).
- Drag-to-reorder the queue: HTML5 drag-and-drop plus keyboard "move up/down/top/bottom" buttons (needed anyway for accessibility and phones), ~80 lines.
- Search results: the server keeps the result set for a search id in memory (bounded LRU) and sorts/filters server side; the browser re-requests the table fragment. On a LAN this is fast enough; measure p95 on a 1,000-row result before committing (prototype gate below).
- Theming: CSS custom properties; light/dark from `prefers-color-scheme` plus a toggle stored in a cookie. Mobile: one responsive stylesheet, tables collapse to cards under 640 px. No CSS framework.
- Assets: `include_bytes!` for each file (expect under 15 files), gzip-precompressed copies generated by a test that fails when they are stale (no build.rs, no extra crate), `ETag` from a hash computed at build, `Cache-Control: immutable` with hashed file names. rust-embed (8.14.0, active) is the fallback if the asset count grows; include_dir (last release June 2024) is not.
- Multi-language: SABnzbd ships 19 locales (**source** `/usr/share/sabnzbdplus/locale`). Defer: English at MVP, keep user-facing strings in one module so a later gettext-style catalog is mechanical.

Prototype gate (per Exhaust the Design Space): before the UI is built out, build the Queue page twice, htmx+SSE and Preact over the JSON API, with 300 jobs and 1 Hz updates, and compare code size, CPU in the browser on a phone, and how drag reorder feels. Pick from evidence. My expectation (**guess**) is that htmx wins on size and simplicity and loses only on very large client-side sorts, which search handles server side.

### A5. Auth and security

Access levels, matching SABnzbd so its clients keep working (**source** `api.py`: modes with access level 1, usable with the NZB key, are `addfile`, `addlocalfile`, `addurl`, `version`, `auth`; everything else needs the full key):

| Credential | Grants | Accepted as |
| --- | --- | --- |
| Full API key | everything on the SABnzbd API, the Prowlarr API and the Newznab feeds | `apikey=` (query or form), `X-Api-Key` header (Prowlarr and Newznab clients send it), `ma_username`/`ma_password` (SABnzbd legacy; v1) |
| NZB key | `addfile`, `addurl`, `addlocalfile` (disable by default, see below), `version`, `auth` | `apikey=` |
| UI session | the UI's own routes | cookie |

Recommendation: one full API key shared by both API surfaces by default (one product, one key), with an option to set separate keys so an imported SABnzbd key and an imported Prowlarr key both keep working after a migration. Keys at least 32 random hex chars; constant-time comparison (`hmac`'s verify or `subtle`, both already transitive; check before adding).

UI login:

- Form login (Prowlarr removed Basic auth in v2, **source** `prowlarr/settings.md`), session token = 32 random bytes, stored hashed in SQLite, cookie `HttpOnly; SameSite=Strict; Path=<base>; Secure` when served over HTTPS or when `X-Forwarded-Proto: https` comes from a trusted proxy. Idle expiry 30 days, "log out everywhere".
- Password hash: PBKDF2-HMAC-SHA256 at 600,000 iterations (OWASP's current guidance for PBKDF2-SHA256) using `pbkdf2`/`sha2`, already workspace dependencies for RAR. argon2 (0.6.0, well maintained) is stronger against GPUs but adds a crate for one hash per login; offer it to the operator as the alternative.
- Modes: `required` (default once a password is set), `disabled for local addresses`, `external` (trust an auth header from a reverse proxy such as Authelia). The latter two only honour `X-Forwarded-For` / the auth header when the TCP peer is in `trusted_proxies` (CIDR list). Prowlarr's wiki warns that spoofed `X-Forwarded-For` defeats "local" bypass otherwise (**source**).
- First run: no password and listen on all interfaces is the common Docker default. Do what SABnzbd does with `inet_exposure`: without a password, accept UI and full-API requests only from private/loopback addresses, and show a banner until a password is set.

Other controls:

- **CSRF.** Cookie-authenticated state-changing requests must be POST/PUT/DELETE and carry either `HX-Request` (htmx sets it) or a per-session token, and must have an `Origin`/`Referer` matching the request host. API-key requests carry no cookie and are exempt. SameSite=Strict blocks the rest.
- **DNS rebinding.** `allowed_hosts` checked against the `Host` header for cookie sessions and for unauthenticated local access (SABnzbd has `host_whitelist` for this, **source** `cfg.py`; Prowlarr warns when Allowed Hosts is unset). API-key requests do not need it.
- **SSRF.** Three outbound paths take URLs: `addurl` (anyone with the NZB key), indexer base URLs and RSS feeds (full key), notification webhooks (full key). Rules: http/https only; resolve the name, then refuse loopback, link-local (169.254.0.0/16 covers cloud metadata), and multicast for every hop including redirects (max 5); for `addurl` via the NZB key also refuse RFC 1918/ULA unless the host is listed in `addurl_allowed_hosts`; connect to the IP that was checked (reqwest's `dns_resolver` hook) so a second DNS answer cannot swap it. Indexers on the LAN are fine because only the full key can configure them. `ipnet` (already widely used) is optional; the checks are a few `std::net::IpAddr` methods.
- **Untrusted payloads.** NZB size cap after decompression (gzip bomb), XML parsing with quick-xml (it does not expand external entities or DTDs, so XXE is not possible), path traversal on NZB names and on `addlocalfile` (restrict it to configured watch/import roots or disable).
- **TLS.** Recommend terminating TLS at a reverse proxy (SWAG, Nginx Proxy Manager, Caddy are standard on Unraid). Built-in HTTPS is cheap because rustls and tokio-rustls are already linked: v1, cert/key paths in config, reload on SIGHUP. No self-signed generation (SABnzbd does it; rcgen would be another crate; skip).
- **Base URL.** `url_base = "/fusenet"` nests every route; the SABnzbd API also answers at `<base>/api` and `<base>/sabnzbd/api` because clients configure a URL base field and some default to `/sabnzbd` (**inferred** from Sonarr's SABnzbd settings having "URL Base").
- **Non-root.** The binary never needs root. Docker image runs as a numeric user (`--user 99:100` on Unraid, nobody:users). systemd unit with `User=`, `ProtectSystem=strict`, `ReadWritePaths=` the data and download dirs, `NoNewPrivileges`.
- **Secrets at rest.** Config file 0600, DB 0600, never log secrets (the existing `Password` Debug redaction pattern), API responses star out passwords. Encrypting secrets at rest with a key stored next to them adds nothing; do not.

### A6. HTTP client for indexers, URL grabs, notifications

| Crate | Latest | Releases 12 mo | 90 d downloads | rdeps | Model |
| --- | --- | --- | --- | --- | --- |
| reqwest | 0.13.5 | 11 | 303 M | 34,202 | async, hyper-based, proxies, redirects policy, gzip, custom DNS resolver |
| ureq | 3.5.2 | 10 | 102 M | 5,616 | blocking, small, needs `spawn_blocking` |
| hyper-util client | 0.1.21 | 2 | 254 M | | raw: no redirects, proxies, cookies, decompression |

**Recommendation: reqwest**, `default-features = false, features = ["rustls", "gzip", "socks"]` (add `http2` only if an indexer needs it; none known). It shares hyper with axum and aws-lc-rs with fusenet's rustls (**measured**: base64 is the only duplicate crate version in the combo tree). Its per-redirect policy hook and `dns_resolver` hook are exactly what the SSRF rules need. ureq would put every indexer request on a blocking thread, and its rustls brings ring.

- **Rate limits.** Indexers publish API and grab limits (Newznab `caps` `<limits>`; Prowlarr exposes Query Limit, Grab Limit and Limits Unit Day/Hour per indexer, **source** `prowlarr/indexers.md`; NZBHydra2 tracks them too). Keep counters in SQLite with an in-memory mirror; refuse a query that would exceed the limit with a clear error (Prowlarr returns an error to the *arr app). Spacing between requests to one indexer (min interval) as a per-indexer setting. No governor crate: a deadline per indexer is a few lines.
- **Retries.** None automatic on searches: a slow or failing indexer is skipped for this search, and repeated failures put it in escalating backoff (Prowlarr's "Indexers are unavailable due to failures" health check, **source** `prowlarr/system.md`): 5 min, 15 min, 1 h, up to 24 h, reset on success or manual test. NZB downloads (grabs) retry once on connect errors.
- **Timeouts.** connect 10 s, total 30 s per indexer search (configurable), searches across indexers run concurrently and the UI streams results per indexer as they arrive.
- **Proxies.** Prowlarr offers HTTP, SOCKS4, SOCKS5 and FlareSolverr indexer proxies applied by tag (**source** `prowlarr/settings.md`). FlareSolverr exists for Cloudflare-protected torrent sites; Newznab usenet indexers are API endpoints with keys and do not sit behind JS challenges (**inferred**; no usenet indexer in Prowlarr's wiki requires it). Tier: global HTTP/SOCKS5 proxy for indexer traffic at v1, per-indexer by tag later, FlareSolverr never.
- **XML.** Newznab responses are RSS 2.0 with `newznab:attr` name/value pairs; indexers vary (missing attrs, `size` in `<enclosure>` or attr, `pubDate` formats, HTML entities, error replies as `<error code=... description=...>`). A hand-written quick-xml reader that maps to a `Release` type and records what it could not parse is more robust than serde mapping. Golden fixtures from several real indexers are the test corpus (A7). Dates: RFC 2822 parsing by hand (one format) or `jiff`/`time` if needed later.
- **Indexer definitions and licensing.** Prowlarr's Cardigann YAML definitions (most are torrent trackers) are a data corpus from GPL projects; using them would raise a licensing question. Usenet needs only the generic Newznab protocol plus per-indexer presets (name, URL, API path, categories), which are facts the user types or imports. Recommendation: no definitions corpus; a small hand-written preset list of popular Newznab indexers (URL and API path are facts, not copyrightable expression; keep it minimal).

### A7. API docs, testing, packaging, observability

**API docs.** The public APIs are SABnzbd's and Prowlarr's; their docs are the reference (sabnzbd.org/wiki/configuration/4.5/api, Prowlarr's published OpenAPI document in its repository). Publish a compatibility matrix (mode/endpoint, supported, differences). No OpenAPI generator at MVP. If fusenet ever adds a native API, utoipa (6.0.0, 2,061 rdeps) is the established choice; aide (56 rdeps) is not.

**Testing without mocks.** All are real processes or real servers over real sockets:

1. **Golden conformance for the SABnzbd API.** A capture tool (a test binary, run by hand, not in CI) starts the installed SABnzbd 4.5.4 as a plain process with a temp config on a spare port (never the systemd service, never 18081), points it at `fusenet-testserver`, drives every mode the clients use (add, queue, history, pause/resume, change_cat, delete, get_config, get_cats, version, fullstatus, server_stats, warnings), and saves the JSON and XML bodies as fixtures. The fusenet test drives the same script against `fusenet serve` and compares **shape**, not values: same keys, same JSON types (SABnzbd sends many numbers as strings; that must match), same XML element names, after normalizing volatile fields (ids, times, sizes). Fixtures are observed wire data, not code; record the SABnzbd version in each.
2. **Prowlarr API.** Prowlarr is not installed (operator approval needed). Validate fusenet's `/api/v1` responses against the shapes in Prowlarr's OpenAPI document, and against what Sonarr/Radarr read (another worker owns the client-call inventory).
3. **Real Sonarr/Radarr in CI** (needs operator sign-off: containers in CI). A test job starts Sonarr and Radarr containers, configures fusenet as their download client and as their indexer through their own APIs, triggers the client and indexer "Test" buttons, an RSS sync and a manual grab, and asserts the release lands, completes and imports. This is the only test that proves "works unchanged". Start with nightly, not per-PR.
4. **Fake Newznab indexer**: a real HTTP server in a test crate (axum, already a dependency by then) serving fixture `caps`/`search` XML and NZBs that point at posts `fusenet-testserver` serves. It also plays the misbehaving indexer: slow, 429, error XML, malformed entries, limit exceeded.
5. **NNTP**: the existing `fusenet-testserver`.
6. **UI**: drive the real server with a browser (a browser on the development machine for checks; a headless browser in CI later). The project `verify` skill grows a `serve` section.

**Packaging.**

- Single binary `fusenet` with the `serve` subcommand (no separate daemon binary).
- Static linking: aws-lc-rs and bundled SQLite are C; both build for `x86_64-unknown-linux-musl` with a musl C toolchain (cargo-zigbuild is a build tool, not a dependency). glibc dynamic builds are the fallback; distroless `cc` would then be the image.
- Docker: `gcr.io/distroless/static-debian12:nonroot` style base (CA certificates, tzdata, passwd for nonroot), not `scratch`: `rustls-platform-verifier` reads the system CA store on Linux and scratch has none (**inferred** from platform-verifier's Linux behaviour). Volumes `/config` (config.toml, fusenet.db, admin NZBs, logs) and `/downloads` (incomplete + complete). Expose one port.
- Unraid: a Community Applications XML template (Repository, WebUI `http://[IP]:[PORT:xxxx]/`, Config paths `/config` → `/mnt/user/appdata/fusenet`, `/downloads` → `/mnt/user/downloads`, ExtraParams `--user 99:100`, `UMASK` via a config key since there is no shell entrypoint). PUID/PGID environment variables (linuxserver convention) need an entrypoint that switches user; `--user` is simpler and works with distroless.
- systemd: a unit in `contrib/` with hardening as in A5, `Type=notify` only if we add sd_notify (not needed; `Type=exec`).
- Default port: SABnzbd uses 8080, Prowlarr 9696, NZBGet 6789. Pick one that collides with none (see open questions).

**Observability.**

- Logs: tracing (existing). stdout by default (journald and Docker collect it), optional rotating file, plus an in-memory ring buffer (last ~2,000 lines) for the UI's Logs page and SABnzbd's `mode=showlog`/`warnings` (warnings is a separate bounded list, as SABnzbd's). Redact API keys from logged URLs (`apikey=` is in every Newznab URL).
- Metrics: `/metrics` in Prometheus text format written by hand (counters and gauges: bytes per server, speed, queue size, jobs completed/failed, indexer queries/grabs/failures/latency). The format is a few lines per metric; no crate. Tier v1. Today users scrape SABnzbd through exporters that call its API, which will also work.
- Health: `/health` (process up, DB writable, disk free above threshold) for Docker healthchecks.

---

## Part B: product features

Tiers: **MVP** (first release that replaces SABnzbd + Prowlarr for an *arr stack), **v1** (feature parity a typical user expects), **later**, **never**. Reliance: H (most users, or *arr integration depends on it), M (many power users), L (few). "Combo" notes where one server changes the feature.

The tiering principle (Experience First): MVP is the *arr loop done well (Sonarr/Radarr search through fusenet, grab, download, history, import) plus a pleasant UI for the same loop by hand. Fewer settings than SABnzbd, chosen defaults that are right.

### B1. Downloader (SABnzbd)

| Feature | What it is | Reliance | Tier | Notes, combo effects |
| --- | --- | --- | --- | --- |
| Add NZB: upload, URL, watched folder, local path | `addfile`, `addurl`, `addlocalfile`, dirscan | H (upload, URL via *arr), M (watched folder) | MVP upload+URL, v1 watched folder, v1 local path (restricted) | URL grabs from our own indexers skip the HTTP round trip when the release came from our search (we have the NZB URL and the indexer's key) |
| Queue: list, reorder, move top/bottom, delete (with or without files), rename, change category/priority/pp/script | core | H | MVP | the engine runs one job at a time (**source** `engine.rs`): the server owns order and feeds it; see Hard problem 1 |
| Priorities: Force, High, Normal, Low, Paused (-100..2 in API) | ordering | H (*arr sends priority) | MVP | |
| Global pause/resume, pause for N minutes, pause one job | core | H | MVP | needs engine pause of the running job (exists per job) and "don't start next" |
| Speed limit (absolute or % of max), live change | core | H | MVP | engine rate limit is config-time today; needs a live setter |
| Schedules (speed, pause/resume, server enable/disable, pause post-proc, RSS scan, quotas, ...) | SABnzbd has 26 actions (**source** `scheduler.py`) | M | v1 with pause/resume/speedlimit/server on-off; later the rest | |
| Categories: folder, pp, priority, script, aliases | sorting of output by app | H (*arr requires `cat`) | MVP | combo: *no mapping* between search app and downloader; the category is still needed because Sonarr filters its queue and history by category |
| Post-processing options per job (download / +repair / +unpack / +delete) | `pp` 0..3 | H | MVP | maps directly to fusenet's `PostProcess` enum (**source** `options.rs`) |
| Direct unpack | unpack while downloading | M | MVP (engine has it) | |
| Passwords: from name `{{pw}}`, NZB meta, password file, pause on encrypted | | M | MVP name+meta (engine), v1 password list file | |
| Pre-check / fail hopeless jobs / abort if unrepairable | | M | MVP (engine "hope") | |
| Duplicate detection (exact, smart series dupes), action pause/fail/tag | `no_dupes`, `no_smart_dupes` | M (manual users), harmful with *arr if misconfigured | v1 exact-NZB dupes only, off for API adds by default | combo: search knows what was grabbed; can mark results "already in history" in the search UI (better than blocking) |
| Retry failed job; retry all | `retry` | M | MVP | combo: **new** "retry with next-best release" (B3) |
| History: list, search, filter by category/status, delete, mark failed, stage log, fail message, storage path | `history` | H (*arr polls it) | MVP | combo: link to the search result and indexer it came from |
| History retention | | M | MVP (keep all / N / days) | |
| Servers: multiple, priority tiers, connections, TLS, optional/required, retention, enable/disable, test, per-server stats | | H | MVP (engine has priorities), v1 retention/optional | |
| Server quotas / block accounts, expiry date warning | `quota`, `expire_date` | M | v1 | |
| Global download quota (per day/week/month) | | L | later | |
| Disk space checks: min free, pause when low, auto-resume | | H | MVP (engine has `space.rs`) | |
| Warnings list and clear | `warnings` | M | MVP | |
| Scripts: post-processing script per category/job, pre-queue script, end-of-queue action | | M (power users, notifications, custom imports) | v1 post script with SABnzbd's env var contract, later pre-queue | needs a careful contract; scripts run as the service user with a timeout |
| Notifications: email, Apprise, Pushover, Pushbullet, Prowl, script, desktop | 9 backends in SABnzbd (**source** `cfg.py` sections) | M | v1: webhook (JSON POST), Apprise URL (if an Apprise endpoint exists), Pushover; later others | combo: one notification config for grabs and downloads |
| RSS feeds with filters (accept/reject/require, size, category) | built-in RSS downloader | L-M (most use *arrs) | later | combo: fusenet already queries indexers; "saved searches" may replace RSS filters |
| Sorting (rename into TV/movie folder structures) | sorters | L for *arr users (they sort themselves), M for manual | later | |
| Deobfuscation, cleanup lists, unwanted extensions | | M | MVP deobfuscate (engine renames by PAR2 hash), v1 unwanted extensions | |
| Propagation delay, ignore samples, replace spaces/dots | | L | later | |
| Config backup/restore | | M | v1 (tar of config.toml + db snapshot via `VACUUM INTO`) | |
| Multi-language UI | 19 locales | M outside English | later | |
| Speed graph, server stats (day/week/month/total per server) | `server_stats` | M | MVP totals (API needs them), v1 graph | |
| API for third-party apps (Sonarr, Radarr, Lidarr, Readarr, nzb360, LunaSea, Home Assistant, dashboards) | 76 modes in `_api_table` (**source** `api.py`) | H | MVP for the subset clients call (owned by the API-compat worker), v1 the rest that makes sense | |
| HTTPS built in, login, API keys | | H | MVP keys+login, v1 HTTPS | |
| Bandwidth test, wizard, system tray, Bonjour, version check | | L | wizard later (first-run is a small form: server + password), version check never (packagers update) | |

### B2. Indexer manager (Prowlarr) and NZBHydra2 additions

| Feature | What it is | Reliance | Tier | Notes, combo effects |
| --- | --- | --- | --- | --- |
| Add/edit/test generic Newznab indexer (URL, API path, API key, categories, extra params) | core | H | MVP | presets for popular indexers v1 |
| Capabilities discovery (`t=caps`): search types, categories, limits | | H | MVP | cache per indexer, refresh daily and on edit |
| Per-indexer priority, enable for RSS/auto search/interactive search | Sync profiles | H | MVP enable flags + priority | |
| Query and grab limits per day/hour | Prowlarr, Hydra | M (paid tiers have limits; exceeding gets the account banned on some) | MVP counting + refusal | |
| Failure backoff, health checks per indexer, test button | | H | MVP | |
| Per-indexer Newznab feed for *arr apps (`/{id}/api`) | the main way Sonarr talks to Prowlarr | H | MVP | combo: the same feed now hands out NZB links that point at fusenet, so a grab from Sonarr can be recognised as one of ours |
| Aggregate feed over all indexers | Hydra has it; Prowlarr refuses (failure in one indexer, limits, per-indexer stats in *arr) | M (Hydra users) | later | |
| Search UI: query, type (basic/TV/movie/audio/book with IDs), indexer and category filters, sort, filter, column choice | | H for manual users | MVP basic+TV+movie, v1 rest | |
| One-click grab and bulk grab | send to download client | H | MVP | combo: **no download-client config**, grab is an in-process call; result row shows live state (queued, downloading 43%, done, failed) |
| Category mapping between indexer categories and download categories | Prowlarr download client "Category" | | **never** | combo removes it: a grab picks a fusenet category from the Newznab category by a fixed default table the user can edit |
| Download client settings (host, port, key, category per client) | Prowlarr | | **never** | combo removes it |
| App sync: push indexers into Sonarr/Radarr/Lidarr/Readarr (Add/Remove, Full Sync), sync profiles, categories per app | Prowlarr's main draw | H for Prowlarr users | v1 | combo creates **"Connect app"**: one step adds fusenet as the app's indexers *and* as its download client (Prowlarr never syncs download clients, **source** `prowlarr/settings.md`) |
| App sync for our own downloader | | | **never** | nothing to sync |
| Tags (link indexers to apps, proxies, clients) | | M | later | fewer things to tag in the combo |
| History (queries, grabs, RSS, failures per indexer) | | M | MVP grabs + failures, v1 queries | |
| Stats (queries, grabs, failures, average response time per indexer, per user agent) | Prowlarr, Hydra "download shares" | M | v1 | |
| Indexer proxies (HTTP/SOCKS/FlareSolverr) | | L for usenet | v1 global proxy, never FlareSolverr | |
| VIP expiry reminders | | L | later | |
| Notifications (grab, health issue/restored, update) | | M | v1 (shared with downloader notifications) | |
| Backups, updates, system status, logs, events, tasks | | M | MVP status+logs, v1 backups and a tasks list, never self-update | |
| Torrent indexers, Cardigann definitions, seed settings | | | **never** (usenet product; licensing of definitions) | |
| Dedup across indexers (same release from several indexers grouped, best one chosen by priority/age/size) | Hydra ("results uniqueness") | M | v1 | combo: dedup also against history ("already downloaded") |
| Query generation / ID conversion (TVDB↔TMDB↔IMDB, title fallback when an indexer lacks ID search) | Hydra | M | later (needs metadata sources, licences, keys) | |
| Word/regex filters, minimum size, max age | Hydra | M | v1 | |
| Multi-user with roles | Hydra | L | never (single operator) | |
| NZB access by redirect vs proxy | Prowlarr requires redirect for usenet; Hydra can proxy to hide keys | M | MVP proxy (fusenet fetches the NZB itself, keys never leave) | combo: proxy is natural; the *arr gets a fusenet URL |

### B3. Features the combination creates

| Feature | Tier | Notes |
| --- | --- | --- |
| Search result → queue item → history linkage | MVP | each queue/history row stores (indexer id, guid, title, size, posted date); each search result shows its download state |
| Grab state in search results ("in queue", "downloaded on ...", "failed") | MVP | |
| Auto-retry with the next-best release | v1 | only for grabs that started in fusenet's own UI or saved searches. When Sonarr/Radarr drove the grab, their failed-download handling already blocklists and searches again; fusenet retrying too would cause double grabs. So: mark failed in history (they read it) and do not retry on their behalf. Needs the candidate list persisted with the grab, ranked by the same rules as dedup |
| "Connect Sonarr/Radarr" one step (indexers + download client) | v1 | |
| Unified stats: indexer → grab → success rate per indexer (which indexer's NZBs complete) | v1 | Hydra cannot know completion reliably; fusenet can |
| One notification config, one auth, one backup, one port | MVP | |
| Prefer indexers whose posts complete on *your* servers (learned) | later | interesting, unproven |

### B4. Information architecture

Pages (left nav on desktop, bottom bar on phones):

1. **Queue** (home). Top: global speed, ETA, free space, pause/resume, speed limit control, an add box (paste URL or drop NZB, category picker). Rows: name, category, priority, progress, size left, ETA, state (downloading, repairing, unpacking with stage %), actions. Expand row: files, servers, stage log. Bulk select.
2. **History.** Search box, filters (category, status, date), rows with outcome, size, time, path, source (indexer and release, or "upload"), actions: retry, retry with another release (v1), delete, open fail details.
3. **Search.** Query bar with type selector (basic/TV/movie), indexer and category chips, results table streaming in per indexer, grouped duplicates (v1), sort/filter, per-row grab with category, bulk grab, per-row state.
4. **Indexers.** List with health, limits used today, average response; add/edit/test.
5. **Settings.** Servers, Categories, Downloads (folders, post-processing defaults, disk space), Schedules (v1), Notifications (v1), Apps (v1 connect), Security (password, API keys, NZB key, allowed hosts, trusted proxies), Import (SABnzbd ini, Prowlarr backup), Advanced.
6. **System.** Status and health checks, Logs (live), Warnings, Stats (v1), Backup (v1), About.

Primary flows:

```mermaid
flowchart LR
  A[Search page] -->|grab| Q[Queue row]
  U[Drop or paste NZB] --> Q
  S[Sonarr / Radarr via SAB API] --> Q
  Q -->|done| H[History row, linked to release]
  Q -->|failed| F[History: failed]
  F -->|v1, own grabs only| R[Next-best release from saved candidates] --> Q
  S2[Sonarr / Radarr via Newznab feed] -->|search| I[Indexers] --> S2
```

First run: listen locally, ask for a UI password and one news server (test it), offer imports; then land on an empty Queue with the add box focused.

### B5. Name and CLI shape

Keep one binary, `fusenet`, and add subcommands; keep the existing ones unchanged.

```
fusenet serve [--config PATH] [--data-dir PATH] [--listen ADDR:PORT] [--url-base /PATH]
fusenet import sabnzbd PATH/sabnzbd.ini [--dry-run]
fusenet import prowlarr PATH/backup.zip|DIR [--dry-run]
fusenet auth set-password            # reads from stdin/tty, writes the hash into config
fusenet auth rotate-key [--nzb]
fusenet download | inspect | config check   # unchanged
```

`--data-dir` (default `$XDG_STATE_HOME/fusenet`, `/config` in Docker) holds `fusenet.db`, admin NZBs, logs. The config file default stays where it is; in Docker `/config/config.toml`. Every flag also has an environment variable (`FUSENET_LISTEN`, ...) for containers.

---

## Hard problems in this area, ranked

1. **The engine is a single-job batch engine; the server needs a live queue.** `Engine` runs one job at a time and queues the rest internally, with rate limit and servers fixed at construction (**source** `engine.rs` doc comment and `Inner`). A server needs reorder, priorities, Force, global pause without cancelling, live speed limit, server enable/disable, and queue persistence across restarts. Two queues (engine's and server's) would fight. *Resolution:* the server owns the queue (SQLite rows) and submits only the job it wants running next; the engine's internal queue stays unused by the server. Add to the engine: `set_rate_limit(Option<ByteRate>)` live, `set_server_enabled(ServerId, bool)` (or rebuild servers between jobs), and a way to pause the running job's network without stopping post-processing. Force priority = pause the running job and start the forced one (or allow two concurrent jobs later). This is an engine change and must be planned with the engine owner.
2. **One port, three API dialects, flexible parameter locations.** `/api?mode=` (SABnzbd, query/form/multipart, JSON/XML/text output, its own error shape), `/api/v1/*` (Prowlarr JSON) and `/{id}/api?t=` (Newznab XML). *Resolution:* route by path first (`/api/v1/*` → Prowlarr; `/{id}/api` and `/api/v1/indexer/{id}/newznab` → Newznab; `/api` and `/sabnzbd/api` → SABnzbd, with `t=` on bare `/api` reserved for a later aggregate feed); one `SabParams` extractor at the boundary; typed responses rendered by format; auth resolved by one middleware into an `Access` enum (Full, NzbOnly, Session, None) that handlers require by type.
3. **Config authority with live apply and hand edits.** *Resolution:* A3: TOML is the authority, a single `Settings` parser shared with the CLI, toml_edit writes with atomic rename, validate-then-swap, mtime guard, SIGHUP reload, per-section apply actions with "restart required" only for listen/TLS.
4. **Outbound trust: SSRF, NZB bombs, hostile XML, key leakage in logs.** *Resolution:* A5's URL policy enforced in one reqwest client builder (resolver + redirect hooks) used for every outbound request, size caps on every body, quick-xml reader, API-key redaction in the tracing layer. Test each rule with the fake indexer and a real local listener.
5. **Linking search, queue and history, and retrying with the next-best release without fighting the *arrs.** *Resolution:* persist the grab's candidate set and origin (`ui`, `saved-search`, `sab-api`, `newznab-grab`) on the queue row; auto-retry only for `ui`/`saved-search`; for *arr-originated grabs, report failure faithfully in history so their failed-download handling acts.
6. **Live UI without an SPA and without per-client cost.** *Resolution:* one coalescing broadcaster task reading engine `watch` channels and DB change events, producing at most one snapshot per second, fanned out over a `tokio::sync::broadcast` to SSE clients; slow clients skip to the latest snapshot. Prototype gate in A4 decides htmx vs Preact on evidence.
7. **Crash consistency across SQLite, the admin NZB store and the engine journal.** *Resolution:* write order (NZB file, then row), idempotent startup reconciliation (A2 rule 3), every startup step safe to rerun.
8. **Lean budget.** The web stack adds ~5 MB binary and ~4 MB RSS (**measured**). Risks are per-request: whole NZBs and search result sets in memory. *Resolution:* stream uploads to disk, bound the search cache (LRU by bytes), small SQLite page cache, idle RSS test in CI (start server, add nothing, assert RSS under a threshold).
9. **Proving compatibility without the real apps installed here.** *Resolution:* golden shapes from the real SABnzbd 4.5.4 on this machine, Prowlarr's OpenAPI document for shapes, real Sonarr/Radarr containers in nightly CI once approved.
10. **Static packaging with two C libraries (aws-lc, SQLite) and a CA store.** *Resolution:* musl builds via a zig or musl toolchain in CI, distroless static base image with CA certificates, a smoke test that the container performs a TLS NNTP connect and an HTTPS indexer call.

## Principles applied

- Laziness Protocol: no tower-http, no migration crate, no governor, no metrics crate, no OpenAPI generator, PBKDF2 reused instead of adding argon2, `include_bytes!` instead of rust-embed; one `Settings` parser for CLI and server.
- Experience First: MVP tier is the *arr loop plus one-click grab with live state; the combination's wins (no category mapping, no download-client config, "Connect app") are surfaced as features; FlareSolverr, multi-user, torrents cut.
- Boundary Discipline: the `SabParams` extractor, the `Access` enum, the Newznab reader and the URL policy each sit at one boundary; handlers and queue logic take typed values.

## Open questions for the operator

1. **Approve the new crates?** axum, serde_json, rusqlite (`bundled`), reqwest (`rustls`, `gzip`, `socks`), askama, toml_edit; later zip. Recommended: yes, all; ~+5 MB binary, ~+4 MB RSS, ~+100 to 140 crates (measured).
2. **Config authority: TOML file (A) or database (B)?** Recommended: A, the TOML file, edited by the server with comments preserved.
3. **UI tech: htmx server-rendered, or a Preact SPA?** Recommended: htmx + askama, decided finally by the Queue-page prototype gate.
4. **Password hash: PBKDF2 (no new crate) or argon2 (new crate, stronger)?** Recommended: PBKDF2-SHA256 at 600,000 iterations.
5. **Run real Sonarr/Radarr containers in CI?** Recommended: yes, nightly, pinned versions.
6. **Default port?** Recommended: 7272 (not used by SABnzbd 8080, NZBGet 6789, Prowlarr 9696, Sonarr 8989, Radarr 7878, Lidarr 8686, Readarr 8787; **guess** that it is otherwise free of common homelab services, verify before release).
7. **Built-in HTTPS at v1, or reverse proxy only?** Recommended: built-in at v1 (rustls is already linked), reverse proxy documented as the default.
8. **Auto-retry with next-best release only for fusenet-originated grabs?** Recommended: yes; never for *arr-originated grabs.
9. **Ship indexer presets (name, URL, API path) for popular Newznab indexers?** Recommended: a short hand-written list, no definitions corpus from GPL projects.
10. **Engine changes (live rate limit, server toggle, pause network only, server-owned queue).** Recommended: plan them as the first engine work item; the web server cannot reach MVP without them.
