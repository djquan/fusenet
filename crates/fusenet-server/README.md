# fusenet-server

`fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs. The build plan is [`docs/web-server/plan.md`](../../docs/web-server/plan.md). This crate is being built milestone by milestone, so this file lists only what exists:

- M2: the skeleton.
- M3: the first usable slice.
- M4: the live queue.
- M5, the add side: a category's `pp` and `priority`, [`no_dupes`](#duplicates), a job's list of passwords and [the watched folder](#the-watched-folder).
- M5, the run side: [what a finished job leaves](#the-server-step-and-the-numbers-m5).
- M6: [the indexer client](#the-indexer-client), the per-indexer Newznab feeds and the download proxy.
- M7: [the aggregate feed and the search](#the-aggregate-feed-and-the-search): one Newznab feed over every indexer, `/api/v1/search`, and the grab of a release as a job.
- M9, [the queue and job edits](#the-queue-and-job-edits-m9) of SABnzbd's Tier 2: `rename`, `sort`, `purge`, `change_complete_action`, `switch`, `change_cat`, `change_opts` and `change_script`.
- M9, the reads and the history side: [`get_files`, `get_scripts`, `translate`, `warnings`, `retry`, `retry_all` and `mark_as_completed`](#the-reads-and-the-history-side-m9).

The [server](#the-server) runs, with auth, a first run and `/setup`, [adds jobs](#the-add-path) by upload and by link, runs them through [the dispatcher](#the-dispatcher), which suspends the job that holds the engine when its user pauses it or a higher priority waits, and answers the SABnzbd API of Sonarr, Radarr, Lidarr, Prowlarr and NZBHydra2: the lists of [`queue` and `history`](#the-queue-and-the-history) and the actions that pause, resume, delete and prioritise. [The HTTP layer](#the-http-layer), [the job model](#the-job-model), [the store](#store) and [the outbound client](#the-outbound-client) are below it.

## The server

`fusenet_server::run(ServeOptions)` is `fusenet serve`. The startup order is the plan's:

```mermaid
flowchart TB
  p["config path rule"] --> l["lock the data dir"]
  l --> c["open the config, or make it with its keys"]
  c --> s["open the store, sweep nzb/tmp"]
  s --> b["bind the listener"]
  b --> m["begin the run: boot_id, clean_exit 0, the power-loss marker"]
  m --> live["live settings, engine if a server is enabled"]
  live --> w["config writer thread"]
  w --> seed["seed tv, movies, music once"]
  seed --> d["dispatcher: power-loss rule, NZBs lost, then the queue"]
  d --> t["setup token while no password is set"]
  t --> serve["accept loop, router, handlers"]
  serve -->|"SIGTERM, SIGINT"| stop["stop listening, stop dispatching, engine.shutdown 8 s, followers finish 5 s, clean_exit 1, store"]
  serve -->|"SIGHUP, POST /native/v1/reload"| reload["reread the config"]
```

| Module | Owns |
| --- | --- |
| `serve.rs` | `run`, `ServeOptions`, `ServeError`, the signals, the stop |
| `settings.rs` | `Live`: the snapshot every request reads (keys, password hash, `Host` list), the engine slot (`EngineSlot`, a `watch` that holds the one `Engine` once an enabled server exists, and tells the dispatcher when its servers change), live apply of a changed file (the servers and `rate_limit` reach the engine), the default categories |
| `config_writer.rs` | `ConfigWriter`: one thread that owns the `ConfigFile`. Every edit, reload and secret store runs on it, one at a time, and is applied to `Live` before the caller hears of it. A key or password change ends every session |
| `app.rs` | `AppState`: what a handler reaches (settings, store, writer, the dispatcher, the add path, hasher, the login limits). It makes the add path's `Wake` from the dispatcher, so an add or a fetched NZB wakes the queue |
| `dispatch.rs`, `follow.rs`, `post.rs`, `live.rs` | The dispatcher, the follower of each job the engine runs, the server step after the engine, and the live snapshot. [The dispatcher](#the-dispatcher) below |
| `watch.rs` | The watched folder: `Watcher`, the task that polls `[downloads] watch_dir`, and the `Tracker` that says which files have been quiet for two polls. [The add path](#the-add-path) below |
| `redact.rs`, `logging.rs` | The secret-value set and the name rules (`apikey=`, `password=`, ...) that every log line passes through; the log on stderr and in `logs/fusenet.log`; `Logs::announce`, the one way to print a line unredacted (the setup token) |
| `http/auth/` | `Keys` and their levels, the `Host` list (`host.rs`), the client behind a proxy and whether it is local (`proxy.rs`), PBKDF2 hashing behind a semaphore of 1 (`password.rs`), the session cookie (`session.rs`), the login and failure limits (`throttle.rs`) |
| `http/ctx.rs`, `handlers.rs`, `setup.rs`, `login.rs`, `native.rs`, `pages.rs`, `reply.rs`, `logged.rs` | A request as a handler sees it (who it is, whether its `Host` is checked, its form body, the same-origin check), the answer of each route of the table, the pages (askama templates in `templates/`), the request log |
| `admin.rs`, `reload.rs` | `fusenet auth set-password` and `rotate-key`, and the blocking request that tells a running server to reload. It goes to the address the server recorded in `fusenet.lock` while its pid is alive, else to the file's `listen` |
| `crash.rs` | `crash_point!`, from the `crash-points` feature |

Decisions the plan left open:

- **Live apply.** `[web]` keys, `password_hash`, `auth`, `allowed_hosts`, `trusted_proxies`, `local_networks` and `auth_header` apply at once, because each request reads the `Live` snapshot (an `RwLock<Arc<Snapshot>>`). `listen`, `url_base` and `data_dir` apply after a restart, as HP15 says, so the router keeps the `url_base` it was built with. The first enabled `[[server]]` builds the engine into the slot. After that, `rate_limit` reaches the engine at once (`Engine::set_rate_limit`, which the running job follows within two seconds), and a change to the enabled servers, their logins included, goes to `Engine::set_servers`, which the next job takes while the running one keeps its list. A queue held for the servers is probed at once with the new list (`EngineSlot::servers_changed`), not at its next probe. `work_dir` is the one setting the engine fixes at `new`: a file that names another directory is saved and `Live::restart_pending` is true (`/native/v1/status` shows it) until the file names the directory the engine works in. Servers the engine refuses (none enabled, a CA file it cannot read) are saved too, with the old list in force, the reason in `engine.error` of the status, and `restart_pending` true until the file is right.
- **No password, `auth = external`.** A request through a trusted proxy that names a user in `auth_header` reaches the UI with no password set. Every other request goes to `/setup`.
- **Setup.** The news server is optional on the page (an empty host saves none). A config file that cannot be replaced still takes the password, in `secrets.toml`; the server and folders are then not saved, and a log line and a `warning` row say so.
- **A Host with a dot.** The machine's name is the kernel's hostname (`/proc/sys/kernel/hostname`) and `$HOSTNAME`. A fully qualified name the kernel does not know goes in `allowed_hosts`.
- **Cross-site posts.** `/login`, `/logout`, `/setup` and a session's `POST /native/v1/*` need an `Origin` (or `Referer`) that names the host. A request with neither passes: it is not a browser's cross-site post. A call by key is exempt.
- **Passwords** need 8 characters, here and in `fusenet auth set-password`.
- **`--listen`** overrides `[web] listen` for one run, and a first run writes it into the file it makes. It is held to the file's rule (`fusenet_config::parse_listen`): an address with a port, and a port that is not 0, since the system would give another at every start and nothing could say where the server is. The server writes the address it bound on the second line of `<data_dir>/fusenet.lock`, after its pid, so `fusenet auth` finds a server that was started with the flag.

### Handing the SABnzbd API over

`http/handlers.rs` sends rows 1 and 4 (`Route::Sab`, `Route::SabNoMode`) to `sab::plan(params, presented, app, facts)`. A plan is either the answer, when the settings alone make it (a refusal, an error, `version`, `auth`, `get_config`, `get_cats`), or a `Need`: `FullStatus`, `Queue`, `History`, `AddFile`, `AddUrl`, `Files` or `Warnings`. `http/api.rs` runs a `Need`: it reads the store, does the add, or asks the dispatcher to change the queue (`Need::Act`), and calls the pure function of that mode. It holds a `Call` (the app, the settings snapshot and the staged files), not the request, because the request's body cannot be shared between threads across an await. The `Facts` come from one `Snapshot`, so a reload in the middle of a request cannot mix two files:

| `Facts` field | Comes from |
| --- | --- |
| `settings` | `Snapshot::settings` |
| `api_key`, `nzb_key` | `Keys::api_key()` and `Keys::nzb_key()`, the keys as the settings resolve them (a key can live in an environment variable or a file) |
| `work_dir`, `complete_dir` | `Snapshot::dirs`, absolute: `ConfigFile::work_dir()` (`~` expanded, the engine's default when the file has none, relative to the working directory) and `[downloads] complete_dir` (relative to the file), each falling back to the setup page's default under the data directory |
| `data_dir`, `config_file` | `Startup` |
| `status` | `http::measure::status`: the process's uptime from `Startup::started`, its pid, `paused` (the user's pause, from `Store::pause_state`) and `pause_left` (a timed pause's time left), `statvfs` of both folders on a blocking thread (the nearest folder above one that does not exist yet), and the newest 20 `warning` rows of the store (`Store::recent_warnings`), oldest first, each as `WARNING` with its `kind` as the origin |

`queue` and `history` read the speed, the stage and the bytes of the running job from the dispatcher's `Board` (`LiveProgress`). Only `fullstatus` and `queue` measure `status`, from a caller the key check lets in, so a poll of `version`, a `history` read and a flood of refused keys cost no disk read. A timed pause that has run out is not reported as a pause, whether or not the dispatcher has taken it off yet. A 403 is written down as a `warning` row, at most one a minute from an address (`AppState::refused`).

Row 4, an `/api` request with parameters and no `mode` and no `t`, is `Route::SabNoMode`, so the key check applies to it: SABnzbd 4.5.4 gives a missing mode the level of a mode it does not know, the full key. A caller with no key gets `403 API Key Required`, a wrong key or the NZB or feed key `403 API Key Incorrect`, and the full key `{"status":false,"error":"not implemented"}`. The router answers only `GET /ping` itself.

## The HTTP layer

| Item | Role |
| --- | --- |
| `http::accept::serve(acceptor, service, limits, exempt, shutdown)` | The accept loop of HP8. Closes a connection that idles 60 s, takes 10 s over a request head, or is the 33rd from its address; at 256 connections it closes the idlest one with no request in flight from the busiest address. Stops listening when `shutdown` resolves, and lets requests in flight finish |
| `Acceptor`, `Serve` | The loop is generic over where connections come from (a `TcpListener`, or a test's wrapper) and over what answers them. `Serve::serve` gets the peer's address, which no header can carry |
| `http::router::Router::new(config, credentials, handlers)` | The dispatch table over `Serve`. `RouterConfig` holds the `fusenet_config::UrlBase`, the directory file parts stream to, and `BodyLimits` |
| `Handlers::handle(route, routed)` | The one entry point behind the router. A `Route` is a row of the table (`Sab`, `Aggregate`, `Download(IndexerId)`, `ProwlarrV1`, `Ui`, ...); a `Routed` holds the peer, the request head, the merged `Params`, what the caller `Presented`, the staged `files` and the unread `body`. `Unimplemented` answers every route with a 404, until the real handlers replace it |
| `Credentials::level(key, source)` | The router's only question to auth: is this key valid where it was shown, and at what `KeyLevel` (`Full`, `Nzb`, `Feed`) |
| `fusenet_config::UrlBase` | Validates `url_base`. Its reserved names are `RESERVED_URL_BASES`, and a test holds that list to the first segments of the router's table |
| `http::body::ApiReader`, `StagedFile` | The body rule. A file part streams to a file of mode 0600 in the upload directory, synced, and is removed when its `StagedFile` drops unless a handler calls `keep` |

The router answers one thing itself, `GET /ping`. Everything else goes to `Handlers::handle`, row 4 (`Route::SabNoMode`) included.

## Limits the loop and the rule enforce

| Limit | Value |
| --- | --- |
| Header timeout, idle timeout | 10 s from a head's first byte, 60 s from the last answer. No clock while a request is in flight |
| Connections | 32 per source address (not for a trusted proxy), 256 in all, a request head of at most 64 KiB |
| Before a key that may upload | 64 KiB of body in all, framing included; no file part; 4 such bodies at once, a fifth waits 2 s and gets 503; a body that sends nothing for 10 s gets 408 |
| After it | 64 KiB per non-file field, 1 MiB of non-file fields in all, 100 MiB of file parts |
| Urlencoded body | 64 KiB, refused from its `Content-Length` before any of it is read |

Every refusal is a status, never a silent close: 403 for a file part with no valid key (`API Key Required` or `API Key Incorrect`, as SABnzbd words them), 413, 408, 503, 400.

## Tests

`cargo test -p fusenet-server` runs everything. The tests use real sockets and no mocks; some need Linux loopback's whole `127.0.0.0/8`, and `a_poll_gets_through_a_flood_of_idle_sockets` needs `ulimit -n` of at least 8,512.

- `tests/accept.rs` drives the accept loop with a test service: the two clocks, the per-address cap and the exemption, who is evicted at the total cap, a head over the limit, a failing accept, a stop, and HP8's flood of 2,000 idle sockets with a poll behind them.
- `tests/routes.rs` pins every row of the table and the order they match in, with no base, with a base, and with a base a proxy strips. It routes the 150 recorded SABnzbd requests and the 19 entries of the client request corpus (`tests/client-requests/`, each with a citation from the client's source).
- `tests/body.rs` pushes 50 MiB bodies of every shape through the rule and checks the answer, the bytes the server read from the socket (under 128 KiB when it refuses), and that no staged file is left. It also covers where a key has to be, the four slots, and the stall clock.
- `tests/memory.rs` reads the peak resident set: a 50 MiB file part streams in a few MiB, an endless part header is not held, and with the pre-key cap off it is.
- `tests/sab_conformance.rs` replays the 28 recorded requests whose mode is built (`version`, `auth`, `get_config`, `get_cats`, `fullstatus`, `status`, and every `err_*`) through `sab::answer`: 16 match their recording, and 12 deviate, each listed with its reason in `tests/sab-deviations.toml`. A deviation with no reason, or one that no longer deviates, fails the suite. `tests/support/replay.rs` holds the picking and the judging, and `fusenet-cli/tests/sab_conformance.rs` runs the same 28 against a real `fusenet serve` over HTTP, with the same file: the same 16 match and the same 12 deviate. That includes `version_sabnzbd_prefix` (the router answers `/sabnzbd/api` where 4.5.4 404s) and `err_hostname_check` (a request with a key is not checked for its `Host`), which are deliberate differences of the router and the auth layer, so they stay.
- `tests/sab_conformance_m3.rs` replays the recorded requests that add a job or list the queue or the history (`addfile_*`, `addurl_*`, `queue*`, `history*`, but not their actions) through `sab::plan` and what the handler runs for it: the real adder over a real store, filled with a scenario of every kind of slot, and the same store reads. 49 match and 5 deviate, each with its reason in `tests/sab-deviations.toml`: four XML answers (M11) and the int `priority` of a Grabbing slot. The comparator reads types, so a second test, `the_duplicate_fixtures_get_their_recorded_answers_under_each_policy_through_the_mapping`, replays the nine recordings of HP14 (`addfile_dup_*`, `queue_dups`, `history_dups`, `history_dups_after`, `DUPLICATE_FIXTURES` in `tests/support/replay.rs`) in the order SABnzbd made them, with the policy set in the settings where the recording used `set_config` (M11), and holds each answer to the recorded shape exactly and to the values that are the recording's point (`replay::pinned`): whether the add was taken, each slot's status and labels, the message of the failed duplicate. `fusenet-cli/tests/sab_conformance.rs` does the same against the binary. The Tier 1 actions need a dispatcher, so `fusenet-cli/tests/sab_conformance.rs` replays them (23 requests, `REPLAYED_ACTIONS` in `tests/support/replay.rs`): 20 match, and the three that delete with `all`, `failed` or `completed` deviate because they answer not implemented.
- `tests/add_names.rs`, `tests/add_intake.rs` and `tests/add_choice.rs` hold the rules of `src/add/` as functions: `scan_password` against every notation and name, the folder name (a 300-byte name, `___`, a password that must not reach it), the blanking of a link's keys (also when a name is percent-encoded, and the password of a user name), gzip under the cap (a bomb, several members, a cut file, a file at the cap and one byte over), and the category, priority and `pp` of every value a client can send. `tests/adder.rs` runs the adder and the grabber on a real store, real settings and real listeners: a row's every field, numbering and a race of 16 adds, the retries, `Retry-After`, a refused address with the listener never connected to, `resume_grabs`, and a job deleted while its link is fetched.
- `tests/dupes.rs` holds `no_dupes` in the writer's add transaction against a real store: every policy against a duplicate of a completed job and of a job in each stage of the queue (a grabbing one, a held one, one in its server step), a Force job, the name in ASCII case and the content by its hash, a failed or deleted job that is no duplicate and an archived one that is, an alternative that is not compared with, the label that survives the moves of a job and not a retry, a fetched NZB judged as an add is, and 200 identical adds in one batch that leave one plain job.
- `tests/watch.rs` runs the watcher against a real store, adder and files with a poll every 60 ms: a file named by its name and moved to `added/`, a copy that goes on, gzip and odd names (not UTF-8 included) taken and the rest left (`.txt`, `.nzb.part`, a hidden file, a directory, a link), a file that is no NZB left with one warning and read again when it changes, a hostile name escaped in the warning, a missing folder said once, a changed and an unset `watch_dir` applied with no restart, a duplicate that `no_dupes` discards moved with no job, a file that cannot be moved added once, at most `n` files looked at in a poll, and a task that ends when the store closes. The rule of the two quiet polls is unit tested in `src/watch.rs`.
- `tests/add_local.rs` runs `addlocalfile`'s rules against real trees: the table of paths against roots, links that leave and stay, a root that is a link or a file, a FIFO, a socket, a directory, devices and files of `/proc`, the descriptor check on a file whose directory moved out after it was opened, the add (source, name, options, gzip, the cap, no NZB), and two race tests that swap a directory and a file for a link to an outside file with real renames while the files are opened. `tests/sab_add_local.rs` holds the mapping of the mode: the full key only, the path as given, the answers. The unit test in `src/add/local.rs` holds the two flags to their names.
- `tests/metrics.rs` holds the renderer and the stage of a job. `tests/support/prometheus.rs` is a strict reader of format 0.0.4 (one HELP and TYPE before the first sample, a family's samples together, no series twice, finite numbers, `_total` on a counter, three escapes), which the first module of the file holds to 26 documents that break a rule, and the rest holds the renderer to: every metric declared once, a series for every stage at zero, the counters as sums, the 7-day window across a gap, 40 servers by 30 days, servers that share a name, counts past 2^53, and sixteen hostile names (80,000 characters among them) that come back as they went in. `tests/metrics_store.rs` reads `Store::scrape` on a real store, with 40 jobs finishing under it. `fusenet-cli/tests/serve_metrics.rs` runs it through the binary.
- `tests/sab_queue.rs` and `tests/sab_history.rs` hold the mapping of the two lists: the status of every combination of stage, pause, priority and live stage is one of Sonarr's 16 names, the JSON type of every field, each filter and the count it leaves alone, the header's sums, the time left and its day form, and the jobs in post-processing at the top of history. `tests/sab_add.rs` holds who may add, what a request asks for and the two answers.
- `tests/folders.rs` holds [the folder of a job](#the-folder-of-a-job): numbering by every stage, archived history, case, the disk, a 300-byte name, a race of 48 adds, `fetched` and the re-pick after `OutputExists`.
- `tests/sab_act.rs` holds what a pause, a resume, a delete and a priority read of a request (a comma list with its blanks dropped, `del_files`, `archive` defaulting to archiving, the words that mean many jobs) and the answers.
- `tests/sab_access.rs`, `tests/sab_answers.rs` and `tests/sab_format.rs` hold the level of every mode of 4.5.4's `_api_table`, the `(access, credential)` grid with the feed key, each refusal and error body, the values of every M2 answer, that a secret is absent for every credential but the full key, and the formatters against numbers 4.5.4's own functions printed.
- `tests/shape.rs` and `tests/harness.rs` test the harness itself. The shape comparator (`tests/support/shape.rs`) is what the SABnzbd conformance tests will use: 150 of 150 recorded answers match themselves, and no single mutation that changes a type tree gets by.
- `tests/config_writer.rs` runs the config writer against real files, a store and the live settings: 32 concurrent edits all land with the comments kept, an invalid edit changes nothing, a file changed behind its back is refused until reloaded, a key or password change ends the sessions, the first enabled server builds the engine, and then a server edit (a new port, another server, a disabled one, a changed password) shows in what the engine logs in to with no restart, a server edit the engine cannot take is saved with its reason, `rate_limit` reaches the engine and lifting it does too, and `work_dir` waits for a restart.
- `tests/sessions.rs` covers the store's session, meta-delete and warning commands. `tests/crash_points.rs` (feature `crash-points`) aborts a child at each of the store's three crash points and reads the end state.
- `fusenet-cli`'s `tests/serve*.rs`, `sonarr_slice.rs` and `sab_conformance.rs` run the whole server as a process, with a news server behind it where a job downloads: Sonarr, Radarr and Lidarr add, poll, import and remove a job; the corpus requests of Prowlarr and NZBHydra2 add and download; the three outages, the disk hold and the power loss hold and release the queue (with `--features crash-points`); the recorded requests replay. The README of `fusenet-cli` lists them.
- Unit tests in `src/http/` cover the credential grid, the table's matching and `UrlBase`, and, on a body that arrives chunk by chunk, that the rule pulls at most 64 KiB and one chunk before a key.

## SABnzbd mapping

`src/http/sab/` is the SABnzbd API as pure mapping: parameters in, the answer 4.5.4 would give out, from the settings, the job rows and a few numbers the caller measured. It reads no file, no clock and no socket. It answers `version`, `auth`, `get_config`, `get_cats`, `fullstatus`, `status` with no action, `server_stats`, `queue` and `history` with no action, `translate` and `get_scripts`, and names what `addfile`, `addurl`, `addlocalfile`, `get_files`, `warnings` and the actions ask for: `config` `speedlimit` and `set_pause`, `mode=pause` and `mode=resume`, `queue` `delete`, `pause`, `resume` and `priority`, and `history` `delete` and `mark_as_completed` are an [`Action`](#sabnzbd-mapping) that the dispatcher carries out, and `retry` and `retry_all` are [the retrier's](#the-reads-and-the-history-side-m9). The edits of the queue and of one job are a [`JobEdit`](#the-queue-and-job-edits-m9), and `set_config` and `del_config` a [`ConfigChange`](#set_config-and-del_config-m9) that the config writer applies. Every other mode, and every other `name` of `config`, is `{"status":false,"error":"not implemented"}` until its milestone: `delete_nzf` of `queue`, and a `value` of `all`, `failed` or `completed` in a delete, which 4.5.4 reads as many jobs and this build does not delete yet.

| Item | Role |
| --- | --- |
| `sab::plan(params, presented, credentials, facts) -> Plan` | The whole of it for the handler behind rows 1 and 4: key check, then `output=xml` (refused until M11), then the mode. `Plan::Answer(SabAnswer)` or `Plan::Needs { need, level }`. `SabAnswer::into_response()` adds the headers SABnzbd sends |
| `SabParams`, `Output` | Mode, name, output and flags as `api.py` reads them (`integer` is Python's `int()`, `list` splits a comma list). Only `output=xml` is XML; `text` is JSON |
| `required_access(mode)`, `authorize(access, presented)` | The level table as data: `version` and `auth` need no key, `addfile` and `addurl` take the NZB key, and every other mode, a mode 4.5.4 lacks included, needs the full key. `addlocalfile` is level 1 in 4.5.4 and the full key's here, on purpose: it reads a path the caller chose (S-B15). A missing key is `Denial::Required`, anything else that does not open the mode (the NZB key on a full mode, the feed key) is `Incorrect`. Both are 403, `text/html`, a plain body |
| `SabRequest::parse` | The typed request. `status` with any action but the five orphan and server ones is `fullstatus`. A `queue` `name` that is none of the nine actions, and a `history` `name` that is not `delete` or `mark_as_completed`, is the list view, as in SABnzbd. A queue priority that is not an integer is `expects integer value` before any job is read. `addurl` with no `name` is `expects one parameter` |
| `Facts` | The settings, the two keys resolved (the settings hold where a secret comes from, not its value), the absolute work and complete directories, and a `StatusInput` of uptime, pid, pause, the two disks and the warnings |
| `config::get_config`, `config::get_cats`, `status::full_status` | One answer each, with the credential's `KeyLevel`: `api_key`, `nzb_key`, `fullstatus.apikey` and a server's password are in an answer only for the full key, and a password is `**********`, or empty when there is none |
| `queue::answer(facts, &QueueQuery, &QueueView)`, `history::answer(facts, &HistoryRequest, &HistoryView)` | [The queue and the history](#the-queue-and-the-history) |
| `act::Action`, `act::{done, handled, position}` | What a pause, a resume, a delete or a priority asks for, and its answers: `{"status":true}`; `{"status":<any ids>,"nzo_ids":[...]}`, which echoes every id of a pause or a resume, and names only the jobs a delete took; `{"position":n}`, which is -1 for a job that is not there. A `history` delete archives unless `archive=0`, and answers `true` for any ids |
| `slot::{Status, Listed, classify}` | The one total function from a job, what the engine says of it and the global pause to its list and one of 12 statuses, all among Sonarr's 16 |
| `LiveProgress`, `JobProgress` | What the engine says right now: whether there is an engine, the speed, and for each job it has its `LiveStage` and bytes done. The dispatcher builds one per request; the handler passes one with no jobs until it exists |
| `add::{added, not_added, answer, answer_local}`, `Wanted::from_params` | The two add answers, `{"status":true,"nzo_ids":[id]}` and `{"status":false,"nzo_ids":[]}` (a file that is no NZB, and one `no_dupes` discarded), what a request asks for, and `answer_local`, which adds `{"status":false,"error":"file does not exist"}` for every path that may not be read |
| `format::{units, units_b, gib2, age, mb2, time_left, percent, kb_per_sec}` | `to_units`, `"%.2f"` of GiB and of MiB, `calc_age`, `format_time_left`, the integer percent, as `sabnzbd.misc` writes them |

`get_config` answers the fifteen pinned `misc` keys (the twelve of the fixture with its types, and `download_free`, `bandwidth_max` and `default_pp` of [`set_config`](#set_config-and-del_config-m9)), `categories` with `*` first (from the file when it has one), and `servers`, which is left out when there is none, as SABnzbd leaves it out. A keyword is matched exactly. A section it lacks is `{"config":{}}`.

## The add path

`src/add/` turns an `addfile` upload, an `addlocalfile` path or an `addurl` link into a row. `Adder` is what the API calls, `Grabber` is the task behind a link, and `name`, `choice` and `intake` are the rules, as functions of their text.

```mermaid
flowchart TB
  up["addfile: a staged upload"] --> intake["Intake: gunzip under 100 MiB, parse, sizes"]
  intake --> name["name: nzbname, else the file, else the title; the password out"]
  name --> choice["choose: category, priority, pp, output_dir"]
  choice --> stage["Store::stage, Store::add_job: the writer numbers the folder"]
  stage --> wake["Wake"]
  link["addurl: a link"] --> grab["Store::add_grab: Grabbing, key values blanked"]
  grab --> task["Grabber task: Outbound::get by credential"]
  task -->|"NZB"| intake2["Intake"]
  intake2 --> fetched["Store::fetched: Waiting, link dropped"]
  fetched --> wake
  task -->|"refused address, 4xx, no NZB"| fail["Store::fail at once"]
  task -->|"no answer, 5xx, 408, 429"| again["Store::fetch_again, then the next wait"]
  again --> task
```

| Item | Role |
| --- | --- |
| `Adder::file(snap, path, file_name, &Wanted)` | Adds the NZB in a file, which may be gzip, as a waiting job. A file that is no NZB is `AddError::Invalid` and leaves nothing behind. The file is the caller's to remove |
| `Adder::local(snap, path, &Wanted)` | Adds the NZB in a file that `local::open` let through, as `file` does, with `Source::Local` holding its real path. `LocalError::Refused` is every path that may not be read and carries nothing; `LocalError::Add` is the add's own failure. The file is never moved or removed |
| `local::{open, check, is_under}`, `Refused` | `open(roots, path)`: an absolute path that canonicalizes under a root, opened read-only without following a link and without waiting on a FIFO, then `check`ed: the real path of the open descriptor (`/proc/self/fd/<n>`) is under a root and the descriptor is a regular file. `is_under` is the pure rule, by components: a `..` below a root never counts, and `/data/nzb2` is not under `/data/nzb` |
| `Adder::url(snap, url, &Wanted, Credential)` | Adds a grabbing job and starts its task. The id goes back before the fetch begins |
| `Grabber::resume_grabs()` | Starts a task for every grabbing row in the store. Restart reconciliation calls it once |
| `Wake` | A callback the server sets once, when the dispatcher exists. `Adder` and `Grabber` call it after every job that can run |
| `Intake::from_file`, `Intake::from_open`, `Intake::from_vec`, `Facts` | An NZB unzipped under `NZB_CAP` (100 MiB, also for a bomb) and parsed: its bytes, title, category, the sum of its segments' sizes and its file count |
| `name::scan_password`, `name_job`, `folder_of`, `blank_url_keys`, `name_in_url`, `disposition_filename`, `grab_placeholder` | The rules of a job's name, its password, its folder and the copy of a link that may be shown |
| `choice::choose`, `category`, `output_dir_of`, `Wanted`, `Chosen` | What an add asks for, resolved against `[[category]]` and `[downloads]` |
| `Credential`, `RetryPolicy` | Which key an `addurl` came with, and the waits between its tries |

Decisions the plan left open:

- **The folder is numbered in the writer.** HP4 asks for a pick that cannot race. `Store::add_job`, `Store::fetched` and `Store::retarget` pick the first free folder in the transaction of the command ([the store](#store)), so no caller picks and no two adds can take one name. The other way, a read in the add's transaction, would have left each caller a pick to get right.
- **Names.** A job's name is `nzbname`, else the upload's file name without `.nzb` or `.nzb.gz`, else the NZB's title, with SABnzbd's `scan_password` applied, so `name / pw`, `name/pw`, `name password=pw` and `name{{pw}}` all leave the name clean. The passwords of a job are a list, in the order the engine tries them: the `password=` the client sent, then the one its name carried, each once and none empty (`name::password_list`). 4.5.4 keeps one and lets `password=` win, and keeps the braces in the name when it is given (`queue_password_jobs`); here the name is stripped either way, so the password stays out of the folder, and the list keeps both, so a wrong `password=` does not hide a right one in the name. The engine adds the NZB's own `password` metas and the file name's `{{pw}}` after them. The queue shows the first. A trailing `.nzb` is taken off an `nzbname` as it is off a file name, as 4.5.4's `create_work_name` does, because NZBHydra2 sends its titles with the extension. Control characters become spaces, and a name is cut at 1,024 bytes. The folder is `fusenet::folder_name` of the name, then of the title, then of the file's stem, then `job-` and the first 12 hex digits of the content id.
- **A link's name.** It is `nzbname`; else the file in the link's path when it ends in `.nzb` or `.nzb.gz`, else the link as it may be shown. When the NZB arrives, a job that was not named by its client takes the name of the `Content-Disposition` header, then the link's file, then the NZB's title, and the password that name carries (`Release{{pw}}.nzb` is how indexers send it) goes on the job's list after the ones it was added with (`Fetch::password`, `NzbFacts::password`). A name the client gave is the job's, and the file's names are not read for a password.
- **Retries.** A link is tried at once and then after 10 s, 30 s, 1 min, 5 min and 15 min, six tries in all, and then the job is failed with `gave up after 6 tries: <the last answer>` and its link kept for a retry. A `Retry-After` of a 408, 429 or 5xx makes the wait at least that long, up to an hour. A 4xx, an answer that is no NZB, an NZB over the cap, a text that is no URL and an address the client refuses (HP12) end the job at once: there is nothing a later try would change. The refusal of an address is `fail_kind` `address_refused` and its message names `addurl_allowed_hosts` when that setting would help.
- **A restart remembers the key.** `job.fetch_credential` (`full` or `nzb`, migration 002) is set exactly when `fetch_url` is, and `FetchUrl` carries it, so a retry of a failed fetch keeps it too. `resume_grabs` starts each task from its row, and a link on the LAN that Prowlarr added with the full key is fetched with the full key's reach after a restart. A row from before the column is `nzb`, which is how it was fetched.
- **A deleted job.** The fetch of a link whose job was deleted meanwhile ends without a word, but the writer has published the NZB file before it found no row, so one file waits for the hourly prune that does not exist yet.
- **Priority and `pp`.** A number the client sends wins: 0 to 3 for `pp`, -1 to 2 for the priority, and -2 adds the job paused at priority Normal. A priority that is a number but no priority (3, -3, 7) is Normal and does not ask the category; a `pp` that is no `pp` is none. An absent or non-numeric priority and -100 take the category's `priority`, then `*`'s, then Normal. An absent `pp` takes the category's, then `*`'s, then `[downloads] default_pp`. That is 4.5.4's `cat_to_opts`, and `get_cats` shows the same values (`*`'s `pp` is `default_pp` when the file gives none). The category is resolved when the job is added, so editing it later changes no job that is queued.
- **`addlocalfile`.** The full key, a non-empty `[downloads] local_roots`, and a path that is absolute and canonicalizes under a root; the canonical path decides, so a link that ends under a root is as good as its target, and one that ends outside is refused. The file is opened on its real path with `O_NOFOLLOW | O_NONBLOCK` (the numbers are Linux's per architecture, because the workspace has no `libc` and a new crate needs sign-off), the real path of the open descriptor is read through `/proc/self/fd` and judged again, and the descriptor must be a regular file. That second look is what a directory swapped between the first two steps cannot get past: the race tests in `tests/add_local.rs` read the outside file within a few hundred tries when it is removed. Without `/proc` every path is refused. A refusal is `{"status":false,"error":"file does not exist"}` (4.5.4's text for a path that is not there) whatever the reason, with one `auth` warning row for the source address a minute and no path in it or in the log. No `name` is `expects one parameter`. The extension is not looked at: a file that is no NZB is `{"status":false,"nzo_ids":[]}`, as an upload is. The job is named by `nzbname`, else by the name that was asked for (a link's own name, not its target's), else by the title, and its source is the real path.
- **Parses.** At most two NZBs are parsed at once, so two NZBs at the cap are all the memory the add path holds of them.

### Duplicates

`[downloads] no_dupes` (`off`, `discard`, `pause`, `fail`, `tag`) is HP14, and 4.5.4's rule. The writer decides it in the transaction that writes the job (`store/dupes.rs` finds, `domain/dupes.rs` judges), so two adds of one NZB cannot both find nothing: the second sees the row the first wrote.

| What the new job is | `discard` | `pause` | `fail` | `tag` |
| --- | --- | --- | --- | --- |
| The same content or name as a job in the queue | paused, `ALTERNATIVE` | paused, `ALTERNATIVE` | paused, `ALTERNATIVE` | `ALTERNATIVE`, not paused |
| The same as a completed job | `{"status":false,"nzo_ids":[]}`, no row | paused, `DUPLICATE` | an id, and a `Failed` row in history that says `Duplicate NZB` | `DUPLICATE`, not paused |

- **What counts.** The content is the SHA-256 of the NZB. The name is the job's name, compared as SQLite folds case, which is ASCII only. A job in the queue is any that is not finished (a grabbing one included, by its name) and carries no label, as in 4.5.4, where a job already marked as a duplicate is skipped, so alternatives are not what the next add is compared with. A completed job is one in history with the outcome `completed`, archived or not; a failed one is never a duplicate. The queue wins when both match.
- **A Force job** is never a duplicate, as in 4.5.4's `handle_duplicate_action`.
- **Tag** adds a duplicate as it is and labels it by what it duplicates: `ALTERNATIVE` against a queued job and `DUPLICATE` against a completed one, as 4.5.4's `NzbObject.labels` does. No recording has `tag`, so the source decides, and the plan's table says the same since it was corrected (HP14).
- **A link** is judged when its NZB arrives, with the name it gets then, because the link has no content until then. Its id was given out already, so what `discard` and `fail` refuse ends as a failed row in history that says `Duplicate NZB`, and the client finds its job. 4.5.4 lets the job vanish.
- **A failed duplicate** keeps its NZB and is retried like any failed job, and a retry is no add: it is not judged again. Its folder is numbered past the job it duplicates.
- **A discarded add** publishes its file before the transaction decides, because the file is the first step of every add, and the hourly prune removes it when no row needs it.
- **The series key** of history's `duplicate_key` is read from the name when history is answered, not stored, because nothing here acts on it (`no_series_dupes` is not built). 4.5.4 asks `guessit`; this reads `S01E02` and `2020.05.01` and leaves a movie or a name it cannot place null.

### The watched folder

`watch.rs` adds an NZB dropped in `[downloads] watch_dir`, as an upload is added, and moves the file to `watch_dir/added/`. `Watcher::spawn` starts it once the add path exists, and it ends when the store closes.

```mermaid
flowchart TB
  poll["every 5 s: read watch_dir from the live settings"] --> list["list: .nzb and .nzb.gz files, not hidden, not links, at most 4,096"]
  list --> tracker{"Tracker: the same size and mtime as the poll before?"}
  tracker -->|"no, or the first time"| wait["wait for the next poll"]
  tracker -->|"yes"| add["Adder::watched: a job named by the file, source watched"]
  add -->|"a job, or a duplicate that no_dupes discards"| move["move to added/, numbered if the name is taken"]
  add -->|"no NZB"| warn["one warning row, left in place, read again when it changes"]
  add -->|"the store could not take it"| again["left, tried again at the next poll"]
```

- **When a file is taken.** When two polls in a row, 5 s apart, find its size and its last-write time the same, so a copy that goes on is never taken while it goes on. It is taken 5 to 10 s after it was complete. A file's own mtime is not trusted to be old, because a copy keeps the source's.
- **What is a candidate.** A name that ends in `.nzb` or `.nzb.gz` in any case, with something before it and no leading dot (what a copy tool writes under a temporary name), that is a plain file: not a link, a directory or a device, which `lstat` says without following. The first 4,096 in the folder's order are looked at, and what is left is looked at once those have gone.
- **The job.** Named by the file as an upload is (`.nzb` and `.nzb.gz` off, a password in the name taken out, control characters made spaces), in the category the NZB names, else `*`, with `[downloads] default_pp` and Normal, and its `source` is `watched` with the file's name. Whatever the add path does with a hostile name it does here, because it is the same code.
- **A file that is no NZB** is left where it is, with one `warning` row of kind `watch` that names it (escaped and cut), and is read again only when its size or time changes. Moving it aside would hide it from the person who dropped it, and a stalled copy would be lost.
- **A file whose move fails** is not added again: the job exists, the file is marked handled until it changes, and a warning says the move failed.
- **A missing folder** is one warning, written when it first cannot be read and not again until it can be and cannot again. The folder is not made.
- **Settings.** `watch_dir` is read at every poll, so a reload that changes or unsets it applies at once. A relative path is relative to the config file and `~` is the home directory, as `complete_dir`.
- **A crash between the add and the move** adds the file again at the next start, as `no_dupes` is for.
- **A file swapped for a link** between the listing and the read is read as the link says. The read is capped, as every NZB is, and only an NZB becomes a job.

## The indexer client

`src/indexers/` turns an `[[indexer]]` into the two things an app reads: a Newznab feed at `/{id}/api` (and `/api/v1/indexer/{id}/newznab`) and a download proxy at `/{id}/download` (and `/api/v1/indexer/{id}/download`), rows 7 and 6 of the table. `http/newznab.rs` is only their HTTP face; `Indexers` holds the state and `Indexers::feed` and `Indexers::download` take what the route read and answer with an `Answer` (a status, a content type, headers, a body), so a test calls them as plainly as the router does.

```mermaid
flowchart TB
  app["app: Sonarr, Radarr, Lidarr"] -->|"GET /3/api?t=tvsearch&cat=5000&apikey=FEED"| feed["Indexers::feed"]
  feed --> shape["shape: ids the caps do not list dropped, id-less movie as t=search"]
  shape --> cache{"response cache, 5 min, 8 MiB"}
  cache -->|"miss"| limits["held? query limit?"]
  limits --> out["Outbound, Purpose::Indexer"]
  out --> judge["classify: ok, auth, limit, unavailable, gone, malformed"]
  judge --> keep["record_search: event and releases, key replaced by the placeholder"]
  keep --> rss["RSS, a link of fusenet's own on each item"]
  cache -->|"hit"| rss
  rss --> app
  app -->|"GET /3/download?apikey=FEED&link=TOKEN"| grab["Indexers::download"]
  grab -->|"MAC, key, release"| nzb{"nzb/ copy under a day old?"}
  nzb -->|"yes"| app
  nzb -->|"no"| limits2["held? grab limit?"] --> fetch["Outbound with the key put back"] --> store["stage, record_grab: file, grab row, release content, event"] --> app
```

| Module | Owns |
| --- | --- |
| `token.rs` | The link token: `base64url(release: u64 \| issued: u32 \| mac[..16])`, 38 characters, HMAC-SHA256 over `"fusenet-dl-2" \| indexer \| release \| issued` with `meta.link_secret`, compared in constant time. A text that is not the canonical form of its bytes is refused |
| `scrub.rs` | The indexer's key found by value (raw and percent-encoded, in `r=`, `apikey=` and a `/fetch/<key>/` path) and replaced by `{{indexer_key}}`; `prepare` makes a release of an item with the key out of every field; `content_disposition` builds the file name from the stored title |
| `classify.rs` | One function from the status, `Retry-After` and what the body read as to a `Verdict`, and `Failure::of`, the table of HP7 of what the app is told |
| `health.rs`, `limits.rs`, `cache.rs` | The backoff (5, 15, 30, 60, 180 minutes), the rolling counts of `query_limit` and `grab_limit` and what `<newznab:apilimits>` says, and the byte-bounded cache |
| `upstream.rs` | The request that goes out for the request that came in, its URL and the key a cached answer is stored under |
| `ids.rs`, `presets.rs`, `clock.rs` | The ids ever used (`meta.indexer_ids_used`), the hand-typed preset list, and the clock the client reads (a test holds a manual one) |
| `run.rs`, `search.rs`, `caps.rs`, `grab.rs` | The state of each indexer and the checks around a request; the feed; the caps; the download proxy, and `Indexers::take`, which gives the add path the NZB of a release |
| `aggregate/` | The search over every indexer: [the next section](#the-aggregate-feed-and-the-search) |
| `store/indexers.rs` | The writes and reads of `release`, `grab`, `indexer_event` and `indexer_state`, and the prune |

The status of a download, in the order the checks run (HP7):

| Request | Answer |
| --- | --- |
| No `link`, or a token that does not verify, or another indexer's number, whatever key is sent | 404, error 300 |
| A token that verifies, and no key | 401, error 100 |
| A token that verifies, and a wrong key or the NZB key (the link was ours and its key was changed) | 410, error 300 |
| The token is over 30 days old, the release was pruned, or the indexer is off | 410 |
| A copy under a day old in `nzb/` | 200 from disk, a `grab` row with `from_cache`, nothing asked of the indexer |
| The indexer held (a backoff, a limit it said, a refused key) or its `grab_limit` used | 429 and `Retry-After` (a refused key is 403) |
| The indexer answers 404, 410 or error 300 | 404, error 300, the grab failed, the indexer not held |
| 200 with a body that is no NZB | 404, error 300 with the reason, the indexer not held |
| The indexer's error 100 to 199 or 401 or 403 | 403 with its error, and the indexer is held until it is edited |
| 429, or `Request limit reached` | 429 with its `Retry-After`, and the indexer is held until then |
| No answer, 5xx, or a link the client refuses (HP12) | 502, error 900; the indexer is backed off for no answer, not for a refused link |

Decisions the plan left open:

- **A key's place.** The indexer's key is resolved with the settings snapshot (`Snapshot::indexer_keys`), so a reload that changes it applies to the next request, and an edit of an indexer's address or key lifts its hold. A restart lifts a hold for a refused key, because it cannot tell whether the key was changed while the server was stopped.
- **One client for each opt-in.** `allow_private` is a property of the client that is built, so `Indexers` builds two `Outbound` clients, one for each value, and picks one for each request from the settings of that request.
- **Links are the same all day.** A token's `issued` is the start of the UTC day, so an app that asks twice gets the same link twice and the cached answer is byte for byte the same. A link is still good for 30 days from that day.
- **Links follow the address the app used.** `public_url` when it is set; otherwise the scheme and `Host` of the request (`X-Forwarded-*` only from a trusted proxy) with `url_base` only if the request carried it. The link's key is the feed key whichever key asked.
- **A search needs caps.** The caps are fetched on first use, and a search for an indexer that cannot give them is the caps' failure (502, 429 or 403), not a request that goes out without them. The caps are kept raw and served as the indexer sent them; a failed refresh serves the old ones.
- **A refused link is no failure of the indexer.** A link that points where the indexer may not reach is a 502 with the setting's name and does not back the indexer off.
- **Which requests count.** A search that reaches the indexer counts against `query_limit` (RSS or not), a download that reaches it against `grab_limit`, takedowns and failures included, because the indexer counts them. The caps fetch, a cache hit and a repeat from `nzb/` count against nothing. The counts are loaded from `indexer_event` at start.
- **A disabled indexer.** Its feed is 503 with error 910; its downloads are 410.
- **Which job names a release.** `Adder::file` asks `release_for_content` for the newest successful grab of the bytes' SHA-256 and writes the release into the job's `release_*` columns (`Store::link_release`), so a job that nobody grabbed has none.
- **The prune.** `Store::prune` runs on the writer after every other command of its batch, so a file an add published a moment ago has its row. It deletes `nzb/<content>.nzb` when no job that is not completed has the content and no grab of it is under a day old, releases older than 30 days that no job points at, events older than 90 days and warnings past 1,000. `Indexers::spawn_upkeep` runs it a minute after start and every hour, and refreshes the caps that are a day old.
- **Not built yet.** The indexer forms and the search page (M8), and Prowlarr's `/api/v1/indexer` (M9). The `[[indexer]]` table is read from the file only.

### Tests

- `tests/indexer_rules.rs` holds the rules that need no socket: every flipped bit and every changed character of a token, base64url in its one spelling, the key found raw and percent-encoded, what each upstream answer means, the backoff steps, the limits' windows and what `apilimits` reports, the cache's bound and the ids never given out again.
- `tests/indexers_clock.rs` runs `Indexers` in the test's process on a real store and a real fake indexer, with a manual clock: the backoff at 5, 15, 30, 60 and 180 minutes, a limit's window, the 24 hour copy of an NZB, the 30 day life of a link, the caps refreshed after a day, and the prune (grab through a link, never add, move the clock past a day, and `nzb/` has no file; a file a job needs stays; the prune and an add in one batch). The fake indexer, the HTTP client and the files are real.
- `fusenet-cli`'s `tests/serve_indexer_*.rs` run the whole server as a process against the fake indexer; the README of `fusenet-cli` lists them.

## The aggregate feed and the search

`src/indexers/aggregate/` is one search over every enabled indexer (HP10 of the plan). `/newznab/api` and `/api?t=` answer it as Newznab (rows 5 and 2, the feed key or the full key), `GET /api/v1/search` as a list of Prowlarr's `ReleaseResource` (row 8, the full key), and `POST /api/v1/search` and `/api/v1/search/bulk` grab a release it listed.

```mermaid
flowchart TB
  req["t=tvsearch&cat=5000 (or GET /api/v1/search)"] --> cands["enabled indexers, best priority first, caps from memory"]
  cands --> route["route: what each indexer is asked, or that it is skipped"]
  route --> first["first page of every lane, at once"]
  first --> merged["Merged: pool, fold, committed, horizon"]
  merged -->|"fewer than offset + limit served, and an indexer's page was full"| deeper["the next page of the indexer that sets the horizon"]
  deeper --> merged
  merged --> slice["slice(offset, limit)"]
  slice --> out["RSS with newznab:response, or the ReleaseResource list"]
  merged -->|"no indexer failed"| cache[("merged list, 10 min, 8 MiB")]
  cache -->|"the next page of the same search"| merged
```

| Module | Owns |
| --- | --- |
| `route.rs` | `route(request, caps)`: an RSS request (no text, no id) goes to every indexer that has the function, else as `t=search` with no `q`; a request with ids and no text goes only to an indexer whose caps list one of its ids for the function; a request with text goes to every indexer that has the function or a search |
| `fold.rs` | `same_post`: the same title (letters and digits, lower case), poster and group equal where both are known, posted within 2 hours, sized within 1 %, on two different indexers. `fold` keeps the copy with the best priority (a lower number), then the newest, then the lower indexer number |
| `merge.rs` | `Lane` (one indexer's request, page size and next offset) and `Merged`: the pool of what was fetched, the list of what was served, and the horizon |
| `caps.rs` | `union_caps`: every function any indexer offers, with every parameter any takes, the standard categories, `limits max="100" default="100"` |
| `find.rs`, `feed.rs` | `Indexers::find` fetches (the lanes, the first pages together, then one deeper page at a time) and `Indexers::aggregate` writes caps or RSS |

The horizon is the newest of the oldest dates of the indexers whose last page was full: a full page may be followed by older releases, so nothing older than it can be put in order yet, and an indexer whose last page was short sets none. A release is served when it is at or above the horizon. `next_fetch` names the indexer that sets it, because only a deeper page of that one lowers it, so a deeper page goes only to an indexer whose last page was full, one page after the other, and an RSS request of Sonarr's (100 releases, one full page from each indexer) costs one query for each indexer.

| Request | Answer |
| --- | --- |
| `t=caps` | The union of the caps of every enabled indexer that gave some, `<server title="fusenet"/>`. An indexer that cannot give caps is left out; when none can, the first one's failure |
| A search | 200 with the releases of the indexers that answered, newest first, `<newznab:response offset total>`, a link of fusenet's own on each (`/{id}/download` of the indexer that listed it, the feed key, a token). An indexer that fails is left out |
| A search, and every indexer asked failed | The first one's failure: 429 with `Retry-After` for a limit or a backoff, 502 with error 900 for one that does not answer. Nothing is cached |
| No indexer can answer it (none enabled, or none takes the request's ids) | 200 with no items and `total` 0 |
| `GET /api/v1/search`, and every indexer asked failed | 200 and `[]`, as Prowlarr answers, and a warning in the log |
| `POST /api/v1/search`, a release no search has listed (or an indexer that does not exist) | 404 `{"message": ...}` |
| `POST /api/v1/search`, the NZB cannot be had: a takedown, a page that is no NZB, a grab limit, a backoff, the indexer disabled | 409 `{"message": ...}`, a `grab` row with the error, no job |
| `POST /api/v1/search`, a body that is not an object with a `guid` and an `indexerId` between 1 and 999 | 400 |
| `POST /api/v1/search/bulk` | 200 with the resources of the releases that were grabbed, in the order asked. A release that cannot be grabbed is skipped, and a body that is not a list of releases is 400 |

A grab (`release::grab`) is the in-process version of what an app does with a link: the release is found by its indexer and guid in the `release` table, `Indexers::take` gives its NZB (the copy in `nzb/` from the last day, else the indexer through its backoff and its grab limit, with its `grab` row and event), and `Adder::grabbed` adds the job under the release's title with the release linked (`release_id`, the indexer's name and the title, copied so that history keeps them after the release is pruned), `source` `grab` and `grab_origin` `api_v1`. The job's category is the one `choice::grab_category` picks from the release's number (HP13): the first `[[category]]` whose `newznab` list holds the number, else the first that holds its thousand, else `*`. `release::Grab::category` overrides it, for the UI's per-grab choice.

Decisions the plan left open:

- **The horizon is "at or above".** What was served is final: a release that arrives later (a deeper page, or another indexer's) follows what was served and a copy of something served is folded into it, even a better one. Dates never rise down the list, nothing repeats and nothing is skipped; the order of releases that share a second is the order they were served in, and can differ between two searches. Serving only what is newer than the horizon would make the order total, and would cost every full page a second query.
- **A page is full when the document held as many items as were asked for**, unusable ones counted (`Feed::items_in_document`), not when `total` says so. An indexer is asked for pages of its caps' `limits max`, at most 100, and the next offset is the last plus the items that came.
- **A search ends at 30 pages of an indexer or 3,000 releases in all** (Sonarr reads 30 pages). Then every indexer counts as done, and what was fetched is served.
- **The merged list is cached only when no indexer failed**, so that one that was down is in the next answer. A cached list that already holds the page is answered without a copy.
- **Ties in priority** go to the newest copy, then the lower indexer number, so that the same releases fold the same way.
- **An id search skips an indexer** that lists none of the request's ids for the function, and does not fall back to a title search (HP10). `t=search` with ids asks no one.
- **`/api/v1/search` has no tokens.** Prowlarr reads `{tvdbid:81189}` and `{season:1}` out of `query`; fusenet takes `query` as text. `limit` is at most 100 and `offset` is over the merged list.
- **The resource's fields.** `id` is the `release` row's, `categories` are the release's own numbers with the standard names, `sortTitle` is the title's letters and digits in lower case, `fileName` is the title and `.nzb`, and `publishDate` of a release with no date is `0001-01-01T00:00:00Z`. `files`, `grabs` and the ids are what the search listed, so the answer to a grab has them null and 0.
- **A grab has no priority, `pp` or password of its own** and takes the category's and the settings'. A body's other fields are ignored, so a client can send back what it was given.

### Tests

- `tests/aggregate_rules.rs` holds the rules on built release lists: every case of `route`, the union of caps, `same_post` at each edge, the preference of a fold and that it does not chain, the horizon, what the next fetch asks for, that what was served never changes, the caps on pages and releases, and HP10's paging test on catalogs of different density and page size in pages of every size, with dates shared across a page boundary.
- `tests/grab_category.rs` holds the grab default: the exact number, the thousand, the order of the file, and that `*` is never named.
- `fusenet-cli`'s `tests/serve_aggregate.rs` runs the aggregate as a process against up to three fake indexers (`tests/support/fleet.rs`): the caps, Sonarr's test sequence on `/newznab/api` and `/api`, the RSS rule, the fold by priority and by date, the links, HP10's interleaved paging test with the offsets each indexer was asked for, who may ask, an indexer that fails, the caches, and the indexer's key in no answer, log or database page. `tests/serve_search.rs` holds `GET /api/v1/search` (each field of the resource, the order, `indexerIds`, `type`, the page) and `tests/serve_grab.rs` the grab and the bulk grab: a job that completes with the release's files and a history row that names the release, the category of each kind of number, and each way a grab is refused.

## The queue and the history

`queue::answer` and `history::answer` are pure functions of the rows, the engine's `LiveProgress`, the time of the request and the numbers measured. `http/read.rs` reads what they take from the store, the rows of one answer in one read transaction: Sonarr reads the queue and then the history, and a job that left the first must be in the second even when it finishes while the second is read. The handler and the conformance tests call the same two functions.

| Where | Rule |
| --- | --- |
| Which list | A grabbing job, and a waiting, held or active one the engine has not finished downloading, are in the queue. A finished job, and an active one in a server step or whose live stage is verifying, repairing, extracting, moving or running, are in history, the last at its top and counted in `ppslots` |
| Status | `Grabbing`, `Queued`, `Paused`, `Downloading`, `Fetching` in the queue; `Verifying`, `Repairing`, `Extracting`, `Moving`, `Running`, `Completed`, `Failed` in history. A job paused itself is `Paused`. A global pause leaves the rest `Queued`, and a `Force` job `Downloading` (T6). A held job is `Queued` with a `HELD: ...` label, and a waiting job with no engine says `HELD: no news server configured` |
| Header | `paused` and `status` follow only the user's pause. The sums (`mb`, `mbleft`, `size`, `sizeleft`, `noofslots_total`) count jobs that are not paused, and `Force` ones. `noofslots` is the queue's length, or the number of jobs that matched under `search` or `nzo_ids` |
| Filters | `search` (a part of the name, any case), `cat` or `category`, `priority`, `status`, `nzo_ids` (comma lists, matched exactly), `start`, `limit` (0 is all) and `finish` as `start + limit`. History adds `failed_only`, `archive`, and `last_history_update`, whose current value answers `{"history":false}`. A history `limit` of 0 or over 1,000 is 1,000 |
| History `name` | The folder, so the arrs' ancestor match finds it even when the folder is `name.1`. `storage` is the final folder for a completed job, the engine's work directory for a failed one and null for a failed fetch |
| A grabbing slot | `filename` is `Trying to fetch NZB from <link with its key values blanked>`, `labels` has `WAIT <n> sec` between tries, and `priority` is a string like every other (SABnzbd sends an int there, which Notifiarr cannot read) |

Decisions the plan left open: a slot's `script` is `None`, because there is no script before M11; `avg_age` is `-`, because it is the age of the posts and no row keeps it; `duplicate_key` (in history) is the series key of the job's name, `show/1/1` for `Show.S01E01.720p`, and null for a name that names no episode, and `password` is null; the history header's `total_size`, `month_size`, `week_size` and `day_size` are the bytes the servers sent, from `server_day` ([the numbers](#the-server-step-and-the-numbers-m5)); `index` is a slot's place among those that matched; a failed job that has an NZB and no work directory, a duplicate that `no_dupes` failed, has the work directory it would have had as its `storage`, as 4.5.4 names the incomplete folder; and a failed job's `stage_log` has the two entries 4.5.4 writes for a failed download, `Source` (the file or the link as it may be shown) and `Download` (the message `fail_message` has), whether the engine failed it, its link gave up, or its NZB file was lost. A duplicate that `no_dupes` failed has none, as in the recording.

## Metrics

`GET /metrics` (router row 10) is the full key's, with 401 and no body for anyone else, and answers Prometheus text exposition format 0.0.4 (`text/plain; version=0.0.4; charset=utf-8`, `Cache-Control: no-store`), written by hand in `src/http/metrics.rs` with no crate. A scraper sends the full key as a bearer token (`authorization: { credentials: <key> }` in Prometheus's config), `X-Api-Key` or `?apikey=`.

| Item | Role |
| --- | --- |
| `Store::scrape()` | One read, in one transaction on a reader's blocking thread: the jobs that are not finished, the global pause, the jobs in history by outcome (archived ones included), every row of `server_day`, and the grabs of each indexer (`grab` rows that gave an app its NZB). A job that finishes meanwhile is in the queue or in history, never both and never neither |
| `metrics::stage_of(row, live, paused_all)`, `Queue::of` | The stage of a job (`grabbing`, `queued`, `held`, `downloading`, `post-processing`, `paused`) is the status the queue lists it with, from `slot::classify`, with a hold told from a wait. The bytes remaining are `mode=queue`'s `mbleft`: the jobs on its list that are not paused, and Force jobs |
| `metrics::render(&Numbers) -> String` | Plain numbers in, text out, no IO. The only place a name reaches the text is a label value, escaped as the format says (`\\`, `\"`, `\n`) |

| Metric | Type | Labels |
| --- | --- | --- |
| `fusenet_build_info` | gauge, 1 | `version` |
| `fusenet_uptime_seconds` | gauge | |
| `fusenet_queue_jobs` | gauge | `state`: all six, at zero too |
| `fusenet_queue_paused`, `fusenet_download_speed_bytes_per_second`, `fusenet_queue_bytes_remaining` | gauge | |
| `fusenet_history_jobs` | gauge | `outcome` `completed` or `failed` |
| `fusenet_server_bytes_total`, `fusenet_server_articles_total` | counter | `server`; and `result` `requested` or `received` |
| `fusenet_server_day_bytes` | gauge | `server`, `day` (`YYYY-MM-DD`, UTC) |
| `fusenet_indexer_grabs_total` | counter | `indexer` |

Decisions the plan left open:

- **The counters are sums of `server_day`.** A row only ever grows, so the sum over every day never falls. A server in the settings with no row is at zero, so its series exists before its first byte, and a server that was removed but has rows still counts. `articles_total` has `requested` for the articles the server was asked for and `received` for those that arrived intact.
- **Seven days, by rows.** `fusenet_server_day_bytes` holds the 7 newest UTC days that have a row, for any server, and a series only where a server has a row that day. At most 7 times the servers, and never a label per job, path or release.
- **No indexer queries.** `indexer_event` is pruned at 90 days, so a count of it falls now and then, which a counter must not do. `fusenet_indexer_grabs_total` counts `grab` rows with `ok = 1`, cache hits included, which nothing prunes, for each indexer in the settings (zero for one that has served none). The grabs of an indexer that was removed have no name to show and are left out.
- **History is a gauge.** Retention deletes rows, so `fusenet_history_jobs` is the rows there now, archived or not. `fusenet_queue_paused` is the user's pause, as `mode=queue` says it; a disk hold does not set it.
- **Names are summed.** Two servers with one name, which the file allows when only one gives it, are one series, and so are two indexers. A name with a quote, a backslash, a newline, braces or text that is not ASCII comes back as it went in from the strict reader of the tests, and from `prometheus_client`'s parser when the real binary's text was read by hand.
- **A store that cannot be read is a 500 with an empty body** and a warning in the log, as the SABnzbd answers do.
- **Nothing else is in the text.** No path, key, password, job name or address: the numbers have no field that holds one, and `serve_secrets.rs` greps every credential's answer for `/metrics` as for the rest.

## The reads and the history side (M9)

`get_files`, `get_scripts`, `translate`, `warnings`, `retry`, `retry_all` and `history` `mark_as_completed` answer as 4.5.4's `api.py` does, with the shapes of `fixtures/sabnzbd-api/` (`get_files*`, `get_scripts`, `translate_ping`, `warnings`, `retry_*`, `history_mark_completed`) where a recording exists and the source where it does not. `http/sab/{info,files,retry}.rs` are the mapping, `http/read.rs` and `http/api.rs` read the store and call it, and `retry.rs` is what a retry does beside the row.

| Mode | Answer |
| --- | --- |
| `get_files&value=<id>` | `{"files":[{filename,mbleft,mb,bytes,age,nzf_id,status}]}`. `value` missing is `expects one parameter`; a job that is not on the queue answers `{"files":[]}` |
| `get_scripts` | `{"scripts":["None"]}` |
| `translate&value=<text>` | `{"value":"<text>"}` |
| `warnings`, `warnings&name=show` | `{"warnings":[{type,text,time,origin}]}`, oldest first. Any other `name` but `clear` is `not implemented` |
| `warnings&name=clear` | Deletes them and answers `{"status":true}` |
| `retry&value=<id>[&password=<pw>]` | `{"status":true,"nzo_id":"<new id>"}`, or `{"status":false,"error":"item does not exist"}` |
| `retry_all` | `{"status":["<new id>",...]}`, `{"status":[]}` when nothing is failed |
| `history&name=mark_as_completed&value=<ids>` | `{"status":true}` for any ids; no id is `expects one parameter` |

```mermaid
flowchart TB
  r["retry id"] --> f{"a failed job?"}
  f -->|"no, or its NZB file is gone"| none["item does not exist"]
  f -->|"yes, with an NZB"| u{"journal_untrusted?"}
  u -->|"yes, and no unfinished job has the NZB"| d["Engine::discard"]
  d -->|"refused, or no engine"| keep["the old row stays, an error"]
  d -->|"done"| t["Store::retry"]
  u -->|"no"| t
  f -->|"yes, a failed fetch"| t
  t -->|"an NZB"| w["Waiting, Dispatcher::wake"]
  t -->|"a link"| g["Grabbing, Grabber::spawn"]
```

Decisions the plan left open:

- **`get_files` reads the stored NZB.** It takes one of the two parse places the add path shares (`Parses`, [HP16](../../docs/web-server/plan.md)) and lists a job that is waiting, held or active and not in its server step; a job being moved, in history, still fetching its NZB, whose NZB file is gone or whose id is no job answers an empty list, as `NzbQueue.get_nzo` finds nothing. Every file is `active` with all of its size left (`mbleft` is `mb`), because the server keeps no per-file progress; SABnzbd's `finished` and `queued` do not exist here. The engine has a per-file snapshot (`JobControl::files`) for the job it runs, which a later change can use for the running job. `mb` and `mbleft` are MiB with two decimals of the sum of the file's articles, as the queue's are; `bytes` is that sum with `.00`; `age` is `format::age` of the NZB's date for the file, and `0m` when the date is missing or ahead; `filename` is the name the subject gives, else the subject.
- **An `nzf_id`** is `SABnzbd_nzf_` and 8 of `a-z0-9`: the first 8 bytes of the SHA-256 of `nzf`, the NZB's digest and the file's index in 4 little-endian bytes, each modulo 36. It is the same for the same file whenever it is asked and across a restart, and two jobs of one NZB list the same ids.
- **`get_scripts` is `["None"]`.** 4.5.4 lists the script folder with `None` first, and nothing at all when no folder is set, which is what the recording has; the plan says `["None"]` until M11, and the shape comparison reads an empty recorded list as saying nothing of its elements, so the two agree.
- **`translate`** gives the text back, an empty or missing one as `""`: `T()` in English is the identity.
- **`warnings`** lists every row of the `warning` table (the hourly prune keeps 1,000), where `fullstatus` shows the newest 20 and 4.5.4 keeps 20. `name=clear` answers `{"status":true}`: `GUIHandler.clear()` hands `report()` no data, so the answer is a bare status, not the empty list that the research table had.
- **`retry_all` answers a list.** The research table and the unit brief had `{"status":true}`, and no recording has it; `_api_retry_all` of 4.5.4 is `report(keyword="status", data=nzo_ids)`, which is the list of the new ids under `status` (SABnzbd puts `null` there for a retry that failed, and this build leaves it out). It retries every failed row that history lists, newest first, in pages of the history's cap, and passes over a job a retry refuses.
- **A retry keeps the job as it was.** The new job has the old NZB and target (a folder the engine already numbered is not picked again), category, priority, `pp` and passwords, is not paused, has no strikes and no label, is last in the queue and is not judged by `no_dupes` again. A failed fetch re-enters Grabbing with the link and the key it was added with, so a retry never reaches further than the add did. `password` goes first in the list, once.
- **A discard that cannot happen leaves the old row.** The engine discards the work directory of a `journal_untrusted` job before the new row exists. With no engine, or a directory the engine will not discard (another process holds its journal), the answer is an error of fusenet's own (`the work folder of the job could not be discarded, so it was not retried`) and nothing changes, so the retry can be asked for again. A job whose NZB another unfinished job has keeps its directory: the power-loss rule discarded that job's directory too, and what is in it now is that job's own.
- **A retry of an archived failed job works** and comes back unarchived; 4.5.4 answers `item does not exist` for a job `mark_as_completed` marked, because its folder is gone. An NZB uploaded with a retry (`nzbfile`) is not built, since no surveyed client sends one, and is `not implemented`.
- **`mark_as_completed` archives.** 4.5.4 sets the row's status to Completed and removes the incomplete folder of a failed job. A completed outcome here promises that every file is in `storage`, so a failed job cannot become one without lying about files. The closest honest thing is the archive: a failed row that history lists leaves the list a client reads for failures and stays a `Failed` record in `archive=1`, and what the engine kept is discarded as a history delete with files discards it. A completed job, a job in the queue, an archived one and an id that is no job are left alone, and the answer is `{"status":true}` for any ids.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_info.rs` | `translate` for every kind of value, `get_scripts`, the `warnings` request and its answers, the read of the store (all rows, oldest first, the newest 1,000 of 1,010, not the twenty `fullstatus` shows) and the clear |
| `tests/sab_files.rs` | The request, the answer to the byte (key order, `mb`, `bytes`, `age`, the ids and their pinned derivation), each stage of a job against a real store, an NZB that is gone or damaged, two jobs of one NZB, and that the read holds one of the two parse places |
| `tests/sab_retry.rs`, `tests/sab_mark_completed.rs` | What `retry`, `retry_all` and `mark_as_completed` read of a request, and their answers |
| `tests/retry.rs` | A real engine and news server: a failed download retried under a new id with its NZB and target that completes by fetching only what was missing; the queue place, the password list; an untrusted journal discarded first (the marker file gone, every article fetched again), a discard that fails or has no engine leaving the old row, a directory another job shares kept; a failed fetch back to Grabbing with its link and key, again and again, and with the key it had; a job that is not failed, an NZB that is gone, an archived row; a retry racing a delete; `retry_all` over six failures, with three it must pass over, with a failed fetch, and over 1,005 rows |
| `tests/mark_completed.rs` | A failed job archived with its work directory gone, a completed job and a job in the queue untouched, a mix of ids, a failed fetch, a directory another job shares kept, one the engine will not discard |
| `fusenet-cli`: `serve_files_warnings.rs`, `serve_retry.rs`, `sab_conformance.rs` | The binary: warnings listed and cleared (one a refused key wrote), `translate`, `get_scripts`, `get_files` of a queued, a completed and a missing job and ids that survive a restart; `retry` of a failed download, a failed fetch and a duplicate `no_dupes` failed, a job that is not failed, an NZB that is gone, an upload; `retry_all` and `mark_as_completed`; and the 8 recordings of this unit replayed |

## The outbound client

`outbound.rs` is the one HTTP client every outbound call goes through, with every rule of HP12: `addurl` uses it from M3, and the indexer client and the calls to apps will. Nothing else in the crate builds a `reqwest::Client`.

```mermaid
flowchart TB
  call["Outbound::get / send(url, BodyCap)"] --> parse["parse the URL: http or https only"]
  parse --> lit{"host is an address?"}
  lit -->|"yes: hyper-util never asks the resolver"| judge["Access::judge: classify, then the Purpose's opt-in"]
  lit -->|"no, a name"| res["Resolver: every answer classified, only checked addresses connected to"]
  judge -->|"refused"| ref["Error::Refused(Refusal), no connection"]
  res -->|"none left"| ref
  judge --> req["request, no proxy, no Referer, no header a caller sets"]
  res --> req
  req -->|"3xx"| hop["redirect policy: at most 5 hops, each hop through the same two checks; none for an app"]
  hop --> req
  req --> body["body read in chunks, counted after decompression, stops at the BodyCap"]
  body --> out["Reply { status, headers, body }"]
```

| Item | Role |
| --- | --- |
| `Outbound::new(purpose, redactor)`, `Outbound::with_timeouts(purpose, redactor, timeouts)` | A client for one `Purpose`. `Clone` shares its connections. Build a new one when a setting that feeds its `Purpose` changes |
| `Outbound::get(url, cap)`, `Outbound::send(method, url, payload, cap)` | A call. `url` is text, parsed here, so `addurl`'s untrusted URL needs no parsing first. Any status is a `Reply`: a 429 and its `Retry-After` are the caller's to read |
| `Purpose` | `Indexer { allow_private }`, `App`, `AddUrlFullKey`, `AddUrlNzbKey { allowed_hosts }`: the rows of HP12's opt-in table. An `App` follows no redirect, the others at most 5 |
| `Refusal`, `Setting` | Why a call was not made. `Private` carries the `Setting` to change (`allow_private`, `addurl_allowed_hosts`) and its message names it. `Never` and `Scheme` name none, because none helps |
| `BodyCap` | `Nzb` 100 MiB, `Rss` 16 MiB, `Caps` 1 MiB, all counted after decompression |
| `Error` | `Refused`, `BadUrl`, `TooManyRedirects`, `TooLarge`, `Decompress`, `TimedOut`, `Failed`. No variant holds a URL and every message has been through the redactor |
| `classify(IpAddr) -> Class`, `host_address(&Url)` | The classifier: `Never`, `Private` or `Public`, after unwrapping an IPv4 address embedded in an IPv6 one, and the address a URL's host is (the URL parser has already read `2130706433`, `0x7f.1` and `0177.0.0.1` as `127.0.0.1`) |

`address.rs` is the classifier, `access.rs` the opt-ins and the resolver, `body.rs` the caps and the gunzip.

Decisions the plan left open:

- **One client per purpose.** The resolver of a client holds its opt-in, so the opt-in cannot differ per request. An indexer's `allow_private` and the `addurl_allowed_hosts` list are inputs to building a client, and a reload builds a new one.
- **`::` and `::1` are not unwrapped** as IPv4-compatible addresses, though they sit in `::/96`: the table lists them, and unwrapped they would be 0.0.0.0 and 0.0.0.1, which would make an app on `[::1]` unreachable.
- **`64:ff9b:1::/48`** holds its IPv4 address as RFC 6052 section 2.2 lays it out for a /48 prefix (bits 48 to 63 and 72 to 87), and a test takes the RFC's own `192.0.2.33` vector. Ranges the plan's table does not name (`100::/64`, `2001:2::/48`, `3fff::/20`) are public.
- **A name that answers with several addresses** keeps those that pass, and is refused only when none does, for the first it dropped. Every connection still goes to a checked address.
- **`addurl_allowed_hosts` matches the host as the URL parser writes it**, in any case and without a final dot. `http://2130706433/` is `127.0.0.1`, so the list must hold `127.0.0.1`. Listing a name does not list the address it resolves to, and nothing in the list opens a `Never` address.
- **A gzip NZB is told by its first two bytes**, not by a name or a header, and only for `BodyCap::Nzb`. Members are read one after another, as `gzip -d` does. `Content-Encoding: gzip` is undone for every cap, and both can apply (a `.nzb.gz` sent encoded), each held to the cap. A gzip file is held compressed (at most the cap) and then unzipped (at most the cap).
- **Timeouts** are the plan's silence filled: 10 s to connect, 30 s with nothing read (also to the first byte), 10 minutes in all. `Timeouts` is public so a test can shorten them.
- **An app's reply** is read under `BodyCap::Caps`, 1 MiB: the plan names no cap for it.
- **A `Location` the HTTP layer cannot turn into a URL with a host** (`file:///x`, `data:...`) is never offered to the redirect policy, and the 3xx comes back as the `Reply`. Nothing was fetched from it.
- **HTTP/1.1 only**, because the workspace's reqwest has no `http2`. The user agent is `fusenet/<version>`. The user name and password of a URL are not logged.
- **One log line per call**: `debug` with the status and size, `warn` with the error. The URL in it is redacted by value and by name, with its user name, password and fragment dropped.

### Tests

- `tests/outbound_address.rs`: one test per row of HP12's class table, each with the addresses just outside the row, one per embedded-IPv4 form (mapped, compatible, NAT64 `/96` and `/48`, 6to4), and the spellings of `127.0.0.1` and `169.254.169.254` the URL parser reads.
- `tests/outbound.rs` runs against real listeners (`tests/outbound_support/`, which counts connections, not only requests): an NZB-key `addurl` to `127.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`, `2130706433`, `0x7f.1`, `0177.0.0.1`, `localhost` and `0.0.0.0` is refused and the listener is never connected to, and the same spellings reach it with the full key. It also holds the opt-in table, a redirect to `169.254.169.254` however its `Location` is spelled, no `Referer` and the second hop's query being the `Location`'s, 5 hops and not 6, no redirect for an app, and a child process with `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` set that refuses and never contacts the proxy.
- `tests/outbound_bodies.rs`: each cap at its last byte and one over, with a length and without; `.nzb.gz` and `Content-Encoding` both ways; a gigabyte of zeros as gzip stopping at the cap for each kind of body, an endless gzip stream the client walks away from, and a child that reads its own peak resident set (under 400 MiB over a 100 MiB cap, where decoding it whole is over a gigabyte); the idle and the total clock.
- `tests/outbound_logs.rs`: every shape of failure, with keys in the path, in the query by value and by name, and in the user name, and no line logged and no error returned holds one.
- Unit tests in `src/outbound/access.rs` cover the checks that need no socket: a mixed answer, a name judged by its own spelling, a list that does not open `Never`, and the resolver given a numeric host as `getaddrinfo` reads it.

No test fetches a public name, because a test must not need the internet. The path (the system's answer, the checks, TLS, a redirect from one public host to another) was run by hand on 2026-12-04 against `example.com` and `github.com` for every `Purpose`, and answered 200, and 301 for an `App`.

The fake-indexer bullets of HP12 run in `crates/fusenet-cli/tests/serve_indexer_safety.rs` against the real server: an item whose link points at a listener on `127.0.0.1` is refused with `allow_private` off and the listener receives nothing, and followed with it on; a download that redirects to `169.254.169.254` is refused even with it on; an indexer on loopback is not asked without the opt-in. The key in `r=` and in a `/fetch/` path is searched for in `serve_indexer_secrets.rs`.

## Plugging in

The handlers attach without a change to the router: `AppState` implements `Handlers` and `Credentials` (it reads the live keys), `[web] url_base` is the `UrlBase`, and the store's `nzb/tmp/` is the upload directory. `accept::serve` takes the listener `run` has bound, with the router inside `http::logged::Logged`. A handler that reads `Routed::body` (any route but `/api`) must bound what it reads: the router reads only `/api` bodies, and `Ctx::form` reads a form's at most 64 KiB in at most 10 seconds.

Where the add path meets the rest, and how `serve::run` wires it:

| Hook | Where | What it does |
| --- | --- | --- |
| `Wake` | `app.rs`, made in `AppState::new` from the dispatcher | `Adder` calls it after every upload that was added, and `Grabber` after every link that was fetched; it wakes the dispatcher |
| `Grabber::resume_grabs()` | `add/grab.rs` | Called by `run` once the dispatcher exists. It reads the grabbing rows and starts a task for each with the key the row has, and says how many |
| `http::sab::LiveProgress` | `http/sab/live.rs`, built by `http/api.rs::live` | What `queue` and `history` read of the engine: `engine`, `speed`, and a `JobProgress { stage, bytes_done }` for each job, from the dispatcher's `Board` |
| `Watcher::new(live, adder, store).spawn()` | `serve.rs`, once the listener is up | The task of [the watched folder](#the-watched-folder): it reads `Snapshot::dirs.watch` at every poll, adds through `Adder::watched`, and ends when the store closes |
| `Store::retarget(&id, wanted)` | `store/commands.rs` | Numbers a folder against every row and the disk. The dispatcher's `OutputExists` re-pick is one call with the target that was refused |
| `StatusInput::paused`, `pause_left` | `http/measure.rs` | Read from `Store::pause_state()`, so `queue` shows the pause that `mode=pause` wrote, and not one that has run out |
| `sab::Need::Act` | `http/sab/mod.rs`, `http/api.rs::act` | The actions of `queue` and `history` that M3 builds. Pause, resume and delete go through the dispatcher; a priority is `Store::set_priority` and a wake |

## The job model

A job is one value, `JobRow`, whatever stage it is in, and the stage is a tree that holds only the facts that belong to it. A grabbing job has no content hash and no target, a waiting job has both, a held job has its cause, an active job has at most one server step with the input it stored, and a finished job has its outcome. `domain/lifecycle.rs` has every move between the stages as a method that names the stage it needs and leaves the job as it was when the stage is wrong. The store runs a move on the row it reads and writes the result back, so the lifecycle is in one place and SQL does not restate it.

```mermaid
stateDiagram-v2
  [*] --> Grabbing: add_grab
  [*] --> Waiting: add_job
  Grabbing --> Grabbing: fetch_again
  Grabbing --> Waiting: fetched
  Waiting --> Active: submit
  Active --> Waiting: suspend
  Waiting --> Held: hold
  Active --> Held: hold
  Held --> Held: hold
  Held --> Waiting: release, release_holds
  Active --> Moving: begin_moving
  Moving --> Completed: complete
  Grabbing --> Failed: fail
  Waiting --> Failed: fail
  Held --> Failed: fail
  Active --> Failed: fail
  Moving --> Failed: fail
  Failed --> Waiting: retry
  Failed --> Grabbing: retry
  Completed --> Archived: delete_history
  Failed --> Archived: delete_history
```

`Moving` is `Active` with a server step. `Failed`, `Completed` and `Archived` are `Finished` with an outcome, and `Archived` is a flag.

| Item | Role |
| --- | --- |
| `JobRow`, `Phase`, `QueueState`, `Hold`, `PostStep`, `Outcome`, `Fetched`, `Target` | The plan's types. `Phase` is `Grabbing`, `Queued { nzb, state }` or `Finished(outcome)` |
| `JobColumns`, `JobRow::from_columns`, `JobRow::columns` | The flat row and the one way in and out. `from_columns` reads the columns as a job and writes the job back, and takes it only if the two agree, so a column that another stage owns is an error even where the table's `CHECK`s allow it |
| `FailKind` | What `fail_kind` holds: the engine's `FailureKind` and `SubmitKind` (`from_job`, `from_submit`) and the server's own `FetchFailed`, `AddressRefused`, `NzbLost` and `Duplicate`. `from_job` is `None` for `Interrupted`, which is not a failure |
| `Progress`, `PostInput`, `Completion`, `Failure`, `NzbFacts`, `Report` | What a move takes: what a job fetched and its strikes, the input of a server step, how a job ended, and what history shows of the run |
| `PauseState`, `PauseReason` | The global pause. A user pause, a disk pause, and the end time of a timed user pause, which cannot exist without the user pause |
| `LiveStage` | What the live snapshot says about an active job. Never stored |

Decisions the plan left open:

- **The fetch URL.** The plan's `Grabbing` has no URL, and a retry of a failed fetch needs one. `Phase::Grabbing` holds it, and so does a failed job that has no NZB (`Outcome::Failed::fetch_url`), exactly when it has no NZB. `FetchUrl` holds the key it was added with (`Credential`, `full` or `nzb`) beside the link, prints nothing of the link, and both columns are cleared when the NZB is stored. `Source::Url` keeps the copy with the key blanked.
- **The server step has its input.** `PostStep::Moving(PostInput)` and `PostStep::Running(PostInput)`: the column pair `post_step` and `post_input` is one value, so a step with no input cannot be written.
- **A finished job has a report.** `Outcome::Completed` holds a `Report` of times, bytes fetched and the stage log, and `Outcome::Failed` an `Option<Report>`, because history shows them. All four columns are there or none are. The server writes one for every failure it ends (`Report::failed`: the source and the reason), and the parser still takes a failed row with none.
- **A label** is `JobRow::label`, `ALTERNATIVE` or `DUPLICATE`, set once when `no_dupes` finds a duplicate and kept through every move. The queue shows it first among a slot's `labels`; a retry has none. The `label` column was in the first migration.
- **Archive** is `JobRow::archived`, set only on a finished job. The default history view hides archived rows, and `archive=1` shows only them.
- **A grabbing job pauses, prioritises and fails** like any other, and keeps its place in the queue.
- **The release link** is read (`JobRow::release`) and kept by a retry. It is written by `Adder::file` when the bytes of an upload are those of a release an app downloaded through a link of ours, and by `Adder::grabbed` for a release grabbed at `/api/v1/search`.
- **What the table does not enforce.** The parser refuses 17 shapes the table's `CHECK`s refuse and 53 they accept, among them a target on a grabbing job, a hold with the wrong facts, a server step with no input, and a link with no key it was added with (`ALTER TABLE` cannot add a `CHECK` that reads another column). `shapes.rs` lists all 70 and the tests of the domain and the store hold both to them. One `CHECK` is weaker than the plan: `journal_untrusted = 0 OR outcome = 'failed'` is unknown, so true, for a job with no outcome. The parser refuses that job.
- **One migration after the first.** `002_fetch_credential.sql` adds `fetch_credential`, and gives a link that a version without it was fetching the `nzb` key, which is how it was fetched.

## Store

`src/store/` is the server's state on disk: the data-directory lock, the SQLite database, and the NZB files beside it. `src/domain/` holds the types its columns parse into, which [the job model](#the-job-model) lists.

```mermaid
flowchart LR
  h["add handler"] -->|"stage: write, fsync"| tmp["nzb/tmp/&lt;random&gt;"]
  h -->|"add_job"| ch{{"channel"}}
  ch --> w["writer thread<br/>one connection, owns nzb/"]
  w -->|"1 rename"| nzb["nzb/&lt;content&gt;.nzb"]
  w -->|"2 fsync nzb/"| nzb
  w -->|"3 BEGIN, rows, COMMIT = fsync of the WAL"| db[("fusenet.db, WAL")]
  w -->|"4 answer"| h
  r["queue, job, meta"] -->|"spawn_blocking"| pool["4 read-only connections"]
  pool --> db
```

An add is three fsyncs: the staged file (the handler's), `nzb/` after the rename, and the WAL. A burst of commands shares the last two, because the writer drains its channel into one `BEGIN IMMEDIATE` transaction per wake and answers only after `COMMIT` returned. A read never waits for the writer.

### The folder of a job

`add_job`, `fetched` and `retarget` ask for a folder and get the first free one, `name`, `name.1`, `name.2`, picked by `store/target.rs` on the writer thread inside the savepoint of the command. A folder is taken when a row of any stage, archived history included, has the same `output_dir` and `folder` without regard to case (the job's own row excepted), or when `output_dir/folder` exists on the disk. The base is cut so that base and number fit `fusenet::MAX_FOLDER_BYTES`, which keeps the number out of the engine's own cut. Only the writer writes `job`, and it runs one command at a time, so two adds that want one name cannot both get it.

### Entry points

| Item | Role |
| --- | --- |
| `DataDirLock::acquire(dir)` | The first step of `run`. An exclusive `flock` on `<dir>/fusenet.lock` (creating `dir` at 0700), with this process's pid written in. A second opener gets `LockError::Held`, whose message names the holder's pid |
| `record_listen(dir, address)`, `recorded_listen(dir)` | The server writes the address it bound after its pid, once its listener is up. A reader gets it only while the pid on the first line is alive, and none from a file that is cut or garbled. A new holder rewrites the file with its pid alone |
| `Store::open(lock)` | Opens and migrates the database, sweeps `nzb/tmp/`, starts the writer thread, which keeps the lock until it stops. Blocking: call it at startup |
| `Store::stage(bytes)` | Writes a decompressed, validated NZB to `nzb/tmp/` and syncs it. Returns a `StagedNzb` that knows its content id (`JobId`). Dropping one that was never added deletes the file |
| `Store::add_job(NewJob)` | The writer publishes the file, syncs `nzb/`, looks for a job the new one duplicates and applies `NewJob::dupes` ([`no_dupes`](#duplicates)), picks the job's folder, commits the row, then answers with `Added`: `Queued` or `Failed` with the `Target` the job got, or `Discarded`, which wrote no row. A taken id is `StoreError::DuplicateNzoId`: make a new `NzoId` and add again |
| `Store::job(&NzoId)`, `Store::queue(start, limit)`, `Store::queue_index(&NzoId)` | A job, the jobs that are not finished in dispatch order (priority, then position, then the order added), as `JobRow`, and how many of them run before one job |
| `Store::jobs_in(&[PhaseKind])` | The jobs in any of those stages, in dispatch order. Restart reconciliation reads the grabbing, active, waiting and held rows with it |
| `Store::history(HistoryQuery)` | A `HistoryPage`: finished jobs newest first, with `start`, `limit`, `search` (a case-insensitive substring of the name, ASCII), `categories`, `nzo_ids`, `failed_only` and `archived`, how many rows match in all, and every active job, read in the same transaction so that a job that finishes during the read is in one or the other. A `limit` of 0 or over `HISTORY_LIMIT` (1,000) is 1,000 |
| `Store::history_counter()` | SABnzbd's `last_history_update`. Every move that adds a row to history, takes one out or changes one counts, in the transaction of the move |
| `Store::add_grab(NewGrab)` | An `addurl` job, grabbing, with its real URL, the key it came with, and the copy of the URL with its key values blanked |
| `Store::fetched(&id, Fetch)`, `fetch_again(&id, next_try)` | A grabbing job's NZB arrived: the writer publishes the file like an add and the row becomes waiting, with the NZB's name, the password that name carried, sizes and target, which it answers, judged by `no_dupes` as an add is. Or a try failed: count it and set the next |
| `Store::submit(&id, now)`, `suspend(&id, bytes_done)`, `hold(&id, Hold, Progress)`, `release(&id)`, `release_holds(HoldKind)`, `record_progress(&id, Progress)` | Waiting to active (not while the job is paused, `first_submit` once); active, not in its server step, back to waiting with the bytes the engine had written, its strikes, its place and its pause kept; a cause stops the job, which keeps its bytes and strikes; held back to waiting in the same place, one job or every job held for a cause; bytes and strikes with no change of stage |
| `Store::begin_moving(&id, PostInput)`, `complete(&id, Completion)`, `fail(&id, Failure)` | The engine finished: store the server step and its input; then the outcome. A job that has not finished fails from any stage, and keeps its NZB and target, or its URL if it was fetching |
| `Store::retarget(&id, Target)` | A queued job's folder, until the engine has a work directory for it. Answers the folder it got. Asking again for the job's own folder keeps it, so after `OutputExists` the same call takes the next number |
| `Store::retry(&old, new, now, password)` | One transaction: the new job (last in the queue, the same NZB and target, or fetching again, with a `password` that is not empty first in its list) and the old row gone. A taken `new` is `DuplicateNzoId` and the old row stays. [`Retrier`](#the-reads-and-the-history-side-m9) is its caller |
| `Store::set_paused(&id, bool)`, `set_priority(&id, Priority)`, `move_job(&id, Place)` | One job's pause. A priority, which puts a job that changes first among `Force` and last among the rest, and says how many jobs run before it. First or last within its priority |
| `Store::delete_queued(&[NzoId])`, `delete_history(&[NzoId], Removal)` | Delete or archive. Each gives back the rows it removed as `Removed`, with whether another row has the same target (any stage, archived included, the folder without regard to case) and whether another unfinished row has the same NZB. Removing folders and work directories is the caller's. An id that is not there, or not in that list, is skipped |
| `Store::distrust_journals()` | The power-loss rule's mark: every failed job that has an NZB gets `journal_untrusted`. Says how many it marked, so a rerun says 0 |
| `Store::pause_state()`, `pause_user(until)`, `resume_user()`, `set_disk_pause(bool)` | The global pause in `meta`, each change read and written inside the writer's transaction |
| `Store::meta(key)`, `Store::set_meta(key, value)` | The `meta` table, by `MetaKey` (`LinkSecret`, `BootId`, `CleanExit`, `CategoriesSeeded`, `SetupTokenHash`, `CredentialsDigest`, and the rest of the plan's keys). The doc of `MetaKey` says each value's format |
| `Store::delete_meta(key)` | Removes a `meta` key |
| `Store::add_server_days(Vec<DayCount>)`, `server_days()`, `server_sums(Calendar)` | `server_day`: each run's share of the bytes and articles a server sent is added to its row for the UTC day (never compared with it), every row oldest day first, and the four sums of the history header in one read |
| `Store::retain_history(HistoryRetention, now)` | The writer deletes the finished jobs the setting lets go of, archived ones included, oldest first, and gives each back as a `Removed` |
| `Store::create_session(hash, now)`, `session(hash)`, `touch_session`, `delete_session`, `delete_sessions`, `delete_expired_sessions` | The UI's sessions, by the SHA-256 of the cookie's token |
| `Store::add_warning(at, kind, text)`, `Store::clear_warnings()` | A row of the `warning` table, and every row of it removed (it says how many there were) |
| `Store::recent_warnings(limit)` | The newest `limit` rows of it, oldest first, as `WarningRow` |
| `Store::nzb_path(&JobId)` | Where the NZB of a job is |
| `Store::record_search`, `record_event`, `release_by_id`, `release_by_guid`, `event_times`, `indexer_state`, `save_caps`, `save_health` | An indexer's searches, events, caps and health: [the indexer client](#the-indexer-client). `release_by_guid(indexer, guid)` is how a grab finds the release a search listed |
| `Store::record_grab(GrabRecord)`, `release_for_content`, `link_release` | A download (the NZB file, the `grab` row, the release's content and the event in one transaction), the release a content was grabbed as, and naming it on a job |
| `Store::prune(now)` | The hourly prune, run by the writer after the other commands of its batch |
| `Store::stats()` | Transactions and commands the writer has run |
| `Store::shutdown()` | Commits what was sent before it, closes the database, releases the lock, answers. Later writes get `StoreError::Closed` |

A move that the job's stage does not allow is `StoreError::JobMoved { wanted, found }`, a job that is not there `StoreError::NoSuchJob`, and neither writes anything. The caller read the row before it moved it, so a `JobMoved` means the row changed since: read it again.

What each step of [HP2](../../docs/web-server/plan.md#hp2-queue-ownership-and-crash-safety) asks of the caller, in the order the plan gives:

| Step | Calls |
| --- | --- |
| Submit | `submit`, and only after it returns, `Engine::submit`. The commit comes first, so a crash leaves an active row and nothing submitted |
| Engine finishes | `begin_moving` with the input, then `Engine::acknowledge`, the renames and the syncs, then `complete` |
| A stop with a cause | `hold` with the bytes fetched and the strikes, or `record_progress` for a resubmit with a strike |
| Suspend | `suspend` with the bytes fetched, and only after it returns, `JobControl::suspend` (the crash point `after_suspend_commit` is between them). The end of the job as `Suspended` writes nothing |
| Retry | `Engine::discard` first if the old row's `journal_untrusted` is set, then `retry` |
| Delete with files | `delete_queued` or `delete_history`, then the folder or `Engine::discard` as `Removed` allows. The row goes first, so a crash leaves a folder and no row that points at nothing |
| Power loss | `distrust_journals`, `Engine::discard` and `record_progress` of zero bytes and zero strikes for every unfinished row with a work directory, all before the new `boot_id` is stored, so a crash in the middle runs the rule again |

Startup order, as the plan has it: lock, `Store::open` (creates the database at 0600, WAL, `synchronous=FULL`, `foreign_keys=ON`, `cache_size=-512`, runs the migrations, sweeps `nzb/tmp/`), then the rest.

### On disk

| Path | Mode | Written by |
| --- | --- | --- |
| `<data_dir>/fusenet.lock` | 0600 | `DataDirLock` |
| `fusenet.db`, `fusenet.db-wal`, `fusenet.db-shm` | 0600 | the writer's connection. The database is created empty at 0600 first, because SQLite gives the other two its mode |
| `nzb/`, `nzb/tmp/` | 0700 | `Store::open` |
| `nzb/tmp/<random>` | 0600 | `Store::stage`; swept at every open |
| `nzb/<content hex>.nzb` | 0600 | the writer thread only |
| `backups/fusenet-v<N>-<epoch>.db` | 0600, in a 0700 directory | the migration runner: `VACUUM INTO` a file created empty first, synced, before a migration changes a database that holds data |

Modes are converged at every open, so a directory an older run left looser is fixed. An existing `data_dir` keeps its mode, because `/config` belongs to the operator.

### Changing it

- **A migration.** Append a file to `src/store/migrations/` and its `include_str!` to `MIGRATIONS` in `migrate.rs`. Never edit one that has shipped. Each migration runs in its own transaction with the `user_version` bump. A database from a newer build is refused untouched.
- **A move of one job.** A method on `JobRow` in `domain/lifecycle.rs`, with its row in the move table of `domain/lifecycle/tests.rs` and of `tests/lifecycle.rs`, and a `Store` method in `commands.rs` that runs it with `job::apply`.
- **Another write.** `Store::sql` runs a function over the writer's transaction inside a savepoint, so a command that fails after its first statement leaves nothing behind and its neighbours in the batch commit. A write that carries an NZB file (`fetched`) builds its `Sql` with the staged file, which the writer publishes first. A write that needs its own arm in `apply` and `refuse`, as the sessions do, adds a variant to `Command` in `writer.rs`.
- **A read.** A function over `&Connection` in `job.rs`, `history.rs` or `meta.rs`, called through `Readers::read`.

### Tests

| File | What it proves |
| --- | --- |
| `src/domain/` unit tests | The `nzo_id` generator and parser (including every id in `fixtures/sabnzbd-api/`), the number and text conversions. `row/`: every stage a job can be in survives its columns, and each of the 65 shapes in `row/shapes.rs` that no stage writes is refused. `lifecycle/`: every move on every stage, which ones land, that a refused one changes nothing, and that a move that lands leaves a job the table can hold. `fail_kind.rs`: every engine kind maps to the text the engine gives it. `pause.rs` |
| `src/store/job/tests.rs` | The table takes every stage and reads it back as the same job, refuses the shapes its `CHECK`s cover, and a row it took that no stage writes is `CorruptRow` when read, never a job. The names of the columns match the table's, and a write leaves the columns the server does not use as they were |
| `src/store/migrate.rs` unit tests | The schema from empty, reopen changes nothing, a newer database is refused, an upgrade leaves a private backup, a failed migration undoes itself, and the `job` table's `CHECK`s refuse the states the plan rules out |
| `tests/store.rs` | Open, restart, group commit (64 commands queued behind a busy writer commit in at most two transactions, with no sleep), reads while the writer is stuck, `shutdown`, file modes of the database |
| `tests/jobs.rs` | Add and read back, queue order and paging, a taken id, identical content, the sweep, a cancelled request leaving no file, modes of `nzb/` |
| `tests/lifecycle.rs` | Every move through the store on a job in each of 12 stages, reached by the store's own commands: it lands from the stages the lifecycle names and is `JobMoved` from the rest with the row unchanged. A job's whole life, what a hold and a release keep, the fetch URL kept and dropped, a retry of a failed fetch, a stale command in a batch failing alone, two tasks racing to submit, and every stage surviving a restart |
| `tests/history.rs` | Order and ties, paging and the total, the cap of 1,000 on 1,005 rows, each filter and the filters together, the archive view, the counter, deletes giving back what they removed and the shared flags, retry's place in the queue and a taken id, and the power-loss mark |
| `tests/queue_control.rs` | Priority and position as SABnzbd places them, equal positions, and the reads by stage |
| `tests/pause.rs` | The global pause, its end time, concurrent changes, a restart, and a stored pause nobody wrote |
| `tests/lifecycle_crash.rs` | Real children killed at random moments while they take jobs through scripted lives: after each kill the database recovers, every row is a job, no job is behind a step it was told, a retry left exactly one of its two rows, and the history counter is at least the rows in history |
| `tests/lock.rs` | The lock against a second process (the test binary runs itself), a killed holder, the pid in the message, the address a server records and when a reader finds it |
| `tests/store_crash.rs` | Real children killed with SIGKILL at random moments lose no acknowledged add and leave a database that recovers (about 2 s). Under `strace -f -y`, an add is acknowledged only after its three syncs. A kill test cannot see a missing fsync, so each of the two catches what the other cannot. The strace test skips with a message where `strace` is missing or may not trace |

Run them with `cargo test -p fusenet-server`.

### Not built yet

- The bulk deletes (`all`, `failed`, `completed`).
- The deletion of an NZB file the moment its job is gone: the hourly prune of [the indexer client](#the-indexer-client) removes it within a day, and the file of a link whose job was deleted in the meantime goes the same way.
- The `Moving` to `Running` step with a script (M11).
- Commands for `app_remote`. The schema has the table.
- S4 ran on NVMe only. Run it again on the spinning disk or the Unraid share before the add path is called done ([S4](../../docs/web-server/spikes.md#s4-store)).

## The dispatcher

One task decides what the engine runs. It is the only caller of `Engine::submit`, and the only sender of `pause`, `resume` and `cancel` to a job. Handlers send it commands and wake it, and it answers after the change is in the store. The rule it follows is pure and sits in [`domain/dispatch.rs`](src/domain/dispatch.rs): one `match` branch for each row of HP1's "From M4" column (which replaced the M3 column, so the serial rule is gone, not a mode), HP1's `SubmitError` table and HP20's outcome table.

```mermaid
flowchart TB
  h["handlers: wake(), pause_job, pause_all, delete_queued, delete_history"] --> d
  slot["engine slot"] --> d
  d["Dispatcher task: read rows and pause, ask the rule, act"] -->|"store.submit, then Engine::submit"| f["follower task per job: wait(), events(), progress()"]
  f -->|"Ok: sync, begin_moving, acknowledge, renames, sync, complete"| st[("store")]
  f -->|"Err: Followed::Ended"| d
  d -->|"suspend: commit waiting, then JobControl::suspend"| f
  d -->|"hold, record_progress, fail"| st
  d -->|"check_article, one at a time"| p["probe task"]
  p --> d
  f --> b["Board: live snapshot, 1 Hz broadcast"]
```

Every pass reads the rows and the pause from the store and decides again, so a pass is safe to run as often as an event asks, and a restart is the same pass: an active row that nothing in this process runs is submitted again (the engine resumes from its journal), or finished from its stored input when it is in its server step. A pass that gives a row an engine job reads the world again, so a user's pause that was committed and not yet honoured (a crash between) suspends the job the start gave back.

What the rule reads of the engine's job is its own `Progress` (`first_pass`, the bytes and the speed) and how long ago this process submitted it. HP1's table, from M4:

| Event | The dispatcher |
| --- | --- |
| No active job, an engine, no row held for `servers` | Submits the head. Under the global pause only a `Force` job is a head |
| The user pauses the active job | In its first pass: commits waiting and paused with the bytes, suspends, submits the next head. Past it: commits the flag, and the job runs on to history |
| A strictly higher priority waits | Suspends the active job once it has run 30 s and has more than 60 s left, in its first pass; until then the pass says when to look again (at the 30 s mark, then every 5 s) |
| A `Force` job waits under the global pause | Suspends the active job in its first pass at once, with no timing rule |
| The active job is verifying, repairing, extracting, fetching recovery volumes or publishing | Never suspends it |
| `wait()` ends `Suspended` | Writes nothing: the row was committed first |

| Item | Role |
| --- | --- |
| `Dispatcher::start(Inputs { store, engine: EngineSlot, rules, timing })` | Runs the power-loss rule if it is owed and an engine exists, fails queued jobs whose NZB file is gone, logs the orphans, and starts the task. Returns the handle. A grabbing row is not its to touch: the fetcher reads `Store::jobs_in(&[PhaseKind::Grabbing])` itself |
| `wake()` | After an add, a fetched NZB, a priority or a position. Cheap, and many calls make one pass |
| `pause_job(&id)`, `resume_job(&id)` | The store's `set_paused`, then a pass. The active job in its first download pass is suspended: its row is waiting and paused, and the next job is submitted, before the call answers. Past its first pass the job is not stopped, and the pause is only the flag. Resuming a suspended job makes it a candidate again, and the flag of a job that kept the slot is cleared |
| `pause_all(until)`, `resume_all()` | The store's global pause (`until` is `pause_int`), and the engine's job paused in place with it, unless it is `Force`. A timed pause ends by itself. Under the pause only a `Force` job is submitted, and one that waits suspends a job that is in its first pass |
| `delete_queued(ids, Files)` | A job that is not finished: waiting and held rows (a suspended job is one) go with their work directory (`Files::Delete`) or leave it as an orphan; the active one is cancelled, its follower awaited, and then its row goes, and its folder if it finished anyway. A row in its server step is left to `delete_history` |
| `delete_history(ids, Removal, Files)` | A finished row is deleted or archived, with the folder of a completed job (only from inside `complete_dir`, and not when another row names it) or the work directory of a failed one (not when another job has its NZB) with `Files::Delete`. A row in its server step is waited for; one the engine is verifying, repairing or unpacking is cancelled |
| `orphans()` | The engine's work directories that no job has, for `/native/v1/orphans`. They are logged at start and never deleted |
| `board()` | The live snapshot: `view()` is the speed, the engine's job with its stage and bytes, and the holds; `subscribe()` gets a new view at most every second and only after a change |
| `stop()`, `stopped()` | `stop` before `Engine::shutdown`: nothing more is submitted or held. `stopped` after: the followers have committed what finished. A job that ends `Interrupted` stays `active` |
| `begin_run(&store, boot_id)` | The start of a run, which `serve::run` calls first: stores `clean_exit = 0` and the boot id, and the power-loss marker when the machine rebooted after an unclean stop |

`follow.rs` owns each job's `wait()`, reads its events (a server in trouble becomes one `warning` row for each server and kind in a run) and samples its progress into the `Board`. The dispatcher takes a job off the board only after the store has what came of its run, so a job the engine fails while it verifies stays in history from that stage to `Failed`. `post.rs` is the server step: it syncs the files the engine published, commits `post_step` and `post_input`, acknowledges the engine, makes the renames, syncs every file, directory, the job folder, `output_dir` and its parent, and only then commits `Completed`. [Deobfuscation and permissions](#the-server-step-and-the-numbers-m5) are in `post.rs`.

### What an end or a refusal does

| What happened | The row |
| --- | --- |
| `wait()` is `Ok` | The server step, then `Completed` |
| `Suspended` | Nothing. The dispatcher committed the row as waiting before it asked the engine to suspend, and the next pass submits the head |
| `AllServersFailed` | Held for `servers`. Probed after 30 s, 1, 2, 5 and 10 minutes, then every 10, by `check_article` on the first segment of the largest file of the first held job. A server that answers, with a body or a `430`, releases every `servers` hold |
| `ServersFailed` | Probe at once, with the job still `active`. No answer: held for `servers`. An answer: submit again with a strike |
| `DiskFull`, or `Io` with `ENOSPC` | Held for `disk` with the bytes left and the file's directory. Released when that disk has the room and `download_free` on top, looked at on every pass and every 5 s |
| `Io` with `EIO`, `SubmitError::Io` | Held as `busy` with a strike and a warning, tried again after 30 s |
| `SubmitError::AlreadyRunning`, `WorkDirInUse` | Held as `busy`, no strike, tried again after 30 s |
| `SubmitError::DiskFull` | Held for `disk`, and the next head that fits is dispatched |
| `SubmitError::OutputExists` | With no work directory for the NZB: the next free folder number is committed and the job submitted again. With one: failed, "output folder occupied" |
| `Interrupted`, `SubmitError::EngineShutDown` | Nothing. The row stays `active` for the next start |
| anything else | Failed with the error's kind and text |

A strike is an end with no new bytes since the last: one, two, and the third fails the job with what the cause says (the verdict's kind and text for `ServersFailed`, SABnzbd's disk text for a disk). An end with new bytes starts the count again at that end, so a job that makes progress through a flapping server is never failed. Nothing writes a failed row while a hold lasts.

### The start of a run

1. `begin_run` runs before the settings build the engine. A reboot after an unclean stop writes the `power_loss` marker in `meta` first, then `clean_exit = 0` and the new boot id, so no crash leaves the new boot id without the marker.
2. `Dispatcher::start` runs the power-loss rule when the marker is set and an engine exists, or the first pass after the engine arrives does: `Engine::discard` for every waiting, held and active job's work directory, progress and strikes to zero, `distrust_journals` for the failed jobs that a retry could resume, then the marker goes. A crash in the middle runs it again. A job in its server step is left alone, because its files were synced before the step was stored.
3. Queued jobs whose NZB file is gone are failed `nzb_lost`. Work directories that no row has are logged and listed by `orphans()`.
4. The first pass: the active row is submitted again, or, when it is in its server step, `post::Step::resume` runs from its stored input. Each rename is skipped when its source is gone and its target there, a source and a target that both exist fail the job rather than replace a file, and a missing file fails it.

The crash points are `after_first_submit_commit`, `after_wait_ok`, `after_post_step_commit`, `after_acknowledge`, `mid_rename`, `before_outcome_commit`, `after_complete_commit`, `after_suspend_commit`, `mid_delete` and `mid_power_loss`; the engine's `mid_post` and `mid_publish` are reached in the same process.

### Decisions the plan left open

- **A stop with no new bytes counts from the first end.** The plan's e2e says two resubmits and then Failed, so the third end fails the job, whether or not the first one fetched something. New bytes start the count at 1.
- **A servers hold costs a strike**, as any other end does. A night of failing probes costs nothing, because no job ends meanwhile.
- **Orphans are listed and kept**, as the plan's restart sequence says, not discarded.
- **The power-loss marker** (`MetaKey::PowerLoss`) lets the rule wait for an engine that does not exist yet and survive a crash in the middle. A job in its server step is left out of it.
- **Files are synced before `post_input` is committed**, so a row in its server step after a power loss has data that reached the disk, and only directory entries can be missing, which the redo makes. The plan syncs after the commit.
- **`output_dir`'s parent is synced as well**, in case a category's folder was made for the job.
- **A queue delete of the active job removes its work directory** with or without `del_files`, because the engine's `cancel()` does. A job that was suspended is waiting, so `del_files` decides, as for any queued job.
- **`OutputExists` re-pick** is one call, `Store::retarget` with the target that was refused. The store numbers it past the disk and every other row (`folder.1`, `folder.2`, ...), and only when the engine has no work directory for the content, because a job with one is continuing its own publish into its own folder.
- **A server step that fails** (a file lost, a rename that would replace one, an I/O error) fails the job `io`, with its folder as `storage`.
- **The live view** carries what the store does not: stage, bytes, speed. The holds in it come from the same read of the store the dispatcher decided on.
- **`Engine::work_dir()`** is new: the dispatcher needs the directory the engine was built with to name where a failed job's files are and to tell whether the engine has begun a job.
- **The row is committed before the engine suspends.** HP2's order, so a crash after the commit leaves a queued job with its work and its journal (`after_suspend_commit`). A job that ends another way in the window (an error, its last article) finds its row waiting: the error is dropped and the next submit meets it again, and an engine that finished the job answers the next submit with its record (`finished_earlier`).
- **A suspend needs no other job.** The user's pause of the only job suspends it too, which frees its connections.
- **A job's age starts when this process submits it**, so a job that was suspended and resumed waits another 30 s before a higher priority can take the slot again, which keeps two jobs from trading the slot back and forth. It has run long enough at 30 s exactly (`at least 30 s`) and has too little left at 60 s exactly (`more than 60 s`). A job with no speed (it is paused in place, or has not started) counts as having more left.
- **`Force` is exempt from the global pause**, the user's and the disk's alike: it is submitted under it, and is not paused in place. The engine's own disk check at submit still holds a `Force` job that does not fit. A `Force` job does not suspend another `Force` job, and a higher priority that is not `Force` is no candidate under the pause.
- **Nothing preempts while a row is held for the servers**, because no other job would be delivered either.
- **The M3 column is gone as code.** `tests/dispatch_rule.rs` has a case for each row of the table at M4, and the rows where the columns agree keep the cases they had.
- **A changed server list probes at once.** `EngineSlot::servers_changed` drops a probe that asked the old list and asks the held queue again with the new one.

### Tests

| File | What it proves |
| --- | --- |
| `tests/dispatch_rule.rs` | One case for every row of HP1's "From M4" column, HP1's `SubmitError` table and HP20's outcome table, the strike count, the numbered folder, and the probe's article. The preemption rule is held at its boundaries (30 s, 60 s, no speed, the timing the world names, a job past its first pass, a row held for the servers, a paused or owned or equal candidate) |
| `tests/dispatch_suspend.rs` | The rows of M4 against a real engine and server: a pause suspends the job and frees the slot (the row waiting and paused with its bytes, the next job running, nothing fetched meanwhile, no failure and no warning, at most the articles in flight fetched again, a restart, a delete with and without `del_files`); a higher priority takes the slot after the timing rule, by the rule's own timer; a job with little left keeps it; a `Force` job takes the slot under the pause and the pause then holds the rest; a `Force` job that has the slot is not paused in place; and, in a repair's recovery fetch (the `dod2-repair` fixture, six articles missing, a server that answers after 600 ms), a pause, a higher priority and a `Force` job do not stop the job |
| `tests/dispatch_cleanup.rs` | What a delete leaves to remove from the disk: for a queued, a cancelled, a finished-anyway, a completed and a failed job, with and without `del_files`, with a folder or an NZB another row shares, and the folders a delete may never touch |
| `src/live.rs`, `src/post.rs`, `src/dispatch/timing.rs` unit tests | Stage mapping and the one message for a burst of changes; the rename rule, the directories to sync, the `pp` mapping; the plan's probe schedule |
| `tests/dispatch.rs` | A job runs to `Completed` with files that match the post and nothing left in the work directory; history never shows `Completed` before the folder is whole; priority and position order with two jobs never at once; the queue's pause keeps the slot with the job paused in place, and resuming it runs it on; a user's pause survives a pause and a resume of the queue; a timed pause; no engine, then an engine with no restart; queue delete of the active job; history deletes with and without `del_files`; the live view |
| `tests/dispatch_holds.rs` | A queue held for the servers with its next probe an hour away is probed at once with the new list when the servers change. Three queued jobs under a refused login, under a server that drops every body and under one that closes every session: all held under their ids, history empty, all complete when the fault clears. A job whose own articles fail while the servers answer: two resubmits, then Failed `incomplete`, never held. A disk hold released when the room returns while a job that fits runs. A busy hold with no strike. A held job deleted with its work directory |
| `tests/dispatch_restart.rs` | A graceful stop and a start resume the active job under its id. A job in its server step finishes from its stored input, with each rename made once, and fails rather than replace or lose a file. A lost NZB file. Orphans are kept. `begin_run` for each combination of clean exit and boot id. The power-loss rule: every article fetched again, strikes and progress gone, a failed job's files kept and its journal marked; a job a user pause suspended loses its files and its progress and keeps its pause (V8); not applied after a clean stop; waiting for an engine |
| `tests/dispatch_crash.rs` (feature `crash-points`) | A child process aborts at each point above, the parent reads the state the plan's table gives, a second child ends the job `Completed` under the same id with files that match, one history row and no work directory. `after_suspend_commit` leaves a waiting, paused row and its work, and the resume completes it. `mid_delete` leaves a folder and no row. `mid_power_loss` leaves the marker, and the third run downloads from nothing |

Run the crash suite with `cargo test -p fusenet-server --features crash-points --test dispatch_crash`, and the holds and the power loss through the binary with `cargo test -p fusenet-cli --features crash-points --test serve_holds --test serve_suspend --test serve_servers`. The same rows of M4 through the binary and the SABnzbd API are `fusenet-cli/tests/serve_suspend.rs` (its preemption test needs `--features crash-points` too, for the quick clock), and a server edit that releases a held queue with no restart is `serve_servers.rs`. The tests in `dispatch_holds.rs` and `dispatch.rs` use `/dev/shm` for the work and complete folders when it exists, because the disk-hold test fills the disk and needs one that few write. It takes a `fusenet_testserver::DiskFiller`: a lock on `/dev/shm` that no other filler of the machine holds meanwhile, a filler of at most a quarter of the free space, and a job size read after the filling (the free space with the filler plus half of it), so a test that uses or frees less than half of the filler at the same time changes no verdict.

## The server step and the numbers (M5)

What the run side of the downloader does to a finished job, and what it keeps count of.

| Where | What |
| --- | --- |
| `post/deobfuscate.rs` | `renames(files, folder)`, a pure planner over the published files and their sizes. The largest file's stem (its name before the last dot) must be 16 or more hex digits, or 24 or more base32 characters, with at least one letter and one digit. That file and every file in its directory that has the stem (`<stem>.mkv`, `<stem>.en.srt`, a bare `<stem>`) become the folder's name followed by what came after the stem. Nothing is planned when a new name is taken by a file of the post (in any case) or would pass 255 bytes |
| `post.rs` | `plan` puts the renames in the step's input, which `begin_moving` commits with `post_step` before the first rename, so a restart makes what is left of the same plan (the crash point `mid_rename` is in the loop). History's `Moving` stage says each rename |
| `post/permissions.rs` | `apply(folder, mode)` after the renames, before the syncs: the folder and every folder under it get `mode`, every file `mode` without its execute bits. A folder is changed before it is read, a link is never followed, and the walk keeps its own list of folders. A path it cannot change is a `warning` row, not a failed job |
| `dispatch/hold.rs`, `domain/watchdog.rs` | The disk watchdog: every `Timing::disk_recheck` (5 s) `judge` reads the free space of the work and complete disks against `download_free` |
| `http/sab/speed.rs`, `http/api.rs` | `config&name=speedlimit` and `set_pause` |
| `follow.rs`, `store/stats.rs`, `domain/stats.rs`, `http/sab/stats.rs` | `server_day`, `server_stats` and the sizes of the history header |
| `dispatch/remove.rs`, `store/moves.rs` | `history_retention` |

The dispatcher reads `[downloads]` through one closure, `DownloadRules` (`Inputs::rules`): the complete folder it deletes from, `permissions`, `download_free`, `history_retention` and the enabled servers' names. It reads it when it needs a value, so an edit that the server reloads is the next job's, or the next look at the disks', with no restart.

### The disk watchdog

```mermaid
flowchart LR
  tick["every 5 s, and every pass that finds it due"] --> read["free space of the work disk and the complete disk"]
  read --> judge{"watchdog::judge"}
  judge -->|"a disk under download_free, not paused"| pause["store the disk pause, one warning"]
  judge -->|"every disk over download_free + 10 %, or no setting"| resume["lift the disk pause"]
  judge -->|"otherwise"| keep["leave it"]
  pause --> rule["the rule: a Force job runs, the active job is paused in place, nothing is submitted"]
```

A disk pause is the global pause's `disk` reason, so the user's pause and `pause_int` do not undo it and it does not set the `paused` of `queue`. Verify, repair, unpack and publish are not stopped by it, because the engine's pause does nothing in them. A disk hold is released when its disk has what the job needs and `download_free` on top, so a job is not released into the pause its own files would cause. The pause is stored, so a restart keeps it and judges it by the same rule.

### The speed limit and `pause_int`

`config&name=speedlimit&value=V` reads `V` as SABnzbd's `limit_speed` does: a number from 1 to 100, or one with a `%`, is a share of `bandwidth_max`; any other number is bytes a second, with `K`, `M`, `G`, `T`, `P` in 1024s (`2M` is 2,097,152); `0`, nothing and words lift the limit. The rate is written to `rate_limit` in the settings file through the config writer, which applies it to the engine (`Engine::set_rate_limit`), so the running job follows within two seconds and a restart keeps it. `speedlimit` and `speedlimit_abs` of `queue` and `fullstatus` are derived from the file (the percent is `rate_limit` over `bandwidth_max`, at most 100). `config&name=set_pause&value=N` is the global pause until now plus `N` minutes (`pause_all(Some(until))`), which `pause_int` counts down as `M:SS` and a restart keeps; 0 or less resumes, as in SABnzbd.

### The numbers

The follower of each job adds what the servers sent in its run to `server_day`: every `Timing::stats_flush` (5 s) and when the run ends, however it ends, from `Progress::server_bytes` and `server_articles`. It writes the difference from what it has written, because the engine counts each run from zero, so a job that is suspended and resumed counts each run on its own and the sums are the servers' own (E-F18). A row is `(server, UTC day)` with the bytes, the articles asked for and the articles that arrived. A server is counted under the `name` of the enabled `[[server]]` with its host and port, or `host:port` when the settings have since dropped it. `mode=server_stats` is the sums over all servers and, for each configured server and each that has days, its sums, its bytes by day and its articles by day, with today at zero for a server that sent nothing. The history header's four sizes are one SQL read of the same rows (`Store::server_sums`).

### Retention

`history_retention` is applied when a job has ended, when the setting differs from the one history was last pruned to (the watchdog's five-second look reads an edited file), and once an hour. `days:N` lets go of the finished jobs that finished before now less N days, and `number:N` of all but the N that finished last. The folder of a completed job is never removed, because it is the user's whatever history says. What the engine left for a failed one (its work directory) is discarded with its row, unless another job that is not finished has the same NZB (`Files::Leftovers`).

Decisions the plan left open:

- **What looks random.** HP4 says "a long hex or base32 run". It is 16 or more hex digits or 24 or more base32 characters, either with a letter and a digit, so that a word (all letters) and a number (all digits) never pass. Names that PAR2 restored have no such stem, so "skipped when PAR2 already restored names" needs no check of its own.
- **Siblings keep the rest of the name.** `<stem>.en.srt` becomes `<folder>.en.srt`, not `<folder>.srt`, and a file in another directory is not a sibling.
- **A taken name stops the whole plan,** rather than renaming some files and leaving the post half named.
- **Permissions.** Files get the mode without its execute bits (a movie is not a program); folders get it whole. `FileMode` already requires the owner's read, write and execute. The mode is the settings' at the time of the step, so a restart applies the file as it is then.
- **A chmod that fails is a warning,** not a failed job: a share that does not take it loses no download.
- **The watchdog checks the work disk the engine was built with** and the complete folder, every five seconds whatever else the dispatcher is doing. With `download_free` unset it does nothing but lift a pause the setting once made.
- **A speed limit is saved in `rate_limit`** (an absolute rate in bytes a second, as text), not kept in memory, so the file stays the authority and a restart keeps it. The config writer must be able to replace the file: otherwise the answer is `{"status":false,"error":"the settings file could not be written"}`, which is not a text of SABnzbd's.
- **A percent with no `bandwidth_max`** changes nothing and writes a `warning` row, and the answer is `true`, as SABnzbd's is; the warning is the explanation.
- **Statistics.** A day, a week (from Monday) and a month are UTC (Q41). The articles counted are those answered, intact or missing: one that broke off on the wire, or is asked for again after a failure that may pass, is in neither. A crash loses at most the last five seconds of a run.
- **Retention counts archived rows** with the rest and deletes them with the rest, so an archive does not grow for ever; and it deletes the row, never the folder.

### Tests

| File | What it proves |
| --- | --- |
| `src/post/deobfuscate.rs` unit tests | What counts as random, the largest file and its siblings, nested files, a taken name in any case, a name that would not fit |
| `tests/dispatch_post.rs`, `tests/dispatch_crash.rs` | An obfuscated post is published under the folder's name with its bytes unchanged, and history says what was renamed; a post with its own names, and one with a file named for the folder, are left alone; permissions are on the folder and its files when history says `Completed`; an abort at `mid_rename` of a real deobfuscation leaves the whole plan stored and one rename made, and the next start makes the other |
| `tests/post_permissions.rs` | The mode on a real tree: folders whole, files without execute bits, to any depth, twice, a link not followed, a closed folder opened, a missing folder a refusal |
| `tests/dispatch_disk.rs`, `tests/dispatch_holds.rs`, `src/domain/watchdog.rs` | `download_free` above the room pauses downloading with one warning and a job waits, the pause is lifted only a tenth over, a job that downloads is paused in place and goes on, a removed setting lifts the pause, a `Force` job runs under it; a disk hold is released only with `download_free` on top |
| `tests/server_day.rs`, `tests/dispatch_stats.rs`, `src/domain/stats.rs`, `src/follow.rs` | Adding to a row never replaces it (64 tasks at once), the sums of the database are the sums of the rows at every boundary, the calendar at midnight, across a year and on a leap day; a completed, a failed and a suspended and resumed job are counted, and the sums are the test server's own byte count and BODY requests; bytes are in the store while a job downloads |
| `tests/history_retention.rs`, `tests/dispatch_retention.rs` | `days` to the second, `number` with ties, archived rows, nothing unfinished touched, the counter; as a job ends, as the clock passes and as the setting is edited, with a completed job's folder kept and a failed job's work directory gone |
| `fusenet-cli`: `serve_speedlimit.rs`, `serve_post.rs`, `serve_watchdog.rs`, `serve_stats.rs`, `serve_retention.rs`, `sab_conformance.rs` | The binary: the news server's byte count follows a limit within two seconds of each change; deobfuscation and permissions in history and on the disk, a reload changing the mode of the next job; the 9 PB setting pausing the queue and lowering it going on; the sums across a suspended and resumed job, two servers and a restart; `number:2` and an edit to `number:1`; and the recordings of `config_speedlimit_*`, `config_set_pause` and `server_stats` replayed |

## `set_config` and `del_config` (M9)

`mode=set_config` and `mode=del_config` change the settings file for the full key, and for no other credential (the NZB key gets the 403 of any mode of level 3). They are the one way the SABnzbd API writes settings besides the speed limit, and they write what the plan's allowlist (S-B12) says and nothing else.

```mermaid
flowchart LR
  req["set_config / del_config"] --> read["sab/set_config.rs: the allowlist"]
  read -->|"not allowed, invalid value, expects one parameter"| ans["answered at once"]
  read -->|"ConfigChange"| run["writer.run on the writer thread"]
  run --> apply["config_edit::apply on the file as it is now"]
  apply --> parse["Settings::parse, then replace the file, then Live::apply"]
  parse -->|"refused"| inv["invalid value, file untouched"]
  parse -->|"not written"| ns["the settings file could not be written"]
  parse --> get["answer = get_config on the snapshot that is now live"]
```

`ConfigChange` (`src/config_edit.rs`) is the allowlist as a type: it can name a category's `name`, `dir`, `pp`, `priority` and `newznab`, the deletion of a category other than `*`, and the `[downloads]` keys below, and nothing else, so no path outside the category rule, no script, no key or password and no server can be written whatever a request says. `sab/set_config.rs` is the only reader that makes one. `apply` edits the TOML document in place (a key that is there keeps its place and the comment after its value, one that is not is added after the others of its table, a key set to what it was changes no byte), and `Settings::parse` checks the result before `ConfigFile::edit` replaces the file.

| Section | Keyword or field | What it takes | The file gets |
| --- | --- | --- | --- |
| `categories` | `keyword`, else `name` | A category, matched without regard to case. A new one is stored in lower case, as SABnzbd stores it | `[[category]] name`, after the others |
| | `dir` | Folder names joined by `/`: none empty, `.` or `..`, none over 255 bytes, no control character or backslash | `dir` |
| | `pp` | 0 to 3, or empty to take it out (the category then takes `*`'s) | `pp` |
| | `priority` | -100 (default), -1, 0, 1, 2 | `priority = "default"`, `"low"`, `"normal"`, `"high"`, `"force"` |
| | `newznab` | A comma list of numbers, empty to take them all out | `newznab = [..]` |
| `misc` | `no_dupes` | 0 to 4: off, discard, pause, fail, tag | `no_dupes` |
| | `history_retention_option` | `all`, `days-delete`, `number-delete` | `history_retention` |
| | `history_retention_number` | 1 or more | `history_retention` |
| | `history_retention` | `30d` or `500`, the one text of before 4.5 | `history_retention` |
| | `download_free`, `bandwidth_max` | A size or a rate; empty takes the key out | whole bytes as text, as the speed limit writes `rate_limit` |
| | `default_pp` | 0 to 3 | `default_pp` |

`del_config` takes `section=categories` and a `keyword`. Every other section, keyword and field is `{"status":false,"error":"not allowed"}` and changes nothing: `servers`, `rss`, `sorters`, a category's `script`, `order` and `newzbin` (one of them in a request refuses the whole request), `complete_dir`, `download_dir`, `scripts_dir`, `local_roots`, `watch_dir`, `addurl_allowed_hosts`, every key, password and auth setting, a keyword that does not exist, and a keyword in another case. A repeated parameter counts once, its first value. `set_config_default` is still `not implemented`.

Answers:

- `set_config` on a category is `{"config":{"categories":[<the category>]}}` and on `misc` `{"config":{"misc":{"<keyword>":<value>}}}`, both read by `get_config` from the settings that are live after the write, so the two modes cannot disagree, and the next `get_cats` and add use the change. `del_config` is `{"status":true}`.
- A value the setting does not take is `{"status":false,"error":"invalid value"}`. A category or keyword with no value to set is `expects one parameter`. A file that cannot be replaced, or that changed behind the server's back, is `the settings file could not be written` until a reload, as for the speed limit. None of these answers holds what the request gave, and nothing of an invalid value is logged, because the text of the settings' own refusal quotes it.
- The order of the checks is the allowlist, then the name or the value's presence, then the values.

Decisions the plan left open:

- **A name 4.5.4 would say does not exist is `not allowed`.** The recorded `set_config_bad` has 4.5.4's text `Config item does not exist` and the same type tree, which is what the replay compares, so it needs no deviation. `set_config_server` does: a server is not on the allowlist.
- **`*` has an entry of its own when it is first set.** `set_config` of `*`'s `pp` or `priority` adds `[[category]] name = "*"` and later edits it. `*` is never deleted (`not allowed`), and an empty `dir` is refused for it as for any category.
- **Deleting what is not there is `true`**, as in SABnzbd, and a name in another case is the same category.
- **A category's `script`, `order` and `newzbin` refuse the whole request,** even with a value that would change nothing, so that a client never believes a field was written that was not.
- **Sizes.** `10G` is 10 GiB, as 4.5.4's `from_units` reads it, so the reader writes it as `10GiB` for the file's parser. Any other text is for the file's own units, so `10GB` is 10 billion bytes. `bandwidth_max=0` is refused (the file's rate is never zero); an empty value takes either key out. `get_config` shows both as whole bytes.
- **`history_retention` has one value in the file and two settings in 4.5.4.** The option keeps the count the file has (of either kind) and the number keeps the kind it has, so `days-delete` after `number:50` is `days:50`. With `all` in the file there is no count to keep, and a made-up one would let go of history, so the option and the number are `invalid value` there until one request gives both with the old single text (`history_retention=30d`). 4.5.4's options that archive a job instead of deleting it, and `all-delete`, are not retentions here and are `invalid value`.
- **A new category writes only the keys the request named,** so `dir` is its name when none is given, as the file's rule says, and `priority=-100` writes `priority = "default"`.
- **Not every refused `value` is out of the log.** A key the server holds and `password=` are masked by `redact.rs` in the debug request line. A `value=` the server has never held, sent for a keyword it refuses, is in that line like any other parameter, since `value` is not one of the names `redact.rs` blanks (HP21 lists `set_config` values for password keywords, which the name rules do not do).

## The queue and job edits (M9)

`queue` `rename`, `sort`, `purge` and `change_complete_action`, and `switch`, `change_cat`, `change_opts` and `change_script`, answer as `api.py`, `nzbqueue.py` and `nzbstuff.py` of 4.5.4 do. `http/sab/edit.rs` reads a request into a `JobEdit` and writes the answers, and `http/edit.rs` does the edit.

```mermaid
flowchart LR
  req["request"] --> parse["sab::edit: JobEdit"]
  parse --> run["http/edit.rs"]
  run -->|"rename, change_cat"| change["Dispatcher::change_job: is there a work directory?"]
  change --> st["Store::rename, Store::change_category"]
  run -->|"change_opts"| pp["Store::set_pp"]
  run -->|"sort, switch"| plan["domain::order, a pure plan"]
  plan --> re["Store::reorder: one transaction"]
  run -->|"purge"| del["Dispatcher::delete_queued"]
```

| Mode | Answer | What it does |
| --- | --- | --- |
| `queue` `rename` `value` `value2` `value3` | `{"status":<found>}` | The name, with a password form taken out as an add's name has it, and the job's passwords when `value3` is there, however empty (`JobRow::rename`). The folder follows the name until the engine has a work directory for the job |
| `queue` `sort` `sort` `dir` | `{"status":true}` | `name`, `size` (or `bytes`), `remaining` or `avg_age`, ascending or `desc`; a key it does not know sorts nothing. `domain::order::sort`, written by `Store::reorder` |
| `queue` `purge` `search` `del_files` | `{"status":<any>,"nzo_ids":[...]}` | Every job the queue lists (the `queue` view's rule, so not one the engine is verifying or unpacking) whose name has `search` in it, any case, through `Dispatcher::delete_queued`. An empty queue is `{"status":false,"nzo_ids":[]}` |
| `queue` `change_complete_action` `value` | `{"status":true}`, or `not implemented` | `shutdown_pc`, `hibernate_pc`, `standby_pc` and `shutdown_program` are not implemented. Any other value sets nothing |
| `switch` `value` `value2` | `{"result":{"position":n,"priority":p}}` | Job `value` takes the place of job `value2`, or of the job at index `value2` when it is a number, and that place's priority. -1 and 0 for no such job, the same job twice, and no such index (`domain::order::switch`) |
| `change_cat` `value` `value2` | `{"status":<found>}` | A comma list of ids. The category (any case, `*` and a name that is no category are `*`), its `pp` and its priority, and the folder in its directory until the engine has a work directory (`JobRow::set_category`) |
| `change_opts` `value` `value2` | `{"status":<found>}` | A comma list of ids and a `pp` of digits (`JobRow::set_pp`); more than 3 is 3, as `pp_to_opts` has it. No ids or no digits is `item does not exist` |
| `change_script` `value` `value2` | `{"status":<found>}` | A comma list of ids. `None` and `Default` in any case say `true` for a job in the queue and change nothing; any other name is `{"status":false}` |

`found` is whether the queue lists a job the edit could act on, as 4.5.4's `bool(result > 0)`. A job in history, and one the engine finished that the server is moving, are not in the queue: `JobRow::rename`, `set_category` and `set_pp` are `JobMoved` there, and so is the one with `Store::rename` that asks for a folder for a job with no NZB.

Decisions the plan left open:

- **A folder follows a name or a category only while the engine has no work directory** for the job's NZB (`<work_dir>/<content>`), and the dispatcher decides it: only the task that starts jobs can say that no job begins between the look and the write. A rename takes the first free folder for the new name (`Store::retarget`'s rule: `name`, `name.1`, ...) and a category change the first free folder of that name in the category's directory. After that the name and the category are what the queue and history show, and the job finishes in the folder it began in, in the directory of the category it had. History's `name` is the folder, so the arrs find it as they did. A job with no NZB yet has no folder; it is named and categorised when its NZB comes.
- **`rename` names the job as an add does** (`name_job`): control characters become spaces, the name is cut at 1,024 bytes, `name/password`, `name{{password}}` and `name password=x` give the name and a password, and a name of blanks is `{"status":false}`. With a `value3` the passwords are that one and the one the name carried, in that order, and an empty `value3` clears them; 4.5.4 does not look for a password in the name when `value3` is given, and fusenet never shows a password form in a name.
- **`change_cat` gives what the category says, whatever the job had** (4.5.4's `cat_to_opts`): its `pp` and its priority, placed as `queue` `priority` places a job. `choose` of the add path does the resolving.
- **`pp` and passwords reach the engine at the job's next submit,** because they are options of the engine's job. A running job finishes with the ones it began with unless it is paused and resumed.
- **`change_script` runs nothing before M11.** `Default` says true, which 4.5.4 would not (it is not a file of its script folder); a script it does not know is `{"status":false}` with no `error`, as in 4.5.4 (`_api_change_script` has no text for it).
- **`change_complete_action` cannot shut anything down,** so the four words that would are `not implemented`. 4.5.4 would store any of them; every other value is `{"status":true}` there and here.
- **Queue order.** The queue is the jobs that are not in history or in their server step, in dispatch order (priority, then position). `Store::reorder` reads them in the writer's transaction, asks a pure plan for the new order and writes positions 1 to n and the priorities that changed. A job the engine is verifying or unpacking still counts as a place in that order, so `switch`'s index is off by those jobs while they run, as the position that `queue` `priority` says is.
- **`sort`.** `remaining` is the share of the bytes left from the bytes the row had when the job last stopped (the running job's live bytes are the engine's), and a job of no bytes has all of it. `avg_age` leaves the order as it is: the age of the posts is in no row, and the queue's `avg_age` is `-`.
- **`switch`.** A job takes the priority of the place it goes to, which for a queue in priority order is what 4.5.4's look at the job below the place comes to. A negative index is no place: Python counts it from the end and then leaves the job out of the order of its priority. A switch does not suspend the job the engine runs for a job that is now before it; a higher priority does, as the rule has it.
- **`purge` keeps files unless `del_files` is set.** 4.5.4's purge ignores `del_files` and always takes the data. It cancels the job the engine downloads, and the engine removes the work directory of a job it cancels.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_set_config.rs` | The allowlist as the mapping reads it: who may call, every allowed keyword and the values each takes, every disallowed name the plan lists, another case, a missing or empty parameter, a repeated one, a dir of `../x`, `/abs`, `a//b`, `.`, an empty string, a NUL and a 256-byte name, and that no refusal repeats its value |
| `tests/config_edit.rs` | `apply` on documents (comments, order and decor kept, a key set to what it was changes no byte, inline `category = [..]` and a missing table, the retention table), and on a real file through the writer: a change is live when the writer answers, a refused change leaves the file and the live settings, 32 changes at once all land |
| `tests/sab_answers.rs` | `get_config` has `download_free`, `bandwidth_max` and `default_pp` with the types `set_config` answers with |
| `fusenet-cli/tests/serve_config_edit.rs` | The binary on a commented file: each keyword changes its own lines and no others, a refusal leaves the file byte for byte, a name in another case, `*`, a restart, the NZB key, 32 and then mixed edits at once, a file changed behind the server's back, live apply to the next add and the next speed limit, an arr's checks before and after, and no key in an answer or the debug log |
| `fusenet-cli/tests/sab_conformance.rs` | The recorded `set_config_*`, `dup_set_*` and `delete_config_category` replay with 4.5.4's shapes, and the duplicate policies of HP14 are set through `set_config` |
| `tests/sab_job_edit.rs` | The reader of each of the eight: every parameter shape, lists with blanks, an empty `value3`, an index that is a number, a pp past 3, a missing or non-integer value, the four shutdown words in any case, and the answers |
| `tests/queue_order.rs` | `sort` by each key and way, ties in both directions, priorities kept, the keys and directions read; `switch` up and down, to a priority, to an index (the recorded `switch_to_index`), to no place; and every job to every place of a queue of four priorities, which stays in priority order with only that job changed |
| `tests/job_edit.rs` | The store: `set_pp`, `rename` and `change_category` on every stage the queue lists leave the rest of the row alone, a folder asked for is picked as `retarget` picks it (taken, another case, on disk, the job's own), a job with no NZB that asks for one is refused, a category change places the job as `set_priority` does; `reorder` is one command, renumbers, leaves history and the server step alone, and a plan of none writes nothing |
| `src/domain/lifecycle/tests.rs`, `tests/lifecycle.rs` | `rename`, `set_category` and `set_pp` start from the stages the queue lists and from no other, and a refused one changes nothing |
| `fusenet-cli`: `serve_job_edit.rs` | The binary, a row at a time: the answers and what `mode=queue` and `mode=history` show afterwards, an arr's category filter after `change_cat`, the folder of a finished job after a rename and a category change before and after the engine begins, two jobs renamed to one name, a purge of a downloading job that leaves history alone, work directories kept and taken, a sort and a switch across priorities, and the NZB key refused by every mode |
| `fusenet-cli`: `sab_conformance.rs` | The ten recordings of these modes replay through the binary and match |
